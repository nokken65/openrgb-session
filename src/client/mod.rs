//! Clients for the OpenRGB v6 protocol.
//!
//! The library is **async only** — [`Client`] and [`ProtocolStream`] both
//! require a Tokio runtime.
//!
//! # Usage
//!
//! ```no_run
//! # async fn example() -> Result<(), openrgb_rs_helper::Error> {
//! use openrgb_rs_helper::{Client, Color};
//!
//! let mut client = Client::connect("127.0.0.1:6742").await?;
//! let ids = client.device_ids().to_vec();
//! for id in ids {
//!     let data = client.get_controller_data(id).await?;
//!     println!("{}: {} LEDs", data.name, data.leds.len());
//!     client.set_custom_mode(id).await?;
//!     client.set_leds(id, &vec![Color::new(255, 0, 0); data.leds.len()]).await?;
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # Controller-data caching
//!
//! `Client` keeps a cache of [`ControllerData`] keyed by [`DeviceId`],
//! populated and kept fresh through a single documented policy:
//!
//! - [`get_controller_data`](Client::get_controller_data) and
//!   [`sync_controllers`](Client::sync_controllers) fill the cache from
//!   server responses.
//! - Config methods ([`set_hidden`](Client::set_hidden),
//!   [`configure_device`](Client::configure_device), zone config, …)
//!   update the cache **optimistically** right after the packet is
//!   accepted for sending; the server's confirmation is the `SignalUpdate`
//!   it broadcasts in response.
//! - The server broadcasts a [`Event::SignalUpdate`] for every state
//!   change (including changes made by other clients or by the OpenRGB
//!   GUI). Events carrying a full descriptor (`reason != UPDATELEDS`)
//!   are applied to the cache **automatically** as they arrive (via
//!   [`poll_events`](Client::poll_events) /
//!   [`next_event`](Client::next_event) /
//!   [`next_event_timeout`](Client::next_event_timeout)), so the cache
//!   converges to the server's view without consumer action.
//!   `UPDATELEDS` carries only colors, not a descriptor, so it leaves
//!   the cache untouched — cached descriptors describe geometry and
//!   mode, not live LED colors.
//! - [`Error::Timeout`] or a failed-send error leaves the cache
//!   untouched — the write never landed. A non-OK [`Event::Ack`] drops
//!   the optimistically-updated cache entry entirely: the cache never
//!   fabricates server state, and the consumer re-fetches with
//!   [`get_controller_data`](Client::get_controller_data) to resync.
//! - An [`Event::Lagged`] marker (the bounded event queue overflowed and
//!   dropped events) marks **every cached device stale**: a dropped
//!   `SignalUpdate` or error-`Ack` can leave an optimistic update
//!   unconfirmed, and layout-dependent methods then re-fetch before
//!   acting instead of trusting a possibly-wrong cache. Residual risk:
//!   the stale mark is per-device and only forces a re-fetch on the next
//!   layout-dependent call — it does not proactively re-sync.
//!
//! # Module layout
//!
//! The public surface is a single [`Client`] type, but its ~60 methods are
//! spread across focused submodules — each just an `impl Client` block — to
//! keep this file small and navigable:
//!
//! - `command`     — fire-and-forget command batches.
//! - `stream`      — framed TCP read/write.
//! - `devices`     — device list, controller data, cache, search, resync.
//! - `device_info` — I2C / HID / USB / serial hardware queries.
//! - `leds`        — per-LED and per-zone color updates.
//! - `modes`       — mode control and command batching.
//! - `config`      — device and zone configuration.
//! - `profiles`    — ProfileManager.
//! - `settings`    — SettingsManager.
//! - `plugins`     — PluginManager.
//! - `logs`        — LogManager.
//!
//! This module holds the connection lifecycle, the low-level `request`
//! primitive, event buffering, and reconnection.

pub mod command;
pub mod stream;

// Internal connection plumbing — no public constructor exists.
pub(crate) mod connection;

mod config;
mod device_info;
mod devices;
mod leds;
mod logs;
mod modes;
mod plugins;
mod profiles;
mod settings;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::time::Duration;

use crate::consts::{client_flag, server_flag};
use crate::error::{Error, ProtocolError};
use crate::events::Event;
use crate::fingerprint::DeviceFingerprint;
use crate::protocol::packets::ControllerData;
use crate::protocol::{ByteReader, ByteWriter, DeviceId, Header, PacketId};

