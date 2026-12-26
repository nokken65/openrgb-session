# Remediation Plan for openrgb-rs-helper Audit Findings

**Audit date:** 2026-12-26
**Total items:** 50 (5 critical, 14 architectural, 12 protocol, 10 documentation, 4 performance, 5 tests)
**Goal:** systematic remediation of all findings while keeping the codebase working
**Status: COMPLETE.** All phases executed (Phases 1-7 committed; Phase 8 partially — see its status note). Do not re-open; follow-ups go into a new plan.

---

## Plan structure

The plan is split into **8 phases** ordered by priority and dependencies. Each phase is a logically complete block of work that can be completed and tested independently.

---

## Phase 1: Critical connection lifecycle issues (C1-C5)
**Time:** ~8-12 hours  
**Priority:** 🔴 CRITICAL  
**Dependencies:** none (start here)

### 1.1 C1: Cancelled request() does not remove the in-flight slot
**Files:** `src/client/connection.rs`

**Problem:**
- Code after `await` (`table.remove`) never runs when the future is dropped
- `tx` stays in the table → a repeated request gets `DuplicateRequest` forever
- Memory leaks; a late reply is swallowed instead of becoming `UnknownResponse`

**Solution:**
```rust
// 1. Add an RAII guard that removes the slot automatically
struct InFlightGuard<'a> {
    table: &'a std::sync::Mutex<HashMap<(PacketId, DeviceId), InFlight>>,
    key: (PacketId, DeviceId),
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.table.lock().unwrap().remove(&self.key);
    }
}

// 2. Switch the table to std::sync::Mutex (short critical sections, no await)
type Table = Arc<std::sync::Mutex<HashMap<(PacketId, DeviceId), InFlight>>>;

// 3. Use the guard in request():
let guard = InFlightGuard { table: &table, key: (packet_id, device_id) };
// ... request logic ...
// guard removes the slot automatically on any exit (including panic/drop)
```

**Tests (T1):**
- `test_request_cancellation_removes_slot` — cancel via `select!`, verify the slot is removed
- `test_duplicate_request_after_cancellation` — a retry after cancellation succeeds

**Documentation:**
- Update the module doc in `connection.rs` — remove the false cancel-safety promise until the fix lands

---

### 1.2 C2: Event channel never closes when the reader dies
**Files:** `src/client/connection.rs`

**Problem:**
- Reader dies → its `Sender` drops, but the owner's `Sender` keeps the channel open
- `recv()`/`next_event()` hangs forever
- A server disconnect is invisible to event consumers

**Solution:**
```rust
// Option 1: WeakSender on the owner side
pub struct Connection {
    events_tx: mpsc::WeakSender<Event>, // instead of mpsc::Sender
    // ...
}

// In try_send_event:
pub fn try_send_event(&self, event: Event) -> bool {
    match self.events_tx.upgrade() {
        Some(tx) => tx.try_send(event).is_ok(),
        None => false, // reader died, channel closed
    }
}

// Option 2: Arc<Notify> + select! in recv
use tokio::sync::Notify;

pub struct Connection {
    reader_dead: Arc<Notify>,
    // ...
}

pub async fn recv(&mut self) -> Option<Event> {
    tokio::select! {
        event = self.events_rx.recv() => event,
        _ = self.reader_dead.notified() => None,
    }
}
```

**Choice:** Option 1 (WeakSender) is simpler and requires no extra allocations.

**Tests (T1):**
- `test_reader_death_closes_event_channel` — kill the reader, verify `recv()` returns `None`
- `test_recv_timeout_after_reader_death` — `recv_timeout()` returns `Err` after reader death

---

### 1.3 C3: Reader task and TCP connection leak on drop(Client)
**Files:** `src/client/connection.rs`, `src/client/mod.rs`

**Problem:**
- `JoinHandle` is simply dropped (detached)
- The reader holds the read/write halves and lives on until server EOF
- A negotiate/version error in `connect` causes the same leak

**Solution:**
```rust
// 1. Implement Drop for Connection
impl Drop for Connection {
    fn drop(&mut self) {
        // Abort the reader synchronously (abort does not block)
        if let Some(handle) = self.reader.take() {
            handle.abort();
        }
        // Clear the in-flight table
        self.table.lock().unwrap().clear();
    }
}

// 2. reader_loop exits on Closed (owner gone)
async fn reader_loop(...) {
    loop {
        // ... read frame ...
        
        if !send_or_drop_if_full(&events_tx, event) {
            // Channel closed — owner left, exit
            log::debug!("reader task exiting: event channel closed");
            break;
        }
    }
}

// 3. connect_with_addr/reconnect handle errors with cleanup
async fn connect_with_addr(addr: &str, name: &str) -> Result<Self, Error> {
    let stream = ProtocolStream::connect(addr).await?;
    let mut conn = Connection::spawn(stream);
    
    // On error, conn is dropped automatically (Drop runs)
    let server_version = negotiate_protocol(&mut conn).await?;
    // ...
}
```

**Tests (T1):**
- `test_drop_client_stops_reader_task` — drop(Client), verify the reader stopped
- `test_failed_connect_no_leak` — negotiate error, verify the connection is closed

---

### 1.4 C4: dispatch loses the payload when tx.send fails
**Files:** `src/client/connection.rs::dispatch`

**Problem:**
- `let _ = tx.send(...)` — if the receiver is cancelled, the reply vanishes silently
- The advertised routing to `UnknownResponse` does not work

**Solution:**
```rust
// In dispatch, steps 1 and 2:
if let Some(tx) = slot.tx.take() {
    table.remove(&key);
    match tx.send(Ok(payload.clone())) {
        Ok(()) => return,
        Err(_) => {
            // Sender cancelled — fall through to step 4 (event queue)
            log::debug!("in-flight sender dropped, routing to events");
            // Do NOT return; continue to step 4
        }
    }
}
// ... step 4: event queue with the original payload
```

