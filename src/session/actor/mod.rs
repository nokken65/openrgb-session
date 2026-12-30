//! The session actor: one task owning the socket and all mutable state.
//!
//! # Loop shape
//!
//! - **Connecting** — TCP connect + handshake + `RequestControllerCount`.
//!   A failed *first* connect exits the actor (the handle side observes
//!   `dead` and reports the failure — no orphan retry loops); later
//!   failures — and session faults — retry with a jittered exponential
//!   backoff when `auto_reconnect` is set. The interval returns to its
//!   minimum only after [`BACKOFF_RESET_AFTER`] of stable connection, so
//!   a server that accepts and immediately drops connections cannot keep
//!   the actor retrying at full speed, and a fault after a long stable
//!   run does not inherit an elevated interval from earlier flapping.
//!   The backoff wait keeps watching the command channel: if every
//!   `Client` handle drops while the actor retries, it exits instead of
//!   outliving its handles.
//! - **Steady state** — one `tokio::select!` over:
//!   - commands from `Client` handles (mpsc),
//!   - incoming frames (read half, via the persistent [`Framer`]).
//!
//! A session fault reconnects only when `auto_reconnect` is set — the
//! same gate as a failed (re)connect, so an explicit "no auto-reconnect"
//! config means the actor exits on the first fault instead of silently
//! reconnecting.
//!
//! On **every** exit path the actor marks itself dead and then sends
//! [`Event::SessionClosed`] to the broadcast stream: the sender lives in
//! [`SessionShared`] (an `Arc` every handle holds), so without a
//! terminal event a stream waiter would hang forever after the actor
//! dies while its handle is still alive. `dead` goes up first so a
//! stream created *after* the exit still observes the closure — its
//! `next()` synthesises the event from the flag.
//!
//! The socket halves and the framer live in the actor struct for the whole
//! loop: nothing is taken out and restored, so a reconnect or fault can
//! never be overwritten by stale locals, and a `select!` cancellation
//! mid-frame loses no socket bytes.
//!
//! Requests are handled *inline* inside command processing (the actor is
//! the only writer, so there is no re-entrancy: while a command runs, no
//! other command starts). Commands are therefore serialized — but the
//! reply wait itself is *responsive*: the select loops inside
//! [`Actor::request_on_wire`] / [`Actor::fetch_controller_data_batch`]
//! keep polling the command channel, so write-only commands (LED frames,
//! control packets, rescan) are applied and drained while a request is in
//! flight — an animation loop does not stall behind a slow request.
//! Request-type commands that arrive during the wait are deferred (in
//! arrival order) and processed once it ends, which keeps the
//! one-request-at-a-time invariant that makes reply matching
//! unambiguous — with one exception: pure in-memory queries
//! ([`Command::FindFingerprint`], no wire traffic) are answered during
//! the wait too. *Within* a command, descriptor fetches pipeline:
//! [`Actor::fetch_controller_data_batch`] puts every request on the wire
//! before awaiting the first reply. Reply matching stays unambiguous
//! because each in-flight request within a batch is unique by
//! (packet_id, device_id) — the same key the server echoes in its reply
//! header.
//!
//! A request timeout is a [`SessionFault`] — the session is dropped and
//! re-established; no tombstones, no TTL, no `reset_tombstones`.
//! Descriptor batches are guarded by *two* deadlines: the idle
//! `request_timeout` (reset per received frame — a slow-but-alive batch
//! of N devices does not have to fit one window) and the total
//! `batch_timeout` (never reset — unrelated pushes cannot keep a
//! stalled batch alive forever). Outbound drains carry the same pair:
//! `write_timeout` per write, `drain_timeout` for the whole pass.
//!
//! # Design notes (considered, deferred)
//!
//! Decomposing the actor into `Connection` / `DeviceCache` /
//! `OutboundQueue` *components* — separate structs with their own
//! state — was considered and deferred deliberately: the production
//! code is ~1600 lines, isolated unit tests without a mock server
//! already exist (`test_actor()` + golden-wire tests), and the
//! single-owner design is
//! what makes the COW snapshot, the write deadlines and the fault
//! semantics provably simple — splitting it across components would
//! reintroduce shared-state reasoning for no measurable gain at this
//! size. Revisit if the production code outgrows ~2500 lines.
//!
//! What this module does do is the harmless half of that idea: it is a
//! directory, and the inherent methods live in focused files — `wire`
//! (request/reply + frame routing), `outbound` (write queue), `state`
//! (cache/events/snapshot) and `sync` (ID refresh + resync). Still
//! **one** `Actor` struct with `&mut self` methods only — no new state,
//! no channels between the pieces. The pure data types live beside the
//! module: `SessionConfig`, `Command` and the stats types.
//!
//! # Write model
//!
//! Every outbound frame — control, request and LED — goes through the
//! same deadline-bounded drain: a wedged socket faults the session
//! instead of parking the actor on an unbounded direct write. A fired
//! write deadline is a [`SessionFault::WriteTimeout`] — the kernel may
//! have accepted part of the frame, so delivered bytes cannot be
//! un-sent and silently retrying them would duplicate side effects
//! (FLASH ops). The fault fails every queued reply and the actor
//! reconnects. LED frames coalesce by (device, target): a newer frame
//! for the same target replaces the queued older one in place (the
//! evicted caller's reply resolves `Ok` — the device is about to
//! receive an even newer state); every other frame keeps its call
//! order — FIFO, never dropped.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::events::Event;
use crate::fingerprint::DeviceFingerprint;
use crate::protocol::packets::ControllerData;
use crate::protocol::{
    ByteReader, ByteWriter, Color, DeviceId, Header, PacketId, HEADER_SIZE, MAX_PACKET_SIZE,
};
use crate::session::command::Command;
use crate::session::config::SessionConfig;
use crate::session::errors::{CloneFault, Error, Op, SessionFault, ValidationError};
use crate::session::framing::{self, Framer};
use crate::session::handle::RefreshReport;
use crate::session::handshake;
use crate::session::snapshot::{Freshness, Snapshot};
use crate::session::stats::{fault_cell, Stats};
use crate::session::validation::{validate, Target};

/// Reconnect backoff bounds.
const BACKOFF_MIN: Duration = Duration::from_millis(250);
const BACKOFF_MAX: Duration = Duration::from_secs(8);