use connection::Connection;

pub use command::Command;
pub use stream::ProtocolStream;

/// Async OpenRGB v6 client.
///
/// Owns one TCP connection and a cache of `ControllerData` populated by
/// [`get_controller_data`](Self::get_controller_data) /
/// [`sync_controllers`](Self::sync_controllers).
///
/// Server-initiated packets (`DeviceListUpdated`, `SignalUpdate`, `Ack`, …)
/// are picked up by a background reader task and queued; drain them with
/// [`poll_events`](Self::poll_events) or wait with
/// [`next_event`](Self::next_event) — events arrive even while no request
/// is in flight.
///
/// # Sharing across tasks
///
/// The obvious way to share a client is `Arc<Mutex<Client>>`. Writes are
/// serialized internally (the write half sits behind a mutex), and the
/// reader task keeps draining the socket regardless of whether the owner
/// is currently using the client — but the cache and device list are still
/// owner state, so treat the client as single-owner behind one mutex.
#[derive(Debug)]
pub struct Client {
    conn: Connection,
    /// Address as originally passed to `connect` / `connect_with_name`,
    /// resolved once at connect time. Reconnect re-resolves this string
    /// on every call, so a hostname whose DNS record changed since the
    /// first connection is picked up; `peer` records the socket we
    /// actually landed on.
    addr: String,
    peer: SocketAddr,
    client_name: String,
    device_ids: Vec<DeviceId>,
    cache: HashMap<DeviceId, ControllerData>,
    /// Fingerprint → IDs mapping. Normally one ID per fingerprint, but
    /// two physical devices can share a fingerprint (e.g. identical
    /// serials from bad manufacturer firmware), so the value is a list —
    /// dropping colliding entries would silently lose devices and make
    /// `find_by_*` thrash. See [`cache_controller_data`](devices::Client::cache_controller_data).
    fingerprint_index: HashMap<DeviceFingerprint, Vec<DeviceId>>,
    /// Controllers whose cached descriptor's LED *layout* is known to be
    /// stale (e.g. after [`resize_zone`](Client::resize_zone) changed the
    /// zone geometry). The flat `leds`/`colors`/`led_display_names` vectors
    /// were invalidated; methods that build packets from them
    /// (`set_all_leds`, …) refuse to act until a fresh fetch repopulates
    /// the cache. A new `SignalUpdate` or `get_controller_data` clears the
    /// marker.
    stale: std::collections::HashSet<DeviceId>,
    server_flags: u32,
    /// Scratch buffer reused across [`execute`](Self::execute) /
    /// [`execute_ref`](Self::execute_ref) calls so a high-FPS animation
    /// loop doesn't allocate a fresh `Vec` per frame.
    cmd_scratch: Vec<u8>,
    /// User-configured per-request deadline, kept so
    /// [`reconnect`](Self::reconnect) can restore it on the new
    /// connection. Mirrors `conn.timeout`.
    request_timeout: Duration,
}

/// The OpenRGB protocol version this crate speaks (v6).
///
/// Sent in `RequestProtocolVersion`; connections to servers reporting a
/// lower version are rejected with
/// [`ProtocolError::UnsupportedProtocolVersion`].
pub const PROTOCOL_VERSION: u32 = 6;

/// Total budget (seconds) for the `SetClientFlags` → `SetServerFlags`
/// handshake step. Generous enough for a busy server that pushes events
/// first; bounded so a server that never answers fails the handshake
/// with [`Error::Timeout`] instead of hanging `connect` / `reconnect`.
const HANDSHAKE_TIMEOUT_SECS: u64 = 10;

impl Client {
    /// Connect with the default client name (`"openrgb-v6"`).
    ///
    /// The address is stored as a string for [`reconnect`](Self::reconnect),
    /// which re-resolves it on every call (DNS may have changed since the
    /// first connection).
    ///
    /// Accepts anything [`ToString`] — pass `"127.0.0.1:6742"`, a
    /// `SocketAddr`, or an owned `String`. Tuple forms like
    /// `("host", 6742)` are **not** accepted; format them first
    /// (`format!("{host}:{port}")`).
    pub async fn connect(addr: impl ToString) -> Result<Self, Error> {
        Self::connect_with_name(addr.to_string(), "openrgb-v6").await
    }