**Tests:**
- `test_lost_sender_routes_to_unknown_response` — cancel a request, send a reply, verify `Event::UnknownResponse`

---

### 1.5 C5: Reader timeout is fake + busy-loop on ZERO + off-by-16
**Files:** `src/client/connection.rs::read_frame / reader_loop`

**Problem:**
- On deadline expiry the timeout is simply reset — there is no actual timeout
- `timeout=0` → immediate `Err` → `continue` → hot loop
- The `total > MAX_PACKET_SIZE` check rejects a legitimate packet with payload == 4 MiB

**Solution:**
```rust
// 1. Remove the timeout from read_frame entirely (request has its own deadline)
//    or implement a real idle-deadline
async fn read_frame(
    read: &mut OwnedReadHalf,
    buf: &mut Vec<u8>,
    idle_timeout: Duration, // explicit name
) -> Result<Vec<u8>, ()> {
    let deadline = tokio::time::Instant::now() + idle_timeout;
    loop {
        // ... read logic ...
        
        if tokio::time::Instant::now() >= deadline {
            return Err(()); // real timeout
        }
    }
}

// 2. Guard against ZERO
if timeout.is_zero() {
    return Err(Error::Timeout(timeout));
}

// 3. Fix off-by-16: compare packet_size, not total
if header.packet_size > MAX_PACKET_SIZE {
    return Err(());
}
let total = HEADER_SIZE + header.packet_size as usize;
if buf.len() >= total {
    return Ok(buf.drain(..total).collect());
}

// 4. Extract framing into one shared helper (used by stream.rs and reader_loop)
pub fn frame_packet(buf: &mut Vec<u8>) -> Result<(Header, Vec<u8>), FrameError> {
    // shared logic for both paths
}
```

**Tests (T1):**
- `test_timeout_zero_returns_error` — `set_timeout(Duration::ZERO)`, verify the error
- `test_exact_4mib_packet_accepted` — a packet of exactly 4 MiB passes
- `test_reader_idle_timeout_fires` — the reader really times out on silence

---

## Phase 2: Cache and event architecture (A1-A5)
**Time:** ~6-10 hours  
**Priority:** 🟠 HIGH  
**Dependencies:** Phase 1 complete

### 2.1 A1: Backpressure drop-newest loses final states
**Files:** `src/client/connection.rs::send_or_drop_if_full`

**Problem:**
- On overflow the newest `DeviceListUpdated`/`SignalUpdate` is dropped
- The cache is stale forever; the consumer does not know about the loss

**Solution:**
```rust
// Option 1: drop-oldest (keep the latest events)
fn send_or_drop_if_full(events_tx: &mpsc::Sender<Event>, event: Event) -> bool {
    match events_tx.try_send(event) {
        Ok(()) => true,
        Err(mpsc::error::TrySendError::Full(_)) => {
            // Pull out the oldest event
            if let Ok(oldest) = events_tx.try_recv() {
                log::warn!("event channel full; dropped oldest event");
            }
            // Try sending the new event again
            events_tx.try_send(event).is_ok()
        }
        Err(mpsc::error::TrySendError::Closed(_)) => false,
    }
}

// Option 2: coalescing by key (device_id, type)
// More complex but more efficient for SignalUpdate
struct CoalescingChannel {
    // HashMap<(DeviceId, EventType), Event> with TTL
}

// Option 3: Event::Lagged(n) modeled after tokio::broadcast
pub enum Event {
    // ...
    Lagged {
        count: usize, // how many events were skipped
    },
}
```

**Choice:** Option 1 (drop-oldest) — simple and sufficient for most cases.

**Tests:**
- `test_event_overflow_drops_oldest` — overflow the queue, verify old events are dropped

---

### 2.2 A2: Three unrelated cache policies → desync with the server
**Files:** `src/client/config.rs`, `src/client/modes.rs`, `src/client/devices.rs`

**Problem:**
- Config methods mutate the cache before confirmation
- An error Ack from the server goes to events and the cache is not rolled back
- `set_mode`/`set_zone_mode` do not touch the cache at all
- Nobody applies a `SignalUpdate` carrying a ready `ControllerData`

**Solution:**
```rust
// 1. Unified strategy: apply SignalUpdate payload to the cache automatically
impl Client {
    pub async fn process_signal_update(&mut self, event: Event) {
        if let Event::SignalUpdate { device_id, reason, payload } = event {
            if reason != signal_reason::UPDATELEDS {
                if let Ok(data) = ControllerData::parse_body(&mut ByteReader::new(&payload)) {
                    self.cache_controller_data(device_id, data);
                }
            }
        }
    }
}

// 2. Mark optimistic writes as pending and roll back on error Ack
struct CacheEntry {
    data: ControllerData,
    pending: bool, // was this an optimistic write
}

// 3. Document the contract in the module doc
//! # Caching
//!
//! - `get_controller_data` fills the cache from the server response
//! - Config methods (set_hidden, configure_device) update the cache optimistically
//! - `SignalUpdate` events are applied to the cache automatically
//! - On an error Ack the optimistic write is rolled back
```

**Tests:**
- `test_signal_update_applies_to_cache` — send a SignalUpdate, verify the cache
- `test_error_ack_rolls_back_cache` — error Ack after set_hidden, verify rollback

---

### 2.3 A3: resize_zone: "stale cache" is not re-fetched, set_all_leds sends 0 colors
**Files:** `src/client/config.rs::resize_zone`, `src/client/leds.rs::set_all_leds`

**Problem:**
- `leds`/`colors` are cleared, but "next access re-fetches" is not implemented
- `cached()` returns a descriptor with empty LEDs
- `set_all_leds` serializes 0 colors silently

