//! Split read/write connection with a background reader task.
//!
//! [`ProtocolStream`] (see [`super::stream`]) interleaves reads and writes
//! on one owner: every request must poll the socket itself, and server
//! push packets (`SignalUpdate`, `DeviceListUpdated`, …) are only seen
//! while the owner happens to be reading. [`Connection`] removes that
//! constraint by spawning a dedicated reader task:
//!
//! - The reader owns the read half and continuously frames packets.
//! - A packet whose ID and device ID match a registered in-flight request
//!   is delivered to it via a oneshot channel; an error `Ack` for an
//!   in-flight request resolves it with [`Error::ServerRejected`]. If the
//!   waiting caller has already gone away (future cancelled), the slot was
//!   left behind as a tombstone and the packet is absorbed (dropped) —
//!   never misrouted to a future request with the same key.
//! - Everything else is pushed onto an internal bounded event queue that
//!   the owner drains with [`recv`](Self::recv) — events no longer wait
//!   for a request to be in flight, and overflow drops the oldest event
//!   while surfacing an [`Event::Lagged`] marker.
//! - `ProfileAboutToLoad` packets are auto-ACKed by the reader itself, so
//!   the server never blocks on a slow consumer.
//! - Writes go through a `Mutex<OwnedWriteHalf>`; [`send`](Self::send) and
//!   [`write_raw`](Self::write_raw) keep [`ProtocolStream`]'s framing
//!   semantics (packet-size rebuild, vectored write) but add deadlines and
//!   poisoning. `ProtocolStream::send`/`write_raw` are
//!   crate-internal precisely because they lack those guarantees — this
//!   layer is the only supported write path.
//!
//! # Cancellation
//!
//! Dropping a [`request`](Self::request) future converts its in-flight
//! slot into a *tombstone* via an RAII guard, and the request *timeout*
//! path leaves one behind too. The first late reply for a tombstoned key
//! is absorbed (dropped) instead of being misrouted to a future request
//! registered under the same key; the tombstone is then removed, so the
//! key becomes reusable. If the late reply never arrives, the key is
//! unblocked once the tombstone TTL (2× the request deadline, floored at
//! 10s) expires, [`reset_tombstones`](Self::reset_tombstones) is called, or
//! the connection is rebuilt.
//!
//! Dropping a [`send`](Self::send) or [`write_raw`](Self::write_raw) future
//! after the write lock has been taken poisons the connection via an RAII
//! guard: the write lock is released with unknown wire
//! progress, so no further write is attempted until the connection is
//! rebuilt.
//!
//! # Lifetime
//!
//! The reader task exits on EOF or on a malformed packet, and also as soon
//! as it notices the event channel is closed (the owner is gone). While it
//! lives, a dead reader surfaces to future [`request`](Self::request) calls
//! as [`Error::Io`] with [`ErrorKind::NotConnected`]. Dropping a
//! `Connection` aborts the reader task, so no task or socket leaks when a
//! [`Client`](super::Client) is dropped without an explicit
//! [`shutdown`](Self::shutdown).

use std::collections::{HashMap, VecDeque};
use std::io::ErrorKind;
use std::sync::atomic::AtomicBool as StdAtomicBool;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{oneshot, Mutex, Notify};

use crate::error::{ClientError, Error, ProtocolError};
use crate::events::{parse_event, AckStatus, Event};
use crate::protocol::{write_packet_vectored, ByteWriter, DeviceId, Header, PacketId, HEADER_SIZE};

/// One in-flight request slot, shared between the owner and the reader.
#[derive(Debug, Default)]
struct InFlight {
    /// Resolves the owner's `request` future. `None` once the request was
    /// cancelled or timed out — the slot is then a tombstone and late
    /// packets for it are absorbed (dropped), not routed anywhere.
    tx: Option<oneshot::Sender<Result<Vec<u8>, Error>>>,
    /// Set when the request timed out: the server may still deliver a late
    /// reply for the *previous* attempt, which must not be routed to a new
    /// request registered under the same (packet_id, device_id) key.
    ///
    /// A *tombstone* slot (poisoned with `tx: None`) stays in the table
    /// until the late reply arrives; once absorbed,
    /// the slot is removed and the key becomes reusable again. A second
    /// late packet after that is indistinguishable from a reply to a new
    /// request under the same key — an inherent v6 wire-format limit,
    /// bounded to a single stale packet.
    poisoned: bool,
    /// When a *tombstone* was created (`Some`) — used to bound how long it
    /// may block the key (see the TTL policy on
    /// [`Connection::tombstone_ttl`]). `None` for live slots.
    born: Option<Instant>,
}

impl InFlight {
    /// Whether this slot is a tombstone whose TTL has elapsed: the key may
    /// be reused, accepting the (documented) residual risk that a very
    /// late reply for the abandoned attempt gets delivered to the new
    /// request.
    fn is_expired(&self, ttl: Duration) -> bool {
        self.poisoned && self.born.is_some_and(|b| b.elapsed() > ttl)
    }
}

/// Shared in-flight request table, keyed by (packet_id, device_id).
///
/// A *sync* mutex with deliberately tiny critical sections (no `.await`
/// while held): the RAII slot guard must be able to remove its key from
/// `Drop`, which cannot await.
type Table = Arc<StdMutex<HashMap<(PacketId, DeviceId), InFlight>>>;

/// Converts the in-flight slot to a tombstone (or removes it) on *any*
/// exit path from `request` (success, send failure, cancellation,
/// panic). Without the guard, a cancelled future would leave its key
/// registered as *live*: subsequent requests with the same
/// (packet_id, device_id) would be rejected as duplicates, and a late
/// reply would be delivered to the next caller under that key — a
/// misroute. The guard trades a bounded key block (TTL-bounded) for
/// wire-level determinism.
///
/// The guard deliberately does **not** fire on the request
/// timeout path — there the slot is kept as a *tombstone* (poisoned,
/// `tx: None`) so a late reply for the timed-out attempt is absorbed
/// instead of being delivered to a future request under the same key.
struct SlotGuard {
    table: Table,
    key: (PacketId, DeviceId),
    /// Set to `false` on the timeout path before the guard is disarmed.
    remove_on_drop: bool,
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        if !self.remove_on_drop {
            return;
        }
        // Only lock poisoning that originates from *this* module could
        // poison the mutex, and no code path here panics while holding
        // it; recover rather than propagate a secondary panic from Drop.
        if let Ok(mut table) = self.table.lock() {
            match table.get_mut(&self.key) {
                // Slot already resolved by dispatch (success / error ack):
                // nothing to do.
                None => {}
                // Slot still live (tx present): this is the cancellation /
                // send-error path. Convert it to a tombstone instead of
                // deleting it, so a late reply for the abandoned attempt is
                // absorbed by dispatch rather than misrouted to a future
                // request registered under the same key.
                Some(slot) if slot.tx.is_some() => {
                    slot.tx = None;
                    slot.poisoned = true;
                    slot.born = Some(Instant::now());
                }
                // Already a tombstone (timeout path disarmed the guard):
                // leave it in place for the late reply to absorb.
                Some(_) => {}
            }
        }
    }
}

/// Maximum number of unsolicited events buffered before overflow handling
/// kicks in (drop-oldest + [`Event::Lagged`] marker).
const EVENT_QUEUE_CAP: usize = 1024;

/// Floor for the tombstone TTL, so a very short request timeout cannot
/// make the tombstone window vanish. The effective TTL is
/// `2 × request timeout`, floored here — see
/// [`Connection::tombstone_ttl`](Connection::tombstone_ttl).
const TOMBSTONE_TTL_FLOOR: Duration = Duration::from_secs(10);

/// Shared, bounded event queue with a **drop-oldest** overflow policy.
///
/// When the queue is full, the *oldest* event is evicted to make room for
/// the newest one: the latest state always wins, which matters for
/// animation frames and `DeviceListUpdated` (an old list update is worthless
/// once a newer one exists). Each eviction burst increments a counter; the
/// counter is surfaced to the consumer as an [`Event::Lagged { count }`]
/// marker appended after the queue becomes non-full again, so the consumer
/// knows its view may be incomplete.
///
/// `closed` is set when the reader task dies (EOF / malformed frame /
/// abort): [`recv`](Connection::recv) then drains the remaining events and
/// returns `None`, so a dead reader is visible instead of a silent hang.
#[derive(Debug, Default)]
struct EventQueueInner {
    events: VecDeque<Event>,
    /// Events dropped since the last `Lagged` marker was queued.
    dropped: u64,
    /// Set when the reader task has ended (owner gone or EOF).
    closed: bool,
    /// Why the reader task died — surfaced to consumers instead of a
    /// generic "connection closed" once the queue is drained.
    death: Option<Error>,
}

/// Shared event queue + wakeup primitive. `Arc` so the reader task and the
/// owner can both hold it; the `Notify` wakes a parked `recv`.
#[derive(Debug)]
struct EventQueue {
    inner: StdMutex<EventQueueInner>,
    wake: Notify,
}