    /// Connect and register a client name (shown in the OpenRGB UI).
    ///
    /// Performs protocol negotiation, `SetClientName`, and an initial
    /// `RequestControllerCount`. Fails with
    /// [`ProtocolError::UnsupportedProtocolVersion`] if the server does
    /// not support v6+.
    pub async fn connect_with_name(addr: impl ToString, name: &str) -> Result<Self, Error> {
        Self::connect_with_addr(&addr.to_string(), name).await
    }

    /// Connect to a specific address string, registering `name`.
    ///
    /// The address is kept verbatim for [`reconnect`](Self::reconnect),
    /// which re-resolves it on every call.
    async fn connect_with_addr(addr: &str, name: &str) -> Result<Self, Error> {
        let stream = ProtocolStream::connect(addr).await?;
        let peer = stream.peer_addr()?;

        let mut conn = Connection::spawn(stream);

        // Protocol negotiation runs through the connection's reader task
        // so no packet is ever read twice or lost.
        let server_version = negotiate_protocol(&mut conn).await?;
        if server_version < PROTOCOL_VERSION {
            return Err(Error::Protocol(ProtocolError::UnsupportedProtocolVersion(
                server_version,
            )));
        }

        let mut payload = Vec::with_capacity(name.len() + 1);
        payload.extend_from_slice(name.as_bytes());
        payload.push(0);
        let header = Header::new(PacketId::SetClientName, DeviceId(0), payload.len() as u32);
        conn.send(&header, &payload).await?;

        let request_timeout = conn.timeout;
        let mut client = Self {
            conn,
            addr: addr.to_string(),
            peer,
            client_name: name.to_string(),
            device_ids: Vec::new(),
            cache: HashMap::new(),
            fingerprint_index: HashMap::new(),
            stale: std::collections::HashSet::new(),
            server_flags: 0,
            cmd_scratch: Vec::new(),
            request_timeout,
        };
        client.send_client_flags().await?;
        client.refresh_device_ids().await?;
        Ok(client)
    }

    /// Set the per-request deadline (default: 5s).
    ///
    /// Applies to all subsequent internal request calls and
    /// write operations (send/write_raw). Useful for WAN servers or slow
    /// plugins where the default is too tight.
    ///
    /// The deadline is also restored on
    /// [`reconnect`](Self::reconnect) — previously the new connection
    /// silently reverted to the 5s default.
    ///
    /// This does *not* change the reader task's auto-ACK deadline for
    /// `ProfileAboutToLoad` packets — that deadline is fixed at connection
    /// spawn time.
    ///
    /// A zero deadline makes every request time out immediately (and
    /// leaves a tombstone blocking its key until the TTL — itself derived
    /// from this deadline — expires); avoid it unless deliberately
    /// testing failure paths.
    pub fn set_request_timeout(&mut self, timeout: Duration) {
        debug_assert!(
            !timeout.is_zero(),
            "set_request_timeout(Duration::ZERO) makes every request time out immediately"
        );
        self.request_timeout = timeout;
        self.conn.timeout = timeout;
    }

    /// Drop every tombstoned in-flight slot (timed-out or cancelled
    /// attempts still waiting for the server's late reply), immediately
    /// unblocking their (packet id, device id) keys.
    ///
    /// Use as the explicit reset after a [`Error::Timeout`](crate::Error::Timeout)
    /// when the caller knows the server will not deliver a late reply —
    /// or simply wants the key back now instead of waiting for the
    /// tombstone TTL (2× the request deadline, floored at 10s) to expire.
    /// Live in-flight requests are untouched; the next late reply for a
    /// reset key would be delivered normally.
    pub fn reset_tombstones(&self) {
        self.conn.reset_tombstones();
    }

    // ── Events ──────────────────────────────────────────────────────────

    /// Return all events buffered since the last poll.
    ///
    /// With the reader-task architecture, server push packets arrive on a
    /// background task and queue up here whether or not a request is in
    /// flight. This drains them.
    pub fn poll_events(&mut self) -> Vec<Event> {
        let events = self.conn.drain_events();
        for event in &events {
            self.apply_server_state(event);
        }
        events
    }

