//! The session actor: one task owning the socket and all mutable state.
//!
//! # Loop shape
//!
//! - **Connecting** — TCP connect + handshake + `RequestControllerCount`.
//!   A failed *first* connect exits the actor (the handle side observes
//!   `dead` and reports the failure — no orphan retry loops); later
//!   failures retry with exponential backoff when `auto_reconnect`.
//! - **Steady state** — one `tokio::select!` over:
//!   - commands from `Client` handles (mpsc),
//!   - incoming frames (read half, via the persistent [`Framer`]).
//!
//! The socket halves and the framer live in the actor struct for the whole
//! loop: nothing is taken out and restored, so a reconnect or fault can
//! never be overwritten by stale locals, and a `select!` cancellation
//! mid-frame loses no socket bytes.
//!
//! Requests are handled *inline* inside command processing (the actor is
//! the only writer, so there is no re-entrancy: while a command runs, no
//! other command starts). Commands are therefore serialized — but *within*
//! a command, descriptor fetches pipeline (audit v3 §1.1):
//! [`Actor::fetch_controller_data_batch`] puts every request on the wire
//! before awaiting the first reply. Reply matching stays unambiguous
//! because each in-flight request within a batch is unique by
//! (packet_id, device_id) — the same key the server echoes in its reply
//! header.
//!
//! A request timeout (an *idle* deadline for batches, reset per received
//! frame) is a [`SessionFault`] — the session is dropped and
//! re-established; no tombstones, no TTL, no `reset_tombstones`.
//!
//! # Design notes (considered, deferred)
//!
//! Audit v3 §1.2 proposed decomposing the actor into `Connection` /
//! `DeviceCache` / `OutboundQueue` components. Deferred deliberately:
//! the production code is ~1600 lines (the rest of the file is tests),
//! isolated unit tests without a mock server already exist
//! (`test_actor()` + golden-wire tests), and the single-owner design is
//! what makes the COW snapshot, the write deadlines and the fault
//! semantics provably simple — splitting it across components would
//! reintroduce shared-state reasoning for no measurable gain at this
//! size. Revisit if the module outgrows ~2500 production lines.
//!
//! # Write model
//!
//! Writes are deadline-bounded: a fired write deadline is a
//! [`SessionFault::WriteTimeout`] — the kernel may have accepted part of
//! the frame, so delivered bytes cannot be un-sent and silently retrying
//! them would duplicate side effects (FLASH ops). The fault fails every
//! queued reply and the actor reconnects (audit A1). LED frames coalesce
//! latest-wins per device; control frames are FIFO and never dropped.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::consts::client_flag;
use crate::events::{parse_event, AckStatus, Event};
use crate::fingerprint::{DeviceChanges, DeviceFingerprint};
use crate::protocol::packets::ControllerData;
use crate::protocol::{
    write_packet_vectored, ByteReader, ByteWriter, ControllerList, DeviceId, Header, PacketId,
};
use crate::session::addr::Addr;
use crate::session::errors::{Error, Op, SessionFault, ValidationError};
use crate::session::framing::{self, Framer};
use crate::session::handshake;
use crate::session::snapshot::{Freshness, Snapshot};
use crate::session::validation::{validate, Target};

/// Default event broadcast capacity.
const DEFAULT_EVENT_CAPACITY: usize = 1024;

/// Default command-channel capacity (audit A8).
const DEFAULT_COMMAND_CAPACITY: usize = 256;

/// Reconnect backoff bounds.
const BACKOFF_MIN: Duration = Duration::from_millis(250);
const BACKOFF_MAX: Duration = Duration::from_secs(8);

/// Configuration for a session.
#[derive(Debug, Clone)]
pub struct SessionConfig {
    /// Server address (audit A9: accepts `&str`, `String` or
    /// [`std::net::SocketAddr`] via `Into`). Re-resolved on every
    /// (re)connect, so DNS changes are picked up without rebuilding the
    /// config.
    pub addr: Addr,
    /// Client name shown in the OpenRGB UI.
    pub client_name: String,
    /// Client capability flags sent in `SetClientFlags` during the
    /// handshake (audit A9). Defaults to
    /// [`client_flag::DEFAULT`](crate::consts::client_flag::DEFAULT):
    /// every supported API + `REQUEST_LOCAL_CLIENT`. Narrowing the
    /// set disables the corresponding server APIs; clearing
    /// `REQUEST_LOCAL_CLIENT` makes OpenRGB never grant `LOCAL_CLIENT`,
    /// so profile/settings writes fail fast with
    /// [`ValidationError::NotLocalClient`](crate::session::ValidationError::NotLocalClient).
    pub client_flags: u32,
    /// Deadline for the TCP connect attempt (audit C7: a server that
    /// accepts but never answers must not hang the actor forever).
    pub connect_timeout: Duration,
    /// Total budget for the whole handshake (negotiation + client name +
    /// client/server flags).
    pub handshake_timeout: Duration,
    /// Per-request reply deadline.
    pub request_timeout: Duration,
    /// Per-drain write deadline. Expiry is a *session fault*
    /// ([`SessionFault::WriteTimeout`](crate::session::SessionFault::WriteTimeout)):
    /// the kernel may have taken part of the frame, so "not delivered"
    /// cannot be claimed and silently retrying would duplicate side
    /// effects (audit A1).
    pub write_timeout: Duration,
    /// Broadcast capacity for event notifications.
    pub event_capacity: usize,
    /// Command-channel capacity (audit A8). The channel is bounded: a
    /// slow or busy actor applies backpressure to senders instead of
    /// accumulating commands without limit. LED frames still coalesce
    /// latest-wins inside the actor.
    pub command_capacity: usize,
    /// Automatically reconnect after a session fault.
    pub auto_reconnect: bool,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            addr: Addr::new("127.0.0.1:6742"),
            client_name: "openrgb-v6".to_string(),
            client_flags: client_flag::DEFAULT,
            connect_timeout: Duration::from_secs(5),
            handshake_timeout: Duration::from_secs(10),
            request_timeout: Duration::from_secs(5),
            write_timeout: Duration::from_secs(5),
            event_capacity: DEFAULT_EVENT_CAPACITY,
            command_capacity: DEFAULT_COMMAND_CAPACITY,
            auto_reconnect: true,
        }
    }
}

/// Commands sent from `Client` handles to the actor.
#[derive(Debug)]
pub enum Command {
    /// LED update (validated; latest-wins coalescing in the outbound buffer).
    SetLeds {
        /// Target device.
        device: DeviceId,
        /// Pre-serialized `UpdateLeds` payload (`u32 data_size`, `u16
        /// num_colors`, colors). F2: the inlet serializes once, so the
        /// drain pass is a pure memcpy and the queue never holds a
        /// `Vec<Color>`.
        payload: Vec<u8>,
        /// Resolves once the frame is accepted by the kernel (or the frame
        /// was coalesced away — then it resolves `Ok(())` immediately).
        reply: oneshot::Sender<Result<(), Error>>,
    },

    /// Send one control packet (mode/config/profile/...), optionally
    /// validated against cached geometry.
    SendControl {
        /// Packet to send.
        packet: PacketId,
        /// Target device.
        device: DeviceId,
        /// Serialized payload.
        payload: Vec<u8>,
        /// Geometry check to run before anything is serialized.
        target: Option<(Target, Option<usize>)>,
        /// Resolves once the frame is accepted by the kernel.
        reply: oneshot::Sender<Result<(), Error>>,
    },

    /// Request-and-reply: send a packet, wait for its response payload.
    Request {
        /// Packet to send.
        packet: PacketId,
        /// Target device.
        device: DeviceId,
        /// Serialized payload.
        payload: Vec<u8>,
        /// Resolves with the reply payload.
        reply: oneshot::Sender<Result<Vec<u8>, Error>>,
    },

    /// Fetch a controller descriptor (wire fetch + cache update).
    ControllerData {
        /// Target device.
        device: DeviceId,
        /// Resolves with the descriptor.
        reply: oneshot::Sender<Result<Arc<ControllerData>, Error>>,
    },

    /// Pipelined descriptor fetch (audit v3 §1.1): every request goes on
    /// the wire *before* the first reply is awaited, so a batch of N
    /// devices costs ~1×RTT instead of N sequential round trips.
    ControllerDataBatch {
        /// Devices to fetch (duplicates are harmless — the second reply
        /// for a device is routed through the event path).
        devices: Vec<DeviceId>,
        /// Resolves with the batch outcome: healthy devices are cached;
        /// per-device parse/rejection problems surface as the first error
        /// (the session stays healthy for those), session faults abort.
        reply: oneshot::Sender<Result<(), Error>>,
    },

    /// Refresh the device list from the server.
    RefreshDeviceIds {
        /// Resolves when done.
        reply: oneshot::Sender<Result<(), Error>>,
    },

    /// Resync: refresh IDs and re-fetch descriptors; report the changes.
    Resync {
        /// Resolves with the change set.
        reply: oneshot::Sender<Result<DeviceChanges, Error>>,
    },

    /// Ask the server to rescan devices (`RequestRescanDevices`).
    ///
    /// Asynchronous: detection results arrive later as
    /// `DetectionStarted`/`DetectionProgress`/`DetectionComplete` events;
    /// call [`resync`](crate::session::Client::resync) once complete.
    Rescan {
        /// Resolves once the packet was accepted by the kernel.
        reply: oneshot::Sender<Result<(), Error>>,
    },

    /// Force a reconnect.
    Reconnect {
        /// Resolves when the new session is ready (or fails).
        reply: oneshot::Sender<Result<(), Error>>,
    },

    /// Graceful shutdown: bounded write flush, close, exit.
    Close {
        /// Resolves when the actor has exited.
        reply: oneshot::Sender<Result<(), Error>>,
    },
}

/// Shared state every `Client` handle clones cheaply.
///
/// Deliberately does *not* contain the command sender: the actor side of
/// the session must never hold `cmd_tx`, or the channel could never close
/// and dropping all `Client` handles would not stop the actor (audit C3).
/// The sender lives in [`Client`](crate::session::Client) itself.
pub struct SessionShared {
    /// Published snapshot (COW: the actor swaps the `Arc`, readers clone).
    ///
    /// `arc_swap::ArcSwap` (audit v3 §3.1/§3.2): readers do a wait-free
    /// atomic `load()` — no lock, no cache-line bouncing between readers,
    /// and no poison to ignore (the old `RwLock<Arc<Snapshot>>` needed an
    /// `unwrap_or_else(into_inner)` everywhere just to survive a panicked
    /// reader). Publication can never be silently skipped — the old
    /// try-write-and-spin dropped the update after 64 failed spins and the
    /// snapshot lagged behind.
    pub snapshot: arc_swap::ArcSwap<Snapshot>,
    /// Best-effort event notifications (semantics already applied by the actor).
    pub events: broadcast::Sender<Event>,
    /// Persistent subscription backing `Client::next_event`: created at
    /// spawn so the stream starts from the first event of the session,
    /// and shared by all `Client` handles (queue semantics — each event
    /// is delivered to exactly one caller). A caller that falls behind
    /// sees the documented [`Event::Lagged`] marker (audit A4).
    pub events_rx: tokio::sync::Mutex<broadcast::Receiver<Event>>,
    /// Set once the actor has exited (graceful close or fatal error).
    pub dead: AtomicBool,
    /// Atomic operation counters for [`Stats`].
    pub stats: Stats,
}

/// Atomic operation counters (observability without a metrics framework).
#[derive(Debug, Default)]
pub struct Stats {
    /// Successful (re)connects.
    pub reconnects: AtomicU64,
    /// Session faults, one named counter per [`SessionFault`] variant.
    pub faults: FaultStats,
    /// LED frames replaced by a newer one before being sent.
    pub frames_coalesced: AtomicU64,
    /// Bytes written to the socket.
    pub bytes_tx: AtomicU64,
    /// Bytes read from the socket.
    pub bytes_rx: AtomicU64,
}

/// Session-fault counters, one per [`SessionFault`] variant (audit D5:
/// named fields replace the old anonymous `[AtomicU64; 8]` slots).
#[derive(Debug, Default)]
pub struct FaultStats {
    /// Peer closed the connection ([`SessionFault::Eof`]).
    pub eof: AtomicU64,
    /// Bad header magic or malformed header ([`SessionFault::MalformedHeader`]).
    pub malformed_header: AtomicU64,
    /// Frame claimed a size beyond the safety limit
    /// ([`SessionFault::OversizedFrame`]).
    pub oversized_frame: AtomicU64,
    /// Write I/O error ([`SessionFault::WriteIo`]).
    pub write_io: AtomicU64,
    /// Read I/O error ([`SessionFault::ReadIo`]).
    pub read_io: AtomicU64,
    /// Request reply deadline expired ([`SessionFault::RequestTimeout`]).
    pub request_timeout: AtomicU64,
    /// Explicit shutdown ([`SessionFault::Shutdown`]).
    pub shutdown: AtomicU64,
    /// Write deadline expired ([`SessionFault::WriteTimeout`], audit A1 —
    /// a session fault, not a retry).
    pub write_timeout: AtomicU64,
}

/// Map a fault to its counter (D5: the named replacement for the old
/// positional `fault_index`).
fn fault_cell<'a>(stats: &'a FaultStats, f: &SessionFault) -> &'a AtomicU64 {
    match f {
        SessionFault::Eof => &stats.eof,
        SessionFault::MalformedHeader { .. } => &stats.malformed_header,
        SessionFault::OversizedFrame { .. } => &stats.oversized_frame,
        SessionFault::WriteIo(_) => &stats.write_io,
        SessionFault::ReadIo(_) => &stats.read_io,
        SessionFault::RequestTimeout(_) => &stats.request_timeout,
        SessionFault::Shutdown => &stats.shutdown,
        SessionFault::WriteTimeout(_) => &stats.write_timeout,
    }
}