**Solution:**
```rust
// 1. Explicit stale flag on the cache entry
struct CacheEntry {
    data: ControllerData,
    stale: bool,
}

// 2. Auto re-fetch in cached()/set_all_leds
pub fn cached(&mut self, id: DeviceId) -> Option<&ControllerData> {
    if let Some(entry) = self.cache.get(&id) {
        if entry.stale {
            // Re-fetch synchronously (or mark for async re-fetch)
            // TODO: requires &mut self, but cached() is &self
            // Solution: change the signature or use RefCell
        }
    }
    self.cache.get(&id).map(|e| &e.data)
}

// 3. Also clean led_display_names
if let Some(cached) = self.cache.get_mut(&id) {
    cached.leds.clear();
    cached.colors.clear();
    cached.led_display_names.clear(); // ADD THIS
    cached.stale = true;
}

// 4. Check stale in set_all_leds
pub async fn set_all_leds(&mut self, id: DeviceId, color: Color) -> Result<(), Error> {
    if let Some(entry) = self.cache.get(&id) {
        if entry.stale {
            self.get_controller_data(id).await?; // re-fetch
        }
    }
    // ... set_all_leds logic
}
```

**Alternative (simpler):** synchronous `get_controller_data` right after `resize_zone`:
```rust
pub async fn resize_zone(&mut self, id: DeviceId, zone_idx: i32, new_size: i32) -> Result<(), Error> {
    // ... resize logic ...
    
    // Synchronous re-fetch after the geometry change
    self.get_controller_data(id).await?;
    Ok(())
}
```

**Choice:** the alternative — simpler and does not break the API.

**Tests:**
- `test_resize_zone_refetches_cache` — resize, verify the cache is updated
- `test_set_all_leds_after_resize` — resize + set_all_leds, verify colors are applied

---

### 2.4 A4: load_profile_and_refresh: race + forced custom_mode overwrites the profile
**Files:** `src/client/profiles.rs`

**Problem:**
- `sync_controllers` right after a fire-and-forget load may capture state BEFORE the profile is applied
- Then `set_custom_mode` on all controllers kicks them out of the profile's modes

**Solution:**
```rust
// 1. Wait for Event::ProfileLoaded/ActiveProfileChanged before resync
pub async fn load_profile_and_refresh(&mut self, name: &str) -> Result<(), Error> {
    self.load_profile(name).await?;
    
    // Wait for server confirmation
    let timeout = Duration::from_secs(5);
    let start = Instant::now();
    loop {
        if start.elapsed() > timeout {
            log::warn!("timeout waiting for profile load confirmation");
            break;
        }
        
        match self.next_event_timeout(Duration::from_millis(100)).await? {
            Some(Event::ProfileLoaded(_)) | Some(Event::ActiveProfileChanged(_)) => {
                break;
            }
            _ => continue,
        }
    }
    
    self.sync_controllers().await?;
    Ok(())
}

// 2. Remove the forced custom mode (or make it an option of a separate method)
pub async fn load_profile_and_force_custom(&mut self, name: &str) -> Result<(), Error> {
    self.load_profile_and_refresh(name).await?;
    
    for &id in self.device_ids() {
        self.set_custom_mode(id).await?;
    }
    Ok(())
}
```

**Tests:**
- `test_load_profile_waits_for_confirmation` — load_profile, verify it waits for ProfileLoaded
- `test_load_profile_preserves_mode` — load_profile, verify the mode is not reset

---

### 2.5 A5: Fingerprint collisions → permanent cache thrash and silent device loss
**Files:** `src/client/devices.rs::cache_controller_data/find_by_*`, `resync_devices`

**Problem:**
- Two devices with the same serial: the fp→id index is last-wins
- Eviction throws out a live id from the cache
- `cache.len() < device_ids.len()` → EVERY `find_by_*` triggers a full `sync_controllers`

**Solution:**
```rust
// 1. Do not evict old_id if it is in the current device_ids
fn cache_controller_data(&mut self, id: DeviceId, data: ControllerData) {
    let fp = data.fingerprint();
    if let Some(&old_id) = self.fingerprint_index.get(&fp) {
        if old_id != id {
            // Check whether old_id is in the current device list
            if self.device_ids.contains(&old_id) {
                // Collision! Log and do not evict
                log::warn!(
                    "fingerprint collision: device {old_id:?} and {id:?} have same fingerprint {fp}"
                );
                // Do NOT remove old_id from the index
            } else {
                // The old device really left — evict
                self.fingerprint_index.remove(&fp);
                self.cache.remove(&old_id);
            }
        }
    }
    self.fingerprint_index.insert(fp, id);
    self.cache.insert(id, data);
}

// 2. Index fp→Vec<DeviceId> (or a composite key)
type FingerprintIndex = HashMap<DeviceFingerprint, Vec<DeviceId>>;

// 3. log::warn on collision (already added above)
```

**Choice:** the first option (device_ids check) — simpler and does not break the API.

**Tests:**
- `test_fingerprint_collision_does_not_evict_live_device` — two devices with the same serial, verify both are in the cache
- `test_fingerprint_collision_logs_warning` — verify the log on collision

---

## Phase 3: Reconnect state and graceful close (A6, A13)
**Time:** ~3-4 hours  
**Priority:** 🟠 HIGH  
**Dependencies:** Phase 1 complete

### 3.1 A6: A failed reconnect leaves the client half-dead
**Files:** `src/client/mod.rs::reconnect`

**Problem:**
- The old conn is already shut down
- On a connect/negotiate error the client keeps a dead conn
- Old cache/device_ids/server_flags remain — `cached()` returns "valid" data on a dead connection

**Solution:**
```rust
pub async fn reconnect(&mut self) -> Result<(), Error> {
    // Invalidate state IMMEDIATELY after shutdown
    self.conn.shutdown().await;
    self.cache.clear();
    self.fingerprint_index.clear();
    self.device_ids.clear();
    self.server_flags = 0;
    
    // Try to connect
    let stream = ProtocolStream::connect(self.addr.as_str()).await?;
    // ... reconnect logic ...
}

// Alternative: explicit Disconnected status
pub enum ConnectionState {
    Connected,
    Disconnected { reason: Option<Error> },
}

pub struct Client {
    state: ConnectionState,
    // ...
}
```

