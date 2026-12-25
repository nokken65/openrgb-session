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

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::time::Duration;

use tokio::net::ToSocketAddrs;

use crate::consts::{client_flag, server_flag};
use crate::error::{Error, ProtocolError};
use crate::events::{parse_event, AckStatus, Event};
use crate::protocol::packets::ControllerData;
use crate::protocol::{ByteReader, ByteWriter, DeviceId, Header, PacketId};

pub use command::Command;
pub use stream::ProtocolStream;

/// Async OpenRGB v6 client.
///
/// Owns one TCP connection and a cache of `ControllerData` populated by
/// [`get_controller_data`](Self::get_controller_data) /
/// [`sync_controllers`](Self::sync_controllers).
///
/// Server-initiated packets (`DeviceListUpdated`, `SignalUpdate`, `Ack`, …)
/// are buffered internally; drain them with [`poll_events`](Self::poll_events)
/// or wait with [`next_event`](Self::next_event).
///
/// # Sharing across tasks
///
/// The obvious way to share a client is `Arc<Mutex<Client>>`. Note that
/// even the "read-only" accessors (`cached`, `device_ids`, `server_flags`)
/// take `&self` but still require the mutex, because every socket
/// interaction mutates the stream's internal buffer — so in practice any
/// use of the client, reads included, needs the lock. The client is not
/// designed to be split into a reader/writer pair; treat it as single-owner
/// and serialize access behind one mutex.
#[derive(Debug)]
pub struct Client {
    stream: ProtocolStream,
    addr: SocketAddr,
    client_name: String,
    device_ids: Vec<DeviceId>,
    event_buffer: VecDeque<Event>,
    /// Total events dropped by [`buffer_event`](Self::buffer_event) after
    /// the ring buffer filled up. Exposed via
    /// [`dropped_events`](Self::dropped_events).
    dropped_events: u64,
    cache: HashMap<DeviceId, ControllerData>,
    server_flags: u32,
}

/// Ring-buffer capacity for unsolicited events.
///
/// When full, the oldest event is dropped and counted in
/// [`Client::dropped_events`].
const EVENT_BUFFER_MAX: usize = 1024;

/// The OpenRGB protocol version this crate speaks (v6).
///
/// Sent in `RequestProtocolVersion`; connections to servers reporting a
/// lower version are rejected with
/// [`ProtocolError::UnsupportedProtocolVersion`](crate::ProtocolError::UnsupportedProtocolVersion).
pub const PROTOCOL_VERSION: u32 = 6;

impl Client {
    /// Connect with the default client name (`"openrgb-v6"`).
    pub async fn connect(addr: impl ToSocketAddrs) -> Result<Self, Error> {
        Self::connect_with_name(addr, "openrgb-v6").await
    }

    /// Connect and register a client name (shown in the OpenRGB UI).
    ///
    /// Performs protocol negotiation, `SetClientName`, and an initial
    /// `RequestControllerCount`. Fails with
    /// [`ProtocolError::UnsupportedProtocolVersion`] if the server does
    /// not support v6+.
    pub async fn connect_with_name(addr: impl ToSocketAddrs, name: &str) -> Result<Self, Error> {
        let mut stream = ProtocolStream::connect(addr).await?;
        let addr = stream.peer_addr()?;

        let (server_version, mut early_events) = negotiate_protocol(&mut stream).await?;
        if server_version < PROTOCOL_VERSION {
            return Err(Error::Protocol(ProtocolError::UnsupportedProtocolVersion(
                server_version,
            )));
        }

        let mut payload = Vec::with_capacity(name.len() + 1);
        payload.extend_from_slice(name.as_bytes());
        payload.push(0);
        let header = Header::new(PacketId::SetClientName, DeviceId(0), payload.len() as u32);
        stream.send(&header, &payload).await?;

        let mut client = Self {
            stream,
            addr,
            client_name: name.to_string(),
            device_ids: Vec::new(),
            event_buffer: VecDeque::new(),
            dropped_events: 0,
            cache: HashMap::new(),
            server_flags: 0,
        };
        // Packets seen during negotiation are kept, not dropped.
        client.event_buffer.extend(early_events.drain(..));
        client.send_client_flags().await?;
        client.refresh_device_ids().await?;
        Ok(client)
    }