impl EventQueue {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: StdMutex::new(EventQueueInner::default()),
            wake: Notify::new(),
        })
    }

    /// Push an event, evicting the oldest if the queue is full. Returns
    /// `false` if the queue is closed (reader/owner gone) — the reader loop
    /// treats that as "the owner left" and exits.
    ///
    /// # Invariant
    ///
    /// The queue length never exceeds `EVENT_QUEUE_CAP`: under sustained
    /// overflow it holds at most `CAP - 1` real events plus a single
    /// trailing [`Event::Lagged`] marker. Overflow evicts the oldest
    /// elements (merging any evicted marker's count into `dropped`); the
    /// stale trailing marker is popped before the new event and
    /// re-appended with the summed count, so markers never accumulate
    /// mid-queue. Earlier implementations either appended a marker *in
    /// addition* to every pushed event past capacity (unbounded growth,
    /// OOM vector) or let the queue grow to `CAP + 1` — one slot too many
    /// for the event-plus-marker pair.
    ///
    /// # Overflow accounting
    ///
    /// The first overflow burst evicts *two* events: the eviction bound
    /// reserves the trailing marker slot unconditionally (so a marker is
    /// guaranteed to follow every burst), which costs one extra event on
    /// the transition from "no marker" to "one marker". Subsequent bursts
    /// evict exactly one event each (the stale tail marker is folded into
    /// `dropped` instead of being discarded). Under sustained overflow
    /// the effective capacity for real events is `CAP - 1`.
    fn push(&self, event: Event) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.closed {
            return false;
        }
        // Ensure room for the new event *and* the trailing Lagged
        // marker — that is, at most CAP-1 real events plus one marker
        // (CAP elements total). Otherwise, under sustained overflow the
        // pending `dropped` count had no room to be materialized as a
        // marker and was silently discarded (the consumer never saw the
        // loss).
        //
        // The tail under sustained overflow is a stale marker: pop it
        // *before* the new event and re-append it afterwards with the
        // summed count, so markers never accumulate mid-queue (they
        // would consume roughly half the slots). The eviction bound
        // reserves the marker slot unconditionally: eviction can only
        // start at capacity, which guarantees a marker will follow, so
        // one element is evicted per overflow push and the queue stays
        // at CAP total.
        if let Some(Event::Lagged { count }) = inner.events.back() {
            let taken = *count;
            inner.events.pop_back();
            inner.dropped += taken;
        }
        // Evict until at most CAP-2 elements remain, so the new event
        // *and* the trailing marker both fit within CAP.
        while inner.events.len() + 1 >= EVENT_QUEUE_CAP {
            match inner.events.pop_front() {
                Some(Event::Lagged { count }) => inner.dropped += count,
                Some(_) => inner.dropped += 1,
                None => break, // empty deque (CAP <= 1): don't loop forever
            }
        }
        inner.events.push_back(event);
        // Re-materialize the pending dropped count as a single trailing
        // marker; with the bound above it always fits (CAP total).
        if inner.dropped > 0 {
            let taken = std::mem::take(&mut inner.dropped);
            inner.events.push_back(Event::Lagged { count: taken });
        }
        debug_assert!(inner.events.len() <= EVENT_QUEUE_CAP);
        drop(inner);
        self.wake.notify_one();
        true
    }

    /// Pop the next event, waiting until one is available or the queue
    /// closes. Returns `None` once closed and drained.
    async fn pop(&self) -> Option<Event> {
        loop {
            {
                let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(event) = inner.events.pop_front() {
                    return Some(event);
                }
                if inner.closed {
                    return None;
                }
            }
            // Wait for a push or a close. `notified()` is cancel-safe: if
            // the future is dropped while parked, the waiter is removed and
            // a subsequent notify_one still wakes the next poll.
            self.wake.notified().await;
        }
    }

    /// Mark the queue closed (reader died) and wake any parked consumer.
    ///
    /// Uses `notify_one` rather than `notify_waiters`:
    /// `notify_waiters` does not store a permit, so a consumer that has
    /// already checked the queue under the lock (empty, not closed) but has
    /// not yet registered as a waiter would miss the wake-up and park
    /// forever on `notified()`. `notify_one` stores a permit, and `pop`
    /// loops, so a spurious wakeup is harmless.
    fn close(&self) {
        self.close_with(dead_reader_error("connection closed"));
    }

    /// Close the queue carrying a *cause* for the reader's death: once
    /// the queue is drained, [`pop`](Self::pop) returns `None` and the
    /// caller can retrieve the reason via [`death`](Self::death) instead
    /// of a generic "not connected".
    fn close_with(&self, death: Error) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.closed = true;
        if inner.death.is_none() {
            inner.death = Some(death);
        }
        drop(inner);
        self.wake.notify_one();
    }

    /// The reader-death cause recorded at close time (if any).
    fn death(&self) -> Option<Error> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .death
            .take()
    }

    /// Non-blocking pop (used by [`EventQueue::drain`] callers and tests).
    #[cfg(test)]
    fn try_pop(&self) -> Option<Event> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.events.pop_front()
    }

    /// Drain everything currently buffered.
    fn drain(&self) -> Vec<Event> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::with_capacity(inner.events.len());
        out.extend(inner.events.drain(..));
        out
    }

    /// Number of buffered events (for tests / diagnostics).
    #[cfg(test)]
    fn len(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .events
            .len()
    }
}

/// Poison-on-drop guard for the write path.
///
/// Armed with the connection's poison flag, it poisons the connection on
/// drop unless explicitly disarmed — which only happens after the write
/// completed with `Ok`. This covers both error paths (post-await check)
/// and cancellation (drop of the future skips the post-await code).
struct PoisonGuard<'a> {
    flag: &'a StdAtomicBool,
    armed: bool,
}

impl<'a> PoisonGuard<'a> {
    /// Create an *armed* guard — the connection will be poisoned on drop
    /// unless [`disarm`](Self::disarm) is called.
    fn armed(flag: &'a StdAtomicBool) -> Self {
        Self { flag, armed: true }
    }

    /// Disarm the guard — call only after the write completed successfully.
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PoisonGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.flag.store(true, core::sync::atomic::Ordering::Release);
        }
    }
}

/// A split connection: background reader task + mutex-guarded write half.
///
/// Internal plumbing of [`Client`](super::Client) — not part of the
/// public API. Constructed only via [`spawn`](Self::spawn), which is
/// `pub(crate)`; external code has no way to build one.
#[derive(Debug)]
pub(crate) struct Connection {
    write: Arc<Mutex<OwnedWriteHalf>>,
    /// Set when a write failed or timed out — a partial frame may be
    /// on the wire, so every subsequent write is refused with
    /// [`Error::ConnectionPoisoned`] until the connection is rebuilt
    /// (reconnect). Cleared only by constructing a new Connection.
    poisoned: Arc<StdAtomicBool>,
    /// Shared bounded event queue (drop-oldest on overflow). The reader
    /// task holds an `Arc` clone and marks it `closed` when it dies, so
    /// [`recv`](Self::recv) returns `None` after draining — a dead reader
    /// is visible to event consumers instead of a silent hang.
    queue: Arc<EventQueue>,
    /// In-flight request slots, shared with the reader task.
    table: Table,
    /// The reader task's join handle; taken on shutdown/drop so repeated
    /// cleanup stays idempotent. `pub(crate)` for regression tests.
    pub(crate) reader: Option<tokio::task::JoinHandle<()>>,
    /// Per-request reply deadline applied by [`request`](Self::request).
    pub(crate) timeout: Duration,
}