/// A session that stays connected this long has proven itself stable:
/// the retry interval goes back to [`BACKOFF_MIN`]. Without this reset
/// the interval would stay elevated by earlier flapping forever; and
/// without the stability gate (a plain "reset on every successful
/// handshake") a server that accepts and immediately drops connections
/// would trap the actor in a connect → fault → reconnect loop at the
/// minimum interval.
const BACKOFF_RESET_AFTER: Duration = Duration::from_secs(30);

/// Pseudo-jitter of ±25% for a backoff sleep, so several sessions
/// retrying against the same recovering server do not synchronize into
/// a reconnect storm. Derived from clock nanoseconds — no RNG
/// dependency.
fn jittered_backoff(d: Duration) -> Duration {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    // Permille factor in 750..=1250.
    let factor = 750 + nanos % 501;
    d * factor / 1000
}

/// Shared state every `Client` handle clones cheaply.
///
/// Deliberately does *not* contain the command sender: the actor side of
/// the session must never hold `cmd_tx`, or the channel could never close
/// and dropping all `Client` handles would not stop the actor.
/// The sender lives in [`Client`](crate::session::Client) itself.
pub struct SessionShared {
    /// Published snapshot (COW: the actor swaps the `Arc`, readers clone).
    ///
    /// `arc_swap::ArcSwap`: readers do a wait-free
    /// atomic `load()` — no lock, no cache-line bouncing between readers,
    /// and no poison to ignore (the old `RwLock<Arc<Snapshot>>` needed an
    /// `unwrap_or_else(into_inner)` everywhere just to survive a panicked
    /// reader). Publication can never be silently skipped — the old
    /// try-write-and-spin dropped the update after 64 failed spins and the
    /// snapshot lagged behind.
    pub snapshot: arc_swap::ArcSwap<Snapshot>,
    /// Best-effort event notifications (semantics already applied by the actor).
    /// The actor sends [`Event::SessionClosed`] as its last event on
    /// every exit path, so stream consumers can observe session death
    /// even while a `Client` handle keeps this sender alive.
    pub events: broadcast::Sender<Event>,
    /// Set once the actor has exited (graceful close or fatal error).
    pub dead: AtomicBool,
    /// Atomic operation counters for [`Stats`].
    pub stats: Stats,
}

/// One pending frame in the outbound queue.
struct PendingFrame {
    /// Fully serialized bytes (header + payload).
    bytes: Vec<u8>,
    /// Resolves the caller once the frame is fully written (or failed).
    reply: oneshot::Sender<Result<(), Error>>,
    /// Coalescing key for LED frames: a newer frame for the same key
    /// replaces this one in place before it is written. `None` for
    /// frames that must never be superseded (mode/config/admin/rescan).
    coalesce: Option<(DeviceId, LedSlot)>,
}

/// The part of a device's LED state a queued frame overwrites — the
/// coalescing key. Two frames with the same key target the same LEDs;
/// the newer replaces the older in the queue (latest-wins), so a slow
/// peer never sees a backlog of stale frames for one target. Frames
/// with *different* keys keep their queue order: a zone write issued
/// after a full-device write lands after it, and vice versa.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LedSlot {
    /// Every LED on the device (`UpdateLeds`).
    All,
    /// One zone (`UpdateZoneLeds`).
    Zone(i32),
    /// One LED (`UpdateSingleLed`).
    Led(u32),
}

/// Header + payload as one wire frame, ready for the outbound queue.
///
/// No size check: every LED payload is bounded by the `u16` color
/// counter at serialization (≤ 256 KiB with the header), far below
/// [`MAX_PACKET_SIZE`](crate::protocol::MAX_PACKET_SIZE).
fn led_frame_bytes(packet: PacketId, device: DeviceId, payload: Vec<u8>) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(HEADER_SIZE + payload.len());
    bytes.extend_from_slice(&Header::new(packet, device, payload.len() as u32).serialize());
    bytes.extend_from_slice(&payload);
    bytes
}

/// The actor's mutable state.
struct Actor {
    cfg: SessionConfig,
    shared: Arc<SessionShared>,
    /// Resolves `Client::connect_with` with the *real* first-connect
    /// outcome; taken once, on the first connect attempt.
    first_connect: Option<oneshot::Sender<Result<(), Error>>>,

    read: Option<OwnedReadHalf>,
    write: Option<OwnedWriteHalf>,
    /// Persistent frame reader: partial header/payload survive a dropped
    /// `select!` future. Reset on every new socket.
    framer: Framer,

    /// Serialized bytes not yet accepted by the kernel.
    out_buf: Vec<u8>,
    /// How many bytes of `out_buf` the kernel has accepted.
    out_off: usize,
    /// Replies for the frames currently sitting in `out_buf`.
    out_replies: Vec<oneshot::Sender<Result<(), Error>>>,
    /// Outbound frames awaiting serialization, in call order. LED
    /// frames coalesce by (device, target) at push time — see
    /// [`Actor::push_out_frame`] — so the queue holds at most one
    /// frame per LED target plus every non-coalescable frame.
    out_queue: VecDeque<PendingFrame>,
    /// Commands that arrived while a reply was being awaited and must
    /// wait for it to finish (request-type commands; write-only ones
    /// and pure in-memory queries are served during the wait instead).
    /// Drained in arrival order by [`Actor::serve_commands`] before the
    /// loop's next select.
    deferred: VecDeque<Command>,