    // ── Events ──────────────────────────────────────────────────────────

    /// Return all events buffered since the last poll.
    ///
    /// Events accumulate when the server sends unsolicited packets while
    /// we're in the middle of a `request` — that's the only time we read
    /// from the socket. This drains them.
    pub fn poll_events(&mut self) -> Vec<Event> {
        self.event_buffer.drain(..).collect()
    }

    /// Wait for the next event.
    ///
    /// Returns buffered events first, then blocks on the socket until the
    /// server sends a new one.
    ///
    /// The underlying stream buffers partial reads, so cancelling this
    /// future (e.g. a dropped `tokio::select!` branch) never corrupts
    /// framing — a subsequent call resumes where it left off.
    ///
    /// ⚠️ Do not call while a request is in flight — the client is not
    /// multiplexed.
    pub async fn next_event(&mut self) -> Result<Event, Error> {
        if let Some(e) = self.event_buffer.pop_front() {
            return Ok(e);
        }
        let (resp_header, resp_payload) = self.stream.read().await?;

        self.auto_ack(&resp_header).await;
        match parse_event(resp_header.packet_id, resp_header.device_id, &resp_payload) {
            Some(result) => result.map_err(Error::Protocol),
            // A response packet with no in-flight request — e.g. a late
            // reply to a timed-out request. Buffer it as an opaque event
            // rather than erroring, so a stray packet can't kill an event
            // loop.
            None => Ok(Event::UnknownResponse {
                device_id: resp_header.device_id,
                packet_id: resp_header.packet_id.as_raw(),
                payload: resp_payload,
            }),
        }
    }