**Choice:** the first option (invalidation) — simpler.

**Tests:**
- `test_failed_reconnect_clears_cache` — reconnect error, verify the cache is empty
- `test_reconnect_state_consistency` — after a failed reconnect `cached()` returns None

---

### 3.2 A13: No public graceful close and no reconnect policy
**Files:** `src/client/mod.rs`

**Problem:**
- The only way to close is drop (which leaks, C3)
- Backoff/auto-reconnect is entirely up to the user

**Solution:**
```rust
// 1. async fn close(self) (shutdown + FIN)
impl Client {
    pub async fn close(mut self) -> Result<(), Error> {
        self.conn.shutdown().await;
        Ok(())
    }
}

// 2. Reconnect-with-backoff pattern in the README
/// ## Reconnect with exponential backoff
///
/// ```rust
/// async fn reconnect_with_backoff(client: &mut Client) {
///     let mut delay = Duration::from_secs(1);
///     let max_delay = Duration::from_secs(30);
///     
///     loop {
///         match client.reconnect().await {
///             Ok(()) => {
///                 log::info!("reconnected");
///                 delay = Duration::from_secs(1); // reset
///             }
///             Err(e) => {
///                 log::warn!("reconnect failed: {e}, retrying in {delay:?}");
///                 tokio::time::sleep(delay).await;
///                 delay = (delay * 2).min(max_delay);
///             }
///         }
///     }
/// }
/// ```
```

**Tests:**
- `test_close_sends_fin` — close(), verify the connection is closed correctly

---

## Phase 4: Protocol fixes (P1-P12)
**Time:** ~6-8 hours  
**Priority:** 🟡 MEDIUM  
**Dependencies:** Phases 1-3 complete

### 4.1 P1: An OK-Ack resolves a data request with an empty payload
**Files:** `src/client/connection.rs::dispatch` step 2

**Solution:**
```rust
// For requests expecting data, an empty OK-Ack → a distinct error
if header.packet_id == PacketId::Ack && payload.len() >= 8 {
    // ... parse ack ...
    if status == AckStatus::Ok && payload.is_empty() {
        // Empty OK-Ack for a data request — error
        let _ = tx.send(Err(Error::Protocol(ProtocolError::EmptyAckForDataRequest)));
        return;
    }
}
```

**Add to error.rs:**
```rust
pub enum ProtocolError {
    // ...
    #[error("empty Ack for data request")]
    EmptyAckForDataRequest,
}
```

---

### 4.2 P2: SignalUpdate: data_size is not validated, the payload tail is ignored
**Files:** `src/events.rs::parse_signal_update`, `signal_update_colors/payload`

**Solution:**
```rust
fn parse_signal_update(device_id: DeviceId, payload: &[u8]) -> Result<Event, ProtocolError> {
    if payload.len() < 8 {
        return Err(ProtocolError::UnexpectedEof { needed: 8, got: payload.len() });
    }
    
    let mut r = ByteReader::new(payload);
    let data_size = r.read_u32()?;
    let reason = r.read_u32()?;
    
    // Validate data_size
    let expected = data_size as usize;
    if payload.len() != expected {
        log::warn!("SignalUpdate data_size mismatch: declared {expected}, got {}", payload.len());
        // Not fatal — continue, but log
    }
    
    let data = payload[8..].to_vec();
    Ok(Event::SignalUpdate { device_id, reason, payload: data })
}

// In signal_update_colors/payload check r.is_empty()
pub fn signal_update_colors(&self) -> Option<Vec<Color>> {
    // ... parsing ...
    if !r.is_empty() {
        log::warn!("trailing {} bytes in SignalUpdate color payload", r.remaining());
    }
    Some(colors)
}
```

---

### 4.3 P3: Asymmetric ModeData validation
**Files:** `src/protocol/packets/mode.rs`

**Problem:**
- `parse` accepts `speed_min > speed_max`, `serialize` rejects it
- A mode from a broken firmware cannot be sent back

**Solution:**
```rust
// Validate/clamp at parse time
pub fn parse(r: &mut ByteReader<'_>) -> Result<Self, ProtocolError> {
    // ... read fields ...
    
    // Clamp speed_min/speed_max if inverted
    if speed_min > speed_max {
        std::mem::swap(&mut speed_min, &mut speed_max);
        log::warn!("ModeData: speed_min > speed_max, swapped");
    }
    if brightness_min > brightness_max {
        std::mem::swap(&mut brightness_min, &mut brightness_max);
        log::warn!("ModeData: brightness_min > brightness_max, swapped");
    }
    
    Ok(Self { /* ... */ })
}
```

---

### 4.4 P4: clear_segments lets a negative zone_idx through on the wire
**Files:** `src/protocol/packets/configure_zone.rs::serialize_clear_segments`

**Solution:**
```rust
pub fn serialize_clear_segments(zone_idx: i32, w: &mut ByteWriter) -> Result<(), ProtocolError> {
    if zone_idx < 0 {
        return Err(ProtocolError::InvalidZoneIndex(zone_idx));
    }
    w.write_i32(zone_idx);
    Ok(())
}
```

---

### 4.5 P5: Unbounded with_capacity(count) in parsers
**Files:** `src/protocol/packets/device_info.rs`, `profile.rs`, `plugin.rs`

**Solution:**
```rust
// Unified pattern: count.min(remaining / min_item_size)
let num_items = r.read_u16()? as usize;
let capacity = num_items.min(r.remaining() / MIN_ITEM_SIZE);
let mut items = Vec::with_capacity(capacity);
```

Where `MIN_ITEM_SIZE` is the minimum item size (e.g. 4 bytes for a u32).

---

### 4.6 P6: An empty needle in search matches anything
**Files:** `src/client/devices.rs::find_by_serial("")`, `find_by_name_contains("")`

**Solution:**
```rust
pub async fn find_by_serial(&mut self, serial: &str) -> Result<Option<DeviceId>, Error> {
    if serial.is_empty() {
        return Ok(None); // explicit contract
    }
    // ... search logic
}

