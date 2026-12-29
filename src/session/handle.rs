//! The `Client` handle: cheap to clone, `&self` API, talks to the actor.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{broadcast, mpsc, oneshot};

use crate::events::Event;
use crate::fingerprint::{DeviceChanges, DeviceFingerprint};
use crate::protocol::packets::ControllerData;
use crate::protocol::{DeviceId, PacketId};
use crate::session::actor::SessionShared;
use crate::session::command::Command;
use crate::session::config::SessionConfig;
use crate::session::errors::{Error, SessionFault};
use crate::session::snapshot::{Freshness, Snapshot};
use crate::session::stats::{Stats, StatsSnapshot};
use crate::session::validation::Target;

/// Async OpenRGB v6 client handle.
///
/// Cloning is free (`Arc` bump) and every method takes `&self`. The heavy
/// lifting happens in a single background *session actor* that owns the
/// socket and all mutable state; this handle is a thin command inlet.
///
/// The handle also owns the command-channel sender. When the last clone
/// drops, the channel closes and the actor shuts down — the session never
/// outlives its handles.
#[derive(Clone)]
pub struct Client {
    shared: Arc<SessionShared>,
    /// Command inlet; held *here* (never by the actor) so dropping every
    /// handle closes the channel and stops the actor. Bounded:
    /// a busy actor applies backpressure instead of accumulating
    /// commands without limit.
    cmd_tx: mpsc::Sender<Command>,
    /// Kept for `Debug` output and potential future per-handle options.
    _cfg: SessionConfig,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("addr", &self._cfg.addr)
            .field("client_name", &self._cfg.client_name)
            .finish()
    }
}

impl Client {
    /// Connect to an OpenRGB server with the default configuration
    /// (address `127.0.0.1:6742`, client name `openrgb-v6`).
    pub async fn connect() -> Result<Self, Error> {
        Self::connect_with(SessionConfig::default()).await
    }

    /// Connect with an explicit configuration.
    ///
    /// Spawns the session actor and waits for its **real** first-connect
    /// outcome: an unreachable server surfaces as [`Error::Io`], a
    /// protocol mismatch as [`Error::Protocol`], a silent server as
    /// [`Error::Timeout`] (bounded by `connect_timeout` /
    /// `handshake_timeout`). On any failure the actor is gone — no orphan
    /// retry loop.
    pub async fn connect_with(cfg: SessionConfig) -> Result<Self, Error> {
        let (shared, cmd_tx, first_connect) = crate::session::actor::spawn(cfg.clone());

        match first_connect.await {
            Ok(Ok(())) => Ok(Self {
                shared,
                cmd_tx,
                _cfg: cfg,
            }),
            Ok(Err(e)) => Err(e),
            // The actor died before reporting (panic/abort): its sender is
            // gone; the session is simply unusable.
            Err(_) => Err(Error::Session(SessionFault::Shutdown)),
        }
    }

    // ── Reads (no actor round-trip) ─────────────────────────────────────

    /// Current snapshot — a wait-free atomic `Arc` load: `ArcSwap`
    /// replaced the old `RwLock<Arc<Snapshot>>`, so
    /// there is no lock, no cache-line bouncing between readers, and no
    /// poison to tolerate). `Guard::into_inner` converts the load guard
    /// into the owned `Arc` (arc-swap 1.9: `ArcSwap<T>` wraps `Arc<T>`,
    /// so `load()` yields a guard over it).
    fn snap(&self) -> Arc<Snapshot> {
        arc_swap::Guard::into_inner(self.shared.snapshot.load())
    }

    /// Current snapshot (O(1) `Arc` clone).
    pub async fn snapshot(&self) -> Arc<Snapshot> {
        self.snap()
    }

    /// Known device IDs (from the latest snapshot).
    pub async fn device_ids(&self) -> Arc<[DeviceId]> {
        self.snap().ids.clone()
    }

    /// Cached controller descriptor, if present.
    pub async fn cached_controller(&self, id: DeviceId) -> Option<Arc<ControllerData>> {
        self.snap().controller(id)
    }

    /// Freshness of a device's cached layout.
    pub async fn freshness(&self, id: DeviceId) -> Option<Freshness> {
        self.snap().freshness(id)
    }

    /// Server capability flags from the latest snapshot.
    pub async fn server_flags(&self) -> u32 {
        self.snap().server_flags
    }