impl Stats {
    /// Snapshot the counters.
    pub fn snapshot(&self) -> StatsSnapshot {
        StatsSnapshot {
            reconnects: self.reconnects.load(Ordering::Relaxed),
            frames_coalesced: self.frames_coalesced.load(Ordering::Relaxed),
            bytes_tx: self.bytes_tx.load(Ordering::Relaxed),
            bytes_rx: self.bytes_rx.load(Ordering::Relaxed),
            faults: FaultSnapshot {
                eof: self.faults.eof.load(Ordering::Relaxed),
                malformed_header: self.faults.malformed_header.load(Ordering::Relaxed),
                oversized_frame: self.faults.oversized_frame.load(Ordering::Relaxed),
                write_io: self.faults.write_io.load(Ordering::Relaxed),
                read_io: self.faults.read_io.load(Ordering::Relaxed),
                request_timeout: self.faults.request_timeout.load(Ordering::Relaxed),
                shutdown: self.faults.shutdown.load(Ordering::Relaxed),
                write_timeout: self.faults.write_timeout.load(Ordering::Relaxed),
            },
        }
    }
}

/// Plain-data view of the actor's atomic operation counters.
#[derive(Debug, Clone, Copy, Default)]
pub struct StatsSnapshot {
    /// Successful (re)connects.
    pub reconnects: u64,
    /// Coalesced LED frames.
    pub frames_coalesced: u64,
    /// Bytes written.
    pub bytes_tx: u64,
    /// Bytes read.
    pub bytes_rx: u64,
    /// Fault counts, named per variant (audit D5).
    pub faults: FaultSnapshot,
}

/// Plain-data view of [`FaultStats`].
#[derive(Debug, Clone, Copy, Default)]
pub struct FaultSnapshot {
    /// [`SessionFault::Eof`] count.
    pub eof: u64,
    /// [`SessionFault::MalformedHeader`] count.
    pub malformed_header: u64,
    /// [`SessionFault::OversizedFrame`] count.
    pub oversized_frame: u64,
    /// [`SessionFault::WriteIo`] count.
    pub write_io: u64,
    /// [`SessionFault::ReadIo`] count.
    pub read_io: u64,
    /// [`SessionFault::RequestTimeout`] count.
    pub request_timeout: u64,
    /// [`SessionFault::Shutdown`] count.
    pub shutdown: u64,
    /// [`SessionFault::WriteTimeout`] count.
    pub write_timeout: u64,
}

/// One pending frame in the outbound buffer.
struct PendingFrame {
    /// Fully serialized bytes (header + payload).
    bytes: Vec<u8>,
    /// Resolves the caller once the frame is fully written (or failed).
    reply: oneshot::Sender<Result<(), Error>>,
}

/// A queued LED frame: the pre-serialized wire payload + the caller's
/// reply slot (F2: no `Vec<Color>` retained, no serialization at drain).
type LedFrame = (Vec<u8>, oneshot::Sender<Result<(), Error>>);

/// The actor's mutable state.
struct Actor {
    cfg: SessionConfig,
    shared: Arc<SessionShared>,
    /// Resolves `Client::connect_with` with the *real* first-connect
    /// outcome (audit C7); taken once, on the first connect attempt.
    first_connect: Option<oneshot::Sender<Result<(), Error>>>,

    read: Option<OwnedReadHalf>,
    write: Option<OwnedWriteHalf>,
    /// Persistent frame reader: partial header/payload survive a dropped
    /// `select!` future (audit C1). Reset on every new socket.
    framer: Framer,

    /// Serialized bytes not yet accepted by the kernel.
    out_buf: Vec<u8>,
    /// How many bytes of `out_buf` the kernel has accepted.
    out_off: usize,
    /// Replies for the frames currently sitting in `out_buf`.
    out_replies: Vec<oneshot::Sender<Result<(), Error>>>,
    /// Latest-wins LED frames awaiting serialization.
    led_frames: HashMap<DeviceId, LedFrame>,
    /// FIFO control frames awaiting serialization.
    control_queue: VecDeque<PendingFrame>,

    ids: Vec<DeviceId>,
    /// Device descriptors — a `BTreeMap` mirroring
    /// [`Snapshot::controllers`](crate::Snapshot) so the published
    /// snapshot iterates in `DeviceId` order (audit A10).
    cache: BTreeMap<DeviceId, Arc<ControllerData>>,
    /// Fingerprint → IDs. Collisions (identical serials from bad firmware)
    /// keep both entries — dropping one would silently lose a device.
    fingerprints: HashMap<DeviceFingerprint, Vec<DeviceId>>,
    freshness: HashMap<DeviceId, Freshness>,
    server_flags: u32,
    generation: u64,

    /// (acked packet id, device) pairs whose *data* reply has been
    /// received but whose completion Ack has not been consumed yet
    /// (stray-Ack attribution).
    ///
    /// The server answers every v6 request with `[reply][Ack]` — the
    /// Ack going out right after the data frame, from the same thread.
    /// A wait that returns on the data frame leaves the Ack inbound;
    /// the next request of the *same* (packet_id, device) kind cannot
    /// tell the stale Ack from its own by the header alone (they are
    /// identical). The mark records "an Ack for this pair is still
    /// owed", so a wait that sees such an Ack *before* its own data
    /// reply attributes it to the previous request (the server's FIFO
    /// per-client send queue guarantees the stale Ack precedes our
    /// data) and keeps waiting instead of resolving with
    /// `EmptyAckForDataRequest`.
    ///
    /// Every Ack consumption goes through [`Actor::handle_frame`],
    /// which clears the mark — whoever reads the frame first owns it,
    /// so marks never go stale. Cleared wholesale on every (re)connect:
    /// a fresh stream cannot carry replies to this generation's
    /// requests.
    outstanding_data_acks: HashSet<(u32, DeviceId)>,

    backoff: Duration,
}

/// Spawn the session actor.
///
/// Returns the shared handle state, the command sender, and a oneshot
/// that resolves with the **real** first-connect outcome (audit C7:
/// connection refused / protocol mismatch / handshake timeout surface
/// verbatim instead of being swallowed into `Session(Shutdown)`).
///
/// The sender is deliberately **not** part of [`SessionShared`]: when the
/// last `Client` handle drops it, the actor's `recv()` returns `None` and
/// the session shuts down (audit C3).
pub fn spawn(
    cfg: SessionConfig,
) -> (
    Arc<SessionShared>,
    mpsc::Sender<Command>,
    oneshot::Receiver<Result<(), Error>>,
) {
    // A8: bounded command channel — a slow or busy actor applies
    // backpressure to senders instead of accumulating commands without
    // limit (the old unbounded channel let a 60 FPS × N-device loop
    // pile up thousands of commands during a 5s inline request).
    let (cmd_tx, cmd_rx) = mpsc::channel(cfg.command_capacity.max(1));
    let (first_tx, first_rx) = oneshot::channel();
    let (events, first_events_rx) = broadcast::channel(cfg.event_capacity.max(1));
    let shared = Arc::new(SessionShared {
        snapshot: arc_swap::ArcSwap::from_pointee(Snapshot::empty()),
        events,
        events_rx: tokio::sync::Mutex::new(first_events_rx),
        dead: AtomicBool::new(false),
        stats: Stats::default(),
    });
    let shared2 = Arc::clone(&shared);
    tokio::spawn(async move {
        let mut actor = Actor::new(cfg, shared2, first_tx);
        actor.run(cmd_rx).await;
        actor.shared.dead.store(true, Ordering::SeqCst);
    });
    (shared, cmd_tx, first_rx)
}

impl Actor {
    fn new(
        cfg: SessionConfig,
        shared: Arc<SessionShared>,
        first_connect: oneshot::Sender<Result<(), Error>>,
    ) -> Self {
        Self {
            cfg,
            shared,
            first_connect: Some(first_connect),
            read: None,
            write: None,
            framer: Framer::new(),
            out_buf: Vec::new(),
            out_off: 0,
            out_replies: Vec::new(),
            led_frames: HashMap::new(),
            control_queue: VecDeque::new(),
            ids: Vec::new(),
            cache: BTreeMap::new(),
            fingerprints: HashMap::new(),
            freshness: HashMap::new(),
            server_flags: 0,
            generation: 0,
            outstanding_data_acks: HashSet::new(),
            backoff: BACKOFF_MIN,
        }
    }