    /// Wait for the next event, or return `Ok(None)` after `timeout`.
    ///
    /// Buffered events are returned immediately (without waiting).
    /// Otherwise blocks on the socket for up to `timeout`, then returns
    /// `Ok(None)` if no packet arrived.
    ///
    /// The timeout applies to this call only — it never mutates the
    /// stream's default, and partial reads stay buffered, so neither a
    /// timeout nor a dropped future corrupts framing or leaves a stale
    /// timeout behind.
    pub async fn next_event_timeout(&mut self, timeout: Duration) -> Result<Option<Event>, Error> {
        if let Some(e) = self.event_buffer.pop_front() {
            return Ok(Some(e));
        }

        // Bound this call by `timeout` without touching the stream's
        // default — a cancelled read can't leave a stale timeout behind.
        let result = self.stream.read_with_timeout(timeout).await;

        match result {
            Ok((resp_header, resp_payload)) => {
                self.auto_ack(&resp_header).await;
                match parse_event(resp_header.packet_id, resp_header.device_id, &resp_payload) {
                    Some(r) => Ok(Some(r?)),
                    None => Ok(Some(Event::UnknownResponse {
                        device_id: resp_header.device_id,
                        packet_id: resp_header.packet_id.as_raw(),
                        payload: resp_payload,
                    })),
                }
            }
            Err(Error::Timeout(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Auto-ACK a `ProfileAboutToLoad` packet if that's what we just read.
    ///
    /// The server blocks waiting for this ACK before loading the profile;
    /// without it, every code path that reads a packet (request, event
    /// polling, handshake) must remember to send one. Centralized here so
    /// the rule lives in exactly one place. Send errors are ignored — if
    /// the ACK is lost, the server handles the timeout itself.
    async fn auto_ack(&mut self, header: &Header) {
        if header.packet_id != PacketId::ProfileAboutToLoad {
            return;
        }
        // ACK payload: u32 acked_packet_id + u32 status_code
        let mut w = ByteWriter::new();
        w.write_u32(PacketId::ProfileAboutToLoad.as_raw()); // = 159
        w.write_u32(0); // NET_PACKET_STATUS_OK
        let payload = w.into_bytes();
        let ack_header = Header::new(PacketId::Ack, DeviceId(0), payload.len() as u32);
        let _ = self.stream.send(&ack_header, &payload).await;
    }

    fn buffer_event(&mut self, event: Event) {
        if self.event_buffer.len() >= EVENT_BUFFER_MAX {
            self.event_buffer.pop_front();
            self.dropped_events += 1;
            log::warn!(
                "event buffer full ({} events), dropping oldest; {} events dropped so far — \
                 drain with poll_events/next_event",
                EVENT_BUFFER_MAX,
                self.dropped_events
            );
        }
        self.event_buffer.push_back(event);
    }

    /// Total events dropped because the internal event ring buffer filled
    /// up (see [`poll_events`](Self::poll_events) /
    /// [`next_event`](Self::next_event)).
    ///
    /// A long-running bridge should watch this: a nonzero value means
    /// events were lost and the device/profile state may have drifted
    /// out of sync with the server.
    pub fn dropped_events(&self) -> u64 {
        self.dropped_events
    }

    // ── Reconnect ───────────────────────────────────────────────────────

    /// Reconnect using the same address and client name.
    ///
    /// Drops the current connection, negotiates a fresh v6 session,
    /// re-registers the client name, and re-fetches the device list.
    /// **Cache is cleared** — `cached_*` calls return `None` until you
    /// call `get_controller_data` / `sync_controllers` again.
    ///
    /// Useful after a `ConnectionReset` / timeout. Fire-and-forget writes
    /// (`set_leds`, etc.) between failure and reconnect are lost.
    pub async fn reconnect(&mut self) -> Result<(), Error> {
        let _ = self.stream.shutdown().await;

        let mut stream = ProtocolStream::connect(self.addr).await?;

        let (server_version, early_events) = negotiate_protocol(&mut stream).await?;
        if server_version < PROTOCOL_VERSION {
            return Err(Error::Protocol(ProtocolError::UnsupportedProtocolVersion(
                server_version,
            )));
        }

        let mut payload = Vec::with_capacity(self.client_name.len() + 1);
        payload.extend_from_slice(self.client_name.as_bytes());
        payload.push(0);
        let header = Header::new(PacketId::SetClientName, DeviceId(0), payload.len() as u32);
        stream.send(&header, &payload).await?;

        self.stream = stream;
        self.cache.clear();
        self.event_buffer.clear();
        // Packets seen during re-negotiation are kept, not dropped.
        self.event_buffer.extend(early_events);
        self.server_flags = 0;
        self.send_client_flags().await?;
        self.refresh_device_ids().await?;
        Ok(())
    }

    // ── Internals ───────────────────────────────────────────────────────

    /// Send a request and wait for the matching response.
    ///
    /// A response matches when **both** the packet ID and the device ID
    /// equal those of the request — a same-ID packet addressed to another
    /// device can never be mistaken for our response.
    ///
    /// Unsolicited packets that arrive while we wait are parsed and
    /// buffered via [`buffer_event`](Self::buffer_event).
    async fn request(
        &mut self,
        packet_id: PacketId,
        device_id: DeviceId,
        payload: &[u8],
    ) -> Result<Vec<u8>, Error> {
        let header = Header::new(packet_id, device_id, payload.len() as u32);
        self.stream.send(&header, payload).await?;

        loop {
            let (resp_header, resp_payload) = self.stream.read().await?;

            // Both the packet ID and the device ID must match — matching
            // on the packet ID alone could accept a same-ID packet that
            // the server sent for another device.
            if resp_header.packet_id == packet_id && resp_header.device_id == device_id {
                return Ok(resp_payload);
            }

            self.auto_ack(&resp_header).await;

            // An error Ack for *our* request means the server rejected it —
            // surface immediately instead of waiting for the read timeout.
            // Wire format: u32 acked_packet_id + u32 status.
            if resp_header.packet_id == PacketId::Ack && resp_payload.len() >= 8 {
                let acked = u32::from_le_bytes(resp_payload[0..4].try_into().unwrap());
                let status = u32::from_le_bytes(resp_payload[4..8].try_into().unwrap());
                if acked == packet_id.as_raw() && resp_header.device_id == device_id {
                    let status = AckStatus::from_raw(status);
                    if status != AckStatus::Ok {
                        return Err(Error::ServerRejected(status));
                    }
                    // An OK ack for our packet: treat the request as done
                    // with an empty payload.
                    return Ok(Vec::new());
                }
            }

            if let Some(result) =
                parse_event(resp_header.packet_id, resp_header.device_id, &resp_payload)
            {
                self.buffer_event(result?);
                continue;
            }
            // A response packet with no matching in-flight request and not
            // an event (e.g. a late reply from a previous timed-out
            // request): buffer it opaquely and keep waiting instead of
            // failing the whole request.
            self.buffer_event(Event::UnknownResponse {
                device_id: resp_header.device_id,
                packet_id: resp_header.packet_id.as_raw(),
                payload: resp_payload,
            });
        }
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
        let header = Header::new(PacketId::SetClientFlags, DeviceId(0), payload.len() as u32);
        self.stream.send(&header, &payload).await?;

        loop {
            let (h, p) = self.stream.read().await?;
            if h.packet_id == PacketId::SetServerFlags {
                let mut r = ByteReader::new(&p);
                self.server_flags = r.read_u32()?;
                return Ok(());
            }
            if let Some(result) = parse_event(h.packet_id, h.device_id, &p) {
                self.buffer_event(result?);
                continue;
            }
            return Err(Error::Protocol(ProtocolError::UnexpectedPacketId {
                expected: PacketId::SetServerFlags.as_raw(),
                got: h.packet_id.as_raw(),
            }));
        }
    }
}

/// Send `RequestProtocolVersion(PROTOCOL_VERSION)` and parse the server's
/// reply.
///
/// Assumes the stream is fresh (no packets in flight). Any unsolicited
/// packets seen during negotiation are auto-ACKed when required and
/// returned to the caller so they aren't silently dropped — the caller
/// merges them into the event buffer once the `Client` exists.
async fn negotiate_protocol(
    stream: &mut ProtocolStream,
) -> Result<(u32, Vec<Event>), Error> {
    let mut w = ByteWriter::new();
    w.write_u32(PROTOCOL_VERSION);
    let payload = w.into_bytes();
    let header = Header::new(
        PacketId::RequestProtocolVersion,
        DeviceId(0),
        payload.len() as u32,
    );
    stream.send(&header, &payload).await?;

    let mut early_events = Vec::new();
    loop {
        let (resp_header, resp_payload) = stream.read().await?;
        if resp_header.packet_id == PacketId::RequestProtocolVersion {
            if resp_payload.len() != 4 {
                return Err(Error::Protocol(ProtocolError::UnexpectedEof {
                    needed: 4,
                    got: resp_payload.len(),
                }));
            }
            let mut r = ByteReader::new(&resp_payload);
            return Ok((r.read_u32()?, early_events));
        }
        // Auto-ACK ProfileAboutToLoad even mid-handshake — the server
        // blocks on it.
        if resp_header.packet_id == PacketId::ProfileAboutToLoad {
            let mut w = ByteWriter::new();
            w.write_u32(PacketId::ProfileAboutToLoad.as_raw());
            w.write_u32(0);
            let payload = w.into_bytes();
            let ack_header = Header::new(PacketId::Ack, DeviceId(0), payload.len() as u32);
            let _ = stream.send(&ack_header, &payload).await;
        }
        // Keep unsolicited packets instead of dropping them.
        if let Some(result) =
            parse_event(resp_header.packet_id, resp_header.device_id, &resp_payload)
        {
            early_events.push(result?);
            continue;
        }
        early_events.push(Event::UnknownResponse {
            device_id: resp_header.device_id,
            packet_id: resp_header.packet_id.as_raw(),
            payload: resp_payload,
        });
    }
}