    /// Session generation (bumped on every reconnect).
    pub async fn generation(&self) -> u64 {
        self.snap().generation
    }

    /// Operation counters.
    pub fn stats(&self) -> StatsSnapshot {
        self.shared.stats.snapshot()
    }

    // ── Events ──────────────────────────────────────────────────────────

    /// Subscribe to event notifications.
    ///
    /// Best-effort: the actor has already applied event *semantics* to the
    /// snapshot before broadcasting, so a missed notification never means
    /// a missed state change — only a missed heads-up.
    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.shared.events.subscribe()
    }

    /// Wait for the next event notification.
    ///
    /// Uses the session's persistent subscription (created at connect,
    /// shared by all `Client` handles): events queue up from the first
    /// moment of the session, and each event is delivered to exactly one
    /// caller. A subscription that falls behind the broadcast buffer
    /// resolves with the documented [`Event::Lagged`] marker instead of
    /// an I/O error — the caller's view may be incomplete and should
    /// re-sync. For independent views of the stream use
    /// [`Client::subscribe`].
    ///
    /// When the session actor exits, the last event is
    /// [`Event::SessionClosed`] (returned as `Ok`); subsequent calls
    /// resolve with a channel-closed error. A waiter therefore never
    /// hangs forever on a dead session just because this `Client`
    /// handle is still alive.
    pub async fn next_event(&self) -> Result<Event, Error> {
        // The guard is held across the await on purpose: this is the
        // single consumer of the persistent stream. Dropping the future
        // mid-wait drops the guard too — both the mutex and the broadcast
        // recv are cancel-safe, so nothing is lost (README: cancellation
        // is harmless).
        let mut rx = self.shared.events_rx.lock().await;
        match rx.recv().await {
            Ok(ev) => Ok(ev),
            Err(tokio::sync::broadcast::error::RecvError::Lagged(count)) => {
                Ok(Event::Lagged { count })
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                Err(Error::Io(std::io::Error::other("event channel closed")))
            }
        }
    }

    // ── Writes (validated in the actor) ────────────────────────────────

    /// Send a control frame — crate-internal plumbing behind the typed
    /// domain methods, deliberately *not* public: the public surface has
    /// no unvalidated send path.
    ///
    /// With a `target` the actor validates the write against the cached
    /// geometry before the frame reaches the wire; packets without a
    /// geometry target (admin, non-geometry device writes) skip that
    /// check by design — their capability gates live in the typed
    /// methods.
    pub(crate) async fn send_control(
        &self,
        packet: PacketId,
        device: DeviceId,
        payload: Vec<u8>,
        target: Option<(Target, Option<usize>)>,
    ) -> Result<(), Error> {
        let (tx, rx) = oneshot::channel();
        self.send_cmd(Command::SendControl {
            packet,
            device,
            payload,
            target,
            reply: tx,
        })
        .await?;
        rx.await.map_err(actor_gone)?
    }

    // ── Requests ───────────────────────────────────────────────────────

    /// Send a request and wait for its reply payload — crate-internal
    /// plumbing behind the typed query methods.
    pub(crate) async fn request(
        &self,
        packet: PacketId,
        device: DeviceId,
        payload: &[u8],
    ) -> Result<Vec<u8>, Error> {
        let (tx, rx) = oneshot::channel();
        self.send_cmd(Command::Request {
            packet,
            device,
            payload: payload.to_vec(),
            reply: tx,
        })
        .await?;
        rx.await.map_err(actor_gone)?
    }

    /// Fetch a controller descriptor (wire fetch + cache update).
    pub async fn controller_data(&self, device: DeviceId) -> Result<Arc<ControllerData>, Error> {
        let (tx, rx) = oneshot::channel();
        self.send_cmd(Command::ControllerData { device, reply: tx })
            .await?;
        rx.await.map_err(actor_gone)?
    }

    /// Return the cached descriptor for `device`, fetching it from the
    /// wire when it is missing or stale.
    ///
    /// The single "layout ready" gate for geometry-dependent operations:
    /// a call that validates against the cached layout must never see a
    /// missing descriptor (which would surface as a misleading
    /// `NoSuchDevice`) or a stale one (refused with `LayoutUnavailable`).
    /// A fetch failure propagates — the caller decides whether it is
    /// fatal for that call.
    pub(crate) async fn ensure_descriptor(
        &self,
        device: DeviceId,
    ) -> Result<Arc<ControllerData>, Error> {
        let snap = self.snapshot().await;
        if matches!(snap.freshness(device), Some(Freshness::Stale) | None)
            || !snap.controllers.contains_key(&device)
        {
            return self.controller_data(device).await;
        }
        Ok(Arc::clone(
            snap.controllers
                .get(&device)
                .expect("presence checked above"),
        ))
    }

    /// Pipelined descriptor fetch — internal batch path
    /// behind `ensure_cache_complete`: every request goes on the wire
    /// before the first reply is awaited (~1×RTT for the whole batch).
    /// Per-device problems don't fail the call: they come back in the
    /// `Ok` list as `(device, error)` and the callers decide (log,
    /// report, tolerate). A session fault surfaces as `Err`.
    pub(super) async fn controller_data_batch(
        &self,
        devices: Vec<DeviceId>,
    ) -> Result<Vec<(DeviceId, Error)>, Error> {
        let (tx, rx) = oneshot::channel();
        self.send_cmd(Command::ControllerDataBatch { devices, reply: tx })
            .await?;
        rx.await.map_err(actor_gone)?
    }

    /// Refresh the device list from the server and backfill every
    /// missing descriptor in one pipelined batch.
    ///
    /// The refresh itself only fails on a session fault. Per-device
    /// descriptor problems (server rejection, unparseable reply) are
    /// reported in the [`RefreshReport`] instead: the session stays
    /// healthy, the affected device simply has no cached descriptor and
    /// the next layout-dependent call re-fetches it lazily. A session
    /// that just connected fetches everything up front, so an empty
    /// `failed` list is the normal case.
    pub async fn refresh_device_ids(&self) -> Result<RefreshReport, Error> {
        let (tx, rx) = oneshot::channel();
        self.send_cmd(Command::RefreshDeviceIds { reply: tx })
            .await?;
        rx.await.map_err(actor_gone)?
    }

    /// Resync: refresh IDs + re-fetch descriptors; report changes.
    ///
    /// **Latency:** the ID list is one round trip, then
    /// all descriptor requests are *pipelined* — every request goes on
    /// the wire before the first reply is awaited — so a resync of N
    /// devices costs ~2×RTT (list + batch) instead of N+1 sequential
    /// round trips. For 10+ devices prefer reacting to
    /// [`Event::DeviceListUpdated`] / `DetectionComplete` and resyncing
    /// only when the set actually changed.
    ///
    /// The resync is **partial-commit**: per-device problems (an
    /// unparseable descriptor, a rejecting server) are reported in
    /// [`DeviceChanges::failed`](crate::DeviceChanges::failed) without
    /// failing the resync — the device keeps its previous descriptor
    /// (marked stale, so the next layout-dependent op re-fetches it) if
    /// it had one. Only a *session*-level problem (ID refresh failure,
    /// timeout, socket death) restores the previous state intact and
    /// returns the error. One bad device cannot block resync for the
    /// whole session.
    pub async fn resync(&self) -> Result<DeviceChanges, Error> {
        let (tx, rx) = oneshot::channel();
        self.send_cmd(Command::Resync { reply: tx }).await?;
        rx.await.map_err(actor_gone)?
    }

    /// Ask the server to rescan devices (fire-and-forget).
    ///
    /// Detection is asynchronous: results arrive as
    /// [`Event::DetectionStarted`](crate::events::Event::DetectionStarted) /
    /// [`Event::DetectionProgress`](crate::events::Event::DetectionProgress) /
    /// [`Event::DetectionComplete`](crate::events::Event::DetectionComplete)
    /// notifications; once complete, call [`resync`](Self::resync) to see
    /// the new device set.
    pub async fn rescan_devices(&self) -> Result<(), Error> {
        let (tx, rx) = oneshot::channel();
        self.send_cmd(Command::Rescan { reply: tx }).await?;
        rx.await.map_err(actor_gone)?
    }

    /// Force a reconnect (new session, generation bump).
    pub async fn reconnect(&self) -> Result<(), Error> {
        let (tx, rx) = oneshot::channel();
        self.send_cmd(Command::Reconnect { reply: tx }).await?;
        rx.await.map_err(actor_gone)?
    }

    /// Graceful close: bounded write flush, then the actor exits.
    ///
    /// Waits (bounded) for the actor task to actually finish, so a returned
    /// `Ok` means the session is gone — no lying, no leaked task.
    pub async fn close(self) -> Result<(), Error> {
        let (tx, rx) = oneshot::channel();
        if self.cmd_tx.send(Command::Close { reply: tx }).await.is_ok() {
            // The actor replies after its bounded flush; an `Err` here just
            // means it already died.
            let _ = rx.await;
        }
        let deadline = tokio::time::sleep(Duration::from_secs(2));
        tokio::pin!(deadline);
        loop {
            if self.shared.dead.load(std::sync::atomic::Ordering::SeqCst) {
                return Ok(());
            }
            tokio::select! {
                _ = &mut deadline => {
                    return Err(Error::Session(SessionFault::Shutdown));
                }
                _ = tokio::time::sleep(Duration::from_millis(5)) => {}
            }
        }
    }

    // ── Identity ───────────────────────────────────────────────────────

    /// All device IDs currently mapped to a fingerprint.
    ///
    /// Normally one, but identical serials from bad manufacturer firmware
    /// can produce collisions — ambiguity is surfaced, never resolved
    /// silently.
    pub async fn find_all_by_fingerprint(&self, fp: &DeviceFingerprint) -> Vec<DeviceId> {
        let snap = self.snapshot().await;
        // Scan cached controllers in *ID order* so the result is stable.
        // The exact fingerprint index lives in the actor and is rebuilt on
        // every cache change; this snapshot scan is O(n) but n is the
        // device count (tens), and it avoids a second lock domain.
        snap.ids
            .iter()
            .copied()
            .filter(|id| {
                snap.controllers
                    .get(id)
                    .is_some_and(|c| &c.fingerprint() == fp)
            })
            .collect()
    }

    /// Look up one device by fingerprint.
    ///
    /// Returns [`LookupError::Ambiguous`] when multiple devices share the
    /// fingerprint (identical serials) — the caller decides, the library
    /// never guesses.
    pub async fn find_by_fingerprint(
        &self,
        fp: &DeviceFingerprint,
    ) -> Result<DeviceId, LookupError> {
        let all = self.find_all_by_fingerprint(fp).await;
        match all.len() {
            0 => Err(LookupError::NotFound),
            1 => Ok(all[0]),
            _ => Err(LookupError::Ambiguous(all)),
        }
    }

    /// Send a command with backpressure: the channel is
    /// bounded (`SessionConfig::command_capacity`), so a slow or busy
    /// actor parks the caller instead of accumulating commands without
    /// limit. `send` never loses or duplicates a command — dropping the
    /// future mid-send leaves the channel untouched.
    async fn send_cmd(&self, cmd: Command) -> Result<(), Error> {
        self.cmd_tx
            .send(cmd)
            .await
            .map_err(|_| Error::Session(SessionFault::Shutdown))
    }
}