    ids: Vec<DeviceId>,
    /// Device descriptors — a `BTreeMap` mirroring
    /// [`Snapshot::controllers`](crate::Snapshot) so the published
    /// snapshot iterates in `DeviceId` order. The cache *is* the source
    /// of truth for identity; [`fingerprints`](Self::fingerprints)
    /// mirrors it for lookup.
    ///
    /// Descriptors are immutable here: live LED colors live in
    /// [`colors`](Self::colors) so an UPDATELEDS echo swaps one `Arc`
    /// instead of deep-copying a whole descriptor per frame.
    cache: BTreeMap<DeviceId, Arc<ControllerData>>,
    /// Cached fingerprints, mirroring [`cache`](Self::cache) one-to-one
    /// (an entry exists exactly when a descriptor is cached). Computed
    /// once per descriptor fetch, so fingerprint lookups compare
    /// precomputed strings instead of rebuilding them from the
    /// descriptor on every call. Maintained by hand at every `cache`
    /// mutation site; the resync diff reads it instead of recomputing.
    fingerprints: HashMap<DeviceId, DeviceFingerprint>,
    /// Current LED colors per device — mirrors
    /// [`Snapshot::colors`](crate::Snapshot). Updated on every
    /// descriptor fetch and every UPDATELEDS echo; kept in lockstep
    /// with `cache` (an entry exists exactly when a descriptor is
    /// cached).
    colors: BTreeMap<DeviceId, Arc<[Color]>>,
    freshness: HashMap<DeviceId, Freshness>,
    /// Descriptors of device IDs the server no longer lists, retained
    /// by fingerprint (plus the last ID they were seen under, for
    /// `id_changed` reporting in the resync diff).
    ///
    /// When the ID *set* changes, IDs may have been reassigned to
    /// different devices, so the ID-keyed view (`cache`/`colors`/
    /// `freshness`) is rebuilt from scratch — but the descriptors
    /// themselves are not destroyed: a device whose re-fetch fails
    /// stays known here, so a resync keeps it out of `removed` and a
    /// later resync reports it correctly — as `id_changed` or
    /// `unchanged` once its fetch succeeds — instead of losing it.
    /// An entry leaves this map when its fingerprint is cached under
    /// any ID (see `cache_controller_data`) or when a resync with
    /// zero per-device failures sees no fetch for it (the device is
    /// genuinely gone — see `resync_fetch_all`).
    ///
    /// Keyed by fingerprint, not ID: the fingerprint is the part that
    /// survives reassignment. Colliding fingerprints (identical
    /// serials from bad firmware) collapse to one entry — the resync
    /// diff already treats collisions at set level.
    ///
    /// Bounded by hardware behaviour, not by policy: the two departure
    /// paths above are the only exits. At most one entry per observed
    /// fingerprint that is not currently cached — but "observed"
    /// includes history: identity-flapping firmware, or a device that
    /// vanishes while resyncs keep failing (failed fetches keep the
    /// entry on purpose), can retain entries indefinitely. There is
    /// deliberately no eviction policy: a wrong eviction would lose a
    /// device a later resync could still identify.
    retired: HashMap<DeviceFingerprint, (DeviceId, Arc<ControllerData>)>,
    /// Device → FIFO of mode indices whose `UpdateMode` Ack has not
    /// been seen yet. On the Ack the cached descriptor's `active_mode`
    /// is patched (local echo), so the snapshot stops reporting the old
    /// mode even if the server never pushes a descriptor update.
    ///
    /// A queue, not a single index: back-to-back `set_mode` calls are
    /// distinct in-flight requests, and the outbound queue is FIFO —
    /// the server answers in request order, so each Ack corresponds to
    /// the head of its device's queue. A single slot would let the
    /// second call's index overwrite the first's, and the first Ack
    /// would patch the cache with the wrong (second) index.
    ///
    /// Any Ack outcome pops the head: an OK Ack patches `active_mode`,
    /// a rejection just discards the entry — a rejected switch must not
    /// leave a mark that the *next* request's Ack consumes.
    pending_mode: HashMap<DeviceId, VecDeque<i32>>,
    server_flags: u32,
    generation: u64,

    backoff: Duration,
    /// When the current session's connect+sync completed, or `None`
    /// once the stability gate has credited it (see
    /// [`BACKOFF_RESET_AFTER`]).
    connected_at: Option<std::time::Instant>,
}

/// Spawn the session actor.
///
/// Returns the shared handle state, the command sender, and a oneshot
/// that resolves with the **real** first-connect outcome (
/// connection refused / protocol mismatch / handshake timeout surface
/// verbatim instead of being swallowed into `Session(Shutdown)`).
///
/// The sender is deliberately **not** part of [`SessionShared`]: when the
/// last `Client` handle drops it, the actor's `recv()` returns `None` and
/// the session shuts down.
pub fn spawn(
    cfg: SessionConfig,
) -> (
    Arc<SessionShared>,
    mpsc::Sender<Command>,
    oneshot::Receiver<Result<(), Error>>,
) {
    // Bounded command channel — a slow or busy actor applies
    // backpressure to senders instead of accumulating commands without
    // limit (the old unbounded channel let a 60 FPS × N-device loop
    // pile up thousands of commands during a 5s inline request).
    let (cmd_tx, cmd_rx) = mpsc::channel(cfg.command_capacity.max(1));
    let (first_tx, first_rx) = oneshot::channel();
    // No receiver is kept: events are best-effort heads-ups (the
    // snapshot is the truth), and a send with zero receivers simply
    // drops the event.
    let (events, _) = broadcast::channel(cfg.event_capacity.max(1));
    let shared = Arc::new(SessionShared {
        snapshot: arc_swap::ArcSwap::from_pointee(Snapshot::empty()),
        events,
        dead: AtomicBool::new(false),
        stats: Stats::default(),
    });
    let shared2 = Arc::clone(&shared);
    tokio::spawn(async move {
        let mut actor = Actor::new(cfg, shared2, first_tx);
        actor.run(cmd_rx).await;
    });
    (shared, cmd_tx, first_rx)
}

impl Actor {
    fn new(
        mut cfg: SessionConfig,
        shared: Arc<SessionShared>,
        first_connect: oneshot::Sender<Result<(), Error>>,
    ) -> Self {
        // Above the wire limit there is nothing legitimate to gain:
        // clamp instead of silently accepting the larger allocation.
        // The builder already clamps; this backstops direct field
        // assignment (the field is public) and keeps the framer and the
        // handshake on the same effective limit.
        cfg.max_frame_size = cfg.max_frame_size.min(MAX_PACKET_SIZE);
        let max_frame = cfg.max_frame_size;
        Self {
            cfg,
            shared,
            first_connect: Some(first_connect),
            read: None,
            write: None,
            framer: Framer::new(max_frame),
            out_buf: Vec::new(),
            out_off: 0,
            out_replies: Vec::new(),
            out_queue: VecDeque::new(),
            deferred: VecDeque::new(),
            ids: Vec::new(),
            cache: BTreeMap::new(),
            fingerprints: HashMap::new(),
            colors: BTreeMap::new(),
            freshness: HashMap::new(),
            retired: HashMap::new(),
            pending_mode: HashMap::new(),
            server_flags: 0,
            generation: 0,
            backoff: BACKOFF_MIN,
            connected_at: None,
        }
    }

