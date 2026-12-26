# Architectural review — openrgb-rs-helper (post Batch 6)

> **Status: historical.** This review predates the remediation in
> [02-remediation-plan.md](02-remediation-plan.md), which resolved the
> C-items (Phases 1-4) and most A/D items. Several descriptions below are
> intentionally out of date (e.g. the event channel is now a bounded
> drop-oldest `EventQueue`, not an mpsc channel; `Connection` is `pub(crate)`).
> Kept for context and traceability.

Deep review of `connection.rs` (reader task), `mod.rs` (Client lifecycle),
`devices.rs` (cache/index), `config.rs`, `profiles.rs`, `events.rs`.

```mermaid
graph TD
  Owner[Client owner task] -->|request| Conn[Connection]
  Conn -->|slot in table| Table[(in-flight table)]
  Reader[reader task] -->|dispatch reply| Table
  Reader -->|events| Chan[mpsc 1024]
  Chan -->|recv / drain| Owner
  Reader -->|auto-ACK| Write[write half mutex]
  Owner -->|send| Write
```

## 🔴 Critical

### C1. `Connection::request` — silent slot overwrite (packet-ID collision)
`src/client/connection.rs:203` — `table.lock().insert(key, ...)` **overwrites**
an existing slot with the same `(packet_id, device_id)`. The first caller's
oneshot sender is dropped → its `request` resolves with `dead_reader_error()`
even though the connection is fine, and its reply later arrives as
`UnknownResponse`. Reachable today: `Client::request` is `&mut self` so the
owner serializes, but `Connection` is `pub` and its API invites concurrent
use; also two `Client`s sharing nothing still can't collide — the real risk
is any future `&self` request path or a `select!`-based timeout wrapper.
**Fix:** reject duplicates — `if table.contains_key(&key) { return
Err(Error::Client(ClientError::DuplicateRequest(...))) }`. Add
`ClientError::DuplicateRequest` or reuse `ProtocolError`.

### C2. `Connection::request` — unbounded wait, no per-request deadline
`src/client/connection.rs:221` — `rx.await` has **no timeout**. The reader's
`timeout` only bounds socket reads; a server that accepts the packet and
never replies (or replies to a *different* device id) hangs `request`
forever. The audit item #23 wanted `Error::Timeout`; connect/read got it,
request did not.
**Fix:** wrap in `tokio::time::timeout(self.timeout, rx)` → `Error::Timeout`.
Remove the slot on timeout (already done after await).

### C3. `Client::send_client_flags` — unbounded loop, event starvation
`src/client/mod.rs:306-325` — waits for `SetServerFlags` via
`self.conn.recv().await` with no deadline and no event cap. A server that
never sends it (or floods other events) hangs connect/reconnect forever.
**Fix:** bound the whole wait with a deadline (reuse `DEFAULT_TIMEOUT` or a
dedicated handshake timeout); on expiry return `Error::Timeout`.

## 🟠 Architectural

### A1. Cache/index divergence on ID reassignment
`src/client/devices.rs:81` `cache_controller_data` drops a stale
`fingerprint → old_id` mapping, but the **cache entry for `old_id` is never
removed**. After a rescan reassigns IDs: `cache = {7: old_data, 8: new_data}`
while the index says `fp → 8`. `find_by_fingerprint` returns 8 (good), but
`cached(7)` still returns the *old* device's data under a now-reused ID —
exactly the staleness `refresh_device_ids` clears for, only reachable when
the ID set is unchanged but a device was replaced in place.
**Fix:** in `cache_controller_data`, when `old_id != id`, also
`self.cache.remove(&old_id)`.

### A2. `connect` API regression — lost `ToSocketAddrs` flexibility
`src/client/mod.rs:127,137` — `connect(addr: impl ToString)` no longer
accepts `(host, port)` tuples or `SocketAddr` *by value* in a way that keeps
tuple syntax (`Client::connect(("localhost", 6742))` fails: tuple isn't
`ToString`). This is a **breaking public-API narrowing** introduced by the
DNS fix. Tests pass only because they pass `SocketAddr` (which is `ToString`).
**Fix options:**
- (a) keep `impl ToString` but document the narrowing + provide
  `connect_socket(addr: SocketAddr)`; or
- (b) restore generics: `connect<A: ToSocketAddrs>` and store a rendered
  string by resolving once via `A::to_socket_addrs` — needs the async
  resolution dance that previously fought the compiler. Recommend (a) for
  simplicity, or a small `IntoAddress` trait.

### A3. Dead / misleading public surface
- `Connection::peer_addr()` and `Connection::timeout()` are `pub` but the
  owner already tracks `peer`; harmless but unused.
- `ProtocolStream::set_timeout` (`stream.rs:77`) mutates a timeout that the
  reader task **snapshots once** at `spawn` (`connection.rs:84`) — after
  `into_split` it silently does nothing for the client path. Misleading.
  **Fix:** doc it as "applies only to direct `ProtocolStream::read` use",
  or make `Connection` expose a live timeout setter.
- `Event::ProfileAboutToLoad` doc (`events.rs:150`) says "the client sends
  an ACK automatically when this event is parsed" — wrong: the **reader**
  auto-ACKs in `dispatch` *before* the event is ever surfaced; the event is
  delivered too, so consumers may double-handle. Decide: keep the event
  (informational) and fix the doc, or suppress it since it's auto-handled.

### A4. `reconnect` clears cache *after* building the new connection but the
old `Connection::shutdown` already dropped in-flight replies
`src/client/mod.rs:230-259` — acceptable, but note `shutdown()` aborts the
reader while a `request` may still be parked on its oneshot; that caller
gets `dead_reader_error()` — fine, but worth a doc line on `reconnect`
that concurrent/queued requests fail.

## 🟡 Minor / hygiene

- **M1.** `get_controller_data` clones `ControllerData` twice
  (`devices.rs:50` `data.clone()` + returning `data`). For large controllers
  this is a real copy on every fetch. Consider returning the cached handle
  or `Rc`/`Arc`-wrapping the cache value.
- **M2.** `write_packet_vectored` is duplicated between `stream.rs` and
  `connection.rs` (audit #24 era). Factor into one `protocol` helper.
- **M3.** `lib.rs:1` still titled `openrgb-v6` while the crate is
  `openrgb-rs-helper` (audit #38 leftover); line 10 "added later" stale.
- **M4.** `Connection::try_send_event` doc comment is confused
  (`connection.rs:260-262` references receiver-side send that isn't how it
  works). Rewrite.
- **M5.** `dispatch` step 2 only matches `Ack` with `payload.len() >= 8`;
  a short/malformed Ack silently falls through to `UnknownResponse` — fine,
  but log at `debug!` for diagnosability.
- **M6.** `EVENT_CHANNEL_CAP` overflow in `dispatch` uses
  `events_tx.send(event).await` (line 482) which **blocks the reader** when
  full — backpressure that can stall *all* routing including in-flight
  replies. Consider `try_send` + drop-oldest or a dedicated overflow log,
  matching the owner-side `try_send_event` policy.

## Priority order

1. C1 + C2 (request slot collision + deadline) — same function, one edit.
2. C3 (send_client_flags deadline).
3. A1 (cache stale entry on reassignment).
4. A2 (connect API) — decide (a) vs (b).
5. A3/M3/M4 docs + dead surface.
6. M1/M2/M5/M6 perf/hygiene.