    /// Main loop.
    ///
    /// Shape (audit v2 C1/C2/C3): the socket halves and the framer live in
    /// `self` for the whole loop — nothing is taken out and restored, so a
    /// reconnect or a fault can never be overwritten by stale locals. The
    /// `select!` yields an owned [`Tick`] because the frame future borrows
    /// `self`; all state mutation happens after it resolves.
    async fn run(&mut self, mut cmd_rx: mpsc::Receiver<Command>) {
        loop {
            // ── Phase 1: ensure a live session ────────────────────────────
            if self.read.is_none() || self.write.is_none() {
                let is_first = self.generation == 0;
                match self.connect_and_sync().await {
                    Ok(()) => {
                        if is_first {
                            // Tell connect_with the session is really up.
                            if let Some(tx) = self.first_connect.take() {
                                let _ = tx.send(Ok(()));
                            }
                        }
                        // Flush frames queued during connect (A5: the
                        // replayed handshake pushes may have queued
                        // auto-ACKs — they must not wait for the next
                        // select! tick).
                        self.drain_outbound().await;
                    }
                    Err(e) => {
                        if is_first {
                            // First connect never succeeded: report the
                            // *real* reason to connect_with (audit C7) and
                            // die instead of lurking as an orphan retry
                            // loop (audit C3).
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
                        tokio::time::sleep(self.backoff).await;
                        self.backoff = (self.backoff * 2).min(BACKOFF_MAX);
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
                Tick::Cmd(Some(cmd)) => self.handle_command(cmd).await,
                // All senders dropped: bounded flush, then exit.
                Tick::Cmd(None) => {
                    self.graceful_close().await;
                    LoopOutcome::Exit
                }
                Tick::Frame(Ok((header, payload))) => {
                    self.shared
                        .stats
                        .bytes_rx
                        .fetch_add((header.packet_size as u64) + 16, Ordering::Relaxed);
                    if let Some(ack) = self.handle_frame(header, payload) {
                        // Queue with the other outbound frames; the
                        // post-iteration drain flushes them in order.
                        let (tx, _rx) = oneshot::channel();
                        self.control_queue.push_back(PendingFrame {
                            bytes: ack,
                            reply: tx,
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
                    // here).
                    self.drain_outbound().await;
                }
                LoopOutcome::Reconnect => {}
            }
        }
    }

    /// Read the next inbound frame through the persistent framer.
    ///
    /// The framer's partial state lives in `self`, so dropping the returned
    /// future (a `select!` branch won) loses nothing (audit C1).
    async fn next_frame(&mut self) -> Result<(Header, Vec<u8>), Error> {
        let Self { framer, read, .. } = self;
        let read = read
            .as_mut()
            .ok_or(Error::Session(SessionFault::Shutdown))?;
        framer.next_frame(read).await
    }

    /// Enable TCP keepalive on a freshly connected stream (audit A9).
    ///
    /// tokio doesn't expose `SO_KEEPALIVE`, so the stream makes a short
    /// round trip through `std::net::TcpStream` and socket2 (which
    /// encapsulates the `setsockopt` call — no `unsafe` in this crate).
    /// OS default probe timings apply; the timing knobs would need
    /// socket2's `all` feature plus per-platform `cfg` mirrors, which
    /// isn't worth the portability burden for a localhost-oriented SDK.
    ///
    /// Callers must set `TCP_NODELAY` *after* this: the round trip can
    /// reset other socket options (the pre-actor client hit exactly
    /// that — see commit `6885bee`).
    fn enable_keepalive(stream: TcpStream) -> Result<TcpStream, Error> {
        let std_stream = stream.into_std()?;
        let socket = socket2::Socket::from(std_stream);
        socket.set_keepalive(true)?;
        let std_stream: std::net::TcpStream = socket.into();
        Ok(TcpStream::from_std(std_stream)?)
    }

    /// Connect, handshake, sync IDs, publish snapshot.
    async fn connect_and_sync(&mut self) -> Result<(), Error> {
        // A fresh stream cannot carry replies to the previous generation's
        // requests — drop any stray-Ack attribution marks so they can
        // never misresolve a wait on this connection.
        self.outstanding_data_acks.clear();
        // Audit C7: every connect step is deadline-bounded — a server that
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
        // A9: keepalive first, NODELAY second — the std round-trip
        // inside enable_keepalive can reset other socket options.
        let stream = Self::enable_keepalive(stream)?;
        stream.set_nodelay(true)?;
        let (read, write) = stream.into_split();
        let mut read = read;
        let mut write = write;

        // New socket ⇒ new stream: any partial frame state is stale (C1).
        self.framer.reset();

        let (flags, skipped) = match tokio::time::timeout(
            self.cfg.handshake_timeout,
            handshake::run_handshake(
                &mut read,
                &mut write,
                &self.cfg.client_name,
                self.cfg.client_flags,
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
        self.shared.stats.reconnects.fetch_add(1, Ordering::Relaxed);

        self.read = Some(read);
        self.write = Some(write);

        // Per-ID state is invalidated: a new session may reassign IDs.
        // Fingerprints survive so `resync` can diff before/after.
        self.cache.clear();
        self.freshness.clear();
        self.reset_outbound();

        // A5: frames the handshake had to skip (server pushes that
        // arrived mid-negotiation — SetServerName, a device-list update,
        // even a ProfileAboutToLoad awaiting our auto-ACK) are replayed
        // through the normal event path instead of being dropped forever.
        // Queued auto-ACKs flush with the regular drain.
        for (header, body) in skipped {
            if let Some(ack) = self.handle_frame(header, body) {
                let (tx, _rx) = oneshot::channel();
                self.control_queue.push_back(PendingFrame {
                    bytes: ack,
                    reply: tx,
                });
            }
        }

        self.refresh_ids_internal().await?;

        // C6: download every missing descriptor before the session is
        // usable. Without this the cache is empty right after connect and
        // the first geometry-dependent call (set_custom_mode, set_leds,
        // …) fails with NoSuchDevice; the handle side also reads LED
        // counts from the snapshot. A failed fetch is not fatal: the
        // device falls back to lazy fetching (`ensure_layout_ready`).
        self.fetch_missing_descriptors().await?;

        self.publish_snapshot();
        self.backoff = BACKOFF_MIN;
        Ok(())
    }

    /// Fetch descriptors for listed devices missing from the cache.
    ///
    /// Individual fetch failures are logged and skipped (lazy fetching on
    /// the handle side covers them); a *session* fault (timeout/EoF) is
    /// returned as [`SessionFault::Shutdown`] so the caller retries the
    /// whole connect/refresh.
    async fn fetch_missing_descriptors(&mut self) -> Result<(), Error> {
        let ids = self.ids.clone();
        // §1.1: one pipelined batch instead of N sequential round trips.
        let missing: Vec<DeviceId> = ids
            .iter()
            .copied()
            .filter(|id| !self.cache.contains_key(id))
            .collect();
        if !missing.is_empty() {
            if let Err(e) = self.fetch_controller_data_batch(&missing).await {
                // A *session* fault (timeout/EoF) drops the socket —
                // surface Shutdown so the caller retries the whole
                // connect/refresh. Per-device problems (unparseable
                // reply, rejection) are logged inside the batch and
                // skipped here: lazy fetching on the handle side covers
                // them, and one bad device must not fail the refresh.
                if self.read.is_none() || self.write.is_none() {
                    return Err(Error::Session(SessionFault::Shutdown));
                }
                log::warn!("descriptor batch fetch: {e}");
            }
        }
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
        // waiting on a dead oneshot (audit A1 cleanup).
        self.fail_outbound(Error::Session(fault.clone_fault()));
        self.reset_outbound();
        self.read = None;
        self.write = None;
        // Fail queued senders — their frames never landed.
        while let Some(frame) = self.control_queue.pop_front() {
            let _ = frame.reply.send(Err(Error::Session(fault.clone_fault())));
        }
        for (_, (_, tx)) in self.led_frames.drain() {
            let _ = tx.send(Err(Error::Session(fault.clone_fault())));
        }
    }

    /// Handle one command from a `Client` handle.
    ///
    /// Mutates `self` in place — the socket halves are never taken out, so
    /// a [`Command::Reconnect`] or an internal fault cannot be overwritten
    /// by stale locals (audit C2).
    async fn handle_command(&mut self, cmd: Command) -> LoopOutcome {
        match cmd {
            Command::SetLeds {
                device,
                payload,
                reply,
            } => {
                // F2: the color count lives in the payload itself — the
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
                    return LoopOutcome::Continue;
                };
                let count = u16::from_le_bytes([count_bytes[0], count_bytes[1]]) as usize;
                if let Err(e) = self.validate_write(device, Target::AllLeds, Some(count)) {
                    let _ = reply.send(Err(e));
                    return LoopOutcome::Continue;
                }
                // A2: the frame is queued but not yet confirmed — the
                // cached colors are about to diverge from the server
                // state. PendingWrite keeps the layout usable (see
                // `Freshness`); the UPDATELEDS echo (apply_event)
                // confirms it. Not published: both Confirmed and
                // PendingWrite are usable, and high-FPS loops must not
                // pay a snapshot swap per frame.
                self.freshness.insert(device, Freshness::PendingWrite);
                if self.led_frames.insert(device, (payload, reply)).is_some() {
                    self.shared
                        .stats
                        .frames_coalesced
                        .fetch_add(1, Ordering::Relaxed);
                }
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
                        return LoopOutcome::Continue;
                    }
                }
                // P5: reject oversized payloads before they hit the queue
                // (the old code only checked the u32 conversion and
                // reported a bogus ColorCount error on overflow).
                let size = match framing::check_frame_size(payload.len()) {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = reply.send(Err(e));
                        return LoopOutcome::Continue;
                    }
                };
                let header = Header::new(packet, device, size);
                let mut bytes = Vec::with_capacity(16 + payload.len());
                bytes.extend_from_slice(&header.serialize());
                bytes.extend_from_slice(&payload);
                self.control_queue.push_back(PendingFrame { bytes, reply });
                // A2: cache-mutating packets (resize/configure/…) change
                // the server-side structure; mark the descriptor Stale
                // *before* the write lands so the next layout-dependent
                // call re-fetches instead of acting on a possibly wrong
                // cached layout. The old code stayed Confirmed through a
                // zone resize and then sent wrong-sized LED packets.
                if packet.mutates_cache() {
                    self.freshness.insert(device, Freshness::Stale);
                    self.publish_snapshot();
                }
            }

            Command::Request {
                packet,
                device,
                payload,
                reply,
            } => {
                let result = self.request_on_wire(packet, device, &payload).await;
                let _ = reply.send(result);
            }

            Command::ControllerData { device, reply } => {
                let result = self.fetch_controller_data(device).await;
                let _ = reply.send(result);
            }

            Command::ControllerDataBatch { devices, reply } => {
                let result = self.fetch_controller_data_batch(&devices).await;
                let _ = reply.send(result);
            }

            Command::RefreshDeviceIds { reply } => {
                // C6: a refresh guarantees the snapshot is *usable* —
                // ids and their descriptors (live tests and examples
                // read controller data straight after a refresh).
                let r = match self.refresh_ids_internal().await {
                    Ok(()) => self.fetch_missing_descriptors().await,
                    Err(e) => Err(e),
                };
                self.publish_snapshot();
                let _ = reply.send(r);
            }

            Command::Resync { reply } => {
                let r = self.resync_internal().await;
                self.publish_snapshot();
                let _ = reply.send(r);
            }

            Command::Rescan { reply } => {
                // Fire-and-forget: queue the packet; the server's detection
                // events arrive through the normal event path.
                let header = Header::new(PacketId::RequestRescanDevices, DeviceId(0), 0);
                let mut bytes = Vec::with_capacity(16);
                bytes.extend_from_slice(&header.serialize());
                self.control_queue.push_back(PendingFrame { bytes, reply });
            }

            Command::Reconnect { reply } => {
                self.on_fault(Error::Session(SessionFault::Shutdown));
                self.cache.clear();
                self.freshness.clear();
                self.ids.clear();
                let r = self.connect_and_sync().await;
                let _ = reply.send(r);
            }

            Command::Close { reply } => {
                // Bounded flush, then actually exit (audit C3: the old code
                // answered Ok and kept the session alive forever).
                self.graceful_close().await;
                let _ = reply.send(Ok(()));
                return LoopOutcome::Exit;
            }
        }
        LoopOutcome::Continue
    }

    /// Validate a write against the device list and the cached geometry
    /// (invariant I6).
    fn validate_write(
        &self,
        device: DeviceId,
        target: Target,
        color_count: Option<usize>,
    ) -> Result<(), Error> {
        // A write to a device the server never listed is always wrong —
        // even CustomMode, which needs no geometry (audit C6).
        if !self.ids.contains(&device) {
            return Err(Error::Validation(ValidationError::NoSuchDevice(device)));
        }
        if matches!(target, Target::CustomMode) {
            return Ok(());
        }
        // A2: the geometry may have changed server-side (resize/config/…)
        // and the cache has not been re-fetched yet — refuse instead of
        // validating against a possibly wrong layout. The handle side
        // re-fetches on Stale (`ensure_layout_ready`), so this is a
        // backstop for direct `send_control` callers.
        if self.freshness.get(&device) == Some(&Freshness::Stale) {
            return Err(Error::Validation(ValidationError::LayoutUnavailable(
                device,
            )));
        }
        let controller = self.cache.get(&device).map(Arc::clone);
        validate(device, controller.as_deref(), target, color_count).map_err(Error::Validation)
    }

    /// Fetch a controller descriptor from the wire and cache it.
    async fn fetch_controller_data(
        &mut self,
        device: DeviceId,
    ) -> Result<Arc<ControllerData>, Error> {
        let mut w = ByteWriter::new();
        w.write_u32(handshake::PROTOCOL_VERSION);
        let payload = w.into_bytes();

        let reply = self
            .request_on_wire(PacketId::RequestControllerData, device, &payload)
            .await?;
        let mut r = ByteReader::new(&reply);
        let data = ControllerData::parse(&mut r)?;
        if !r.is_empty() {
            log::warn!("{} trailing bytes in ControllerData", r.remaining());
        }
        let arc = Arc::new(data);
        self.cache_controller_data(device, Arc::clone(&arc));
        self.publish_snapshot();
        Ok(arc)
    }

    /// Pipelined descriptor fetch (audit v3 §1.1): every
    /// `RequestControllerData` goes out *before* the first reply is
    /// awaited, so a resync/refresh of N devices costs ~1×RTT for the
    /// batch instead of N sequential round trips. Replies are matched by
    /// the (packet_id, device) pair in the header — the server's
    /// per-client send queue answers in order, but header matching keeps
    /// correctness independent of that.
    ///
    /// Timeout: `request_timeout` acts as an *idle* deadline, reset on
    /// every received frame — a batch of N slow-but-alive devices does
    /// not have to fit one request window, while a server that goes
    /// silent mid-batch still faults the session.
    ///
    /// Per-device problems (unparseable reply, rejecting Ack) do not
    /// abort the batch: the device stays uncached and the first error is
    /// returned once every reply arrived (callers decide — resync rolls
    /// back, searches tolerate). Session faults (timeout, IO, socket
    /// death) fault the session and abort immediately.
    async fn fetch_controller_data_batch(&mut self, ids: &[DeviceId]) -> Result<(), Error> {
        if ids.is_empty() {
            return Ok(());
        }
        // One payload for every request: the protocol version (P1).
        let mut w = ByteWriter::new();
        w.write_u32(handshake::PROTOCOL_VERSION);
        let payload = w.into_bytes();

        let mut pending: HashSet<DeviceId> = ids.iter().copied().collect();
        for id in ids {
            self.send_request_frame(PacketId::RequestControllerData, *id, &payload)
                .await?;
        }

        let deadline = tokio::time::sleep(self.cfg.request_timeout);
        tokio::pin!(deadline);
        let mut first_err: Option<Error> = None;
        while !pending.is_empty() {
            enum BatchTick {
                Frame(Result<(Header, Vec<u8>), Error>),
                Timeout,
            }
            let tick = tokio::select! {
                frame = self.next_frame() => BatchTick::Frame(frame),
                _ = &mut deadline => BatchTick::Timeout,
            };
            match tick {
                BatchTick::Frame(Ok((header, body))) => {
                    self.shared
                        .stats
                        .bytes_rx
                        .fetch_add((header.packet_size as u64) + 16, Ordering::Relaxed);
                    // Any progress extends the batch window (idle deadline).
                    deadline
                        .as_mut()
                        .reset(tokio::time::Instant::now() + self.cfg.request_timeout);

                    // An Ack for one of the pending requests resolves it
                    // exactly like in `request_on_wire`: OK status → the
                    // data never arrived, non-OK → server rejection.
                    if header.packet_id == PacketId::Ack {
                        if let Some((acked, status)) = parse_ack_pair(&body) {
                            if acked == PacketId::RequestControllerData.as_raw() {
                                // Stray-Ack attribution (see
                                // `request_on_wire`): a marked pair means
                                // a previous same-kind fetch already
                                // received its data and the completion Ack
                                // is still inbound — consume it via the
                                // event path (clears the mark) and keep
                                // waiting for *our* data replies.
                                if self
                                    .outstanding_data_acks
                                    .contains(&(acked, header.device_id))
                                {
                                    let _ = self.handle_frame(header, body);
                                    continue;
                                }
                                if pending.contains(&header.device_id) {
                                    let device = header.device_id;
                                    let _ = self.handle_frame(header, body);
                                    pending.remove(&device);
                                    let e = if status == 0 {
                                        Error::Protocol(
                                            crate::error::ProtocolError::EmptyAckForDataRequest,
                                        )
                                    } else {
                                        Error::ServerRejected {
                                            packet: PacketId::RequestControllerData,
                                            device,
                                            status: AckStatus::from_raw(status),
                                        }
                                    };
                                    if first_err.is_none() {
                                        first_err = Some(e);
                                    }
                                    continue;
                                }
                            }
                        }
                    }
                    if header.packet_id == PacketId::RequestControllerData
                        && pending.remove(&header.device_id)
                    {
                        // The server's completion Ack for this reply is
                        // still inbound — mark the pair so a stray Ack
                        // (from this batch's own reply or an earlier
                        // same-kind fetch) is attributed instead of
                        // misresolved against a pending device.
                        self.outstanding_data_acks
                            .insert((PacketId::RequestControllerData.as_raw(), header.device_id));
                        let mut r = ByteReader::new(&body);
                        match ControllerData::parse(&mut r) {
                            Ok(data) => {
                                if !r.is_empty() {
                                    log::warn!(
                                        "{} trailing bytes in ControllerData",
                                        r.remaining()
                                    );
                                }
                                self.cache_controller_data(header.device_id, Arc::new(data));
                            }
                            Err(e) => {
                                log::warn!(
                                    "unparseable ControllerData for {:?}: {e}",
                                    header.device_id
                                );
                                if first_err.is_none() {
                                    first_err = Some(Error::Protocol(e));
                                }
                            }
                        }
                        continue;
                    }
                    // Not a reply — event/push path. Auto-ACKs go through
                    // the bounded outbound drain (§2.2: never inline).
                    if let Some(ack) = self.handle_frame(header, body) {
                        let (tx, _rx) = oneshot::channel();
                        self.control_queue.push_back(PendingFrame {
                            bytes: ack,
                            reply: tx,
                        });
                        self.drain_outbound().await;
                        if self.write.is_none() {
                            return Err(Error::Session(SessionFault::Shutdown));
                        }
                    }
                }
                BatchTick::Frame(Err(e)) => return Err(e),
                BatchTick::Timeout => {
                    let e = Error::Session(SessionFault::RequestTimeout(self.cfg.request_timeout));
                    let clone = e.clone_err();
                    self.on_fault(e);
                    return Err(clone);
                }
            }
        }
        self.publish_snapshot();
        match first_err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// Write one request frame: size check (P5), header + payload, tx
    /// stats. The reply wait lives in [`request_on_wire`] /
    /// [`fetch_controller_data_batch`] — splitting the two lets a batch
    /// put *all* requests on the wire before awaiting any reply.
    async fn send_request_frame(
        &mut self,
        packet: PacketId,
        device: DeviceId,
        payload: &[u8],
    ) -> Result<(), Error> {
        // P5: one size check for every writer path.
        let size = framing::check_frame_size(payload.len())?;
        {
            let Some(write) = self.write.as_mut() else {
                return Err(Error::Session(SessionFault::Shutdown));
            };
            // The header must carry the *real* payload size: the server
            // reads exactly `pkt_size` bytes after the header, so a zero
            // size would leave the payload in the stream and desynchronize
            // the connection (regression caught by the reconnect test).
            if let Err(e) =
                write_packet_vectored(write, &Header::new(packet, device, size), payload).await
            {
                return Err(Error::Session(SessionFault::WriteIo(e)));
            }
        }
        self.shared
            .stats
            .bytes_tx
            .fetch_add(16 + payload.len() as u64, Ordering::Relaxed);
        Ok(())
    }

    /// Send a request and await its reply, bounded by the request deadline.
    ///
    /// A timeout is [`SessionFault::RequestTimeout`] — the session is
    /// dropped (the server may have received the request, and a late reply
    /// would be indistinguishable from one to a future request).
    ///
    /// The socket halves are borrowed from `self` per iteration (never
    /// taken — audit C2), and frame reads go through the persistent
    /// framer, so a timeout drop loses no stream bytes (audit C1).
    async fn request_on_wire(
        &mut self,
        packet: PacketId,
        device: DeviceId,
        payload: &[u8],
    ) -> Result<Vec<u8>, Error> {
        self.send_request_frame(packet, device, payload).await?;

        let deadline = tokio::time::sleep(self.cfg.request_timeout);
        tokio::pin!(deadline);
        loop {
            // Owned result: the frame future borrows `self`, so mutation
            // happens only after the select resolves.
            enum ReqTick {
                Frame(Result<(Header, Vec<u8>), Error>),
                Timeout,
            }
            let tick = tokio::select! {
                frame = self.next_frame() => ReqTick::Frame(frame),
                _ = &mut deadline => ReqTick::Timeout,
            };
            match tick {
                ReqTick::Frame(Ok((header, body))) => {
                    self.shared
                        .stats
                        .bytes_rx
                        .fetch_add((header.packet_size as u64) + 16, Ordering::Relaxed);
                    // Stray-Ack attribution: an Ack for *this*
                    // (packet_id, device) pair whose data reply we
                    // already received for a *previous* request of the
                    // same kind is still inbound from that request (the
                    // server's FIFO per-client queue guarantees it
                    // precedes our data reply). Attribute it to the
                    // previous request — consume via the event path
                    // (which clears the mark) — and keep waiting. The
                    // header alone cannot tell the two Acks apart.
                    if header.packet_id == PacketId::Ack {
                        if let Some((acked, status)) = parse_ack_pair(&body) {
                            if acked == packet.as_raw() && header.device_id == device {
                                if self.outstanding_data_acks.contains(&(acked, device)) {
                                    let _ = self.handle_frame(header, body);
                                    continue;
                                }
                                // C8: an Ack for *this* request resolves
                                // the wait immediately — a non-OK status
                                // becomes `ServerRejected`, an OK ack for
                                // a data request becomes
                                // `EmptyAckForDataRequest` (the data never
                                // arrived). Routing through `handle_frame`
                                // first keeps the event semantics: a
                                // rejecting Ack for a cache-mutating packet
                                // drops the optimistic cache entry. The
                                // session stays healthy — this is a normal
                                // server answer, not a fault.
                                let _ = self.handle_frame(header, body);
                                return Err(if status == 0 {
                                    Error::Protocol(
                                        crate::error::ProtocolError::EmptyAckForDataRequest,
                                    )
                                } else {
                                    Error::ServerRejected {
                                        packet,
                                        device,
                                        status: AckStatus::from_raw(status),
                                    }
                                });
                            }
                        }
                    }
                    if header.packet_id == packet && header.device_id == device {
                        // The server's completion Ack for this reply is
                        // still inbound — mark the pair so the *next*
                        // same-kind request attributes a stray Ack to us
                        // instead of resolving with it.
                        self.outstanding_data_acks.insert((packet.as_raw(), device));
                        return Ok(body);
                    }
                    // Not the reply — route as event/push.
                    if let Some(ack) = self.handle_frame(header, body) {
                        // §2.2 (audit v3): never write inline in the read
                        // loop — a full kernel send buffer would block the
                        // actor indefinitely (the request deadline does
                        // not apply to an inline write). Queue the ACK
                        // like the main loop does and flush through the
                        // outbound drain: bounded by `write_timeout`,
                        // partial writes resume, a failure faults the
                        // session. The server may block the reply we are
                        // awaiting on this ACK, so flush *now* instead of
                        // waiting for the post-command drain.
                        let (tx, _rx) = oneshot::channel();
                        self.control_queue.push_back(PendingFrame {
                            bytes: ack,
                            reply: tx,
                        });
                        self.drain_outbound().await;
                        if self.write.is_none() {
                            // The drain faulted (write deadline / IO
                            // error) and dropped the socket; the specific
                            // fault is recorded in the fault stats.
                            return Err(Error::Session(SessionFault::Shutdown));
                        }
                    }
                }
                ReqTick::Frame(Err(e)) => return Err(e),
                ReqTick::Timeout => {
                    let e = Error::Session(SessionFault::RequestTimeout(self.cfg.request_timeout));
                    let clone = e.clone_err();
                    self.on_fault(e);
                    return Err(clone);
                }
            }
        }
    }

    /// Route one inbound frame: event semantics + broadcast.
    ///
    /// Returns the serialized auto-ACK when the packet is a
    /// [`ProfileAboutToLoad`](PacketId::ProfileAboutToLoad) (the server
    /// blocks on it before continuing), or `None` for every other packet.
    /// The *caller* flushes it: [`request_on_wire`](Self::request_on_wire)
    /// writes it immediately (the awaited reply is gated on it), while the
    /// main loop queues it with the other outbound frames.
    fn handle_frame(&mut self, header: Header, payload: Vec<u8>) -> Option<Vec<u8>> {
        // Consuming an Ack clears its outstanding-data mark (stray-Ack
        // attribution): whoever reads the frame first owns it, so the
        // marks in `outstanding_data_acks` can never go stale.
        if header.packet_id == PacketId::Ack {
            if let Some((acked, _status)) = parse_ack_pair(&payload) {
                self.outstanding_data_acks
                    .remove(&(acked, header.device_id));
            }
        }

        // Auto-ACK packets the server blocks on (audit v3 §2.3 — the
        // table lives on PacketId::requires_inbound_ack).
        let ack = header
            .packet_id
            .requires_inbound_ack()
            .then(|| auto_ack_bytes(header.packet_id, header.device_id));

        match parse_event(header.packet_id, header.device_id, &payload) {
            Some(Ok(event)) => {
                // A7: publish only when the event actually changed state.
                if self.apply_event(&event) {
                    self.publish_snapshot();
                }
                // Best-effort notification (semantics already applied).
                let _ = self.shared.events.send(event);
            }
            Some(Err(e)) => {
                log::warn!("unparseable event packet {:?}: {e}", header.packet_id);
            }
            None => {
                log::debug!(
                    "stray packet {:?} for device {:?} (no in-flight request)",
                    header.packet_id,
                    header.device_id
                );
            }
        }
        ack
    }

    /// Serialize queued frames into `out_buf` and write with a deadline.
    ///
    /// # Write deadlines (audit A1)
    /// A fired deadline is a *session fault*
    /// ([`SessionFault::WriteTimeout`](crate::session::SessionFault::WriteTimeout)):
    /// the kernel may have accepted part of the frame, so the bytes cannot
    /// be un-sent and silently retrying them would duplicate side effects
    /// (FLASH ops). The fault fails every queued reply and the actor
    /// reconnects.
    async fn drain_outbound(&mut self) {
        loop {
            // Serialize pending work into out_buf when exhausted.
            if self.out_off >= self.out_buf.len() && !self.serialize_pending() {
                return; // nothing to send
            }

            let write = match self.write.as_mut() {
                Some(w) => w,
                None => {
                    self.fail_outbound(Error::Session(SessionFault::Shutdown));
                    return;
                }
            };

            let remaining = &self.out_buf[self.out_off..];
            let result = tokio::time::timeout(self.cfg.write_timeout, write.write(remaining)).await;

            match result {
                Ok(Ok(0)) => {
                    // Kernel accepted nothing — treat as WriteZero fault.
                    self.on_fault(Error::Session(SessionFault::WriteIo(
                        std::io::Error::other("write zeroed while sending"),
                    )));
                    return;
                }
                Ok(Ok(n)) => {
                    self.out_off += n;
                    self.shared
                        .stats
                        .bytes_tx
                        .fetch_add(n as u64, Ordering::Relaxed);
                    if self.out_off >= self.out_buf.len() {
                        for tx in self.out_replies.drain(..) {
                            let _ = tx.send(Ok(()));
                        }
                        self.out_buf.clear();
                        self.out_off = 0;
                    }
                    // Partial write: loop and continue with the remainder.
                }
                Ok(Err(e)) => {
                    self.on_fault(Error::Session(SessionFault::WriteIo(e)));
                    return;
                }
                Err(_) => {
                    // A1: write deadline fired — the kernel may have taken
                    // part of the frame, so the delivery question cannot
                    // be answered in place. Fault the session: every
                    // queued reply gets the fault, the socket is dropped
                    // and the actor reconnects. The old behaviour (keep
                    // `out_off`, retry behind the caller's back) broke
                    // the "error means not delivered" contract and could
                    // duplicate FLASH-mutating operations. The counter
                    // lives in `faults.write_timeout` — on_fault counts
                    // it (D5: one counter per fault variant).
                    self.on_fault(Error::Session(SessionFault::WriteTimeout(
                        self.cfg.write_timeout,
                    )));
                    return;
                }
            }
        }
    }

    /// Serialize LED frames + control frames into `out_buf`.
    /// Returns false when there is nothing pending.
    fn serialize_pending(&mut self) -> bool {
        if self.led_frames.is_empty() && self.control_queue.is_empty() {
            return false;
        }
        self.out_buf.clear();
        self.out_off = 0;
        self.out_replies.clear();

        // Control frames first (FIFO, ordering matters for config ops).
        while let Some(frame) = self.control_queue.pop_front() {
            self.out_buf.extend_from_slice(&frame.bytes);
            self.out_replies.push(frame.reply);
        }

        // Then LED frames (latest state wins; older queued frames for the
        // same device were already replaced at insert time).
        //
        // F2: frames are pre-serialized at the inlet
        // (`set_leds_unchecked` → `UpdateLeds::serialize_colors`), so
        // this is a pure memcpy — and P5's size bound came with it: the
        // `u16` counter was validated there, far below `MAX_PACKET_SIZE`.
        for (device, (payload, tx)) in self.led_frames.drain() {
            let header = Header::new(PacketId::UpdateLeds, device, payload.len() as u32);
            self.out_buf.extend_from_slice(&header.serialize());
            self.out_buf.extend_from_slice(&payload);
            self.out_replies.push(tx);
        }

        true
    }

    /// Fail everything queued in `out_buf` with `e`.
    fn fail_outbound(&mut self, e: Error) {
        for tx in self.out_replies.drain(..) {
            let _ = tx.send(Err(e.clone_err()));
        }
        self.out_buf.clear();
        self.out_off = 0;
    }

    /// Reset outbound state (session dropped/re-established).
    fn reset_outbound(&mut self) {
        self.out_buf.clear();
        self.out_off = 0;
        self.out_replies.clear();
    }

    /// Refresh the device list (set-compare; clear cache on change).
    async fn refresh_ids_internal(&mut self) -> Result<(), Error> {
        if self.read.is_none() || self.write.is_none() {
            return Err(Error::Session(SessionFault::Shutdown));
        }
        // P1: the request carries *no* payload — OpenRGB's own client
        // sends `REQUEST_CONTROLLER_COUNT` with size 0 (the protocol
        // version was already negotiated in the handshake); the server
        // ignores whatever follows the header.
        let reply = self
            .request_on_wire(PacketId::RequestControllerCount, DeviceId(0), &[])
            .await?;
        let list = ControllerList::parse(&reply).map_err(Error::Protocol)?;
        let mut new_ids: Vec<DeviceId> = Vec::with_capacity(list.device_ids.len());
        for id in list.device_ids {
            if new_ids.contains(&id) {
                log::warn!("server sent duplicate device ID {id:?}");
                continue;
            }
            new_ids.push(id);
        }
        let old_set: HashSet<DeviceId> = self.ids.iter().copied().collect();
        let new_set: HashSet<DeviceId> = new_ids.iter().copied().collect();
        let changed = old_set != new_set;
        self.ids = new_ids;
        if changed {
            self.cache.clear();
            self.fingerprints.clear();
            self.freshness.clear();
        }
        Ok(())
    }

    /// Resync: refresh IDs + re-fetch all descriptors; diff by fingerprint.
    ///
    /// A6: **all-or-nothing** — if the refresh or any descriptor fetch
    /// fails, the previous state (ids, cache, fingerprints, freshness) is
    /// restored and the error is returned; a partially resynced session
    /// is never committed (the old code logged fetch errors and skipped,
    /// so a live device whose fetch failed landed in `removed` and the
    /// cache kept a partial state).
    ///
    /// The diff is built over fingerprint *sets*, not a collapsed
    /// `fp → id` map: colliding fingerprints (identical serials from bad
    /// firmware) can no longer produce phantom `added`/`id_changed`
    /// entries or duplicate `unchanged` rows.
    async fn resync_internal(&mut self) -> Result<DeviceChanges, Error> {
        let before_ids = self.ids.clone();
        let before_cache = self.cache.clone();
        let before_fps = self.fingerprints.clone();
        let before_freshness = self.freshness.clone();

        if let Err(e) = self.resync_fetch_all().await {
            log::warn!("resync failed, rolling back to the previous state: {e}");
            self.ids = before_ids;
            self.cache = before_cache;
            self.fingerprints = before_fps;
            self.freshness = before_freshness;
            return Err(e);
        }

        // Fingerprint → ids, built from the caches themselves (the
        // `fingerprints` index can carry entries for devices that are
        // gone; the cache is the truth). Sorted for determinism.
        let mut before_map: HashMap<DeviceFingerprint, Vec<DeviceId>> = HashMap::new();
        for (id, data) in &before_cache {
            before_map.entry(data.fingerprint()).or_default().push(*id);
        }
        let mut after_map: HashMap<DeviceFingerprint, Vec<DeviceId>> = HashMap::new();
        for (id, data) in &self.cache {
            after_map.entry(data.fingerprint()).or_default().push(*id);
        }
        for ids in before_map.values_mut() {
            ids.sort();
        }
        for ids in after_map.values_mut() {
            ids.sort();
        }

        let before_set: HashSet<DeviceFingerprint> = before_map.keys().cloned().collect();
        let after_set: HashSet<DeviceFingerprint> = after_map.keys().cloned().collect();

        let mut added: Vec<DeviceFingerprint> =
            after_set.difference(&before_set).cloned().collect();
        added.sort();
        let mut removed: Vec<DeviceFingerprint> =
            before_set.difference(&after_set).cloned().collect();
        removed.sort();

        let mut id_changed: Vec<(DeviceFingerprint, DeviceId, DeviceId)> = Vec::new();
        for fp in before_set.intersection(&after_set) {
            let old = &before_map[fp];
            let new = &after_map[fp];
            if old == new {
                continue;
            }
            if old.len() == 1 && new.len() == 1 {
                id_changed.push((fp.clone(), old[0], new[0]));
            } else {
                // Colliding fingerprint: per-device id changes are
                // ambiguous — the set-level diff (present before and
                // after) is the honest answer, and the fingerprint
                // stays in `unchanged`.
                log::warn!(
                    "resync: fingerprint collision ({fp}) changed ids {old:?} → {new:?}; \
                     reporting as unchanged (identity ambiguous)"
                );
            }
        }
        id_changed.sort();

        let changed_ids: HashSet<&DeviceFingerprint> =
            id_changed.iter().map(|(fp, _, _)| fp).collect();
        let mut unchanged: Vec<DeviceFingerprint> = before_set
            .intersection(&after_set)
            .filter(|fp| !changed_ids.contains(fp))
            .cloned()
            .collect();
        unchanged.sort();

        Ok(DeviceChanges {
            added,
            removed,
            id_changed,
            unchanged,
        })
    }

    /// Refresh IDs + fetch every descriptor; any failure aborts the whole
    /// resync (the caller rolls back — A6).
    async fn resync_fetch_all(&mut self) -> Result<(), Error> {
        self.refresh_ids_internal().await?;
        let ids = self.ids.clone();
        // §1.1: pipeline the descriptor fetches — ~1×RTT for the whole
        // batch instead of N sequential round trips. Any error (session
        // fault or per-device problem) aborts; resync_internal rolls the
        // state back.
        self.fetch_controller_data_batch(&ids).await?;
        Ok(())
    }

    /// Cache one controller descriptor, keeping the fingerprint index in sync.
    fn cache_controller_data(&mut self, device: DeviceId, data: Arc<ControllerData>) {
        let fp = data.fingerprint();
        if let Some(old_ids) = self.fingerprints.get(&fp) {
            for old in old_ids.clone() {
                if old != device && !self.ids.contains(&old) {
                    self.cache.remove(&old);
                }
            }
        }
        let entry = self.fingerprints.entry(fp).or_default();
        if !entry.contains(&device) {
            entry.push(device);
        }
        self.cache.insert(device, data);
        self.freshness.insert(device, Freshness::Confirmed);
    }

    /// Apply event semantics to state (the actor is the sole writer).
    ///
    /// Returns whether any state changed — the caller publishes the
    /// snapshot only then (audit A7: no pointless map clones for events
    /// that touch nothing, e.g. an OK Ack or an unknown-device push).
    fn apply_event(&mut self, event: &Event) -> bool {
        match event {
            Event::SignalUpdate {
                device_id,
                reason,
                payload: _,
            } if *reason == crate::events::signal_reason::UPDATELEDS => {
                // A3: the server pushes the new LED colors — both for our
                // own writes and for other clients'. Apply them to the
                // cached descriptor (the old code returned here and left
                // `colors` frozen forever) and confirm a pending LED
                // write. Geometry is *not* blessed: a Stale descriptor
                // (e.g. after a resize) stays Stale — the payload carries
                // colors only.
                let Some(colors) = event.signal_update_colors() else {
                    log::warn!("unparseable UPDATELEDS payload for {device_id:?}");
                    return false;
                };
                let Some(entry) = self.cache.get_mut(device_id) else {
                    return false; // device not cached — nothing to apply to
                };
                Arc::make_mut(entry).colors = colors;
                if self.freshness.get(device_id) == Some(&Freshness::PendingWrite) {
                    self.freshness.insert(*device_id, Freshness::Confirmed);
                }
                true
            }
            Event::SignalUpdate {
                device_id,
                reason: _,
                payload,
            } => {
                if !self.ids.contains(device_id) {
                    log::debug!("ignoring SignalUpdate for unknown device {device_id:?}");
                    return false;
                }
                let mut r = ByteReader::new(payload);
                match ControllerData::parse_body(&mut r) {
                    Ok(data) => {
                        if r.remaining() > 0 {
                            log::warn!(
                                "SignalUpdate payload for {device_id:?} has {} trailing bytes",
                                r.remaining()
                            );
                        }
                        self.cache_controller_data(*device_id, Arc::new(data));
                        true
                    }
                    Err(e) => {
                        log::warn!("unparseable SignalUpdate payload for {device_id:?}: {e}");
                        false
                    }
                }
            }
            Event::Ack {
                device_id,
                acked_packet_id,
                status,
            } if *status != AckStatus::Ok => {
                if PacketId::from_raw(*acked_packet_id).is_some_and(|id| id.mutates_cache()) {
                    log::warn!(
                        "server rejected cache-mutating packet {acked_packet_id:#x} for {device_id:?}: {status:?}; dropping optimistic cache entry"
                    );
                    self.cache.remove(device_id);
                    self.freshness.insert(*device_id, Freshness::Stale);
                    return true;
                }
                false
            }
            Event::ServerFlags(flags) => {
                if self.server_flags == *flags {
                    return false;
                }
                self.server_flags = *flags;
                true
            }
            // `Event::Lagged` never arrives here: lag is a *receiver-side*
            // condition, and `Client::next_event` delivers the marker to
            // the lagging caller itself (audit A4). Subscriber lag does
            // not affect the actor's cache.
            _ => false,
        }
    }

    /// Publish the current state as a new snapshot (COW swap).
    ///
    /// A7: wait-free `ArcSwap` store — the actor is the only writer and
    /// readers only clone an `Arc` on `load()`. The old tokio
    /// try-write-and-spin could *silently skip* the publication after 64
    /// failed spins, leaving the snapshot behind; a store cannot. And
    /// unlike the `RwLock` it replaced, there is no poison to ignore: a
    /// panicked reader can never wedge the publisher (audit v3 §3.2).
    fn publish_snapshot(&self) {
        let snap = Snapshot {
            ids: self.ids.clone().into_boxed_slice().into(),
            controllers: self.cache.clone(),
            freshness: self.freshness.clone(),
            server_flags: self.server_flags,
            generation: self.generation,
        };
        self.shared.snapshot.store(Arc::new(snap));
    }

    /// Graceful close: bounded write flush, then drop the socket.
    async fn graceful_close(&mut self) {
        // Give pending writes one bounded chance to land.
        let deadline = tokio::time::sleep(Duration::from_secs(1));
        tokio::pin!(deadline);
        loop {
            if self.led_frames.is_empty()
                && self.control_queue.is_empty()
                && self.out_off >= self.out_buf.len()
            {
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

/// Clone helpers: `SessionFault`/`Error` carry `io::Error` (not Clone), so
/// faults are cloned by reconstruction with the same kind and message.
trait CloneFault {
    fn clone_fault(&self) -> SessionFault;
    fn clone_err(&self) -> Error;
}

impl CloneFault for SessionFault {
    fn clone_fault(&self) -> SessionFault {
        match self {
            SessionFault::Eof => SessionFault::Eof,
            SessionFault::MalformedHeader { reason } => SessionFault::MalformedHeader {
                reason: reason.clone(),
            },
            SessionFault::OversizedFrame { size, max } => SessionFault::OversizedFrame {
                size: *size,
                max: *max,
            },
            SessionFault::WriteIo(e) => {
                SessionFault::WriteIo(std::io::Error::new(e.kind(), e.to_string()))
            }
            SessionFault::ReadIo(e) => {
                SessionFault::ReadIo(std::io::Error::new(e.kind(), e.to_string()))
            }
            SessionFault::RequestTimeout(d) => SessionFault::RequestTimeout(*d),
            SessionFault::WriteTimeout(d) => SessionFault::WriteTimeout(*d),
            SessionFault::Shutdown => SessionFault::Shutdown,
        }
    }

    fn clone_err(&self) -> Error {
        Error::Session(self.clone_fault())
    }
}

impl CloneFault for Error {
    fn clone_fault(&self) -> SessionFault {
        match self {
            Error::Session(f) => f.clone_fault(),
            _ => SessionFault::Shutdown,
        }
    }

    fn clone_err(&self) -> Error {
        match self {
            Error::Session(f) => Error::Session(f.clone_fault()),
            Error::Timeout { op, after } => Error::Timeout {
                op: *op,
                after: *after,
            },
            other => {
                log::debug!("cloning non-clonable error as Io: {other}");
                Error::Io(std::io::Error::other(other.to_string()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_shared() -> Arc<SessionShared> {
        let (events, rx) = broadcast::channel(4);
        Arc::new(SessionShared {
            snapshot: arc_swap::ArcSwap::from_pointee(Snapshot::empty()),
            events,
            events_rx: tokio::sync::Mutex::new(rx),
            dead: AtomicBool::new(false),
            stats: Stats::default(),
        })
    }

    /// An actor with default config and shared state (the first-connect
    /// oneshot is dropped by the test — nobody is waiting for it).
    fn test_actor() -> Actor {
        let (ftx, _frx) = oneshot::channel();
        Actor::new(SessionConfig::default(), test_shared(), ftx)
    }

    /// Golden-wire regression (audit C4, reshaped by F2): the actor-spliced
    /// `UpdateLeds` frame must be the wire payload (u32 data_size, u16
    /// num_colors, [r,g,b,0]*n — produced at the inlet by
    /// `UpdateLeds::serialize_colors`) behind a header carrying the
    /// *target* device. The old (wrong) layout was u32 1 + u32 device +
    /// u32 count + colors with a hardcoded DeviceId(0) header.
    #[test]
    fn golden_update_leds_frame() {
        let mut actor = test_actor();
        let (tx, mut rx) = oneshot::channel();
        // The inlet-serialized payload for two colors (red, green).
        let payload: Vec<u8> = vec![
            0x0E, 0x00, 0x00, 0x00, // data_size = 14
            0x02, 0x00, // 2 colors
            0xFF, 0x00, 0x00, 0x00, // red
            0x00, 0xFF, 0x00, 0x00, // green
        ];
        actor.led_frames.insert(DeviceId(1), (payload, tx));

        assert!(actor.serialize_pending());

        // header: magic | device 1 | UpdateLeds (1050) | size 14
        let header: Vec<u8> = vec![
            0x4F, 0x52, 0x47, 0x42, 0x01, 0x00, 0x00, 0x00, 0x1A, 0x04, 0x00, 0x00, 0x0E, 0x00,
            0x00, 0x00,
        ];
        let mut expected = header;
        expected.extend_from_slice(&[
            0x0E, 0x00, 0x00, 0x00, 0x02, 0x00, 0xFF, 0x00, 0x00, 0x00, 0x00, 0xFF, 0x00, 0x00,
        ]);
        assert_eq!(actor.out_buf, expected);
        // The caller's reply slot is queued for post-write resolution.
        assert_eq!(actor.out_replies.len(), 1);
        assert!(matches!(
            rx.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
    }

    /// Golden-wire regression (audit C5): the auto-ACK for
    /// ProfileAboutToLoad must be a full 8-byte Ack payload — u32
    /// acked_packet_id (159) + u32 status (0) — not an empty Ack (the old
    /// behaviour made the peer read two u32s past the packet).
    #[test]
    fn golden_auto_ack_bytes() {
        let bytes = auto_ack_bytes(PacketId::ProfileAboutToLoad, DeviceId(3));
        // header: magic | device 3 | Ack (10) | size 8
        let header: Vec<u8> = vec![
            0x4F, 0x52, 0x47, 0x42, 0x03, 0x00, 0x00, 0x00, 0x0A, 0x00, 0x00, 0x00, 0x08, 0x00,
            0x00, 0x00,
        ];
        // payload: acked 159 (ProfileAboutToLoad) | status ok
        let payload: Vec<u8> = vec![0x9F, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
        let mut expected = header;
        expected.extend_from_slice(&payload);
        assert_eq!(bytes, expected);
    }

    /// `handle_frame` must return the ACK bytes for ProfileAboutToLoad (the
    /// caller flushes them) and `None` for everything else.
    #[test]
    fn handle_frame_returns_ack_only_for_profile_about_to_load() {
        let mut actor = test_actor();

        let ack = actor.handle_frame(
            Header::new(PacketId::ProfileAboutToLoad, DeviceId(1), 0),
            Vec::new(),
        );
        assert_eq!(
            ack,
            Some(auto_ack_bytes(PacketId::ProfileAboutToLoad, DeviceId(1)))
        );

        // Unknown packets parse to no event and need no ACK.
        assert!(actor
            .handle_frame(
                Header::new(PacketId::Unknown(9999), DeviceId(1), 0),
                Vec::new()
            )
            .is_none());
    }

    /// A9 regression: freshly connected streams carry SO_KEEPALIVE, and
    /// TCP_NODELAY — set *after* the keepalive round trip (the round trip
    /// can reset other socket options; the pre-actor client hit exactly
    /// that, commit `6885bee`) — survives.
    #[tokio::test]
    async fn enable_keepalive_sets_so_keepalive() {
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        // Connect completes via the listener backlog; no accept needed —
        // enable_keepalive performs no I/O on the peer.
        let stream = TcpStream::connect(addr).await.unwrap();

        let stream = Actor::enable_keepalive(stream).unwrap();
        stream.set_nodelay(true).unwrap();

        // Inspect through a duplicated fd (socket2 takes ownership).
        let std_stream = stream.into_std().unwrap();
        let dup = std_stream.try_clone().unwrap();
        let sock = socket2::Socket::from(dup);
        assert!(sock.keepalive().unwrap(), "SO_KEEPALIVE must be set");
        assert!(sock.tcp_nodelay().unwrap(), "TCP_NODELAY must survive");
    }

    // (The old `serialize_pending_rejects_oversized_led_frame` test is
    // gone with F2: oversize is now impossible by construction — the
    // inlet serializes through `UpdateLeds::serialize_colors`, which
    // rejects > u16::MAX colors with `TooManyItems` before a command is
    // ever queued; see `protocol::packets::update_leds` tests.)

    /// C1 regression: a frame read future dropped mid-frame (the `select!`
    /// cmd branch won) must not lose the bytes already consumed — a command
    /// processed between the drop and the resume, then the frame completes
    /// exactly where it stopped.
    #[tokio::test]
    async fn partial_frame_survives_command_handling() {
        use tokio::io::AsyncWriteExt;
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut actor = test_actor();
        let stream = TcpStream::connect(addr).await.unwrap();
        let (mut peer, _accepted) = listener.accept().await.unwrap();
        let (read, write) = stream.into_split();
        actor.read = Some(read);
        actor.write = Some(write);

        // Peer sends one frame, split mid-payload.
        let payload = [1u8, 2, 3, 4, 5, 6, 7, 8];
        let header = Header::new(PacketId::Ack, DeviceId(1), payload.len() as u32);
        let mut frame = Vec::new();
        frame.extend_from_slice(&header.serialize());
        frame.extend_from_slice(&payload);
        let split = crate::protocol::HEADER_SIZE + 4;
        peer.write_all(&frame[..split]).await.unwrap();

        // The frame future loses the select: dropped mid-read.
        let dropped = tokio::time::timeout(Duration::from_millis(50), actor.next_frame()).await;
        assert!(
            dropped.is_err(),
            "frame incomplete — future must stay pending"
        );

        // A concurrent command is processed between drop and resume.
        let (tx, _rx) = oneshot::channel();
        let outcome = actor
            .handle_command(Command::SendControl {
                packet: PacketId::RequestRescanDevices,
                device: DeviceId(1),
                payload: vec![7],
                target: None,
                reply: tx,
            })
            .await;
        assert!(matches!(outcome, LoopOutcome::Continue));
        assert_eq!(actor.control_queue.len(), 1);

        // Resume: the rest arrives; the frame must reassemble intact.
        peer.write_all(&frame[split..]).await.unwrap();
        let (h, body) = actor.next_frame().await.unwrap();
        assert_eq!(h.packet_id, PacketId::Ack);
        assert_eq!(body, payload);
        // ...and the command state was not clobbered by the read.
        assert_eq!(actor.control_queue.len(), 1);
    }

    /// C2 regression: a session fault clears the socket halves *and they
    /// stay cleared* — there is no take/restore path that could resurrect
    /// stale halves over a replaced session.
    #[tokio::test]
    async fn fault_clears_socket_and_fails_waiters() {
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let stream = TcpStream::connect(addr).await.unwrap();
        let (_peer, _accepted) = listener.accept().await.unwrap();

        let mut actor = test_actor();
        let (read, write) = stream.into_split();
        actor.read = Some(read);
        actor.write = Some(write);

        let (ltx, mut lrx) = oneshot::channel();
        // Minimal valid UpdateLeds payload (0 colors) — content is
        // irrelevant, the fault must fail the reply anyway.
        actor
            .led_frames
            .insert(DeviceId(1), (vec![6, 0, 0, 0, 0, 0], ltx));
        let (ctx, mut crx) = oneshot::channel();
        actor.control_queue.push_back(PendingFrame {
            bytes: vec![0; 16],
            reply: ctx,
        });

        actor.on_fault(Error::Session(SessionFault::Eof));

        assert!(actor.read.is_none() && actor.write.is_none());
        assert!(actor.led_frames.is_empty() && actor.control_queue.is_empty());
        match crx.try_recv() {
            Ok(Err(Error::Session(SessionFault::Eof))) => {}
            other => panic!("control reply must get the fault, got {other:?}"),
        }
        match lrx.try_recv() {
            Ok(Err(Error::Session(SessionFault::Eof))) => {}
            other => panic!("LED reply must get the fault, got {other:?}"),
        }
    }

    /// C3 regression: a failed *first* connect kills the actor instead of
    /// lurking as an orphan retry loop (the handle side observes `dead`).
    #[tokio::test]
    async fn first_connect_failure_kills_actor() {
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener); // port closed: connect is refused

        let cfg = SessionConfig {
            addr: addr.into(),
            auto_reconnect: true, // old behaviour: retry forever in background
            ..Default::default()
        };
        let (shared, _cmd_tx, first) = spawn(cfg);

        // C7: the real first-connect error (connection refused → Io) is
        // reported through the oneshot, not swallowed into Shutdown.
        let outcome = tokio::time::timeout(Duration::from_secs(2), first)
            .await
            .expect("actor never reported the first-connect outcome")
            .expect("actor dropped the first-connect sender");
        assert!(
            matches!(outcome, Err(Error::Io(_))),
            "expected the real I/O error, got {outcome:?}"
        );

        // ...and the actor is gone (C3), not an orphan retry loop.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while !shared.dead.load(Ordering::SeqCst) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "actor became an orphan retry loop"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Mock-server-backed regressions (C2 reconnect-in-place, C3 lifecycle).
    #[cfg(feature = "test-utils")]
    mod mock {
        use super::*;
        use crate::session::Client;
        use crate::test_utils::MockServer;

        fn cfg_for(server: &MockServer) -> SessionConfig {
            SessionConfig {
                addr: server.addr().into(),
                request_timeout: Duration::from_secs(2),
                ..Default::default()
            }
        }

        /// Wait until the published snapshot reaches `gen` (or fail).
        async fn wait_generation(shared: &Arc<SessionShared>, gen: u64) {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            loop {
                if shared.snapshot.load().generation >= gen {
                    return;
                }
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "generation never reached {gen}"
                );
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }

        /// Wait until the actor task has exited (or fail).
        async fn wait_dead(shared: &Arc<SessionShared>) {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
            while !shared.dead.load(Ordering::SeqCst) {
                assert!(tokio::time::Instant::now() < deadline, "actor did not exit");
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }

        /// C2 regression: `Reconnect` replaces the socket *in place* and the
        /// new session serves requests. (The old take/restore loop put the
        /// stale, already-dead halves back after the reconnect.)
        #[tokio::test]
        async fn reconnect_replaces_socket_and_session_works() {
            let server = MockServer::start().await.unwrap();
            let (shared, cmd_tx, _first) = spawn(cfg_for(&server));
            wait_generation(&shared, 1).await;

            let (tx, rx) = oneshot::channel();
            cmd_tx.send(Command::Reconnect { reply: tx }).await.unwrap();
            let r = tokio::time::timeout(Duration::from_secs(5), rx)
                .await
                .expect("reconnect hung")
                .unwrap();
            assert!(r.is_ok(), "reconnect failed: {r:?}");
            wait_generation(&shared, 2).await;

            // The session is alive: a request round-trips on the NEW socket.
            let mut w = ByteWriter::new();
            w.write_u32(crate::session::handshake::PROTOCOL_VERSION);
            let (tx, rx) = oneshot::channel();
            cmd_tx
                .send(Command::Request {
                    packet: PacketId::RequestControllerCount,
                    device: DeviceId(0),
                    payload: w.into_bytes(),
                    reply: tx,
                })
                .await
                .unwrap();
            let r = tokio::time::timeout(Duration::from_secs(5), rx)
                .await
                .expect("request hung")
                .unwrap();
            assert!(r.is_ok(), "request on new session failed: {r:?}");
            assert!(!shared.dead.load(Ordering::SeqCst));

            server.shutdown().await;
        }

        /// C3 regression: `Command::Close` actually terminates the actor.
        #[tokio::test]
        async fn close_command_terminates_actor() {
            let server = MockServer::start().await.unwrap();
            let (shared, cmd_tx, _first) = spawn(cfg_for(&server));
            wait_generation(&shared, 1).await;

            let (tx, rx) = oneshot::channel();
            cmd_tx.send(Command::Close { reply: tx }).await.unwrap();
            let reply = tokio::time::timeout(Duration::from_secs(5), rx)
                .await
                .expect("close hung")
                .expect("actor died without replying to Close");
            assert!(reply.is_ok());

            wait_dead(&shared).await;
            server.shutdown().await;
        }

        /// C3 regression: dropping every command sender (all `Client`
        /// handles) closes the channel and stops the actor — no leak.
        #[tokio::test]
        async fn dropping_senders_terminates_actor() {
            let server = MockServer::start().await.unwrap();
            let (shared, cmd_tx, _first) = spawn(cfg_for(&server));
            wait_generation(&shared, 1).await;

            drop(cmd_tx);
            wait_dead(&shared).await;
            server.shutdown().await;
        }

        /// A2 regression: a cache-mutating packet marks the descriptor
        /// Stale, and the next layout-dependent write is refused with
        /// LayoutUnavailable until the descriptor is re-fetched
        /// (Confirmed). An accepted `SetLeds` marks PendingWrite.
        #[tokio::test]
        async fn cache_mutating_write_marks_stale_and_gates_next_write() {
            let mut actor = test_actor();
            actor.ids = vec![DeviceId(1)];
            actor
                .cache_controller_data(DeviceId(1), Arc::new(ControllerData::mock_simple("KB", 2)));
            assert_eq!(actor.freshness[&DeviceId(1)], Freshness::Confirmed);

            // SetHidden changes server-side state; the cached entry is
            // suspect from now on (published Stale for the handle side).
            let (tx, _rx) = oneshot::channel();
            actor
                .handle_command(Command::SendControl {
                    packet: PacketId::SetHidden,
                    device: DeviceId(1),
                    payload: vec![0],
                    target: None,
                    reply: tx,
                })
                .await;
            assert_eq!(actor.freshness[&DeviceId(1)], Freshness::Stale);

            // A geometry-dependent write is refused until re-fetch.
            let (tx, mut rx) = oneshot::channel();
            actor
                .handle_command(Command::SetLeds {
                    device: DeviceId(1),
                    payload: vec![
                        0x0E, 0x00, 0x00, 0x00, // data_size 14
                        0x02, 0x00, // 2 colors
                        0x01, 0x02, 0x03, 0x00, 0x01, 0x02, 0x03, 0x00,
                    ],
                    reply: tx,
                })
                .await;
            assert!(matches!(
                rx.try_recv(),
                Ok(Err(Error::Validation(ValidationError::LayoutUnavailable(
                    DeviceId(1)
                ))))
            ));

            // Re-fetch the descriptor (Confirmed) → the write goes
            // through and is marked PendingWrite until the UPDATELEDS
            // echo arrives (A3).
            actor
                .cache_controller_data(DeviceId(1), Arc::new(ControllerData::mock_simple("KB", 2)));
            let (tx, mut rx) = oneshot::channel();
            actor
                .handle_command(Command::SetLeds {
                    device: DeviceId(1),
                    payload: vec![
                        0x0E, 0x00, 0x00, 0x00, // data_size 14
                        0x02, 0x00, // 2 colors
                        0x01, 0x02, 0x03, 0x00, 0x01, 0x02, 0x03, 0x00,
                    ],
                    reply: tx,
                })
                .await;
            assert!(
                matches!(rx.try_recv(), Err(oneshot::error::TryRecvError::Empty)),
                "accepted write resolves the reply after the flush"
            );
            assert!(actor.led_frames.contains_key(&DeviceId(1)));
            assert_eq!(actor.freshness[&DeviceId(1)], Freshness::PendingWrite);
        }

        /// A3 regression: an UPDATELEDS SignalUpdate applies the new colors
        /// to the cached descriptor and confirms a pending LED write — the
        /// old code returned here early and left `colors` frozen forever.
        #[test]
        fn updateleds_signal_update_applies_colors_and_confirms() {
            let mut actor = test_actor();
            actor
                .cache
                .insert(DeviceId(1), Arc::new(ControllerData::mock_simple("KB", 2)));
            actor.freshness.insert(DeviceId(1), Freshness::PendingWrite);

            // Color Description payload: u16 count + [r,g,b,0] × n —
            // exactly what `Event::signal_update_colors` parses.
            let mut w = ByteWriter::new();
            w.write_u16(2);
            w.write_colors(&[
                crate::protocol::Color::new(1, 2, 3),
                crate::protocol::Color::new(4, 5, 6),
            ]);
            let event = Event::SignalUpdate {
                device_id: DeviceId(1),
                reason: crate::events::signal_reason::UPDATELEDS,
                payload: w.into_bytes(),
            };
            actor.apply_event(&event);

            let cached = Arc::clone(&actor.cache[&DeviceId(1)]);
            assert_eq!(
                cached.colors,
                vec![
                    crate::protocol::Color::new(1, 2, 3),
                    crate::protocol::Color::new(4, 5, 6),
                ]
            );
            assert_eq!(
                actor.freshness[&DeviceId(1)],
                Freshness::Confirmed,
                "the UPDATELEDS echo confirms a pending LED write"
            );
        }

        /// A3: colors apply, but geometry is *not* blessed — a Stale
        /// descriptor (e.g. after a resize) stays Stale through a
        /// color-only update.
        #[test]
        fn updateleds_does_not_confirm_stale_geometry() {
            let mut actor = test_actor();
            actor
                .cache
                .insert(DeviceId(1), Arc::new(ControllerData::mock_simple("KB", 2)));
            actor.freshness.insert(DeviceId(1), Freshness::Stale);

            let mut w = ByteWriter::new();
            w.write_u16(1);
            w.write_colors(&[crate::protocol::Color::new(9, 9, 9)]);
            let event = Event::SignalUpdate {
                device_id: DeviceId(1),
                reason: crate::events::signal_reason::UPDATELEDS,
                payload: w.into_bytes(),
            };
            actor.apply_event(&event);

            assert_eq!(actor.cache[&DeviceId(1)].colors.len(), 1);
            assert_eq!(actor.freshness[&DeviceId(1)], Freshness::Stale);
        }

        /// A1 regression: a fired write deadline faults the session — the
        /// kernel may have taken part of the frame, so the old "keep the
        /// offset and retry silently" behaviour broke the "error means
        /// not delivered" contract (a FLASH duplicate hazard). The queued
        /// reply gets the fault and the socket is dropped.
        #[tokio::test]
        async fn write_timeout_faults_session() {
            // Real TCP pair with a tiny send buffer; the server side
            // accepts and never reads, so the write parks and the
            // deadline fires. (std's buffer setter is unstable —
            // socket2 does the job; this is the dependency's one use.)
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let client = std::net::TcpStream::connect(addr).unwrap();
            let sock = socket2::Socket::from(client.try_clone().unwrap());
            sock.set_send_buffer_size(4096).unwrap();
            drop(sock);
            let _server = listener.accept().unwrap(); // hold, never read
            client.set_nonblocking(true).unwrap();
            let stream = tokio::net::TcpStream::from_std(client).unwrap();
            let (read, write) = stream.into_split();

            let mut actor = test_actor();
            actor.cfg.write_timeout = Duration::from_millis(100);
            actor.read = Some(read);
            actor.write = Some(write);
            let (tx, mut rx) = oneshot::channel();
            actor.control_queue.push_back(PendingFrame {
                bytes: vec![0u8; 256 * 1024], // far beyond the send buffer
                reply: tx,
            });

            actor.drain_outbound().await;

            assert!(actor.read.is_none(), "fault must drop the socket");
            assert!(actor.write.is_none());
            match rx.try_recv() {
                Ok(Err(Error::Session(SessionFault::WriteTimeout(_)))) => {}
                other => panic!("expected a WriteTimeout fault on the reply, got {other:?}"),
            }
            assert_eq!(
                actor
                    .shared
                    .stats
                    .faults
                    .write_timeout
                    .load(Ordering::Relaxed),
                1
            );
        }

        /// A5 regression: server pushes that arrive *during* the handshake
        /// are replayed through the event path instead of being dropped
        /// forever. Observable via the auto-ACK: the server pushes
        /// ProfileAboutToLoad mid-negotiation; the old code skipped the
        /// frame and no ACK would ever arrive.
        #[tokio::test]
        async fn handshake_pushes_are_replayed() {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();

            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();

                // Push ProfileAboutToLoad immediately — before answering
                // the protocol request.
                let header = Header::new(PacketId::ProfileAboutToLoad, DeviceId(0), 0);
                stream.write_all(&header.serialize()).await.unwrap();

                // Complete the handshake: answer the protocol request,
                // then wait for SetClientFlags and send the server flags.
                loop {
                    let (header, _body) = crate::session::framing::read_frame(&mut stream)
                        .await
                        .unwrap();
                    match header.packet_id {
                        PacketId::RequestProtocolVersion => {
                            let mut w = ByteWriter::new();
                            w.write_u32(handshake::PROTOCOL_VERSION);
                            let payload = w.into_bytes();
                            let h = Header::new(
                                PacketId::RequestProtocolVersion,
                                DeviceId(0),
                                payload.len() as u32,
                            );
                            stream.write_all(&h.serialize()).await.unwrap();
                            stream.write_all(&payload).await.unwrap();
                        }
                        PacketId::SetClientFlags => {
                            let mut w = ByteWriter::new();
                            w.write_u32(0);
                            let payload = w.into_bytes();
                            let h = Header::new(
                                PacketId::SetServerFlags,
                                DeviceId(0),
                                payload.len() as u32,
                            );
                            stream.write_all(&h.serialize()).await.unwrap();
                            stream.write_all(&payload).await.unwrap();
                            break;
                        }
                        _ => {}
                    }
                }

                // Wait (bounded) for the replayed auto-ACK, answering the
                // controller-count request with an empty list on the way.
                let got = tokio::time::timeout(Duration::from_secs(2), async {
                    loop {
                        let (header, body) = crate::session::framing::read_frame(&mut stream)
                            .await
                            .unwrap();
                        if header.packet_id == PacketId::RequestControllerCount {
                            let payload = [0u8; 4]; // empty list
                            let h =
                                Header::new(PacketId::RequestControllerCount, header.device_id, 4);
                            stream.write_all(&h.serialize()).await.unwrap();
                            stream.write_all(&payload).await.unwrap();
                            continue;
                        }
                        if header.packet_id == PacketId::Ack {
                            return (header, body);
                        }
                    }
                })
                .await;
                assert!(
                    got.is_ok(),
                    "auto-ACK for the replayed push never arrived (A5 regression)"
                );

                let (header, body) = got.unwrap();
                assert_eq!(header.device_id, DeviceId(0));
                // Payload: acked 159 (ProfileAboutToLoad) + status ok.
                assert_eq!(body, vec![0x9F, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
            });

            let cfg = SessionConfig {
                addr: addr.into(),
                ..Default::default()
            };
            let _client = Client::connect_with(cfg).await.unwrap();

            // The server task carries the assertions; awaiting it fails
            // the test on a panic.
            server.await.unwrap();
        }

        /// §2.2 (audit v3) regression: an auto-ACK for a push that arrives
        /// *while a request is in flight* must be flushed during the wait —
        /// the old code wrote it inline in the read loop (`write_all`),
        /// an unbounded block when the kernel send buffer is full (the
        /// request deadline does not apply to it). The ACK now goes
        /// through the bounded outbound drain, and the request still
        /// completes.
        #[tokio::test]
        async fn auto_ack_flushed_during_inflight_request() {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();

            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();

                // Handshake: answer the protocol request, then the client
                // flags (same shape as the A5 test above).
                loop {
                    let (header, _body) = crate::session::framing::read_frame(&mut stream)
                        .await
                        .unwrap();
                    match header.packet_id {
                        PacketId::RequestProtocolVersion => {
                            let mut w = ByteWriter::new();
                            w.write_u32(handshake::PROTOCOL_VERSION);
                            let payload = w.into_bytes();
                            let h = Header::new(
                                PacketId::RequestProtocolVersion,
                                DeviceId(0),
                                payload.len() as u32,
                            );
                            stream.write_all(&h.serialize()).await.unwrap();
                            stream.write_all(&payload).await.unwrap();
                        }
                        PacketId::SetClientFlags => {
                            let mut w = ByteWriter::new();
                            w.write_u32(0);
                            let payload = w.into_bytes();
                            let h = Header::new(
                                PacketId::SetServerFlags,
                                DeviceId(0),
                                payload.len() as u32,
                            );
                            stream.write_all(&h.serialize()).await.unwrap();
                            stream.write_all(&payload).await.unwrap();
                            break;
                        }
                        _ => {}
                    }
                }

                // The initial sync (connect_and_sync) sends
                // RequestControllerCount; answer it with an empty list,
                // then wait for the test's RequestControllerData. The
                // request is sent only once its command is being handled,
                // so the push below is guaranteed to land *during* the
                // request wait.
                let header = loop {
                    let (header, _body) = crate::session::framing::read_frame(&mut stream)
                        .await
                        .unwrap();
                    if header.packet_id == PacketId::RequestControllerCount {
                        let payload = [0u8; 4]; // empty list
                        let h = Header::new(PacketId::RequestControllerCount, header.device_id, 4);
                        stream.write_all(&h.serialize()).await.unwrap();
                        stream.write_all(&payload).await.unwrap();
                        continue;
                    }
                    break header;
                };
                assert_eq!(header.packet_id, PacketId::RequestControllerData);
                let h = Header::new(PacketId::ProfileAboutToLoad, DeviceId(0), 0);
                stream.write_all(&h.serialize()).await.unwrap();

                // Answer with a minimal descriptor.
                let data = ControllerData::mock_simple("Bench", 0);
                let mut w = ByteWriter::new();
                data.serialize(&mut w).unwrap();
                let payload = w.into_bytes();
                let h = Header::new(
                    PacketId::RequestControllerData,
                    header.device_id,
                    payload.len() as u32,
                );
                stream.write_all(&h.serialize()).await.unwrap();
                stream.write_all(&payload).await.unwrap();

                // The auto-ACK must arrive within the bounded window —
                // no deadlock behind the in-flight request.
                let got = tokio::time::timeout(Duration::from_secs(2), async {
                    loop {
                        let (header, body) = crate::session::framing::read_frame(&mut stream)
                            .await
                            .unwrap();
                        if header.packet_id == PacketId::Ack {
                            return (header, body);
                        }
                    }
                })
                .await;
                assert!(
                    got.is_ok(),
                    "auto-ACK for the in-flight push never arrived (§2.2 regression)"
                );

                let (header, body) = got.unwrap();
                assert_eq!(header.device_id, DeviceId(0));
                // Payload: acked 159 (ProfileAboutToLoad) + status ok.
                assert_eq!(body, vec![0x9F, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
            });

            let client = Client::connect_with(SessionConfig {
                addr: addr.into(),
                request_timeout: Duration::from_secs(2),
                ..Default::default()
            })
            .await
            .unwrap();

            let result = client.controller_data(DeviceId(1)).await;
            assert!(
                result.is_ok(),
                "request must complete despite the interleaved push: {result:?}"
            );

            // The server task carries the assertions; awaiting it fails
            // the test on a panic.
            server.await.unwrap();
        }

        /// Stray-Ack cross-match regression (found via a flaky
        /// `live_settings_manager_roundtrip`): the server answers every
        /// v6 request with `[reply][Ack]`, the completion Ack going out
        /// right after the data frame. When the next request of the *same*
        /// (packet_id, device) kind is sent before that Ack is consumed,
        /// the header alone cannot tell the stale Ack from the new
        /// request's own — the old code resolved the new wait with the
        /// stale Ack (`EmptyAckForDataRequest`). `request_on_wire` /
        /// `fetch_controller_data_batch` now attribute marked Acks to the
        /// request that earned them and keep waiting.
        ///
        /// The server below delays each completion Ack by 50 ms so it is
        /// *still in flight* when the next identical request is being
        /// processed — exactly the live failure window (a loaded server
        /// leaves the Ack inbound for microseconds-to-milliseconds; the
        /// delay makes the window deterministic). Round 1's wait reads
        /// round 0's stale Ack first: under the old code that resolves
        /// the wait with an error, under the fix it is attributed and
        /// consumed.
        #[tokio::test]
        async fn back_to_back_identical_requests_do_not_cross_match_acks() {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            const ROUNDS: usize = 5;

            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();

                // Handshake: answer the protocol request, then the client
                // flags (same shape as the A5 test above).
                loop {
                    let (header, _body) = crate::session::framing::read_frame(&mut stream)
                        .await
                        .unwrap();
                    match header.packet_id {
                        PacketId::RequestProtocolVersion => {
                            let mut w = ByteWriter::new();
                            w.write_u32(handshake::PROTOCOL_VERSION);
                            let payload = w.into_bytes();
                            let h = Header::new(
                                PacketId::RequestProtocolVersion,
                                DeviceId(0),
                                payload.len() as u32,
                            );
                            stream.write_all(&h.serialize()).await.unwrap();
                            stream.write_all(&payload).await.unwrap();
                        }
                        PacketId::SetClientFlags => {
                            let mut w = ByteWriter::new();
                            w.write_u32(0);
                            let payload = w.into_bytes();
                            let h = Header::new(
                                PacketId::SetServerFlags,
                                DeviceId(0),
                                payload.len() as u32,
                            );
                            stream.write_all(&h.serialize()).await.unwrap();
                            stream.write_all(&payload).await.unwrap();
                            break;
                        }
                        _ => {}
                    }
                }

                // Serve exactly ROUNDS schema requests with the real
                // server's reply shape: data frame immediately, then the
                // completion Ack *50 ms later* (the regression window).
                // The initial sync's RequestControllerCount is answered
                // inline (it is not one of the rounds).
                let mut served = 0;
                while served < ROUNDS {
                    let (header, _body) = crate::session::framing::read_frame(&mut stream)
                        .await
                        .unwrap();
                    if header.packet_id == PacketId::RequestControllerCount {
                        let payload = [0u8; 4]; // empty list
                        let h = Header::new(PacketId::RequestControllerCount, header.device_id, 4);
                        stream.write_all(&h.serialize()).await.unwrap();
                        stream.write_all(&payload).await.unwrap();
                        continue;
                    }
                    assert_eq!(
                        header.packet_id,
                        PacketId::GetSettingsSchema,
                        "round {served}: expected a schema request, got {:?}",
                        header.packet_id
                    );

                    // Data frame: null-terminated JSON (what
                    // get_settings_schema parses).
                    let reply = format!("{{\"round\":{served}}}").into_bytes();
                    let h = Header::new(
                        PacketId::GetSettingsSchema,
                        header.device_id,
                        reply.len() as u32 + 1,
                    );
                    stream.write_all(&h.serialize()).await.unwrap();
                    stream.write_all(&reply).await.unwrap();
                    stream.write_all(&[0u8]).await.unwrap();

                    // The Ack is still in flight when the client issues
                    // the next identical request — the regression window.
                    tokio::time::sleep(Duration::from_millis(50)).await;

                    // Completion Ack: acked_pkt_id + status, 8 bytes —
                    // exactly what the real server's SendAck writes.
                    let mut w = ByteWriter::new();
                    w.write_u32(PacketId::GetSettingsSchema.as_raw());
                    w.write_u32(0); // status ok
                    let ack = w.into_bytes();
                    let h = Header::new(PacketId::Ack, header.device_id, ack.len() as u32);
                    stream.write_all(&h.serialize()).await.unwrap();
                    stream.write_all(&ack).await.unwrap();

                    served += 1;
                }
            });

            let client = Client::connect_with(SessionConfig {
                addr: addr.into(),
                request_timeout: Duration::from_secs(2),
                ..Default::default()
            })
            .await
            .unwrap();

            // Back to back: round N's wait must survive round N-1's
            // still-in-flight Ack (5 rounds × 50 ms ≈ 250 ms total).
            for round in 0..ROUNDS {
                let schema = client
                    .get_settings_schema(&format!("S{round}"))
                    .await
                    .unwrap_or_else(|e| {
                        panic!("round {round}: {e} — stray Ack cross-matched (regression)")
                    });
                assert_eq!(schema, format!("{{\"round\":{round}}}"));
            }

            // The server task carries the round assertions; awaiting it
            // fails the test on a panic.
            server.await.unwrap();
        }

        /// Batch-path variant of the stray-Ack regression: the initial
        /// sync's descriptor fetch leaves completion Acks inbound (the
        /// server below holds them until the resync's requests are on the
        /// wire); the resync batch then sees a stale Ack for a device that
        /// *is* pending in its own batch. Without attribution the old code
        /// misresolved it as "the data never arrived" (the batch failed and
        /// rolled back); with attribution the marked Ack is consumed and
        /// the resync completes.
        #[tokio::test]
        async fn resync_batch_attributes_stray_acks_from_initial_sync() {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();

            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();

                // Handshake (same shape as the A5 test above).
                loop {
                    let (header, _body) = crate::session::framing::read_frame(&mut stream)
                        .await
                        .unwrap();
                    match header.packet_id {
                        PacketId::RequestProtocolVersion => {
                            let mut w = ByteWriter::new();
                            w.write_u32(handshake::PROTOCOL_VERSION);
                            let payload = w.into_bytes();
                            let h = Header::new(
                                PacketId::RequestProtocolVersion,
                                DeviceId(0),
                                payload.len() as u32,
                            );
                            stream.write_all(&h.serialize()).await.unwrap();
                            stream.write_all(&payload).await.unwrap();
                        }
                        PacketId::SetClientFlags => {
                            let mut w = ByteWriter::new();
                            w.write_u32(0);
                            let payload = w.into_bytes();
                            let h = Header::new(
                                PacketId::SetServerFlags,
                                DeviceId(0),
                                payload.len() as u32,
                            );
                            stream.write_all(&h.serialize()).await.unwrap();
                            stream.write_all(&payload).await.unwrap();
                            break;
                        }
                        _ => {}
                    }
                }

                async fn reply_descriptor(stream: &mut tokio::net::TcpStream, dev: DeviceId) {
                    let data = ControllerData::mock_simple(&format!("Dev{}", dev.raw()), 0);
                    let mut w = ByteWriter::new();
                    data.serialize(&mut w).unwrap();
                    let payload = w.into_bytes();
                    let h = Header::new(PacketId::RequestControllerData, dev, payload.len() as u32);
                    stream.write_all(&h.serialize()).await.unwrap();
                    stream.write_all(&payload).await.unwrap();
                }
                async fn send_ack(stream: &mut tokio::net::TcpStream, dev: DeviceId) {
                    let mut w = ByteWriter::new();
                    w.write_u32(PacketId::RequestControllerData.as_raw());
                    w.write_u32(0); // status ok
                    let ack = w.into_bytes();
                    let h = Header::new(PacketId::Ack, dev, ack.len() as u32);
                    stream.write_all(&h.serialize()).await.unwrap();
                    stream.write_all(&ack).await.unwrap();
                }

                // ── Round 0: initial sync ─────────────────────────────
                let (header, _body) = crate::session::framing::read_frame(&mut stream)
                    .await
                    .unwrap();
                assert_eq!(header.packet_id, PacketId::RequestControllerCount);
                let list = ControllerList {
                    device_ids: vec![DeviceId(1), DeviceId(2)],
                };
                let mut w = ByteWriter::new();
                list.serialize(&mut w).unwrap();
                let payload = w.into_bytes();
                let h = Header::new(
                    PacketId::RequestControllerCount,
                    header.device_id,
                    payload.len() as u32,
                );
                stream.write_all(&h.serialize()).await.unwrap();
                stream.write_all(&payload).await.unwrap();

                // The initial batch: both data replies go out, the
                // completion Acks are *held* (the regression window —
                // they must still be inbound when the resync batch runs).
                let mut initial: Vec<DeviceId> = Vec::new();
                while initial.len() < 2 {
                    let (header, _body) = crate::session::framing::read_frame(&mut stream)
                        .await
                        .unwrap();
                    assert_eq!(header.packet_id, PacketId::RequestControllerData);
                    initial.push(header.device_id);
                }
                for dev in &initial {
                    reply_descriptor(&mut stream, *dev).await;
                }

                // ── Round 1: resync ───────────────────────────────────
                let (header, _body) = crate::session::framing::read_frame(&mut stream)
                    .await
                    .unwrap();
                assert_eq!(header.packet_id, PacketId::RequestControllerCount);
                let mut w = ByteWriter::new();
                list.serialize(&mut w).unwrap();
                let payload = w.into_bytes();
                let h = Header::new(
                    PacketId::RequestControllerCount,
                    header.device_id,
                    payload.len() as u32,
                );
                stream.write_all(&h.serialize()).await.unwrap();
                stream.write_all(&payload).await.unwrap();

                let mut resync: Vec<DeviceId> = Vec::new();
                while resync.len() < 2 {
                    let (header, _body) = crate::session::framing::read_frame(&mut stream)
                        .await
                        .unwrap();
                    assert_eq!(header.packet_id, PacketId::RequestControllerData);
                    resync.push(header.device_id);
                }
                // The held Acks land *now* — while the resync batch is
                // awaiting its (not yet sent) data replies.
                for dev in &resync {
                    send_ack(&mut stream, *dev).await;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
                for dev in &resync {
                    reply_descriptor(&mut stream, *dev).await;
                }
            });

            let client = Client::connect_with(SessionConfig {
                addr: addr.into(),
                request_timeout: Duration::from_secs(2),
                ..Default::default()
            })
            .await
            .expect("initial sync must complete");

            let changes = client
                .resync()
                .await
                .expect("resync must attribute the stray Acks and succeed");
            assert!(changes.added.is_empty(), "added: {:?}", changes.added);
            assert!(changes.removed.is_empty(), "removed: {:?}", changes.removed);
            assert!(
                changes.id_changed.is_empty(),
                "id_changed: {:?}",
                changes.id_changed
            );
            assert_eq!(changes.unchanged.len(), 2);

            // The server task carries the round assertions; awaiting it
            // fails the test on a panic.
            server.await.unwrap();
        }

        /// §1.1 (audit v3) regression: descriptor fetches must be
        /// *pipelined* — every `RequestControllerData` of a batch has to
        /// arrive before the first reply goes out. This server withholds
        /// each batch's answers until it has seen all three requests; the
        /// old sequential code deadlocks against it (request 2 is only
        /// sent after reply 1), so a regression fails fast via the
        /// request timeout instead of passing.
        #[tokio::test]
        async fn resync_pipelines_descriptor_requests() {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();

            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();

                // Handshake: answer the protocol request, then the client
                // flags (same shape as the A5 test above).
                loop {
                    let (header, _body) = crate::session::framing::read_frame(&mut stream)
                        .await
                        .unwrap();
                    match header.packet_id {
                        PacketId::RequestProtocolVersion => {
                            let mut w = ByteWriter::new();
                            w.write_u32(handshake::PROTOCOL_VERSION);
                            let payload = w.into_bytes();
                            let h = Header::new(
                                PacketId::RequestProtocolVersion,
                                DeviceId(0),
                                payload.len() as u32,
                            );
                            stream.write_all(&h.serialize()).await.unwrap();
                            stream.write_all(&payload).await.unwrap();
                        }
                        PacketId::SetClientFlags => {
                            let mut w = ByteWriter::new();
                            w.write_u32(0);
                            let payload = w.into_bytes();
                            let h = Header::new(
                                PacketId::SetServerFlags,
                                DeviceId(0),
                                payload.len() as u32,
                            );
                            stream.write_all(&h.serialize()).await.unwrap();
                            stream.write_all(&payload).await.unwrap();
                            break;
                        }
                        _ => {}
                    }
                }

                // Two batches of three descriptor requests (initial sync
                // + resync), each answered only once *all three* have
                // arrived — pipelining made observable.
                let mut batch: Vec<DeviceId> = Vec::new();
                let mut rounds = 0;
                while rounds < 2 {
                    let (header, _body) = crate::session::framing::read_frame(&mut stream)
                        .await
                        .unwrap();
                    match header.packet_id {
                        PacketId::RequestControllerCount => {
                            let list = ControllerList {
                                device_ids: vec![DeviceId(1), DeviceId(2), DeviceId(3)],
                            };
                            let mut w = ByteWriter::new();
                            list.serialize(&mut w).unwrap();
                            let payload = w.into_bytes();
                            let h = Header::new(
                                PacketId::RequestControllerCount,
                                header.device_id,
                                payload.len() as u32,
                            );
                            stream.write_all(&h.serialize()).await.unwrap();
                            stream.write_all(&payload).await.unwrap();
                        }
                        PacketId::RequestControllerData => {
                            batch.push(header.device_id);
                            if batch.len() < 3 {
                                continue;
                            }
                            // All three arrived before any answer — now
                            // reply to all of them (header-matched).
                            for dev in batch.drain(..) {
                                let data =
                                    ControllerData::mock_simple(&format!("Dev{}", dev.raw()), 0);
                                let mut w = ByteWriter::new();
                                data.serialize(&mut w).unwrap();
                                let payload = w.into_bytes();
                                let h = Header::new(
                                    PacketId::RequestControllerData,
                                    dev,
                                    payload.len() as u32,
                                );
                                stream.write_all(&h.serialize()).await.unwrap();
                                stream.write_all(&payload).await.unwrap();
                            }
                            rounds += 1;
                        }
                        other => panic!("unexpected packet {other:?}"),
                    }
                }
            });

            let client = Client::connect_with(SessionConfig {
                addr: addr.into(),
                request_timeout: Duration::from_secs(2),
                ..Default::default()
            })
            .await
            .expect("initial sync must pipeline its descriptor batch");

            let changes = client
                .resync()
                .await
                .expect("resync must pipeline its descriptor batch");
            // Nothing changed between the two identical fetch rounds.
            assert!(changes.added.is_empty() && changes.removed.is_empty());
            assert_eq!(changes.unchanged.len(), 3);

            server.await.unwrap();
        }

        /// §1.1 batch semantics: a per-device problem (unparseable reply)
        /// surfaces as an error *after* the whole batch was collected, and
        /// resync rolls the state back intact (audit A6) — the old entry
        /// for the broken device survives.
        #[tokio::test]
        async fn resync_batch_device_error_rolls_back() {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();

            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();

                // Handshake (same shape as above).
                loop {
                    let (header, _body) = crate::session::framing::read_frame(&mut stream)
                        .await
                        .unwrap();
                    match header.packet_id {
                        PacketId::RequestProtocolVersion => {
                            let mut w = ByteWriter::new();
                            w.write_u32(handshake::PROTOCOL_VERSION);
                            let payload = w.into_bytes();
                            let h = Header::new(
                                PacketId::RequestProtocolVersion,
                                DeviceId(0),
                                payload.len() as u32,
                            );
                            stream.write_all(&h.serialize()).await.unwrap();
                            stream.write_all(&payload).await.unwrap();
                        }
                        PacketId::SetClientFlags => {
                            let mut w = ByteWriter::new();
                            w.write_u32(0);
                            let payload = w.into_bytes();
                            let h = Header::new(
                                PacketId::SetServerFlags,
                                DeviceId(0),
                                payload.len() as u32,
                            );
                            stream.write_all(&h.serialize()).await.unwrap();
                            stream.write_all(&payload).await.unwrap();
                            break;
                        }
                        _ => {}
                    }
                }

                // Round 0 (initial sync): both devices answer validly with
                // the names the test asserts after rollback. Round 1
                // (resync): device 1 valid, device 2 answers garbage.
                let mut round = 0;
                let mut batch: Vec<(DeviceId, Vec<u8>)> = Vec::new();
                while round < 2 {
                    let (header, _body) = crate::session::framing::read_frame(&mut stream)
                        .await
                        .unwrap();
                    match header.packet_id {
                        PacketId::RequestControllerCount => {
                            let list = ControllerList {
                                device_ids: vec![DeviceId(1), DeviceId(2)],
                            };
                            let mut w = ByteWriter::new();
                            list.serialize(&mut w).unwrap();
                            let payload = w.into_bytes();
                            let h = Header::new(
                                PacketId::RequestControllerCount,
                                header.device_id,
                                payload.len() as u32,
                            );
                            stream.write_all(&h.serialize()).await.unwrap();
                            stream.write_all(&payload).await.unwrap();
                        }
                        PacketId::RequestControllerData => {
                            batch.push((header.device_id, Vec::new()));
                            if batch.len() < 2 {
                                continue;
                            }
                            for (dev, _) in batch.drain(..) {
                                let garbage = round == 1 && dev == DeviceId(2);
                                let data = ControllerData::mock_simple(
                                    &format!(
                                        "{}{}",
                                        if round == 0 { "Init" } else { "Res" },
                                        dev.raw()
                                    ),
                                    0,
                                );
                                let mut w = ByteWriter::new();
                                if garbage {
                                    // Lies about its size: unparseable.
                                    w.write_u32(0xFFFF_FFFF);
                                } else {
                                    data.serialize(&mut w).unwrap();
                                }
                                let payload = w.into_bytes();
                                let h = Header::new(
                                    PacketId::RequestControllerData,
                                    dev,
                                    payload.len() as u32,
                                );
                                stream.write_all(&h.serialize()).await.unwrap();
                                stream.write_all(&payload).await.unwrap();
                            }
                            round += 1;
                        }
                        other => panic!("unexpected packet {other:?}"),
                    }
                }
            });

            let client = Client::connect_with(SessionConfig {
                addr: addr.into(),
                request_timeout: Duration::from_secs(2),
                ..Default::default()
            })
            .await
            .unwrap();
            // Initial sync cached both descriptors ("Init1"/"Init2").
            assert_eq!(
                client.cached_controller(DeviceId(2)).await.unwrap().name,
                "Init2"
            );

            let err = client
                .resync()
                .await
                .expect_err("garbage reply must fail the resync");
            assert!(
                matches!(err, Error::Protocol(_)),
                "expected a protocol error, got {err:?}"
            );

            // Rollback: the pre-resync entry survives (the batch collected
            // *all* replies, then resync restored the previous state).
            let cached = client.cached_controller(DeviceId(2)).await.unwrap();
            assert_eq!(cached.name, "Init2", "rollback must restore the old entry");

            // The session stayed healthy (a per-device problem is not a
            // fault) — a second resync round would work; just prove the
            // handle is still usable.
            let _ = client.snapshot().await;

            // The server task carries the round assertions; awaiting it
            // fails the test on a panic.
            server.await.unwrap();
        }

        /// A8 regression: the command channel is bounded — with capacity
        /// 1 one command fits and the second is rejected (backpressure
        /// instead of unbounded accumulation while the actor is busy).
        #[tokio::test]
        async fn command_channel_is_bounded() {
            let server = MockServer::start().await.unwrap();
            let cfg = SessionConfig {
                addr: server.addr().into(),
                command_capacity: 1,
                ..Default::default()
            };
            let (shared, cmd_tx, _first) = spawn(cfg);
            wait_generation(&shared, 1).await;

            // No await between the two sends: the actor cannot have
            // drained the channel, so the second send must hit the bound.
            let (tx, _rx) = oneshot::channel();
            assert!(cmd_tx.try_send(Command::Rescan { reply: tx }).is_ok());
            let (tx2, _rx2) = oneshot::channel();
            assert!(
                cmd_tx.try_send(Command::Rescan { reply: tx2 }).is_err(),
                "channel must be bounded at command_capacity"
            );

            server.shutdown().await;
        }
    }
}