pub async fn find_by_name_contains(&mut self, substring: &str) -> Result<Option<DeviceId>, Error> {
    if substring.is_empty() {
        return Ok(None);
    }
    // ... search logic
}
```

**Documentation:** add "returns None for an empty string" to the doc strings.

---

### 4.7 P7: ProfileAboutToLoad auto-ACK always uses DeviceId(0)
**Files:** `src/client/connection.rs::dispatch` step 3

**Solution:**
```rust
// Echo the original packet's device_id
if header.packet_id == PacketId::ProfileAboutToLoad {
    let ack_header = Header::new(
        PacketId::Ack,
        header.device_id, // instead of DeviceId(0)
        ack_payload.len() as u32,
    );
    // ...
}
```

**Check against the SDK:** verify which device_id is expected in the ACK.

---

### 4.8 P8: Dead error variants
**Files:** `src/error.rs::ProtocolError::NotAnEvent`, `UnexpectedPacketId`

**Solution:**
```rust
// Remove (no release yet)
pub enum ProtocolError {
    // ...
    // REMOVE: NotAnEvent, UnexpectedPacketId
}
```

Or use them where they make sense.

---

### 4.9 P9: Internal NUL bytes in strings are not validated
**Files:** `src/protocol/writer.rs::write_string`, serialize_profile_name, settings json, name

**Solution:**
```rust
pub fn write_string(&mut self, s: &str) -> Result<(), ProtocolError> {
    // Reject internal NULs
    if s.contains('\0') {
        return Err(ProtocolError::StringContainsNul);
    }
    // ... write logic
}
```

**Add to error.rs:**
```rust
#[error("string contains null byte")]
StringContainsNul,
```

---

### 4.10 P10: refresh_device_ids: the Vec comparison is order-sensitive; duplicate ids are not caught
**Files:** `src/client/devices.rs`

**Solution:**
```rust
pub async fn refresh_device_ids(&mut self) -> Result<(), Error> {
    // ...
    let new_ids = list.device_ids;
    
    // Compare as sets
    let old_set: HashSet<_> = self.device_ids.iter().collect();
    let new_set: HashSet<_> = new_ids.iter().collect();
    let changed = old_set != new_set;
    
    // Validate uniqueness
    if new_set.len() != new_ids.len() {
        log::warn!("server sent duplicate device IDs");
    }
    
    self.device_ids = new_ids;
    // ...
}
```

---

### 4.11 P11: Fingerprint: the '|' separator is not escaped
**Files:** `src/fingerprint.rs`

**Problem:**
- `name="A|B",vendor="C"` and `name="A",vendor="B|C"` produce the same key

**Solution:**
```rust
// Escape components
impl DeviceFingerprint {
    pub fn new(serial: &str, name: &str, vendor: &str, device_type: i32) -> Self {
        let escaped_name = name.replace('|', "\\|");
        let escaped_vendor = vendor.replace('|', "\\|");
        // ...
    }
}

// Or hash (v2 format)
pub fn fingerprint_v2(&self) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    
    let mut hasher = DefaultHasher::new();
    self.serial.hash(&mut hasher);
    self.name.hash(&mut hasher);
    self.vendor.hash(&mut hasher);
    self.device_type.hash(&mut hasher);
    
    format!("v2:{:016x}", hasher.finish())
}
```

**Choice:** escaping — backward compatible.

---

### 4.12 P12: Wire-level nits
**Files:** `src/client/connection.rs::request`, `src/protocol/packets/zone.rs::MatrixMap::wire_size`

**Solution:**
```rust
// 1. try_from immediately in request
let payload_len = u32::try_from(payload.len())
    .map_err(|_| Error::Protocol(ProtocolError::PacketTooLarge { /* ... */ }))?;

// 2. checked_mul in MatrixMap::wire_size
pub fn wire_size(&self) -> Result<u16, ProtocolError> {
    let entries = self.positions.len();
    let size = 8usize
        .checked_add(entries.checked_mul(4).ok_or(ProtocolError::TooManyItems { /* ... */ })?)
        .and_then(|s| u16::try_from(s).ok());
    
    size.ok_or(ProtocolError::TooManyItems { /* ... */ })
}

// 3. Shared framer for both paths (already in C5)
```

---

## Phase 5: Documentation and hygiene (D1-D10)
**Time:** ~4-6 hours  
**Priority:** 🟢 LOW  
**Dependencies:** Phases 1-4 complete

### 5.1 D1: README: "next_event is not cancel-safe" — wrong
**Files:** `README.md`

**Solution:**
```markdown
## Known limitations

- **`next_event` is cancel-safe.** mpsc::recv is cancel-safe; dropping the
  future mid-wait loses nothing.
- **`request` is NOT cancel-safe (until the C1 fix).** Dropping a request future
  leaves the in-flight slot registered; use the RAII guard pattern or avoid
  cancellation.