    /// Run the actor until it decides to exit, then announce the death.
    ///
    /// `dead` goes up **before** [`Event::SessionClosed`]: a stream
    /// that subscribes after the actor exits must still be able to
    /// observe the closure — [`EventStream::next`](crate::session::EventStream::next)
    /// synthesises the event from the flag, since the terminal broadcast
    /// is not replayed to late subscribers — and with the old order a
    /// subscriber landing between the send and the store would miss
    /// the notification and wait forever. Consumers woken by the
    /// event still observe a consistent view: the state is final by
    /// then either way.
    async fn run(&mut self, cmd_rx: mpsc::Receiver<Command>) {
        self.run_loop(cmd_rx).await;
        self.shared.dead.store(true, Ordering::SeqCst);
        let _ = self.shared.events.send(Event::SessionClosed);
    }

    /// Main loop.
    ///
    /// Shape: the socket halves and the framer live in
    /// `self` for the whole loop — nothing is taken out and restored, so a
    /// reconnect or a fault can never be overwritten by stale locals. The
    /// `select!` yields an owned [`Tick`] because the frame future borrows
    /// `self`; all state mutation happens after it resolves.
    async fn run_loop(&mut self, mut cmd_rx: mpsc::Receiver<Command>) {
        loop {
            // ── Phase 1: ensure a live session ────────────────────────────
            if self.read.is_none() || self.write.is_none() {
                let is_first = self.generation == 0;
                match self.connect_and_sync(&mut cmd_rx).await {
                    Ok(()) => {
                        if is_first {
                            // Tell connect_with the session is really up.
                            if let Some(tx) = self.first_connect.take() {
                                let _ = tx.send(Ok(()));
                            }
                        }
                        // Flush frames queued during connect (the
                        // replayed handshake pushes may have queued
                        // auto-ACKs — they must not wait for the next
                        // select! tick). A flush failure has already
                        // faulted the session (socket dropped); the
                        // loop's post-iteration check reconnects.
                        let _ = self.drain_outbound().await;
                    }
                    Err(e) => {
                        if is_first {
                            // First connect never succeeded: report the
                            // *real* reason to connect_with and
                            // die instead of lurking as an orphan retry
                            // loop.
                            log::warn!("first connect failed: {e}; session actor exiting");
                            if let Some(tx) = self.first_connect.take() {
                                let _ = tx.send(Err(e));
                            }
                            return;
                        }
                        log::warn!("connect failed: {e}");
                        if !self.cfg.auto_reconnect {
                            return;
                        }
                        if !self.retry_backoff(&mut cmd_rx).await {
                            return;
                        }
                        continue;
                    }
                }
            }

            // ── Phase 2: steady state ─────────────────────────────────────
            let tick = tokio::select! {
                cmd = cmd_rx.recv() => Tick::Cmd(cmd),
                frame = self.next_frame() => Tick::Frame(frame),
            };
            let outcome = match tick {
                Tick::Cmd(Some(cmd)) => self.serve_commands(cmd, &mut cmd_rx).await,
                // All senders dropped: bounded flush, then exit.
                Tick::Cmd(None) => {
                    self.graceful_close().await;
                    LoopOutcome::Exit
                }
                Tick::Frame(Ok((header, payload))) => {
                    if let Some(ack) = self.handle_frame(header, payload) {
                        // Queue with the other outbound frames; the
                        // post-iteration drain flushes them in order.
                        let (tx, _rx) = oneshot::channel();
                        self.out_queue.push_back(PendingFrame {
                            bytes: ack,
                            reply: tx,
                            coalesce: None,
                        });
                    }
                    LoopOutcome::Continue
                }
                Tick::Frame(Err(e)) => {
                    self.on_fault(e);
                    LoopOutcome::Reconnect
                }
            };

            match outcome {
                LoopOutcome::Exit => return,
                LoopOutcome::Continue => {
                    // Flush pending writes after every iteration (commands
                    // may have queued frames; a fired write deadline resumes
                    // here). A drain fault has already failed the session;
                    // the check below turns it into a reconnect.
                    let _ = self.drain_outbound().await;
                    // A command that faulted the session (write deadline,
                    // IO error) would otherwise reconnect at once in
                    // phase 1 — give it the same backoff treatment as the
                    // frame-error path below, so a flapping server cannot
                    // spin the actor at full speed.
                    if self.read.is_none() || self.write.is_none() {
                        if !self.cfg.auto_reconnect {
                            return;
                        }
                        if !self.retry_backoff(&mut cmd_rx).await {
                            return;
                        }
                    }
                }
                LoopOutcome::Reconnect => {
                    // A fault drops the session; reconnecting is the
                    // actor's decision and obeys the same `auto_reconnect`
                    // gate as a failed connect — an explicit "no
                    // auto-reconnect" config must not silently reconnect.
                    if !self.cfg.auto_reconnect {
                        return;
                    }
                    // Wait out the backoff before retrying: a server that
                    // accepts and immediately drops the connection would
                    // otherwise turn connect → fault → reconnect into a
                    // full-speed loop (each cycle with a full handshake,
                    // cache wipe and snapshot publication).
                    if !self.retry_backoff(&mut cmd_rx).await {
                        return;
                    }
                }
            }
        }
    }

    /// Credit stability to the retry interval: once the current session
    /// has stayed connected for [`BACKOFF_RESET_AFTER`], the interval
    /// goes back to [`BACKOFF_MIN`] — a fault after a long stable run
    /// must not inherit an elevated interval from an earlier flapping
    /// episode.
    fn settle_backoff(&mut self, now: std::time::Instant) {
        if let Some(connected_at) = self.connected_at {
            if now.duration_since(connected_at) >= BACKOFF_RESET_AFTER {
                self.backoff = BACKOFF_MIN;
                self.connected_at = None;
            }
        }
    }

    /// Wait out the current backoff while still serving the command
    /// channel. Returns `false` when the actor must exit: every handle
    /// dropped (there is nobody left to serve — retrying a dead server
    /// forever would violate "the session never outlives its handles")
    /// or a command asked to exit. Commands arriving during the wait are
    /// served normally (they fail honestly: there is no socket yet).
    async fn wait_backoff(&mut self, cmd_rx: &mut mpsc::Receiver<Command>) -> bool {
        let backoff = tokio::time::sleep(jittered_backoff(self.backoff));
        tokio::pin!(backoff);
        loop {
            tokio::select! {
                _ = &mut backoff => return true,
                cmd = cmd_rx.recv() => match cmd {
                    None => return false,
                    Some(cmd) => {
                        if let LoopOutcome::Exit = self.serve_commands(cmd, cmd_rx).await {
                            return false;
                        }
                    }
                },
            }
        }
    }