    /// Wait for the next event.
    ///
    /// Returns queued events first, then blocks until the reader task
    /// delivers a new one. Events are no longer tied to request polling —
    /// a `SignalUpdate` that arrives during a `request` is queued and
    /// returned here.
    pub async fn next_event(&mut self) -> Result<Event, Error> {
        let event = self.conn.recv().await.ok_or_else(|| {
            Error::Io(std::io::Error::new(
                std::io::ErrorKind::NotConnected,
                "connection closed",
            ))
        })?;
        self.apply_server_state(&event);
        Ok(event)
    }

    /// Wait for the next event, or return `Ok(None)` after `timeout`.
    ///
    /// Queued events are returned immediately (without waiting).
    /// Otherwise blocks for up to `timeout`, then returns `Ok(None)` if
    /// no packet arrived. The timeout applies to this call only.
    pub async fn next_event_timeout(&mut self, timeout: Duration) -> Result<Option<Event>, Error> {
        let event = self.conn.recv_timeout(timeout).await?;
        if let Some(event) = &event {
            self.apply_server_state(event);
        }
        Ok(event)
    }

    /// Reconcile the cache with a server push packet.
    ///
    /// Called automatically by [`poll_events`](Self::poll_events),
    /// [`next_event`](Self::next_event), and
    /// [`next_event_timeout`](Self::next_event_timeout) — consumers
    /// normally never call it directly.
    ///
    /// - `SignalUpdate` with `reason != UPDATELEDS` carries a full
    ///   [`ControllerData`]: it is applied via
    ///   [`cache_controller_data`](Self::cache_controller_data) when the
    ///   device is known (its ID appears in [`device_ids`](Self::device_ids))
    ///   — an unknown ID is ignored rather than cached, since it may be a
    ///   stale or spoofed packet. An unparseable payload is logged and
    ///   skipped: one bad push must not poison the event stream.
    /// - `Ack` with a non-OK status means a config write was rejected:
    ///   the optimistic cache entry for that device is **dropped** (the
    ///   cache never fabricates server state). `Ack::Ok` and `UPDATELEDS`
    ///   (colors only — the cached descriptor doesn't store LED colors)
    ///   leave the cache untouched.
    fn apply_server_state(&mut self, event: &Event) {
        match event {
            Event::SignalUpdate {
                device_id,
                reason,
                payload,
            } => {
                if *reason == crate::events::signal_reason::UPDATELEDS {
                    return;
                }
                if !self.device_ids.contains(device_id) {
                    log::debug!("ignoring SignalUpdate for unknown device {device_id:?}");
                    return;
                }
                let mut r = crate::protocol::ByteReader::new(payload);
                match ControllerData::parse_body(&mut r) {
                    Ok(data) => {
                        // Trailing bytes after the descriptor signal a
                        // server version skew — tolerate, but surface.
                        if r.remaining() > 0 {
                            log::warn!(
                                "SignalUpdate payload for {device_id:?} has {} trailing bytes after the controller descriptor",
                                r.remaining()
                            );
                        }
                        self.cache_controller_data(*device_id, data);
                    }
                    Err(e) => {
                        log::warn!("unparseable SignalUpdate payload for {device_id:?}: {e}");
                    }
                }
            }
            Event::Ack {
                device_id,
                acked_packet_id,
                status,
            } if *status != crate::events::AckStatus::Ok => {
                // Only clear cache for packets that actually mutate device state.
                // An error Ack for fire-and-forget packets (UpdateLeds, SetCustomMode)
                // doesn't change the descriptor — just keep the cached data.
                // Derive from PacketId enum instead of magic literals.
                let cache_mutating = [
                    crate::protocol::PacketId::ResizeZone,
                    crate::protocol::PacketId::ClearSegments,
                    crate::protocol::PacketId::AddSegment,
                    crate::protocol::PacketId::ConfigureZone,
                    crate::protocol::PacketId::ConfigureDevice,
                    crate::protocol::PacketId::SetHidden,
                    crate::protocol::PacketId::SetDeviceSpecificConfiguration,
                    crate::protocol::PacketId::SetDeviceSpecificZoneConfiguration,
                ]
                .iter()
                .any(|id| id.as_raw() == *acked_packet_id);
                if cache_mutating {
                    log::warn!(
                        "server rejected cache-mutating packet {acked_packet_id:#x} for {device_id:?}: {status:?}; dropping optimistic cache entry"
                    );
                    self.drop_cache_entry(*device_id);
                }
            }
            // Keep client.server_flags in sync if the server pushes
            // an update after the handshake (capability gates rely on it).
            Event::ServerFlags(flags) => {
                self.server_flags = *flags;
            }
            // The event queue overflowed: some events were dropped, so
            // any optimistic cache update that depended on them may be
            // wrong. Drop-oldest guarantees the *newest* state survives,
            // but a dropped `SignalUpdate`/error-`Ack` means the cache
            // can't be trusted until the next authoritative fetch — mark
            // every cached device stale so layout-dependent methods
            // re-fetch before acting (documented in the module's
            // "Controller-data caching" section).
            Event::Lagged { .. } => {
                log::warn!(
                    "event queue overflowed; marking all cached devices stale to force a resync"
                );
                let ids: Vec<DeviceId> = self.cache.keys().copied().collect();
                for id in ids {
                    self.mark_stale(id);
                }
            }
            _ => {}
        }
    }