/// Crate-internal command dispatch (used by sibling `handle_*` modules).
impl Client {
    pub(crate) async fn send_cmd_pub(&self, cmd: Command) -> Result<(), Error> {
        self.send_cmd(cmd).await
    }
}

/// Per-device outcome of the descriptor backfill in
/// [`Client::refresh_device_ids`].
///
/// A refresh only fails on a session fault; per-device descriptor
/// problems land here instead, so the caller can tell "no devices"
/// from "the descriptor of a known device could not be fetched".
#[derive(Debug)]
pub struct RefreshReport {
    /// Devices whose descriptor could not be fetched or parsed, with
    /// the cause of each failure. Empty on the happy path.
    pub failed: Vec<(DeviceId, Error)>,
}

/// Fingerprint lookup failure.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LookupError {
    /// No device matches the fingerprint.
    NotFound,
    /// Multiple devices share the fingerprint (identical serials from bad
    /// firmware). The caller must disambiguate.
    Ambiguous(Vec<DeviceId>),
}

impl std::fmt::Display for LookupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LookupError::NotFound => write!(f, "no device matches the fingerprint"),
            LookupError::Ambiguous(ids) => {
                write!(f, "fingerprint is ambiguous: matches {ids:?}")
            }
        }
    }
}

impl std::error::Error for LookupError {}

/// Map a dropped oneshot receiver (actor died mid-command) to a fault.
pub(crate) fn actor_gone(_e: tokio::sync::oneshot::error::RecvError) -> Error {
    Error::Session(SessionFault::Shutdown)
}

// Lock the Send+Sync guarantees at compile time.
const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Client>();
    assert_send_sync::<Stats>();
};