    /// The whole backoff procedure before a retry: credit stability,
    /// sleep out the jittered interval, then double for the next round
    /// (capped at [`BACKOFF_MAX`]). Returns `false` when the actor must
    /// exit instead of retrying.
    async fn retry_backoff(&mut self, cmd_rx: &mut mpsc::Receiver<Command>) -> bool {
        self.settle_backoff(std::time::Instant::now());
        if !self.wait_backoff(cmd_rx).await {
            return false;
        }
        self.backoff = (self.backoff * 2).min(BACKOFF_MAX);
        true
    }

    /// Read the next inbound frame through the persistent framer.
    ///
    /// The framer's partial state lives in `self`, so dropping the returned
    /// future (a `select!` branch won) loses nothing.
    ///
    /// This is the *single* counting point for post-handshake inbound
    /// traffic: every loop (steady state, request wait, descriptor
    /// batch, envelope drain) reads through here. The handshake counts
    /// its own reads and writes (see [`handshake::run_handshake`]).
    async fn next_frame(&mut self) -> Result<(Header, Vec<u8>), Error> {
        let Self { framer, read, .. } = self;
        let read = read
            .as_mut()
            .ok_or(Error::Session(SessionFault::Shutdown))?;
        let (header, body) = framer.next_frame(read).await?;
        self.shared.stats.bytes_rx.fetch_add(
            header.packet_size as u64 + HEADER_SIZE as u64,
            Ordering::Relaxed,
        );
        Ok((header, body))
    }

    /// Enable TCP keepalive on a freshly connected stream.
    ///
    /// tokio doesn't expose `SO_KEEPALIVE`, so the stream makes a short
    /// round trip through `std::net::TcpStream` and socket2 (which
    /// encapsulates the `setsockopt` call — no `unsafe` in this crate).
    /// OS default probe timings apply; the timing knobs would need
    /// socket2's `all` feature plus per-platform `cfg` mirrors, which
    /// isn't worth the portability burden for a localhost-oriented SDK.
    ///
    /// Callers must set `TCP_NODELAY` *after* this: the stream's trip
    /// through `std::net::TcpStream`/socket2 can reset other socket
    /// options, so a NODELAY set before the keepalive call may be lost.
    fn enable_keepalive(stream: TcpStream) -> Result<TcpStream, Error> {
        let std_stream = stream.into_std()?;
        let socket = socket2::Socket::from(std_stream);
        socket.set_keepalive(true)?;
        let std_stream: std::net::TcpStream = socket.into();
        Ok(TcpStream::from_std(std_stream)?)
    }

    /// Connect, handshake, sync IDs, publish snapshot.
    ///
    /// There is no separate total budget: every phase carries its own
    /// deadline — TCP connect (`connect_timeout`), handshake
    /// (`handshake_timeout`), ID refresh and any single request
    /// (`request_timeout`), descriptor batches (`batch_timeout` total +
    /// `request_timeout` idle) and every write including the drains on
    /// this path (`write_timeout` per write, `drain_timeout` total) —
    /// so the whole connect is bounded by the sum of those.
    ///
    /// `cmd_rx` is threaded into the request waits so commands keep
    /// being served (write-only ones immediately, the rest deferred)
    /// while the connect's descriptor phases run.
    async fn connect_and_sync(
        &mut self,
        cmd_rx: &mut mpsc::Receiver<Command>,
    ) -> Result<(), Error> {
        // Frames queued while the previous session was down (during
        // backoff, or between a fault and this call) target the *old*
        // session and its DeviceId assignments, which a reconnect may
        // reassign. Drain them with an honest error instead of flushing
        // stale writes into the new socket.
        self.drain_queues_error(Error::Session(SessionFault::Reconnecting));
        // Every connect step is deadline-bounded — a server that
        // accepts the TCP connection and then goes silent must not hang the
        // actor (and `connect_with`) forever.
        let stream = match tokio::time::timeout(
            self.cfg.connect_timeout,
            TcpStream::connect(self.cfg.addr.as_str()),
        )
        .await
        {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => return Err(Error::Io(e)),
            Err(_) => {
                return Err(Error::Timeout {
                    op: Op::Connect,
                    after: self.cfg.connect_timeout,
                })
            }
        };
        // Keepalive first, NODELAY second — the std round-trip
        // inside enable_keepalive can reset other socket options.
        let stream = Self::enable_keepalive(stream)?;
        stream.set_nodelay(true)?;
        let (read, write) = stream.into_split();
        let mut read = read;
        let mut write = write;

        // New socket ⇒ new stream: any partial frame state is stale.
        self.framer.reset();

        let (flags, skipped) = match tokio::time::timeout(
            self.cfg.handshake_timeout,
            handshake::run_handshake(
                &mut read,
                &mut write,
                &self.cfg.client_name,
                self.cfg.client_flags,
                self.cfg.max_frame_size,
                &self.shared.stats,
            ),
        )
        .await
        {
            Ok(r) => r?,
            Err(_) => {
                return Err(Error::Timeout {
                    op: Op::Handshake,
                    after: self.cfg.handshake_timeout,
                })
            }
        };
        self.server_flags = flags;
        self.generation += 1;
        self.shared.stats.connects.fetch_add(1, Ordering::Relaxed);

        self.read = Some(read);
        self.write = Some(write);

        // Per-ID state is invalidated: a new session may reassign IDs.
        // `retired` (fingerprint-keyed) survives on purpose — the
        // descriptors describe physical devices, which a reconnect
        // does not invalidate.
        self.cache.clear();
        self.fingerprints.clear();
        self.colors.clear();
        self.pending_mode.clear();
        self.freshness.clear();
        self.reset_outbound();

        // Frames the handshake had to skip (server pushes that
        // arrived mid-negotiation — SetServerName, a device-list update,
        // even a ProfileAboutToLoad awaiting our auto-ACK) are replayed
        // through the normal event path instead of being dropped forever.
        // Queued auto-ACKs flush with the regular drain.
        for (header, body) in skipped {
            if let Some(ack) = self.handle_frame(header, body) {
                let (tx, _rx) = oneshot::channel();
                self.out_queue.push_back(PendingFrame {
                    bytes: ack,
                    reply: tx,
                    coalesce: None,
                });
            }
        }

        self.refresh_ids_internal(cmd_rx).await?;

        // Download every missing descriptor before the session is
        // usable. Without this the cache is empty right after connect and
        // the first geometry-dependent call (set_leds, set_mode, …)
        // would pay a lazy fetch of its own; the handle side also reads
        // LED counts from the snapshot. A per-device fetch failure is
        // not fatal: the device falls back to lazy fetching
        // (`ensure_descriptor`); only a session fault aborts the connect.
        let failed = self.fetch_missing_descriptors(cmd_rx).await?;
        for (id, e) in &failed {
            log::warn!("connect: descriptor fetch failed for {id:?}: {e}");
        }

        self.publish_snapshot();
        // Deliberately *not* resetting the retry interval here: a server
        // that accepts and immediately drops the connection would
        // otherwise keep the actor retrying at the minimum interval
        // forever. The interval returns to [`BACKOFF_MIN`] only after
        // [`BACKOFF_RESET_AFTER`] of stability (`settle_backoff`).
        self.connected_at = Some(std::time::Instant::now());
        Ok(())
    }