    // ── Reconnect ───────────────────────────────────────────────────────

    /// Gracefully close the connection.
    ///
    /// Shuts down the reader task, sends FIN, and drains whatever the
    /// peer still sends — the deterministic counterpart to `Drop` (which
    /// can only abort the reader and close the socket *eventually*).
    /// After this, the client is unusable: [`next_event`](Self::next_event)
    /// and pending requests fail with
    /// [`Error::Io`] (`NotConnected`).
    ///
    /// Takes `self` by value so a closed client can't be used by accident;
    /// call [`reconnect`](Self::reconnect) instead if you want to keep
    /// going on a new connection.
    pub async fn close(mut self) -> Result<(), Error> {
        // `self.conn.shutdown()` aborts the reader, sends FIN, and closes
        // the event queue. Dropping `self` afterwards is a no-op for the
        // connection (shutdown is idempotent).
        self.conn.shutdown().await;
        Ok(())
    }

    /// Reconnect using the same address and client name.
    ///
    /// Drops the current connection, negotiates a fresh v6 session,
    /// re-registers the client name, and re-fetches the device list.
    ///
    /// **State is invalidated up front** — the cache, device list, stale
    /// marks, and server flags are cleared *before* the new connection is
    /// established, so a failed reconnect never leaves `cached_*`
    /// returning "valid" data for a dead connection. After a successful
    /// reconnect, `cached_*` calls return `None` until you call
    /// `get_controller_data` / `sync_controllers` again.
    ///
    /// The address is re-resolved on every call (a hostname may have
    /// moved since the first connection).
    ///
    /// Useful after a `ConnectionReset` / timeout. Fire-and-forget writes
    /// (`set_leds`, etc.) between failure and reconnect are lost.
    /// **Concurrent requests:** any `request` still parked on the old
    /// connection when `reconnect` is called fails with
    /// [`Error::Io`] (`NotConnected`) — `shutdown` aborts the reader and
    /// drops its oneshot senders. Callers awaiting a reply at reconnect
    /// time must treat that as "retry after reconnect".
    pub async fn reconnect(&mut self) -> Result<(), Error> {
        // Tear down the old reader task and socket first.
        self.conn.shutdown().await;

        // Invalidate all server-derived state immediately: from here on a
        // failed reconnect must not leave the client looking connected.
        self.cache.clear();
        self.fingerprint_index.clear();
        self.stale.clear();
        self.device_ids.clear();
        self.server_flags = 0;

        // Re-resolve the stored address: DNS may have changed since the
        // first connection.
        let stream = ProtocolStream::connect(self.addr.as_str()).await?;
        self.peer = stream.peer_addr()?;
        let mut conn = Connection::spawn(stream);
        // Restore the user-configured request deadline —
        // Connection::spawn snapshots the stream's default (5s), which
        // would silently discard set_request_timeout.
        conn.timeout = self.request_timeout;

        let server_version = negotiate_protocol(&mut conn).await?;
        if server_version < PROTOCOL_VERSION {
            return Err(Error::Protocol(ProtocolError::UnsupportedProtocolVersion(
                server_version,
            )));
        }

        let mut payload = Vec::with_capacity(self.client_name.len() + 1);
        payload.extend_from_slice(self.client_name.as_bytes());
        payload.push(0);
        let header = Header::new(PacketId::SetClientName, DeviceId(0), payload.len() as u32);
        conn.send(&header, &payload).await?;

        self.conn = conn;
        self.send_client_flags().await?;
        self.refresh_device_ids().await?;
        Ok(())
    }