```

---

### 5.2 D2: connection.rs module doc: "Dropping a request future removes the slot" — false
**Files:** `src/client/connection.rs`

**Solution:**
- Update after the C1 fix
- Or mark as "TODO: fix in C1"

---

### 5.3 D3: profiles.rs::load_profile: comment "give the server a moment… drain"
**Files:** `src/client/profiles.rs`

**Solution:**
```rust
// Either remove the comment, or implement it
pub async fn load_profile(&mut self, name: &str) -> Result<(), Error> {
    // ... load logic ...
    
    // Remove the comment OR add:
    // Give the server a moment to apply the profile
    tokio::time::sleep(Duration::from_millis(100)).await;
    self.poll_events(); // drain events
}
```

---

### 5.4 D4: config.rs::set_device_specific_zone_configuration: comment about a "marker in cache"
**Files:** `src/client/config.rs`

**Solution:**
```rust
// Either remove the comment, or add the marker
if let Some(cached) = self.cache.get_mut(&id) {
    // Add a marker (e.g. a flag in ControllerData)
    // Or remove the comment
}
```

---

### 5.5 D5: writer.rs::append_to: "no intermediate copy" — there is a copy
**Files:** `src/protocol/writer.rs`

**Solution:**
```rust
/// Append everything written so far to an existing buffer.
///
/// Lets callers serialize into a scratch [`ByteWriter`] and splice the
/// result into a larger frame (e.g. a [`Command`](crate::Command) batch)
/// without converting to an intermediate `Vec` — **saves one allocation**
/// (the bytes are still copied via `extend_from_slice`).
pub fn append_to(self, buf: &mut Vec<u8>) {
    buf.reserve(self.buf.len());
    buf.extend_from_slice(&self.buf);
}
```

---

### 5.6 D6: Command: Cow<'static, [Color]> is always Owned — the Cow is pointless
**Files:** `src/client/command.rs`

**Solution:**
```rust
// Remove the Cow or provide an honest lifetime variant
enum CommandOp {
    // ...
    Leds {
        device: DeviceId,
        colors: Vec<Color>, // instead of Cow<'static, [Color]>
    },
}
```

Or keep the Cow but add a comment that it is for a future optimization.

---

### 5.7 D7: examples/device_info.rs: &schema[..80] cuts UTF-8 → panic
**Files:** `examples/device_info.rs`

**Solution:**
```rust
// chars().take(80) instead of &schema[..80]
let truncated: String = schema.chars().take(80).collect();
println!("Schema: {truncated}");
```

---

### 5.8 D8: plans/arch-review.md is stale
**Files:** `plans/01-arch-review.md`

**Solution:**
- Update the item statuses (closed/open)
- Or delete the file and create a new one based on this audit

---

### 5.9 D9: Small API etiquette
**Files:** `src/lib.rs`, `src/protocol/mod.rs`, `src/client/command.rs`

**Solution:**
```rust
// 1. Re-export UpdateMode/SaveMode/UpdateZoneMode at the root
pub use protocol::{
    Color, ColorMode, ControllerData, /* ... */,
    UpdateMode, SaveMode, UpdateZoneMode, // ADD
};

// 2. DeviceId without Display (PluginIndex has one)
impl std::fmt::Display for DeviceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "DeviceId({})", self.0)
    }
}

// 3. #[must_use] on Command builder methods
#[must_use]
pub fn set_custom_mode(mut self, device: DeviceId) -> Self { /* ... */ }

// 4. ok_or_else instead of ok_or with a block
let zone = data.zones.get(idx).ok_or_else(|| {
    ProtocolError::ZoneIndexOutOfRange { idx, count: data.zones.len() }
})?;
```

---

### 5.10 D10: Cargo/sockopt
**Files:** `Cargo.toml`, `src/client/stream.rs`

**Solution:**
```toml
# 1. test-utils=["tokio/rt"] is redundant (rt is already a hard dep)
[features]
test-utils = [] # remove tokio/rt

# 2. Remove contradictory comments about rt/rt-multi-thread
```

```rust
// 3. Set TCP_KEEPIDLE/INTVL via socket2
fn enable_keepalive(stream: TcpStream) -> Result<TcpStream, Error> {
    let std_stream = stream.into_std()?;
    let socket = socket2::Socket::from(std_stream);
    socket.set_keepalive(true)?;
    
    // Set timings for the bridge (instead of OS defaults of ~2h)
    socket.set_tcp_keepalive(Some(socket2::TcpKeepalive {
        keepalive_time: Some(Duration::from_secs(60)),
        keepalive_intvl: Some(Duration::from_secs(10)),
        keepalive_probes: Some(3),
        ..Default::default()
    }))?;
    
    // ...
}

// 4. Connection::spawn: log the fallback peer 0.0.0.0:0
pub fn spawn(stream: super::stream::ProtocolStream) -> Self {
    let peer = stream.peer_addr().unwrap_or_else(|e| {
        log::warn!("failed to get peer address: {e}, using 0.0.0.0:0");
        SocketAddr::from(([0, 0, 0, 0], 0))
    });
    // ...
}
```

---

## Phase 6: Performance (F1-F4)
**Time:** ~4-6 hours  
**Priority:** 🟢 LOW  
**Dependencies:** Phases 1-5 complete

### 6.1 F1: execute() allocates a Vec per frame
**Files:** `src/client/modes.rs::execute`

**Solution:**
```rust
// Scratch buffer in Client + execute_reuse
pub struct Client {
    // ...
    cmd_scratch: Vec<u8>, // reusable buffer
}

impl Client {
    pub async fn execute(&mut self, command: Command) -> Result<(), Error> {
        self.cmd_scratch.clear();
        command.write_into(&mut self.cmd_scratch)?;
        self.conn.write_raw(&self.cmd_scratch).await
    }
    
    pub async fn execute_reuse(&mut self, command: &Command) -> Result<(), Error> {
        self.cmd_scratch.clear();
        command.write_into(&mut self.cmd_scratch)?;
        self.conn.write_raw(&self.cmd_scratch).await
    }
}
```

---

### 6.2 F2: get_controller_data clones the whole ControllerData for the cache
**Files:** `src/client/devices.rs`

**Solution:**
```rust
// Arc<ControllerData> in the cache, Arc outwards — zero copies on fetch
pub struct Client {
    cache: HashMap<DeviceId, Arc<ControllerData>>,
}

pub async fn get_controller_data(&mut self, id: DeviceId) -> Result<Arc<ControllerData>, Error> {
    let data = self.fetch_controller_data(id).await?;
    let arc_data = Arc::new(data);
    self.cache.insert(id, arc_data.clone());
    Ok(arc_data)
}