    /// Record a session fault: drop the socket, count stats, fail waiters.
    fn on_fault(&mut self, e: Error) {
        let fault = match &e {
            Error::Session(f) => f.clone_fault(),
            other => {
                log::error!("non-fault error in actor loop: {other}");
                return;
            }
        };
        log::warn!("session fault: {fault}");
        fault_cell(&self.shared.stats.faults, &fault).fetch_add(1, Ordering::Relaxed);
        // Fail everything already dequeued into `out_buf` *with the
        // fault* — dropping those senders would leave their callers
        // waiting on a dead oneshot.
        self.fail_outbound(Error::Session(fault.clone_fault()));
        self.reset_outbound();
        self.read = None;
        self.write = None;
        // Fail queued senders — their frames never landed.
        self.drain_queues_error(Error::Session(fault));
        // Stability credit belongs to the session that just died, not
        // to the reconnect episode: a long failing streak must keep
        // growing the backoff instead of resetting it (settle_backoff
        // would see the stale connect timestamp).
        self.connected_at = None;
    }

    /// Fail and clear every queued outbound frame (LED frames included
    /// — they share the queue) with `e`. Their callers get the error;
    /// nothing is flushed to a socket they were not meant for.
    fn drain_queues_error(&mut self, e: Error) {
        while let Some(frame) = self.out_queue.pop_front() {
            let _ = frame.reply.send(Err(e.clone_err()));
        }
    }

    /// Handle one command, then every command deferred behind it.
    ///
    /// An inline request keeps serving write-only commands while it
    /// waits and parks the rest in `deferred`; this loop drains that
    /// queue in arrival order, so the main loop's next select always
    /// starts with an empty deferred queue.
    async fn serve_commands(
        &mut self,
        cmd: Command,
        cmd_rx: &mut mpsc::Receiver<Command>,
    ) -> LoopOutcome {
        let mut outcome = self.handle_command(cmd, cmd_rx).await;
        while !matches!(outcome, LoopOutcome::Exit) {
            match self.deferred.pop_front() {
                Some(cmd) => outcome = self.handle_command(cmd, cmd_rx).await,
                None => break,
            }
        }
        outcome
    }

    /// Handle one command from a `Client` handle.
    ///
    /// Mutates `self` in place — the socket halves are never taken out, so
    /// a [`Command::Reconnect`] or an internal fault cannot be overwritten
    /// by stale locals. `cmd_rx` is threaded into the request waits: a
    /// command that arrives while a reply is pending is either served
    /// right away (write-only) or deferred for [`serve_commands`].
    async fn handle_command(
        &mut self,
        cmd: Command,
        cmd_rx: &mut mpsc::Receiver<Command>,
    ) -> LoopOutcome {
        match cmd {
            // Write-only commands are served inline; the request waits
            // keep polling the command channel and hand them the same
            // treatment. `Command::is_write_only` is the single source
            // of truth for the category — no mirrored list here.
            c if c.is_write_only() => {
                self.handle_write_command(c);
            }

            Command::Request {
                packet,
                device,
                payload,
                reply,
            } => {
                let result = self.request_on_wire(packet, device, &payload, cmd_rx).await;
                let _ = reply.send(result);
            }

            Command::ControllerData { device, reply } => {
                let result = self.fetch_controller_data(device, cmd_rx).await;
                // Reply boundary: the snapshot must reflect the cached
                // descriptor by the time the caller observes the reply.
                // The fetch only fails without caching anything (fault,
                // unparseable reply), so a failed fetch needs no swap.
                if result.is_ok() {
                    self.publish_snapshot();
                }
                let _ = reply.send(result);
            }

            Command::ControllerDataBatch { devices, reply } => {
                let result = self.fetch_controller_data_batch(&devices, cmd_rx).await;
                // Reply boundary, same as `ControllerData`: one swap for
                // the whole batch instead of one per cached descriptor.
                if result.is_ok() {
                    self.publish_snapshot();
                }
                let _ = reply.send(result);
            }

            Command::FindFingerprint { fp, reply } => {
                // Pure in-memory query against the actor's fingerprint
                // mirror — no wire round trip, no snapshot swap.
                let ids = self.find_fingerprint_ids(&fp);
                let _ = reply.send(ids);
            }

            Command::RefreshDeviceIds { reply } => {
                // The refresh backfills descriptors, but per-device
                // failures are part of the report, not an error: the
                // session stays healthy and lazy fetching covers the
                // rest. Only a session fault fails the command.
                let r = match self.refresh_ids_internal(cmd_rx).await {
                    Ok(()) => self
                        .fetch_missing_descriptors(cmd_rx)
                        .await
                        .map(|failed| RefreshReport { failed }),
                    Err(e) => Err(e),
                };
                self.publish_snapshot();
                let _ = reply.send(r);
            }

            Command::Resync { reply } => {
                let r = self.resync_internal(cmd_rx).await;
                self.publish_snapshot();
                let _ = reply.send(r);
            }

            Command::Reconnect { reply } => {
                // A planned reconnect is not a shutdown: queued work
                // fails as Reconnecting and the shutdown counter stays
                // untouched.
                self.on_fault(Error::Session(SessionFault::Reconnecting));
                self.cache.clear();
                self.fingerprints.clear();
                self.colors.clear();
                self.freshness.clear();
                self.ids.clear();
                let r = self.connect_and_sync(cmd_rx).await;
                let _ = reply.send(r);
            }

            Command::Close { reply } => {
                // Bounded flush, then actually exit (the old code
                // answered Ok and kept the session alive forever).
                self.graceful_close().await;
                let _ = reply.send(Ok(()));
                return LoopOutcome::Exit;
            }

            // Exhaustiveness scaffolding: the guard above already
            // routed every write-only command, so these arms are dead
            // on every consistent edit. They are listed (and route to
            // the *same* handler, never `unreachable!`) so a new
            // variant fails the compile until it is classified here or
            // in `is_write_only` — and so a future edit that desyncs
            // the two handles the command correctly instead of
            // panicking the actor task: a panic unwinds past `run()`'s
            // terminal announcement, and event subscribers would hang
            // forever on a session that is already gone.
            Command::SetLeds { .. }
            | Command::SetZoneLeds { .. }
            | Command::SetSingleLed { .. }
            | Command::SendControl { .. }
            | Command::Rescan { .. } => self.handle_write_command(cmd),
        }
        LoopOutcome::Continue
    }