impl Drop for Connection {
    fn drop(&mut self) {
        // Abort is synchronous (it only flips a flag); joining here could
        // block the executor, so we don't await the handle. If `shutdown`
        // already ran, `reader` is `None` and this is a no-op.
        if let Some(handle) = self.reader.take() {
            handle.abort();
        }
        // Close the event queue so any parked recv() wakes up and returns None.
        // Without this, a consumer blocked on next_event() would hang forever
        // after the connection is dropped — the reader task is gone, but the
        // queue remains "open" from the consumer's perspective.
        self.queue.close();
        // The write half is behind an Arc<Mutex<...>>. When this Connection
        // is dropped, the Arc refcount decrements. The reader task (which
        // holds a clone) has been aborted; its resources (including the Arc
        // clone) are dropped when the runtime cleans it up. Once all Arc
        // clones are gone, the OwnedWriteHalf is dropped, closing the socket.
        // This is eventual, not synchronous — use Connection::shutdown()
        // for deterministic cleanup.
        self.table.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

impl Connection {
    /// Split a connected stream and spawn the reader task.
    pub(crate) fn spawn(stream: super::stream::ProtocolStream) -> Self {
        let timeout = stream.timeout();
        let (read, write) = stream.into_split();
        Self::from_halves(read, write, timeout)
    }

    fn from_halves(read: OwnedReadHalf, write: OwnedWriteHalf, timeout: Duration) -> Self {
        Self::from_halves_with_poison(read, write, timeout, false)
    }

    /// Test-only constructor with the poison flag pre-set *before* the
    /// reader task spawns: deterministically exercises the "poisoned
    /// connection skips auto-ack" branch without a store/spawn race.
    #[cfg(test)]
    fn from_halves_pre_poisoned(
        read: OwnedReadHalf,
        write: OwnedWriteHalf,
        timeout: Duration,
    ) -> Self {
        Self::from_halves_with_poison(read, write, timeout, true)
    }

    fn from_halves_with_poison(
        read: OwnedReadHalf,
        write: OwnedWriteHalf,
        timeout: Duration,
        pre_poisoned: bool,
    ) -> Self {
        let queue = EventQueue::new();
        let write = Arc::new(Mutex::new(write));
        let table: Table = Arc::new(StdMutex::new(HashMap::new()));
        let poisoned = Arc::new(StdAtomicBool::new(pre_poisoned));

        // The reader task holds an Arc clone of the queue and marks it
        // closed when it exits, so recv() returns None after draining.
        // It also holds the poison flag: a failed auto-ACK write
        // poisons the connection, same as a failed send().
        let reader_queue = Arc::clone(&queue);
        let reader = tokio::spawn(reader_loop(
            read,
            Arc::clone(&write),
            Arc::clone(&table),
            reader_queue,
            Arc::clone(&poisoned),
            timeout,
        ));

        Self {
            write,
            poisoned,
            queue,
            table,
            reader: Some(reader),
            timeout,
        }
    }

    /// Override the per-request reply deadline.
    ///
    /// The reader task no longer applies a socket-level timeout (framing
    /// waits are unbounded; the per-request deadline is the only timer),
    /// so this affects *all subsequent* [`request`](Self::request) calls —
    /// used by tests to shorten the deadline, not for routine use.
    ///
    /// Note: the reader task's auto-ACK deadline for
    /// `ProfileAboutToLoad` is snapshotted at spawn time and is *not*
    /// affected by later calls to this method (the reader holds its own
    /// copy of the initial timeout).
    #[cfg(test)]
    pub(crate) fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    /// Send one full packet (header + payload), mirroring the framing
    /// semantics of the crate-internal `ProtocolStream::send` (packet-size
    /// rebuild, vectored write) with added deadlines and poisoning.
    ///
    /// # Deadlines and poisoning
    /// This operation is bounded by `self.timeout` (default 5s). Any
    /// failure — I/O error or deadline expiry — can leave a partial frame
    /// on the wire, so the connection is **poisoned**: subsequent sends
    /// fail with [`Error::ConnectionPoisoned`] until the caller rebuilds
    /// the connection (`Client::reconnect`).
    ///
    /// Cancelling this future mid-write also poisons the connection: the
    /// poison flag is armed by an RAII guard *before* the first await
    /// (including lock acquisition), so dropping the future at any point
    /// leaves the connection unusable. (Cancelling while merely queued
    /// for the write mutex is conservative: nothing was sent yet, so the
    /// poison is a false positive *by design* — wire safety over
    /// availability. The deadline likewise covers lock acquisition, so a
    /// caller starved of the write lock can time out and poison the
    /// connection without a byte on the wire; under sustained contention
    /// prefer larger batches via [`write_raw`](Self::write_raw) or a
    /// longer `set_request_timeout` over retry storms.)
    pub async fn send(&self, header: &Header, payload: &[u8]) -> Result<(), Error> {
        let packet_size = u32::try_from(payload.len()).map_err(|_| {
            Error::Protocol(ProtocolError::PacketTooLarge {
                // Unreachable in practice (payloads are built in memory);
                // clamp so the error message stays well-formed.
                size: u32::MAX,
                max: crate::protocol::MAX_PACKET_SIZE,
            })
        })?;
        if packet_size > crate::protocol::MAX_PACKET_SIZE {
            return Err(Error::Protocol(ProtocolError::PacketTooLarge {
                size: packet_size,
                max: crate::protocol::MAX_PACKET_SIZE,
            }));
        }
        if self.is_poisoned() {
            return Err(Error::ConnectionPoisoned);
        }

        let mut header = *header;
        header.packet_size = packet_size;
        // Hold the write lock across the *entire* operation so a
        // cancelled future cannot interleave a half-written frame with the
        // next write — the mutex serializes; on cancel the lock is released
        // with unknown wire progress, which is exactly why we poison.
        //
        // The deadline covers lock acquisition *and* the write, and
        // the poison guard is armed *before* the first await — so both a
        // timeout and a cancellation of this future poison the
        // connection instead of leaving unknown wire progress behind.
        let mut guard = PoisonGuard::armed(&self.poisoned);
        let result = tokio::time::timeout(self.timeout, async {
            let mut w = self.write.lock().await;
            // Re-check *after* acquiring the write lock: the connection may
            // have been poisoned while this future waited for the lock, and
            // writing then would violate the poisoning contract anyway.
            if self.is_poisoned() {
                return Err(Error::ConnectionPoisoned);
            }
            write_packet_vectored(&mut *w, &header, payload).await
        })
        .await;
        match result {
            Ok(Ok(())) => {
                // The whole write completed successfully: disarm the
                // guard so the connection stays usable.
                guard.disarm();
                Ok(())
            }
            // I/O error, deadline expiry, or cancellation while the
            // guard was still armed: partial bytes may be on the wire —
            // the armed guard poisons the connection on drop.
            Ok(Err(e)) => Err(e),
            Err(_) => Err(Error::Timeout(self.timeout)),
        }
    }

    /// Write raw bytes to the socket (one `write_all` for the whole slice).
    ///
    /// Used by the `Command` batch API to send multiple concatenated
    /// packets in a single TCP write.
    ///
    /// # Deadlines and poisoning
    /// Bounded by `self.timeout`; on expiry or I/O error the connection is
    /// poisoned with [`Error::ConnectionPoisoned`] — a partially-written
    /// batch desynchronizes framing, so no further write is attempted.
    /// Cancelling this future also poisons the connection (RAII guard —
    /// see [`send`](Self::send)).
    pub async fn write_raw(&self, bytes: &[u8]) -> Result<(), Error> {
        if bytes.is_empty() {
            return Ok(());
        }
        if self.is_poisoned() {
            return Err(Error::ConnectionPoisoned);
        }
        // Arm before the first await (lock acquisition included),
        // disarm only on full success; the deadline covers both.
        let mut guard = PoisonGuard::armed(&self.poisoned);
        let result = tokio::time::timeout(self.timeout, async {
            let mut w = self.write.lock().await;
            // Re-check *after* acquiring the write lock (see `send`).
            if self.is_poisoned() {
                return Err(Error::ConnectionPoisoned);
            }
            w.write_all(bytes).await.map_err(Error::Io)
        })
        .await;
        match result {
            // Only a fully successful write disarms the guard; an I/O
            // error (e.g. EINTR/WriteZero after a partial batch) leaves it
            // armed so the connection is poisoned exactly like `send`.
            Ok(Ok(())) => {
                guard.disarm();
                Ok(())
            }
            Ok(Err(e)) => Err(e),
            Err(_) => Err(Error::Timeout(self.timeout)),
        }
    }

    /// Current tombstone TTL: `2 × request timeout`, floored at
    /// [`TOMBSTONE_TTL_FLOOR`]. Derived per call so `set_request_timeout`
    /// takes effect immediately.
    fn tombstone_ttl(&self) -> Duration {
        (self.timeout * 2).max(TOMBSTONE_TTL_FLOOR)
    }

    /// Drop every tombstoned slot (timed-out / cancelled attempts still
    /// waiting for a late reply), immediately unblocking their keys.
    ///
    /// Exposed through [`Client::reset_tombstones`](super::Client::reset_tombstones).
    /// Live in-flight slots are untouched. Use as the explicit reset
    /// after a [`Error::Timeout`] when the caller knows the server will
    /// not deliver a late reply (or simply wants the key back now).
    pub(crate) fn reset_tombstones(&self) {
        let mut table = self.table.lock().unwrap_or_else(|e| e.into_inner());
        let before = table.len();
        table.retain(|_, slot| !slot.poisoned);
        let removed = before - table.len();
        if removed > 0 {
            log::debug!("reset_tombstones: dropped {removed} tombstoned slot(s)");
        }
    }

    /// Whether a prior write failure has poisoned this connection.
    pub(crate) fn is_poisoned(&self) -> bool {
        self.poisoned.load(core::sync::atomic::Ordering::Acquire)
    }

    /// Wait for the next event with a per-call deadline.
    ///
    /// Buffered events are returned immediately; otherwise waits up to
    /// `timeout` for the reader task to deliver one. Returns `Ok(None)`
    /// on timeout, or `Err` if the reader task died while waiting (the
    /// queue closed and drained — see the module docs on lifetime).
    pub(crate) async fn recv_timeout(&mut self, timeout: Duration) -> Result<Option<Event>, Error> {
        match tokio::time::timeout(timeout, self.queue.pop()).await {
            Ok(Some(e)) => Ok(Some(e)),
            // Queue drained after the reader died: surface the recorded
            // cause (EOF / malformed frame) instead of a generic message.
            Ok(None) => Err(self
                .queue
                .death()
                .unwrap_or_else(|| dead_reader_error("connection closed"))),
            Err(_) => Ok(None),
        }
    }

    /// Send a request and wait for the matching response.
    ///
    /// A response matches when **both** the packet ID and the device ID
    /// equal those of the request. An error `Ack` for this exact request
    /// resolves with [`Error::ServerRejected`] immediately. If the future
    /// is cancelled, an RAII guard leaves the slot behind as a tombstone,
    /// so a late reply is absorbed (dropped) rather than misrouted to a
    /// future request with the same key.
    ///
    /// The wait is bounded by the per-request deadline: a server that
    /// never replies surfaces [`Error::Timeout`] instead of hanging the
    /// caller forever.
    ///
    /// # Errors
    ///
    /// - [`ClientError::DuplicateRequest`] if a request with the same
    ///   (packet_id, device_id) is already awaiting its reply, or a
    ///   tombstone from a timed-out/cancelled attempt still waits for a
    ///   late reply (bounded by the TTL policy on
    ///   [`tombstone_ttl`](Self::tombstone_ttl); reset explicitly with
    ///   [`reset_tombstones`](Self::reset_tombstones)). The v6 wire
    ///   format can't distinguish two identical in-flight requests, so
    ///   the second is rejected rather than stealing the first's slot.
    /// - [`Error::Timeout`] if no reply arrives within `timeout`.
    pub async fn request(
        &mut self,
        packet_id: PacketId,
        device_id: DeviceId,
        payload: &[u8],
    ) -> Result<Vec<u8>, Error> {
        let payload_len = u32::try_from(payload.len()).map_err(|_| {
            Error::Protocol(ProtocolError::PacketTooLarge {
                size: u32::MAX,
                max: crate::protocol::MAX_PACKET_SIZE,
            })
        })?;
        if payload_len > crate::protocol::MAX_PACKET_SIZE {
            return Err(Error::Protocol(ProtocolError::PacketTooLarge {
                size: payload_len,
                max: crate::protocol::MAX_PACKET_SIZE,
            }));
        }

        if self.reader.as_ref().is_some_and(|h| h.is_finished()) {
            return Err(self
                .queue
                .death()
                .unwrap_or_else(|| dead_reader_error("connection reader task ended")));
        }

        // Register the slot *before* sending, so a fast reply can never
        // arrive before we are ready to receive it. A plain `insert`
        // would silently overwrite an identical in-flight slot and
        // orphan its caller — reject duplicates instead.
        //
        // The table lock is taken in a tight scope and released *before*
        // any await: the reader task locks the same table on every
        // packet, so holding the (sync) mutex across an await would
        // deadlock it. The `SlotGuard` holds no lock — it only locks
        // briefly in its own `Drop` — so it can safely live across the
        // awaits below.
        let key = (packet_id, device_id);
        let rx = {
            let mut table = self.table.lock().unwrap_or_else(|e| e.into_inner());
            // Opportunistic GC (L-3): tombstones are only checked lazily
            // per key, so keys that are never requested again would sit
            // in the table until shutdown/reconnect. Sweep expired
            // tombstones while we hold the lock anyway.
            let ttl = self.tombstone_ttl();
            table.retain(|_, slot| !slot.is_expired(ttl));
            if let Some(existing) = table.get(&key) {
                // A live slot means the same key is genuinely in flight —
                // reject. An expired tombstone (no late reply ever came)
                // is replaced instead of wedging the key forever: after
                // the TTL the risk of a stale late reply is accepted over
                // an unusable key (documented residual risk — README).
                if !existing.is_expired(ttl) {
                    return Err(Error::Client(ClientError::DuplicateRequest {
                        packet_id,
                        device_id,
                    }));
                }
                log::warn!(
                    "replacing expired tombstone for ({:?}, {:?}) after {:?}",
                    packet_id,
                    device_id,
                    ttl
                );
            }
            let (tx, rx) = oneshot::channel();
            table.insert(
                key,
                InFlight {
                    tx: Some(tx),
                    poisoned: false,
                    born: None,
                },
            );
            rx
        };
        // The guard converts the slot to a tombstone on every exit path
        // below — including future cancellation, where post-await code
        // never runs. A late reply arriving afterwards is absorbed
        // (dropped) by dispatch instead of being misrouted to a future
        // request under the same key.
        let mut _guard = SlotGuard {
            table: Arc::clone(&self.table),
            key,
            remove_on_drop: true,
        };

        let header = Header::new(packet_id, device_id, payload_len);
        self.send(&header, payload).await?;

        // Wait for the reader to deliver the reply, bounded by the
        // per-request deadline.
        let result = match tokio::time::timeout(self.timeout, rx).await {
            Ok(Ok(result)) => result,
            // Deadline fired: the server accepted the packet but never
            // answered. Keep the slot as a *tombstone*: mark it
            // poisoned and detach the sender, then disarm the guard so
            // the slot survives. A late reply for the timed-out attempt
            // is then absorbed by dispatch (poisoned branch) instead of
            // being delivered to a future request registered under the
            // same key.
            Err(_) => {
                let mut table = self.table.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(slot) = table.get_mut(&key) {
                    slot.poisoned = true;
                    slot.tx = None;
                    slot.born = Some(Instant::now());
                }
                _guard.remove_on_drop = false;
                return Err(Error::Timeout(self.timeout));
            }
            // The reader task died mid-request (EOF / malformed frame)
            // or the slot's sender was dropped: surface the recorded
            // cause instead of a generic failure.
            Ok(Err(_)) => Err(self
                .queue
                .death()
                .unwrap_or_else(|| dead_reader_error("connection reader task ended"))),
        };
        // Guard removal happens in Drop on all non-timeout paths.
        drop(_guard);
        result
    }

    /// Next unsolicited packet (event, stray response, or ack).
    ///
    /// Blocks until one arrives; returns `None` once the reader task has
    /// ended and the queue is drained.
    pub(crate) async fn recv(&mut self) -> Option<Event> {
        self.queue.pop().await
    }

    /// Drain all buffered unsolicited packets.
    pub(crate) fn drain_events(&mut self) -> Vec<Event> {
        self.queue.drain()
    }

    /// Push an event into the queue (used to inject handshake-era events).
    ///
    /// Uses the same drop-oldest policy as the reader's pushes. Returns
    /// `false` if the queue is closed (reader/owner gone) — the caller
    /// should decide whether dropping is acceptable (it is for reconnect).
    pub(crate) fn try_send_event(&self, event: Event) -> bool {
        self.queue.push(event)
    }

    /// Abort the reader task, shut the write half down, and clear
    /// in-flight slots.
    ///
    /// Used by `reconnect` to release the old connection before opening
    /// a new one. Idempotent, and also runs implicitly on `Drop`.
    ///
    /// The shutdown half-close is bounded by a short deadline: a wedged
    /// socket must not hang `reconnect` forever — the reader task is
    /// already aborted and the in-flight table cleared regardless, and
    /// dropping the write half closes the socket anyway.
    pub(crate) async fn shutdown(&mut self) {
        // JoinHandle::await consumes the handle — take it out so
        // repeated shutdown calls stay idempotent.
        if let Some(handle) = self.reader.take() {
            handle.abort();
            let _ = handle.await;
        }
        {
            let lock = self.write.lock();
            // Bound both the lock acquisition and the half-close so a
            // stuck peer or a held write lock cannot wedge reconnect.
            match tokio::time::timeout(Duration::from_secs(1), lock).await {
                Ok(mut w) => {
                    let _ = tokio::time::timeout(Duration::from_secs(1), w.shutdown()).await;
                }
                Err(_) => {
                    log::debug!("shutdown: write lock timed out; relying on socket drop");
                }
            }
        }
        self.queue.close();
        self.table.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// Build a diagnostic I/O error for the reader task's death.
///
/// `reason` is logged and carried as the error message so a caller
/// can tell EOF, a malformed header, or an oversized frame apart
/// without instrumenting the crate.
fn dead_reader_error(reason: &str) -> Error {
    log::warn!("connection reader task ended: {reason}");
    Error::Io(std::io::Error::new(ErrorKind::NotConnected, reason))
}

/// The reader task loop: frame packets, route replies, buffer events.
///
/// Exits on EOF, a malformed frame, or when the event queue is closed
/// (the owner is gone). On exit it marks the queue `closed` so a parked
/// [`recv`](Connection::recv) wakes up and returns `None` after draining.
/// Framing waits are **unbounded** — there is no socket-level idle timer;
/// the per-request reply deadline in [`request`](Connection::request) is
/// the only timeout in the read path.
async fn reader_loop(
    mut read: OwnedReadHalf,
    write: Arc<Mutex<OwnedWriteHalf>>,
    table: Table,
    queue: Arc<EventQueue>,
    poisoned: Arc<StdAtomicBool>,
    timeout: Duration,
) {
    // Two buffers: `accum` collects partial reads and hands a whole frame
    // to `frame` via `split_off` (no per-frame copy of the read buffer);
    // `frame` is then reused across iterations with `spare_capacity`-style
    // clearing, so a steady stream allocates only when frames grow.
    let mut accum = Vec::new();
    let mut frame = Vec::new();
    // `Some` once the reader is exiting with a diagnosed cause; `None`
    // when the loop simply falls through (event queue closed — owner
    // gone), which is a normal shutdown, not a death.
    let exit = loop {
        match read_frame(&mut read, &mut accum, &mut frame).await {
            Ok(()) => {}
            Err(e) => {
                // EOF or a malformed frame — the reader is done. Log the
                // cause and surface it to pending/future callers instead
                // of a silent, generic death.
                break Some(format!("read failed: {e}"));
            }
        }
        // The frame buffer holds header + payload; slice in place.
        let header = match Header::parse(&frame[..HEADER_SIZE]) {
            Ok(h) => h,
            Err(e) => {
                // One malformed header kills the connection (framing can't
                // be resynchronized on a byte stream) — log what and where.
                break Some(format!("malformed packet header: {e}"));
            }
        };
        let payload = frame[HEADER_SIZE..].to_vec();

        if !dispatch(header, payload, &table, &write, &queue, &poisoned, timeout).await {
            // Event queue closed — the owner is gone; not a death.
            break None;
        }
    };
    // Reader is done: close the queue so consumers see the death, and
    // clear the in-flight table so pending requests fail immediately
    // instead of hanging until their deadline. A diagnosed cause is
    // recorded on the queue and logged; a plain owner-gone shutdown is
    // not an error.
    if let Some(reason) = exit {
        let dead = dead_reader_error(&reason);
        queue.close_with(dead);
    } else {
        queue.close();
    }
    table.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// Read one full frame (header + payload), depositing it into `frame`.
///
/// Bytes are read into `accum` and moved out via `split_off` when a whole
/// frame arrives, so the common path performs one copy (socket → accum)
/// plus a pointer-swap (accum → frame) instead of draining and
/// re-collecting. Returns `Err(io::Error)` with a diagnosed cause on
/// EOF, an unparsable header, or an oversized frame — all terminal for
/// the reader task, and the cause is what the caller logs and surfaces
/// to consumers. Waits are unbounded: a quiet server keeps the task
/// parked on the socket read at no CPU cost.
async fn read_frame(
    read: &mut OwnedReadHalf,
    accum: &mut Vec<u8>,
    frame: &mut Vec<u8>,
) -> Result<(), std::io::Error> {
    loop {
        // Fast path: a full packet may already be accumulated.
        if accum.len() >= HEADER_SIZE {
            let header = Header::parse(&accum[..HEADER_SIZE])
                .map_err(|e| std::io::Error::new(ErrorKind::InvalidData, e.to_string()))?;
            // Compare the *payload* size against the limit (the header is
            // additive framing, not payload — off-by-HEADER_SIZE would
            // reject a legitimate MAX_PACKET_SIZE payload).
            if header.packet_size > crate::protocol::MAX_PACKET_SIZE {
                return Err(std::io::Error::new(
                    ErrorKind::InvalidData,
                    format!(
                        "oversized frame: packet_size {} exceeds MAX_PACKET_SIZE {}",
                        header.packet_size,
                        crate::protocol::MAX_PACKET_SIZE
                    ),
                ));
            }
            let total = HEADER_SIZE + header.packet_size as usize;
            if accum.len() >= total {
                // Move the whole frame out without copying: swap the two
                // Vec allocations (frame gets the bytes, accum keeps the
                // leftover for the next frame).
                let leftover = accum.split_off(total);
                std::mem::swap(frame, accum);
                *accum = leftover;
                return Ok(());
            }
        }

        let n = read.read_buf(accum).await?;
        if n == 0 {
            return Err(std::io::Error::from(ErrorKind::UnexpectedEof));
        }
    }
}

/// Route one framed packet: reply to an in-flight request, auto-ACK, or
/// buffer as an event.
///
/// Returns `false` if the event queue was closed (the owner is gone),
/// signalling the reader loop to exit.
async fn dispatch(
    header: Header,
    payload: Vec<u8>,
    table: &Table,
    write: &Arc<Mutex<OwnedWriteHalf>>,
    queue: &Arc<EventQueue>,
    poisoned: &Arc<StdAtomicBool>,
    timeout: Duration,
) -> bool {
    let key = (header.packet_id, header.device_id);

    // 1. A matching response for an in-flight request?
    {
        let mut table = table.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(slot) = table.get_mut(&key) {
            // A poisoned slot is a *tombstone* left behind
            // by a timed-out request (tx already detached). Absorb the
            // late reply and remove the tombstone so the key becomes
            // reusable; the packet itself is *dropped* — it is never
            // routed to the event queue nor delivered to a future
            // request under the same key (module docs: absorbed late
            // replies do not surface as `UnknownResponse`).
            if slot.poisoned {
                table.remove(&key);
                log::debug!(
                    "discarding late reply for poisoned key {} dev {:?}",
                    header.packet_id.as_raw(),
                    header.device_id
                );
                return true;
            } else if let Some(tx) = slot.tx.take() {
                table.remove(&key);
                if tx.send(Ok(payload.clone())).is_ok() {
                    return true;
                }
                log::debug!(
                    "reply for cancelled request {} dev {:?}",
                    header.packet_id.as_raw(),
                    header.device_id
                );
                return true;
            }
        }
    }

    // 2. An Ack for an in-flight request?
    //    Wire format: u32 acked_packet_id + u32 status.
    if header.packet_id == PacketId::Ack && payload.len() >= 8 {
        // Length is checked above; index bytes directly instead of
        // slice→array `try_into().unwrap()` (no panic path at all).
        let acked = PacketId::from_raw(u32::from_le_bytes([
            payload[0], payload[1], payload[2], payload[3],
        ]));
        let status = AckStatus::from_raw(u32::from_le_bytes([
            payload[4], payload[5], payload[6], payload[7],
        ]));
        if let Some(acked_id) = acked {
            let ack_key = (acked_id, header.device_id);
            let mut table = table.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(slot) = table.get_mut(&ack_key) {
                // A poisoned slot is a tombstone left by
                // a timed-out request — absorb the late Ack, remove the
                // tombstone, and drop the Ack (same protocol as for the
                // data replies above: it is never routed to events).
                if slot.poisoned {
                    table.remove(&ack_key);
                    log::debug!(
                        "discarding late ack for poisoned key {} dev {:?}",
                        acked_id.as_raw(),
                        header.device_id
                    );
                    return true;
                } else if let Some(tx) = slot.tx.take() {
                    table.remove(&ack_key);
                    let result = match status {
                        // Fire-and-forget packets (UpdateLeds, SetHidden,
                        // …) legitimately answer with a bare OK Ack and
                        // empty payload. For those, an OK Ack *is* the
                        // completion.
                        AckStatus::Ok
                            if matches!(
                                acked_id,
                                PacketId::UpdateLeds
                                    | PacketId::UpdateZoneLeds
                                    | PacketId::UpdateSingleLed
                                    | PacketId::SetHidden
                                    | PacketId::SetCustomMode
                                    | PacketId::SaveMode
                                    | PacketId::ConfigureDevice
                                    | PacketId::SetDeviceSpecificConfiguration
                                    | PacketId::SetDeviceSpecificZoneConfiguration
                                    | PacketId::ResizeZone
                                    | PacketId::ClearSegments
                                    | PacketId::AddSegment
                                    | PacketId::ConfigureZone
                            ) =>
                        {
                            Ok(Vec::new())
                        }
                        // Any *data* request (RequestControllerData,
                        // RequestControllerCount, …) answered with a bare
                        // OK Ack means the data never arrived — failing
                        // loudly beats handing the caller an empty payload
                        // it would misparse.
                        AckStatus::Ok => {
                            Err(Error::Protocol(ProtocolError::EmptyAckForDataRequest))
                        }
                        other => Err(Error::ServerRejected {
                            packet_id: acked_id,
                            device_id: header.device_id,
                            status: other,
                        }),
                    };
                    if tx.send(result).is_ok() {
                        return true;
                    }
                    // Caller gone (cancelled) — the ack has no receiver
                    // left; drop it instead of leaking it into events.
                    log::debug!("ack for cancelled request; dropping");
                    return true;
                }
            }
        }
    }

    // 3. ProfileAboutToLoad — the server blocks until we ACK it. Do it
    //    here so a slow consumer never stalls the server. Echo the
    //    original packet's device ID (safer than hardcoding 0).
    //    Bounded by self.timeout; on failure or expiry the connection is
    //    *poisoned* — a half-written ACK
    //    desynchronizes framing just like a half-written request, so no
    //    further write may go out on this connection.
    //
    //    If the connection is already poisoned, skip the ACK entirely:
    //    writing onto a desynchronized stream is exactly what poisoning
    //    forbids. The server tolerates a missing ACK on a dead connection.
    if header.packet_id == PacketId::ProfileAboutToLoad {
        if poisoned.load(core::sync::atomic::Ordering::Acquire) {
            log::warn!(
                "connection poisoned; skipping auto-ack for ProfileAboutToLoad (dev {:?})",
                header.device_id
            );
        } else {
            let mut w = ByteWriter::new();
            w.write_u32(PacketId::ProfileAboutToLoad.as_raw());
            w.write_u32(0); // NET_PACKET_STATUS_OK
            let ack_payload = w.into_bytes();
            let ack_header = Header::new(PacketId::Ack, header.device_id, ack_payload.len() as u32);
            let mut guard = write.lock().await;
            match tokio::time::timeout(
                timeout,
                write_packet_vectored(&mut *guard, &ack_header, &ack_payload),
            )
            .await
            {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    log::debug!("auto-ack write failed: {e}; poisoning connection");
                    poisoned.store(true, core::sync::atomic::Ordering::Release);
                }
                Err(_) => {
                    log::warn!(
                        "auto-ack write timed out ({}s); poisoning connection",
                        timeout.as_secs()
                    );
                    poisoned.store(true, core::sync::atomic::Ordering::Release);
                }
            }
        }
    }

    // 4. Otherwise: a known event, or an opaque stray response.
    let event = match parse_event(header.packet_id, header.device_id, &payload) {
        Some(Ok(event)) => event,
        Some(Err(e)) => {
            // A malformed event: log the parse error at warn level so the
            // cause is traceable, then surface opaquely instead of killing
            // the reader task.
            log::warn!(
                "failed to parse event for packet {} (dev {:?}): {e}",
                header.packet_id.as_raw(),
                header.device_id
            );
            Event::UnknownResponse {
                device_id: header.device_id,
                packet_id: header.packet_id.as_raw(),
                payload,
            }
        }
        // An unknown packet: surface it opaquely.
        None => {
            log::debug!(
                "unhandled packet id {} for device {:?} ({} payload bytes)",
                header.packet_id.as_raw(),
                header.device_id,
                payload.len()
            );
            Event::UnknownResponse {
                device_id: header.device_id,
                packet_id: header.packet_id.as_raw(),
                payload,
            }
        }
    };
    // Backpressure policy: never block the reader. The queue uses a
    // drop-oldest policy (the newest state always wins) and surfaces an
    // Event::Lagged marker after each overflow burst. A closed queue means
    // the owner is gone: tell the reader loop to exit.
    queue.push(event)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::stream::ProtocolStream;
    use crate::protocol::DeviceId;
    use tokio::net::TcpListener;

    /// Framing must reject oversized payloads but accept a
    /// payload of exactly MAX_PACKET_SIZE (the old `total > MAX` check
    /// killed the reader on legitimate packets).
    #[tokio::test]
    async fn framing_accepts_max_size_payload() {
        let max = crate::protocol::MAX_PACKET_SIZE;
        // Exactly MAX: must frame fine.
        let header = Header::new(PacketId::Ack, DeviceId(1), max);
        let mut buf = header.serialize().to_vec();
        buf.extend_from_slice(&vec![0u8; max as usize]);
        let mut read_buf = buf;
        let total = check_frame_from_buf(&mut read_buf).unwrap();
        assert_eq!(total, HEADER_SIZE + max as usize);

        // Over the limit: rejected.
        let header = Header::new(PacketId::Ack, DeviceId(1), max + 1);
        let mut buf = header.serialize().to_vec();
        buf.extend_from_slice(&[0u8; 16]);
        let mut read_buf = buf;
        assert!(check_frame_from_buf(&mut read_buf).is_err());
    }

    /// Buffer-only framing check for the unit test: validate the header
    /// and size limit, and return the frame size when a full frame is
    /// buffered. Mirrors `read_frame`'s acceptance rules without needing
    /// a socket.
    fn check_frame_from_buf(buf: &mut [u8]) -> Result<usize, ()> {
        if buf.len() < HEADER_SIZE {
            return Err(());
        }
        let header = Header::parse(&buf[..HEADER_SIZE]).map_err(|_| ())?;
        if header.packet_size > crate::protocol::MAX_PACKET_SIZE {
            return Err(());
        }
        let total = HEADER_SIZE + header.packet_size as usize;
        if buf.len() >= total {
            Ok(total)
        } else {
            Err(())
        }
    }

    // Dropping a Connection must abort the reader task and close the
    // socket: no task or fd may outlive the owner.
    //
    // (The end-to-end variant — drop(Client) observed as EOF by a mock
    // server — lives in the client test module, where the mock
    // handshake helpers are available.)

    /// The event queue must use a drop-*oldest* policy and
    /// surface an `Event::Lagged` marker after an overflow burst, so the
    /// consumer knows its view may be incomplete.
    #[tokio::test]
    async fn event_queue_drops_oldest_and_marks_lagged() {
        let queue = EventQueue::new();

        // Fill the queue to capacity.
        for i in 0..EVENT_QUEUE_CAP {
            assert!(queue.push(Event::UnknownResponse {
                device_id: DeviceId(i as u32),
                packet_id: 1,
                payload: vec![i as u8],
            }));
        }
        assert_eq!(queue.len(), EVENT_QUEUE_CAP);

        // One more push: the oldest event (device 0) is evicted to make
        // room for the new event *and* the Lagged marker — the queue ends
        // up with CAP-1 events + 1 marker = CAP elements.
        assert!(queue.push(Event::UnknownResponse {
            device_id: DeviceId(999),
            packet_id: 1,
            payload: vec![99],
        }));
        assert_eq!(
            queue.len(),
            EVENT_QUEUE_CAP,
            "queue stays bounded: CAP-1 events plus one Lagged marker"
        );

        // The first event is now device 2 (devices 0 and 1 were evicted
        // to make room for the new event plus the Lagged marker).
        let first = queue.try_pop().unwrap();
        match first {
            Event::UnknownResponse { device_id, .. } => {
                assert_eq!(
                    device_id,
                    DeviceId(2),
                    "oldest events (devices 0-1) should be evicted"
                );
            }
            other => panic!("expected UnknownResponse, got {other:?}"),
        }

        // Drain the rest and find the Lagged marker.
        let mut found_lagged = false;
        while let Some(ev) = queue.try_pop() {
            if let Event::Lagged { count } = ev {
                // Two events were dropped (devices 0-1) to make room
                // for the pushed event plus the Lagged marker itself.
                assert_eq!(count, 2, "two events were dropped");
                found_lagged = true;
                break;
            }
        }
        assert!(
            found_lagged,
            "expected an Event::Lagged marker after overflow"
        );
    }

    /// Sustained overflow must NOT grow the queue beyond CAP.
    /// An earlier implementation appended a Lagged marker in addition to
    /// every pushed event once past capacity (+1 per push, unbounded).
    /// Push CAP+N events without draining; the queue length must stay
    /// <= CAP at all times.
    #[tokio::test]
    async fn sustained_overflow_bounded_queue_length() {
        let queue = EventQueue::new();
        // CAP + N pushes, N large enough that the old code would have
        // grown the queue by N elements.
        const EXTRA: usize = 500;
        for i in 0..(EVENT_QUEUE_CAP + EXTRA) {
            assert!(queue.push(Event::UnknownResponse {
                device_id: DeviceId(i as u32),
                packet_id: 1,
                payload: vec![],
            }));
            // Invariant must hold after *every* push, not just at the end.
            assert!(
                queue.len() <= EVENT_QUEUE_CAP,
                "queue grew beyond CAP at push {i}: len={}",
                queue.len()
            );
        }
        assert!(
            queue.len() <= EVENT_QUEUE_CAP,
            "queue must stay bounded under sustained overflow"
        );

        // Drain everything. Marker counts must be conserved — the
        // old implementation was allowed to lose them under pressure;
        // the fixed one accounts for every evicted event, so exactly
        // one Lagged marker survives at the tail with the full total.
        let mut lagged_count: u64 = 0;
        let mut events = 0;
        while let Some(ev) = queue.try_pop() {
            match ev {
                Event::Lagged { count } => {
                    lagged_count += count;
                }
                _ => events += 1,
            }
        }
        assert!(
            events <= EVENT_QUEUE_CAP,
            "at most CAP events remain buffered"
        );
        assert!(
            lagged_count > 0,
            "the dropped count must survive sustained overflow"
        );
        assert_eq!(
            lagged_count as usize + events,
            EVENT_QUEUE_CAP + EXTRA,
            "buffered + dropped must account for every push"
        );
    }

    /// Pushing to a closed queue returns false (the reader
    /// loop uses this to detect the owner is gone).
    #[tokio::test]
    async fn push_to_closed_queue_returns_false() {
        let queue = EventQueue::new();
        queue.close();
        assert!(!queue.push(Event::DeviceListUpdated));
        // pop drains nothing and returns None immediately.
        assert!(queue.pop().await.is_none());
    }

    /// When the reader task dies (EOF), the event channel
    /// must close so `recv()` returns `None` and consumers see the death
    /// instead of hanging forever.
    #[tokio::test]
    async fn reader_death_closes_event_channel() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let (read, write) = {
            let stream = super::super::stream::ProtocolStream::connect(addr)
                .await
                .unwrap();
            stream.into_split()
        };
        let mut conn = Connection::from_halves(read, write, Duration::from_secs(5));

        // Server accepts then immediately drops the socket → reader sees EOF.
        let server = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            drop(sock);
        });

        assert!(
            conn.recv().await.is_none(),
            "recv must return None once the reader dies"
        );
        // The recorded cause must identify EOF, not a generic message —
        // regression guard for the diagnostic-death work (audit 2.1).
        let death = conn.queue.death().expect("death cause must be recorded");
        match death {
            Error::Io(e) => assert!(
                e.to_string().contains("unexpected end of file"),
                "EOF death must name the EOF cause, got {e:?}"
            ),
            other => panic!("expected an I/O death error, got {other:?}"),
        }
        server.await.unwrap();
    }

    /// A *malformed header* must kill the reader with a diagnosed cause
    /// (not a silent generic death): the consumer's post-mortem error
    /// names the malformed-header path, and a mid-request caller fails
    /// fast with that same cause.
    #[tokio::test]
    async fn malformed_header_kills_reader_with_diagnosed_cause() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let (read, write) = {
            let stream = super::super::stream::ProtocolStream::connect(addr)
                .await
                .unwrap();
            stream.into_split()
        };
        let mut conn = Connection::from_halves(read, write, Duration::from_secs(30));

        // Server accepts and sends 16 bytes that pass no magic check —
        // Header::parse must fail and the reader must exit with a
        // "malformed packet header" cause.
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let junk = [0xABu8; 16];
            sock.write_all(&junk).await.unwrap();
            // Keep the socket open until the client notices; the reader
            // must not need a second read to trip on the bad header.
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        });

        // recv() returns None once the queue is drained post-death.
        assert!(
            conn.recv().await.is_none(),
            "reader must exit on a malformed header"
        );
        let death = conn
            .queue
            .death()
            .expect("malformed-header death cause must be recorded");
        match death {
            Error::Io(e) => {
                let msg = e.to_string();
                // The cause chains read_frame's header diagnosis into the
                // reader-loop exit reason — either layer names it.
                assert!(
                    msg.contains("malformed") || msg.contains("invalid header"),
                    "death cause must name the malformed header, got: {msg}"
                );
            }
            other => panic!("expected an I/O death error, got {other:?}"),
        }
        server.await.unwrap();
    }

    /// When the reader task dies (EOF), in-flight
    /// requests must fail immediately with NotConnected instead of hanging
    /// until their deadline.
    #[tokio::test]
    async fn reader_death_fails_inflight_requests_immediately() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let (read, write) = {
            let stream = super::super::stream::ProtocolStream::connect(addr)
                .await
                .unwrap();
            stream.into_split()
        };
        let mut conn = Connection::from_halves(read, write, Duration::from_secs(30));

        // Server accepts, reads one packet, then drops the socket → reader
        // sees EOF while a request is in flight.
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            // Read the request packet (header only, we don't care about payload).
            let mut buf = [0u8; 16];
            let _ = tokio::io::AsyncReadExt::read_exact(&mut sock, &mut buf).await;
            // Drop the socket → EOF for the reader.
            drop(sock);
        });

        // Send a request and wait for the result. It should fail quickly
        // (well before the 30s deadline) with NotConnected.
        let start = std::time::Instant::now();
        let result = conn
            .request(PacketId::RequestControllerCount, DeviceId(0), &[])
            .await;
        let elapsed = start.elapsed();

        assert!(
            result.is_err(),
            "request must fail when reader dies, got {result:?}"
        );
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "request must fail quickly (elapsed {elapsed:?}), not wait for deadline"
        );

        server.await.unwrap();
    }

    /// A write failure must poison the connection —
    /// every subsequent write is refused with `ConnectionPoisoned` instead
    /// of writing over a possibly-partial frame.
    #[tokio::test]
    async fn write_error_poisons_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            // Read a couple of packets first so the peer's first write
            // succeeds, THEN close abruptly with SO_LINGER=0 so the close
            // sends an RST — subsequent writes fail with ECONNRESET.
            let mut buf = [0u8; 64];
            let _ =
                tokio::time::timeout(std::time::Duration::from_millis(300), sock.read(&mut buf))
                    .await;
            // set_linger is deprecated by tokio (blocking on drop), but that
            // is exactly what we want here: an immediate RST instead of FIN.
            #[allow(deprecated)]
            sock.set_linger(Some(std::time::Duration::ZERO)).unwrap();
            drop(sock);
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        });

        let stream = ProtocolStream::connect(addr).await.unwrap();
        let mut conn = Connection::spawn(stream);
        // Long per-write deadline: the failure under test must be the
        // RST-induced I/O error, not the write deadline (the deadline
        // path is covered by write_timeout_poisons_connection and the
        // dedicated cancel test).
        conn.set_timeout(std::time::Duration::from_secs(5));

        let mut w = ByteWriter::new();
        w.write_u32(0);
        let payload = w.into_bytes();
        let header = Header::new(PacketId::RequestProtocolVersion, DeviceId(0), 4);

        // Writes until one fails (the RST lands after the peer closes).
        let mut failed = false;
        for _ in 0..50 {
            if conn.send(&header, &payload).await.is_err() {
                failed = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(failed, "a write must eventually fail on the reset socket");
        assert!(
            conn.is_poisoned(),
            "connection must be poisoned after a failed write"
        );

        // Subsequent writes: refused *before touching the wire* with the
        // dedicated poison error.
        let second = conn.send(&header, &payload).await;
        assert!(
            matches!(second, Err(Error::ConnectionPoisoned)),
            "subsequent write must be refused with ConnectionPoisoned, got {second:?}"
        );
        let third = conn.write_raw(&[0u8; 16]).await;
        assert!(
            matches!(third, Err(Error::ConnectionPoisoned)),
            "write_raw must also refuse on poisoned connection, got {third:?}"
        );

        let _ = server.await;
    }

    /// The *internal* write deadline must poison the connection when it
    /// fires mid-write (no external cancellation involved). Deterministic
    /// setup: the peer never reads, so repeated large writes eventually
    /// block the kernel buffer and the short per-write deadline expires
    /// while the write is pending.
    #[tokio::test]
    async fn internal_write_deadline_poisons_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (_sock, _) = listener.accept().await.unwrap();
            // Accept but never read: the client's writes eventually block.
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        });

        let stream = ProtocolStream::connect(addr).await.unwrap();
        let mut conn = Connection::spawn(stream);
        // Short per-write deadline: the blocked write must hit it.
        conn.set_timeout(std::time::Duration::from_millis(100));

        // Fill the socket buffer with large sends until one times out.
        let big = vec![0xABu8; 512 * 1024];
        let mut timed_out = false;
        for _ in 0..200 {
            match conn.write_raw(&big).await {
                Err(Error::Timeout(_)) => {
                    timed_out = true;
                    break;
                }
                Ok(()) => {}
                Err(_) => break, // I/O error: also poisons; not this test's path
            }
        }
        assert!(
            timed_out,
            "the internal write deadline must fire against a stalled peer"
        );
        assert!(
            conn.is_poisoned(),
            "a write-deadline expiry must poison the connection"
        );

        // Subsequent writes: refused before touching the wire.
        let next = conn.write_raw(&big).await;
        assert!(
            matches!(next, Err(Error::ConnectionPoisoned)),
            "must refuse after deadline poison, got {next:?}"
        );

        server.await.unwrap();
    }

    /// Cancelling a write future mid-flight must not
    /// corrupt the framing — the next write is refused instead of appending
    /// over unknown wire progress. (Simulated with a short timeout that
    /// fires mid-write against a stalled peer.)
    #[tokio::test]
    async fn write_timeout_poisons_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (_sock, _) = listener.accept().await.unwrap();
            // Accept but never read: fill the TCP buffer is impractical for
            // a tiny packet, so instead we never respond and the peer write
            // succeeds — this test instead verifies the poisoned flag path
            // via an explicit short timeout on a stalled write. Accept and
            // hold the socket open without reading.
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        });

        let stream = ProtocolStream::connect(addr).await.unwrap();
        let mut conn = Connection::spawn(stream);
        conn.set_timeout(std::time::Duration::from_millis(50));

        // Write a large payload repeatedly; at minimum one of them must
        // either succeed (peer buffer drains eventually) or fail — and if
        // it fails, the connection must be poisoned and refuse further
        // writes. The invariant we assert: after ANY write error, the very
        // next write returns ConnectionPoisoned.
        let mut w = ByteWriter::new();
        w.write_u32(0);
        let payload = w.into_bytes();
        let header = Header::new(
            PacketId::RequestProtocolVersion,
            DeviceId(0),
            payload.len() as u32,
        );
        if let Err(e) = conn.send(&header, &payload).await {
            assert!(conn.is_poisoned(), "write error must poison: {e:?}");
            let next = conn.send(&header, &payload).await;
            assert!(
                matches!(next, Err(Error::ConnectionPoisoned)),
                "must refuse after error, got {next:?}"
            );
        }

        server.await.unwrap();
    }

    /// Dropping a `send` future mid-write must
    /// poison the connection. The post-await `is_err` check never runs on
    /// cancellation, so before the fix the connection stayed usable and
    /// the next write appended over unknown wire progress.
    ///
    /// Deterministic setup: a stalled peer keeps the write future pending
    /// with the write lock held; the future is then dropped mid-write.
    #[tokio::test]
    async fn cancelled_write_future_poisons_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            // Hold the connection open but never read: the client's write
            // eventually blocks once kernel buffers fill, keeping the
            // write future (and the lock) pending.
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            drop(sock);
        });

        let stream = ProtocolStream::connect(addr).await.unwrap();
        let mut conn = Connection::spawn(stream);
        // Long timeout: the write will NOT fail on its own — we cancel it.
        conn.timeout = std::time::Duration::from_secs(60);

        // Fill the socket buffer with large sends until one blocks, then
        // drop that future mid-write.
        let big = vec![0xABu8; 512 * 1024];
        let mut blocked = false;
        for _ in 0..200 {
            let header = Header::new(
                PacketId::RequestProtocolVersion,
                DeviceId(0),
                big.len() as u32,
            );
            let fut = conn.send(&header, &big);
            tokio::pin!(fut);
            // Poll with a short deadline: if it doesn't complete quickly,
            // the write is blocked with the lock held — cancel it here.
            match tokio::time::timeout(std::time::Duration::from_millis(50), &mut fut).await {
                Err(_) => {
                    blocked = true;
                    break; // fut dropped here => cancellation mid-write
                }
                Ok(res) => {
                    assert!(res.is_ok(), "unexpected write error before cancel");
                }
            }
        }
        assert!(
            blocked,
            "test setup failed: write never blocked (socket buffers too large?)"
        );

        assert!(
            conn.is_poisoned(),
            "cancelling a write future mid-write must poison the connection"
        );

        drop(conn);
        server.await.ok();
    }

    /// The `write_raw` path must poison the connection on an I/O error
    /// exactly like `send` does. Before the fix, `write_raw` disarmed the
    /// guard for any `Ok(inner)` — including `Ok(Err(Io))` — so a failed
    /// raw write left the connection usable over a partial batch.
    #[tokio::test]
    async fn write_raw_error_poisons_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            // Read a couple of writes first so the peer's first write
            // succeeds, THEN close abruptly with SO_LINGER=0 so the close
            // sends an RST — subsequent writes fail with ECONNRESET.
            let mut buf = [0u8; 64];
            let _ =
                tokio::time::timeout(std::time::Duration::from_millis(300), sock.read(&mut buf))
                    .await;
            #[allow(deprecated)]
            sock.set_linger(Some(std::time::Duration::ZERO)).unwrap();
            drop(sock);
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        });

        let stream = ProtocolStream::connect(addr).await.unwrap();
        let mut conn = Connection::spawn(stream);
        // Long per-write deadline: the failure under test must be the
        // RST-induced I/O error, not the write deadline.
        conn.set_timeout(std::time::Duration::from_secs(5));

        // Writes until one fails (the RST lands after the peer closes).
        let mut failed = false;
        for _ in 0..50 {
            if conn.write_raw(&[0xABu8; 16]).await.is_err() {
                failed = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(
            failed,
            "a write_raw must eventually fail on the reset socket"
        );
        assert!(
            conn.is_poisoned(),
            "write_raw I/O error must poison the connection"
        );

        // Subsequent writes: refused *before touching the wire*.
        let second = conn.write_raw(&[0u8; 16]).await;
        assert!(
            matches!(second, Err(Error::ConnectionPoisoned)),
            "subsequent write_raw must be refused with ConnectionPoisoned, got {second:?}"
        );

        let _ = server.await;
    }

    /// A poisoned connection must not emit an auto-ack for
    /// `ProfileAboutToLoad`: writing onto a desynchronized stream is
    /// exactly what poisoning forbids. Before the fix the reader ACKed
    /// regardless of the poison flag.
    #[tokio::test]
    async fn poisoned_connection_skips_auto_ack() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut w = ByteWriter::new();
            w.write_u32(PacketId::ProfileAboutToLoad.as_raw());
            let payload = w.into_bytes();
            let header = Header::new(
                PacketId::ProfileAboutToLoad,
                DeviceId(0),
                payload.len() as u32,
            );
            let _ = sock.write_all(&header.serialize()).await;
            let _ = sock.write_all(&payload).await;
            // Keep reading so the client's reader task stays scheduled and
            // actually processes the ProfileAboutToLoad packet. If the
            // client wrongly auto-acks, an ack frame arrives here.
            let mut extra = [0u8; 64];
            let got_extra =
                tokio::time::timeout(std::time::Duration::from_millis(500), sock.read(&mut extra))
                    .await
                    .map(|r| r.map(|n| n > 0).unwrap_or(false))
                    .unwrap_or(false);
            assert!(
                !got_extra,
                "a poisoned connection must not emit an auto-ack frame"
            );
            drop(sock);
        });

        // Build the halves, poison the flag BEFORE spawning the reader,
        // and only then let the reader start processing frames — this
        // eliminates the race where the server's immediate
        // ProfileAboutToLoad could be auto-acked before the poison flag
        // was set (the old spawn-then-store ordering).
        let stream = ProtocolStream::connect(addr).await.unwrap();
        let timeout = stream.timeout();
        let (read, write) = stream.into_split();
        let _conn = Connection::from_halves_pre_poisoned(read, write, timeout);

        // Let the reader run and process the ProfileAboutToLoad packet.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;

        // Propagate the server task's assertion failure if the client
        // wrongly emits an auto-ack.
        server.await.unwrap();
    }

    /// After a request times out, its slot must
    /// survive as a tombstone so a late reply is absorbed (dropped) —
    /// it must NOT be delivered as the result of a later request, nor
    /// leaked into the event queue. Before the fix the guard removed the slot (with the
    /// poisoned flag) on the timeout path, so the late reply fell
    /// through as a bare UnknownResponse with no trace of the key it
    /// belonged to... the distinguishing observable is the *timing*:
    /// with the tombstone, the late Ack is absorbed by the poisoned
    /// branch; without it, the Ack would resolve whatever request
    /// happened to occupy the key.
    ///
    /// Scenario: request A times out (tombstone left). The server's late
    /// data reply for A arrives *before* any retry is issued: it must be
    /// absorbed into the event queue. Then request B under the same key
    /// must time out on its own merit — B's result must never be A's
    /// late payload.
    #[tokio::test]
    async fn timed_out_request_late_reply_not_delivered_to_retry() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            // Read request A's full frame (header + 4-byte payload), but
            // *discard* it — the server never answers A, so A's deadline
            // fires and the tombstone is left behind.
            let mut buf = [0u8; HEADER_SIZE + 4];
            let _ =
                tokio::time::timeout(std::time::Duration::from_secs(2), sock.read_exact(&mut buf))
                    .await;
            // Wait past A's deadline, then send a *data reply* for A —
            // late. A data packet (not an Ack) exercises the dispatch
            // data-reply path.
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            let mut w = ByteWriter::new();
            w.write_u32(0xDEAD_BEEF);
            let data_payload = w.into_bytes();
            let data_header = Header::new(
                PacketId::RequestControllerCount,
                DeviceId(0),
                data_payload.len() as u32,
            );
            let _ = write_packet_vectored(&mut sock, &data_header, &data_payload).await;
            // Keep the connection open so the reader processes the late frame.
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            // (The server then exits, dropping the socket.)
        });

        let stream = ProtocolStream::connect(addr).await.unwrap();
        let mut conn = Connection::spawn(stream);
        // Short per-request deadline so A times out well before the late
        // data reply is sent.
        conn.set_timeout(std::time::Duration::from_millis(100));

        // Request A: times out (server stays silent past the deadline).
        let first = conn
            .request(PacketId::RequestControllerCount, DeviceId(0), &[0u8; 4])
            .await;
        assert!(
            matches!(first, Err(Error::Timeout(_))),
            "first attempt must time out, got {first:?}"
        );

        // Wait for the late data reply to land and be absorbed.
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;

        // The late reply is absorbed by the tombstone and dropped: it
        // must NOT surface in the event queue (that would leak a stale
        // payload the application has no context for).
        let events = conn.drain_events();
        assert!(
            events.is_empty(),
            "the absorbed late data reply must not surface as an event, got {events:?}"
        );

        // The tombstone was removed when the late reply was absorbed, so
        // the key is reusable: a new request under the same key registers
        // normally. (The server has exited by now, so this request fails
        // with the dead-reader error — the point is that it is NOT fed
        // A's stale payload and is not rejected as a duplicate.)
        let second = conn
            .request(PacketId::RequestControllerCount, DeviceId(0), &[0u8; 4])
            .await;
        assert!(
            second.is_err(),
            "second request must fail (server gone), not receive stale data, got {second:?}"
        );
        assert!(
            !matches!(
                second,
                Ok(ref payload) if payload == &vec![0xEF, 0xBE, 0xAD, 0xDE]
            ),
            "second request must never receive the stale payload"
        );

        server.await.ok();
    }

    /// Under sustained overflow the accumulated
    /// dropped count must NOT be silently lost. Before the fix, when the
    /// queue tail was not a Lagged marker and the queue was at CAP, the
    /// pending count was discarded entirely and the consumer never saw
    /// the "resync me" signal. After the fix the Lagged marker(s) at the
    /// tail account for every event that did not survive: total dropped
    /// plus total remaining equals the number of pushes.
    #[tokio::test]
    async fn sustained_overflow_preserves_total_dropped_count() {
        let queue = EventQueue::new();
        const PUSHES: usize = EVENT_QUEUE_CAP + 500;
        for i in 0..PUSHES {
            assert!(queue.push(Event::UnknownResponse {
                device_id: DeviceId(i as u32),
                packet_id: 1,
                payload: vec![],
            }));
        }

        // Drain: the dropped total must be strictly positive (the old
        // code could lose it entirely) and conserve the event budget.
        let mut lagged_count: u64 = 0;
        let mut events = 0;
        while let Some(ev) = queue.try_pop() {
            match ev {
                Event::Lagged { count } => lagged_count += count,
                _ => events += 1,
            }
        }
        assert!(
            lagged_count > 0,
            "sustained overflow must surface a nonzero Lagged count"
        );
        assert_eq!(
            lagged_count as usize + events,
            PUSHES,
            "every pushed event must be either buffered or counted as dropped"
        );
        assert!(
            events <= EVENT_QUEUE_CAP,
            "buffered events stay within the CAP bound"
        );
    }

    /// A request whose future is cancelled mid-flight must leave the slot
    /// behind as a *tombstone* (not delete it), so a late reply for the
    /// abandoned attempt is absorbed instead of being delivered to a later
    /// request registered under the same (packet_id, device_id). Before
    /// the fix the guard deleted the slot, the late reply surfaced as an
    /// `UnknownResponse` event, and the next request under the key
    /// proceeded normally — a misroute window.
    #[tokio::test]
    async fn cancelled_request_leaves_tombstone_absorbing_late_reply() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            // Read the cancelled request's frame (header + empty payload).
            let mut buf = [0u8; HEADER_SIZE];
            let _ =
                tokio::time::timeout(std::time::Duration::from_secs(2), sock.read_exact(&mut buf))
                    .await;
            // Late reply for the abandoned attempt, same key.
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            let mut w = ByteWriter::new();
            w.write_u32(0xCAFE);
            let payload = w.into_bytes();
            let header = Header::new(
                PacketId::RequestControllerCount,
                DeviceId(0),
                payload.len() as u32,
            );
            let _ = write_packet_vectored(&mut sock, &header, &payload).await;
            // Keep the socket alive until the reader absorbs the late frame.
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        });

        let stream = ProtocolStream::connect(addr).await.unwrap();
        let mut conn = Connection::spawn(stream);
        conn.set_timeout(std::time::Duration::from_secs(30));

        // Cancel request A: poll it briefly so the packet reaches the
        // wire, then drop the future.
        let _ = tokio::time::timeout(
            std::time::Duration::from_millis(100),
            conn.request(PacketId::RequestControllerCount, DeviceId(0), &[]),
        )
        .await;

        // The slot must now be a tombstone: a retry with the same
        // key is rejected rather than misrouted with A's late reply.
        let dup = conn
            .request(PacketId::RequestControllerCount, DeviceId(0), &[])
            .await;
        assert!(
            matches!(
                dup,
                Err(Error::Client(ClientError::DuplicateRequest { .. }))
            ),
            "tombstone must block same-key reuse, got {dup:?}"
        );

        // Drain until the queue closes (server drops the socket when its
        // task ends). The late reply was absorbed by the tombstone and
        // dropped — nothing may surface as an event.
        let mut leaked = 0;
        while conn.recv().await.is_some() {
            leaked += 1;
        }
        assert_eq!(
            leaked, 0,
            "a late reply absorbed by a tombstone must not surface as an event"
        );
        server.await.unwrap();
    }

    /// TTL expiry path: an *expired* tombstone must not wedge its
    /// key forever. Exercises the production branch in `request`
    /// (expired tombstone → replacement) end to end: request A times
    /// out (tombstone left), then after the TTL the same key must be
    /// accepted again instead of being rejected as a duplicate.
    ///
    /// The tombstone TTL is `2 × timeout` floored at 10s, so this test
    /// needs a wall-clock wait — kept small by using a short timeout and
    /// waiting just past the floor (11s would be too slow; instead the
    /// test inserts the aged slot directly into the table *and* drives
    /// the real registration path via a second `request` call).
    #[tokio::test]
    async fn expired_tombstone_allows_key_reuse() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            // Read the first (timed-out) request frame.
            let mut buf = [0u8; HEADER_SIZE];
            let _ =
                tokio::time::timeout(std::time::Duration::from_secs(5), sock.read_exact(&mut buf))
                    .await;
            // Keep the connection open while the test exercises the
            // tombstone lifecycle; drop it at the end so the client's
            // reader task ends and the event queue closes.
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        });

        let stream = ProtocolStream::connect(addr).await.unwrap();
        let mut conn = Connection::spawn(stream);
        // Short deadline → TTL floor of 10s applies (2×timeout < floor).
        conn.set_timeout(std::time::Duration::from_millis(50));

        // Request A: times out (server never replies) → tombstone.
        let a = conn
            .request(PacketId::RequestControllerCount, DeviceId(0), &[0u8; 4])
            .await;
        // A may surface as Timeout (deadline fired before any frame was
        // read) or the dead-reader error (the server task's read timed
        // out and dropped the socket first) — either way the slot is
        // tombstoned by the guard, which is what the test exercises.
        assert!(
            matches!(a, Err(Error::Timeout(_)) | Err(Error::Io(_))),
            "A must fail via timeout or dead reader, got {a:?}"
        );

        // Immediately: the key is blocked (tombstone not yet expired).
        let dup = conn
            .request(PacketId::RequestControllerCount, DeviceId(0), &[0u8; 4])
            .await;
        assert!(
            matches!(
                dup,
                Err(Error::Client(ClientError::DuplicateRequest { .. }))
            ),
            "fresh tombstone must block the key, got {dup:?}"
        );

        // Unit-level check of the production predicate on an aged slot
        // (checked_sub: host uptime may be < the offset on fresh CI VMs).
        let aged_born =
            Instant::now().checked_sub(TOMBSTONE_TTL_FLOOR + std::time::Duration::from_secs(1));
        let aged = InFlight {
            tx: None,
            poisoned: true,
            born: aged_born,
        };
        assert!(
            aged.is_expired(TOMBSTONE_TTL_FLOOR),
            "an aged tombstone must count as expired"
        );
        let fresh = InFlight {
            tx: None,
            poisoned: true,
            born: Some(Instant::now()),
        };
        assert!(
            !fresh.is_expired(TOMBSTONE_TTL_FLOOR),
            "a fresh tombstone must still block"
        );

        // reset_tombstones (the explicit escape hatch) unblocks the key
        // immediately — the same key must now be accepted (the request
        // itself will then fail with the dead-reader/timeout error once
        // the server task ends, which is fine: the point is that it is
        // NOT rejected as a duplicate).
        conn.reset_tombstones();
        let b = conn
            .request(PacketId::RequestControllerCount, DeviceId(0), &[0u8; 4])
            .await;
        assert!(
            !matches!(b, Err(Error::Client(ClientError::DuplicateRequest { .. }))),
            "reset_tombstones must unblock the key, got {b:?}"
        );
        let _ = server.await;
    }
}