pub fn cached(&self, id: DeviceId) -> Option<Arc<ControllerData>> {
    self.cache.get(&id).cloned()
}
```

**Downside:** breaks the API (outwards needs `Arc<ControllerData>` instead of `&ControllerData`).

**Alternative:** keep as is, add a comment that cloning is a necessary evil.

---

### 6.3 F3: reader_loop: drain(..total).collect() + payload.to_vec() — two copies per frame
**Files:** `src/client/connection.rs::reader_loop`

**Solution:**
```rust
// split_off/BytesMut, hand out the payload without a second copy
let frame = buf.split_off(0); // owned Vec, buf stays empty
let payload = frame[HEADER_SIZE..].to_vec(); // still a copy

// Better: use BytesMut from the bytes crate
use bytes::{Bytes, BytesMut};

let mut buf = BytesMut::new();
// ... read into buf ...
let frame = buf.split().freeze(); // Bytes, no copy
let payload = frame.slice(HEADER_SIZE..); // Bytes, no copy
```

**Downside:** adds a dependency on the `bytes` crate.

---

### 6.4 F4: write_payload_into: a scratch Writer per op
**Files:** `src/client/command.rs::write_payload_into`

**Solution:**
```rust
// Write directly into buf with a backpatched data_size
fn write_payload_into(
    buf: &mut Vec<u8>,
    packet_id: PacketId,
    device: DeviceId,
    write: impl FnOnce(&mut ByteWriter) -> Result<(), ProtocolError>,
) -> Result<(), Error> {
    // Reserve space for the header
    let header_start = buf.len();
    buf.extend_from_slice(&[0u8; 16]); // placeholder
    
    let mut w = ByteWriter::new();
    write(&mut w)?;
    let payload = w.into_bytes();
    
    // Backpatch the header
    let header = Header::new(packet_id, device, payload.len() as u32);
    buf[header_start..header_start + 16].copy_from_slice(&header.serialize());
    
    buf.extend_from_slice(&payload);
    Ok(())
}
```

---

## Phase 7: Tests and CI (T1-T5)
**Time:** ~6-8 hours  
**Priority:** 🟡 MEDIUM  
**Dependencies:** Phases 1-6 complete (for regression tests)

### 7.1 T1: No tests for the main bugs
**Files:** `src/client/tests.rs`, `src/client/connection.rs`

**Tests to add:**
```rust
// C1: request cancellation
#[tokio::test]
async fn test_request_cancellation_removes_slot() { /* ... */ }

#[tokio::test]
async fn test_duplicate_request_after_cancellation() { /* ... */ }

// C2: reader death → event path
#[tokio::test]
async fn test_reader_death_closes_event_channel() { /* ... */ }

// C3: drop(Client) without shutdown
#[tokio::test]
async fn test_drop_client_stops_reader_task() { /* ... */ }

// A1: overflow policy
#[tokio::test]
async fn test_event_overflow_drops_oldest() { /* ... */ }

// A6: reconnect-failure state
#[tokio::test]
async fn test_failed_reconnect_clears_cache() { /* ... */ }

// A5: fingerprint collision thrash
#[tokio::test]
async fn test_fingerprint_collision_does_not_evict_live_device() { /* ... */ }

// C5: timeout=0
#[tokio::test]
async fn test_timeout_zero_returns_error() { /* ... */ }

// C5: a packet of exactly 4 MiB
#[tokio::test]
async fn test_exact_4mib_packet_accepted() { /* ... */ }
```

---

### 7.2 T2: "Zero panics on server data" is unverified
**Files:** `tests/proptest_roundtrip.rs`, `tests/fuzz/`

**Solution:**
```rust
// proptest with arbitrary bytes into all parse_*
proptest! {
    #[test]
    fn parse_header_no_panic(bytes in any::<[u8; 16]>()) {
        let _ = Header::parse(&bytes);
    }
    
    #[test]
    fn parse_controller_data_no_panic(bytes in any::<Vec<u8>>()) {
        let _ = ControllerData::parse(&mut ByteReader::new(&bytes));
    }
    
    #[test]
    fn parse_signal_update_no_panic(bytes in any::<Vec<u8>>()) {
        let _ = parse_signal_update(DeviceId(0), &bytes);
    }
}
```

```toml
# cargo-fuzz targets
# Cargo.toml
[workspace]
members = ["fuzz"]

# fuzz/Cargo.toml
[package]
name = "openrgb-rs-helper-fuzz"
version = "0.0.0"

[package.metadata]
cargo-fuzz = true

[dependencies]
libfuzzer-sys = "0.4"
openrgb-rs-helper = { path = ".." }

[[bin]]
name = "fuzz_header"
path = "fuzz_targets/fuzz_header.rs"

[[bin]]
name = "fuzz_controller_data"
path = "fuzz_targets/fuzz_controller_data.rs"
```

---

### 7.3 T3: CI: add cargo check/test --no-default-features
**Files:** `.github/workflows/ci.yml`

**Solution:**
```yaml
jobs:
  test:
    strategy:
      matrix:
        features: ["--all-features", "--no-default-features"]
    steps:
      - name: cargo test
        run: cargo test ${{ matrix.features }} --all-targets
```

```yaml
  audit:
    name: Security audit
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - uses: taiki-e/install-action@cargo-deny
      - run: cargo deny check
```

```yaml
  docs:
    name: Documentation
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable
      - run: cargo doc --no-deps --all-features
        env:
          RUSTDOCFLAGS: -D warnings
```

---

### 7.4 T4: MockServer: does not emit SetServerName
**Files:** `src/test_utils.rs`

**Solution:**
```rust
impl MockServer {
    pub async fn emit_server_name(&self, name: &str) -> Result<(), Error> {
        // Add SetServerName emission
    }
    
    pub fn received_log(&self) -> impl Iterator<Item = &ReceivedPacket> {
        // Bound the log size (e.g. the last 1000 packets)
    }
}