    /// Serve a write-only command: validate, queue the frame(s), never
    /// wait for a wire reply — safe to call while another request is in
    /// flight (the actor's reply waits use this to keep LED animations
    /// flowing behind a slow server).
    fn handle_write_command(&mut self, cmd: Command) {
        match cmd {
            Command::SetLeds {
                device,
                payload,
                reply,
            } => {
                // The color count lives in the payload itself — the
                // UpdateLeds wire format is `u32 data_size`, `u16
                // num_colors`, colors, and the inlet serializes via
                // `UpdateLeds::serialize_colors`, so the offset is
                // guaranteed. Validation stays authoritative in the actor.
                let Some(count_bytes) = payload.get(4..6) else {
                    let _ = reply.send(Err(Error::Protocol(
                        crate::error::ProtocolError::UnexpectedEof {
                            needed: 6,
                            got: payload.len(),
                        },
                    )));
                    return;
                };
                let count = u16::from_le_bytes([count_bytes[0], count_bytes[1]]) as usize;
                if let Err(e) = self.validate_write(device, Target::AllLeds, Some(count)) {
                    let _ = reply.send(Err(e));
                    return;
                }
                // The frame is queued but not yet confirmed — the
                // cached colors are about to diverge from the server
                // state. PendingWrite keeps the layout usable (see
                // `Freshness`); the UPDATELEDS echo (apply_event)
                // confirms it. Not published: both Confirmed and
                // PendingWrite are usable, and high-FPS loops must not
                // pay a snapshot swap per frame.
                self.freshness.insert(device, Freshness::PendingWrite);
                let bytes = led_frame_bytes(PacketId::UpdateLeds, device, payload);
                self.push_out_frame(PendingFrame {
                    bytes,
                    reply,
                    coalesce: Some((device, LedSlot::All)),
                });
            }

            Command::SetZoneLeds {
                device,
                zone_idx,
                color_count,
                payload,
                reply,
            } => {
                // Validation stays authoritative in the actor: the
                // inlet only guaranteed a fresh descriptor, the cache
                // may have moved on since. The frame size is bounded
                // by the u16 color counter, far below the wire limit.
                if let Err(e) =
                    self.validate_write(device, Target::Zone(zone_idx), Some(color_count))
                {
                    let _ = reply.send(Err(e));
                    return;
                }
                let bytes = led_frame_bytes(PacketId::UpdateZoneLeds, device, payload);
                self.push_out_frame(PendingFrame {
                    bytes,
                    reply,
                    coalesce: Some((device, LedSlot::Zone(zone_idx))),
                });
            }

            Command::SetSingleLed {
                device,
                led_idx,
                payload,
                reply,
            } => {
                if let Err(e) = self.validate_write(device, Target::SingleLed(led_idx), None) {
                    let _ = reply.send(Err(e));
                    return;
                }
                let bytes = led_frame_bytes(PacketId::UpdateSingleLed, device, payload);
                self.push_out_frame(PendingFrame {
                    bytes,
                    reply,
                    coalesce: Some((device, LedSlot::Led(led_idx))),
                });
            }

            Command::SendControl {
                packet,
                device,
                payload,
                target,
                reply,
            } => {
                if let Some((t, count)) = target {
                    if let Err(e) = self.validate_write(device, t, count) {
                        let _ = reply.send(Err(e));
                        return;
                    }
                }
                // Reject oversized payloads before they hit the queue
                // (the old code only checked the u32 conversion and
                // reported a bogus ColorCount error on overflow).
                let size = match framing::check_frame_size(payload.len()) {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = reply.send(Err(e));
                        return;
                    }
                };
                let header = Header::new(packet, device, size);
                let mut bytes = Vec::with_capacity(HEADER_SIZE + payload.len());
                bytes.extend_from_slice(&header.serialize());
                bytes.extend_from_slice(&payload);
                // Mode/config/admin frames are never superseded: every
                // one of them matters, so no coalescing key.
                self.out_queue.push_back(PendingFrame {
                    bytes,
                    reply,
                    coalesce: None,
                });
                // Remember the requested mode so the Ack can patch
                // the cached `active_mode` (a silent server that never
                // pushes a descriptor update would otherwise leave the
                // snapshot reporting the old mode forever). Queued,
                // not stored: back-to-back switches are distinct
                // in-flight requests answered in FIFO order.
                if packet == PacketId::UpdateMode {
                    if let Some((Target::Mode(idx), _)) = target {
                        self.pending_mode.entry(device).or_default().push_back(idx);
                    }
                }
                // Cache-mutating packets (resize/configure/…) change
                // the server-side structure; mark the descriptor Stale
                // before the write lands. A stock OpenRGB server then
                // pushes the new full descriptor via its update signal,
                // which clears the mark on arrival; if nothing signals
                // (silent server, or a write the server ignores), the
                // next layout-dependent call re-fetches and
                // self-heals. Either way a wrong-sized packet is never
                // sent on the strength of a possibly-wrong cache.
                //
                // `SetCustomMode` doesn't change geometry, but it
                // *replaces the mode list* server-side — the cached
                // modes (and `active_mode`) no longer describe reality,
                // so the descriptor earns the same Stale treatment.
                if packet.mutates_cache() || packet == PacketId::SetCustomMode {
                    self.freshness.insert(device, Freshness::Stale);
                    self.publish_snapshot();
                }
            }

            Command::Rescan { reply } => {
                // Fire-and-forget: queue the packet; the server's detection
                // events arrive through the normal event path.
                let header = Header::new(PacketId::RequestRescanDevices, DeviceId(0), 0);
                let mut bytes = Vec::with_capacity(HEADER_SIZE);
                bytes.extend_from_slice(&header.serialize());
                self.out_queue.push_back(PendingFrame {
                    bytes,
                    reply,
                    coalesce: None,
                });
            }

            // The callers filter with `Command::is_write_only`; the
            // request-type variants never reach here. They are listed
            // explicitly so the match stays exhaustive — a new variant
            // then becomes a compile error instead of a runtime panic
            // in the actor task, where a panic would skip the terminal
            // announcement and leave event subscribers hanging.
            Command::Request { .. }
            | Command::ControllerData { .. }
            | Command::ControllerDataBatch { .. }
            | Command::FindFingerprint { .. }
            | Command::RefreshDeviceIds { .. }
            | Command::Resync { .. }
            | Command::Reconnect { .. }
            | Command::Close { .. } => {
                unreachable!("handle_write_command got a non-write-only command")
            }
        }
    }

    /// Queue an outbound frame, coalescing LED frames by
    /// (device, target): a newer frame for the same target replaces
    /// the queued older one **in place** — latest-wins — so a slow
    /// peer never sees a backlog of stale frames for one target, and
    /// the caller's relative position among queued frames survives
    /// (frames for *different* targets keep their call order).
    ///
    /// The evicted caller's reply must still resolve — dropping the
    /// sender would leave it parked on a dead oneshot, surfacing as a
    /// bogus session shutdown. `Ok` is honest here: the device is
    /// about to receive an even newer state.
    fn push_out_frame(&mut self, frame: PendingFrame) {
        if let Some(key) = frame.coalesce {
            if let Some(pos) = self.out_queue.iter().position(|f| f.coalesce == Some(key)) {
                let evicted = std::mem::replace(&mut self.out_queue[pos], frame);
                let _ = evicted.reply.send(Ok(()));
                self.shared
                    .stats
                    .frames_coalesced
                    .fetch_add(1, Ordering::Relaxed);
                return;
            }
        }
        self.out_queue.push_back(frame);
    }

    /// Validate a write against the device list and the cached geometry.
    fn validate_write(
        &self,
        device: DeviceId,
        target: Target,
        color_count: Option<usize>,
    ) -> Result<(), Error> {
        // A write to a device the server never listed is always wrong —
        // even CustomMode, which needs no geometry.
        if !self.ids.contains(&device) {
            return Err(Error::Validation(ValidationError::NoSuchDevice(device)));
        }
        if matches!(target, Target::CustomMode) {
            return Ok(());
        }
        // The geometry may have changed server-side (resize/config/…)
        // and the cache has not been re-fetched yet — refuse instead of
        // validating against a possibly wrong layout. The handle side
        // re-fetches on Stale (`ensure_descriptor`), so this is a
        // backstop for direct `send_control` callers.
        if self.freshness.get(&device) == Some(&Freshness::Stale) {
            return Err(Error::Validation(ValidationError::LayoutUnavailable(
                device,
            )));
        }
        let controller = self.cache.get(&device).map(Arc::clone);
        validate(device, controller.as_deref(), target, color_count).map_err(Error::Validation)
    }

    /// Graceful close: bounded write flush, then drop the socket.
    async fn graceful_close(&mut self) {
        // Give pending writes one bounded chance to land — the budget
        // is the configured close budget, not a hardcoded constant, so
        // a slow-but-alive socket gets the window the user asked for.
        // (A wedged socket faults the session earlier via
        // `write_timeout`/`drain_timeout`, which clears the queue and
        // ends the flush.)
        let deadline = tokio::time::sleep(self.cfg.close_timeout);
        tokio::pin!(deadline);
        loop {
            if self.out_queue.is_empty() && self.out_off >= self.out_buf.len() {
                break;
            }
            tokio::select! {
                _ = &mut deadline => {
                    log::debug!("close: write flush timed out; dropping socket");
                    break;
                }
                _ = self.drain_outbound() => {}
            }
        }
        // Anything still queued after the flush deadline never landed:
        // fail those senders explicitly — dropping them would surface
        // as a bare RecvError with no cause.
        self.drain_queues_error(Error::Session(SessionFault::Shutdown));
        self.fail_outbound(Error::Session(SessionFault::Shutdown));
        self.reset_outbound();
        self.read = None;
        self.write = None;
    }
}