    // ── Internals ───────────────────────────────────────────────────────

    /// Send a request and wait for the matching response.
    ///
    /// Delegates to [`Connection::request`]: the reader task routes the
    /// reply (or an error `Ack`) to this call, and queues any unsolicited
    /// packets for [`poll_events`](Self::poll_events) /
    /// [`next_event`](Self::next_event).
    async fn request(
        &mut self,
        packet_id: PacketId,
        device_id: DeviceId,
        payload: &[u8],
    ) -> Result<Vec<u8>, Error> {
        self.conn.request(packet_id, device_id, payload).await
    }

    /// Whether the server granted us local client status.
    pub fn is_local_client(&self) -> bool {
        self.server_flags & server_flag::LOCAL_CLIENT != 0
    }

    /// Raw server capability flags from the last `SetServerFlags`.
    pub fn server_flags(&self) -> u32 {
        self.server_flags
    }

    async fn send_client_flags(&mut self) -> Result<(), Error> {
        let flags = client_flag::SUPPORTS_RGBCONTROLLER
            | client_flag::SUPPORTS_LOGMANAGER
            | client_flag::SUPPORTS_PROFILEMANAGER
            | client_flag::SUPPORTS_PLUGINMANAGER
            | client_flag::SUPPORTS_SETTINGSMANAGER
            | client_flag::REQUEST_LOCAL_CLIENT;
        let mut w = ByteWriter::new();
        w.write_u32(flags);
        let payload = w.into_bytes();

        // `SetServerFlags` is a response-style packet with no request
        // counterpart, so it can't go through `Connection::request`'s
        // slot table. Wait for it on the event channel instead — bounded
        // by the connection's read timeout so a server that never sends
        // it fails the handshake instead of hanging connect/reconnect.
        let header = Header::new(PacketId::SetClientFlags, DeviceId(0), payload.len() as u32);
        self.conn.send(&header, &payload).await?;

        // Total handshake budget: generous enough for a busy server that
        // pushes events first, bounded so a server that never sends
        // SetServerFlags fails connect/reconnect instead of hanging.
        let deadline = Duration::from_secs(HANDSHAKE_TIMEOUT_SECS);
        let started = std::time::Instant::now();
        loop {
            let remaining = deadline.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                return Err(Error::Timeout(deadline));
            }
            match self.conn.recv_timeout(remaining).await {
                Ok(Some(Event::ServerFlags(flags))) => {
                    self.server_flags = flags;
                    return Ok(());
                }
                Ok(Some(other)) => {
                    // Keep unsolicited packets instead of dropping them.
                    if !self.conn.try_send_event(other) {
                        log::warn!("event channel full during send_client_flags; dropping event");
                    }
                }
                Ok(None) => continue, // per-call timeout, keep waiting within the deadline
                Err(e) => return Err(e),
            }
        }
    }
}

/// Send `RequestProtocolVersion(PROTOCOL_VERSION)` and parse the server's
/// reply.
///
/// Runs through [`Connection`], so the reader task routes the reply and
/// queues any unsolicited packets seen mid-negotiation — they surface
/// later via [`poll_events`](Self::poll_events) /
/// [`next_event`](Self::next_event) and are never dropped.
async fn negotiate_protocol(conn: &mut Connection) -> Result<u32, Error> {
    let mut w = ByteWriter::new();
    w.write_u32(PROTOCOL_VERSION);
    let payload = w.into_bytes();

    let version_payload = conn
        .request(PacketId::RequestProtocolVersion, DeviceId(0), &payload)
        .await?;
    if version_payload.len() != 4 {
        // Precise diagnostics — UnexpectedEof would be misleading
        // when the reply is too LONG, not too short.
        return Err(Error::Protocol(ProtocolError::InvalidLength {
            expected: 4,
            got: version_payload.len(),
        }));
    }
    let mut r = ByteReader::new(&version_payload);
    Ok(r.read_u32()?)
}

// Lock the Send+Sync guarantees of the main
// public types at compile time. `Client` shares state through Arc/Mutex
// internally (write half, in-flight table, event queue), so it must stay
// Send+Sync for `Arc<Client>` sharing; a future field holding a
// !Send/!Sync type must fail the build, not docs.
const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Client>();
    assert_send_sync::<super::Command>();
    assert_send_sync::<crate::events::Event>();
};