// Hooks for error-Ack and "server is silent"
pub struct MockServerOptions {
    pub silent: bool, // server does not reply
    pub error_ack: bool, // server replies with an error Ack
}
```

---

### 7.5 T5: The live ServerName test is flaky under queue overflow
**Files:** `tests/live.rs`

**Solution:**
```rust
// After the A11 fix, pin it down with a test using a full queue
#[tokio::test]
#[ignore]
async fn test_server_name_survives_queue_overflow() {
    // Fill the queue with events
    // ...
    
    // Send SetServerName
    // ...
    
    // Verify ServerName is received
}
```

---

## Phase 8: API architecture improvements (A7, A9, A12)
**Time:** ~8-12 hours
**Priority:** 🟢 LOW (before the next minor release)
**Dependencies:** all previous phases complete
**Status: DONE (partially).** `Connection` is now `pub(crate)` (the dead public surface is gone). The `&mut self` → `&self` conversion (A7) and parallel sync (A9) were deliberately NOT implemented: both are large API/semantic changes with real regression risk, and the current single-owner model is correct and documented. A12 (`connect(impl ToString)`) is intentional — the docs explain the tuple form is not accepted. Revisit only if a real use case appears.

### 8.1 A7: &mut self on the whole API defeats the background reader
**Files:** `src/client/mod.rs`, `src/client/connection.rs`

**Problem:**
- All operations are serialized by an external `Mutex<Client>`
- The in-flight table concurrency is unused
- `Connection` is pub, but `spawn` is pub(crate) — dead surface

**Solution:**
```rust
// Option 1: move Client to &self (cache: RwLock, table: std Mutex)
pub struct Client {
    conn: Connection,
    cache: RwLock<HashMap<DeviceId, ControllerData>>,
    // ...
}

impl Client {
    pub async fn set_leds(&self, id: DeviceId, colors: &[Color]) -> Result<(), Error> {
        // &self instead of &mut self
        // ...
    }
}

// Option 2: actor model
// More complex but more idiomatic
```

**Choice:** Option 1 — simpler, but requires careful RwLock work.

**Connection:** make it pub(crate) or provide a public constructor.

---

### 8.2 A9: sync_controllers/resync — N sequential RTTs
**Files:** `src/client/devices.rs`

**Problem:**
- Replies are matched by (packet_id, device_id) — requests for all devices can be sent at once

**Solution:**
```rust
pub async fn sync_controllers(&mut self) -> Result<(), Error> {
    let ids = self.device_ids.clone();
    
    // Batch-send all requests
    let mut futures = Vec::new();
    for id in ids {
        futures.push(self.fetch_controller_data_async(id));
    }
    
    // Collect via the in-flight table
    let results = futures::future::join_all(futures).await;
    
    for (id, result) in ids.zip(results) {
        self.cache_controller_data(id, result?);
    }
    
    Ok(())
}
```

**Downside:** requires changing the `fetch_controller_data` signature to an async version.

---

### 8.3 A12: connect(impl ToString) — the API narrowing is not addressed
**Files:** `src/client/mod.rs`

**Problem:**
- Tuple ("host", port) is not accepted
- SocketAddr only passes by accident via ToString

**Solution:**
```rust
// Add connect_socket_addr(SocketAddr)
pub async fn connect_socket_addr(addr: SocketAddr) -> Result<Self, Error> {
    Self::connect_with_addr(&addr.to_string(), "openrgb-v6").await
}

// Or an IntoAddress trait
pub trait IntoAddress {
    fn into_address(self) -> String;
}

impl IntoAddress for &str { /* ... */ }
impl IntoAddress for String { /* ... */ }
impl IntoAddress for SocketAddr { /* ... */ }

pub async fn connect(addr: impl IntoAddress) -> Result<Self, Error> {
    Self::connect_with_addr(&addr.into_address(), "openrgb-v6").await
}
```

**Documentation:** add a migration note from tuple to String in the README.

---

## Priority summary table

| Phase | Items | Priority | Time | Dependencies |
|-------|-------|----------|------|--------------|
| 1 | C1-C5 | 🔴 CRITICAL | 8-12h | none |
| 2 | A1-A5 | 🟠 HIGH | 6-10h | Phase 1 |
| 3 | A6, A13 | 🟠 HIGH | 3-4h | Phase 1 |
| 4 | P1-P12 | 🟡 MEDIUM | 6-8h | Phases 1-3 |
| 5 | D1-D10 | 🟢 LOW | 4-6h | Phases 1-4 |
| 6 | F1-F4 | 🟢 LOW | 4-6h | Phases 1-5 |
| 7 | T1-T5 | 🟡 MEDIUM | 6-8h | Phases 1-6 |
| 8 | A7, A9, A12 | 🟢 LOW | 8-12h | all previous |

**Total:** ~45-66 hours of work

---

## Checkpoints

1. **After Phase 1:** all critical issues fixed, tests pass
2. **After Phase 2:** the cache is consistent, events are not lost
3. **After Phase 3:** reconnect is safe, graceful close exists
4. **After Phase 4:** the protocol layer is correct
5. **After Phase 5:** documentation is up to date
6. **After Phase 6:** performance is optimized
7. **After Phase 7:** tests cover all critical paths
8. **After Phase 8:** the API is ready for the next release

---

## Risks and mitigation

| Risk | Mitigation |
|------|------------|
| Breaking API changes | Phase 8 — before the next minor release, with migration notes in the README |
| Regressions | T1-T5 tests for every fix |
| RwLock complexity in A7 | Start with &mut self, move to &self only if truly needed |
| Performance F2-F4 | Measure before/after, keep optimizations only if there is a gain |

---

## Completion

After all phases are done:
1. Update CHANGELOG.md
2. Review README.md (Known limitations, Examples)
3. Run the full test suite + clippy + fmt
4. Create a PR describing all changes
5. Request a review from colleagues

**Good luck! 🚀**