/// What the steady-state select produced (owned, so `self` is free to
/// mutate while the handler runs).
enum Tick {
    /// A command arrived (`None` = all senders dropped).
    Cmd(Option<Command>),
    /// An inbound frame was read (or the read failed).
    Frame(Result<(Header, Vec<u8>), Error>),
}

/// What the steady-state select decided to do next.
enum LoopOutcome {
    /// Keep going with the same session.
    Continue,
    /// Session died; reconnect.
    Reconnect,
    /// Exit the loop.
    Exit,
}

/// Parse an `Ack` packet payload: u32 acked_packet_id + u32 status.
/// `None` when the payload is not in that shape (the packet is then routed
/// through the normal event path, which logs the parse failure).
fn parse_ack_pair(payload: &[u8]) -> Option<(u32, u32)> {
    if payload.len() != 8 {
        return None;
    }
    let mut r = ByteReader::new(payload);
    let acked = r.read_u32().ok()?;
    let status = r.read_u32().ok()?;
    Some((acked, status))
}

/// Build the auto-ACK frame for a received packet.
///
/// Wire format (mirrors [`crate::events::parse_ack`]): `u32 acked_packet_id`
/// followed by `u32 status`, where `0` means success. An empty Ack (the old
/// behaviour) is a protocol violation — the peer reads two `u32`s and would
/// run past the packet — so the payload is always 8 bytes.
fn auto_ack_bytes(acked: PacketId, device: DeviceId) -> Vec<u8> {
    let mut w = ByteWriter::with_capacity(8);
    w.write_u32(acked.as_raw());
    w.write_u32(0); // status: ok
    let payload = w.into_bytes();
    let mut bytes = Vec::with_capacity(crate::protocol::HEADER_SIZE + payload.len());
    bytes.extend_from_slice(&Header::new(PacketId::Ack, device, payload.len() as u32).serialize());
    bytes.extend_from_slice(&payload);
    bytes
}

mod outbound;
mod state;
mod sync;
mod wire;

#[cfg(test)]
mod tests;
