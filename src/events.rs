//! Server-initiated events (OpenRGB "push" packets).
//!
//! The server sends these unsolicited: name/flags on connect, device list
//! changes, LED/mode signals from other clients, ACKs, detection progress,
//! profile and log notifications.
//!
//! # Consistency contract
//!
//! **The [`Snapshot`](crate::Snapshot) is the source of truth; the event
//! stream is a best-effort notification layer.** The actor applies every
//! event's *semantics* to the snapshot before broadcasting it, so a
//! dropped or lagged notification never means a missed state change —
//! only a missed heads-up.
//!
//! Consequences for consumers:
//!
//! - Event-driven reactions must be **idempotent** and must **reconcile
//!   against the snapshot** (pull), not trust that every event was
//!   delivered (push). E.g. "on `DeviceListUpdated`, refresh and re-read
//!   the snapshot" — not "assume the event I missed never happened".
//! - After an [`Event::Lagged`] marker (or a raw
//!   `RecvError::Lagged`), treat your event view as incomplete: call
//!   [`refresh_device_ids`](crate::session::Client::refresh_device_ids) /
//!   [`resync`](crate::session::Client::resync) or re-read
//!   [`Client::snapshot`](crate::session::Client::snapshot) before acting.
//! - The broadcast channel is unsuitable for carrying *critical commands*
//!   (it can drop); it is exactly right for wake-up triggers whose
//!   authoritative state lives in the snapshot.
//!
//! # Example
//!
//! ```no_run
//! # use openrgb_rs_helper::session::{Client, Error};
//! # use openrgb_rs_helper::Event;
//! # async fn example(client: &Client) -> Result<(), Error> {
//! // Subscribe first: the actor applies event semantics to the snapshot
//! // itself; the broadcast stream is a best-effort heads-up.
//! let mut rx = client.subscribe();
//! loop {
//!     match rx.recv().await {
//!         Ok(Event::DeviceListUpdated) => {
//!             // The actor already refreshed the ID list; the snapshot is
//!             // current — just read it.
//!             let snap = client.snapshot().await;
//!             println!("{} device(s)", snap.ids.len());
//!         }
//!         Ok(Event::SignalUpdate { device_id, .. }) => {
//!             // The actor applied the new state already: a full
//!             // descriptor for most reasons, or the new LED colors
//!             // for UPDATELEDS.
//!             if let Some(data) = client.cached_controller(device_id).await {
//!                 println!("{device_id}: {} modes", data.modes.len());
//!             }
//!         }
//!         Ok(_) => {}
//!         Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
//!         Err(_) => continue,
//!     }
//!     // ... do normal work (set_leds, mode changes, etc.)
//! }
//! # Ok(())
//! # }
//! ```

use crate::error::ProtocolError;
use crate::protocol::packets::{parse_null_terminated, parse_profile_list};
use crate::protocol::{ByteReader, Color, DeviceId, PacketId};
use crate::ControllerData;

/// Reason codes for [`Event::SignalUpdate`], per RGBController API doc.
pub mod signal_reason {
    /// LED colors changed (`0`) — payload is Color Description data.
    pub const UPDATELEDS: u32 = 0;
    /// Active mode changed (`1`) — payload is Device Data.
    pub const UPDATEMODE: u32 = 1;
    /// Mode was saved (`2`) — payload is Device Data.
    pub const SAVEMODE: u32 = 2;
    /// Zone was configured (`3`) — payload is Device Data.
    pub const CONFIGUREZONE: u32 = 3;
    /// Segments were cleared (`4`) — payload is Device Data.
    pub const CLEARSEGMENTS: u32 = 4;
    /// Segment was added (`5`) — payload is Device Data.
    pub const ADDSEGMENT: u32 = 5;
    /// Device was hidden (`6`) — payload is Device Data.
    pub const HIDDEN: u32 = 6;
    /// Device was unhidden (`7`) — payload is Device Data.
    pub const UNHIDDEN: u32 = 7;
    /// Device-specific configuration changed (`8`) — payload is Device Data.
    pub const SETDEVICESPECIFICCONFIGURATION: u32 = 8;
    /// Device-specific zone configuration changed (`9`) — payload is Device Data.
    pub const SETDEVICESPECIFICZONECONFIGURATION: u32 = 9;
    /// Whole device was configured (`10`) — payload is Device Data.
    pub const CONFIGUREDEVICE: u32 = 10;

    /// Human-readable name of a signal update reason code.
    ///
    /// Useful for JSON APIs: instead of returning a bare number, return
    /// both `reason: 1` and `reason_name: "update_mode"`.
    pub fn name(reason: u32) -> &'static str {
        match reason {
            UPDATELEDS => "update_leds",
            UPDATEMODE => "update_mode",
            SAVEMODE => "save_mode",
            CONFIGUREZONE => "configure_zone",
            CLEARSEGMENTS => "clear_segments",
            ADDSEGMENT => "add_segment",
            HIDDEN => "hidden",
            UNHIDDEN => "unhidden",
            SETDEVICESPECIFICCONFIGURATION => "set_device_specific_configuration",
            SETDEVICESPECIFICZONECONFIGURATION => "set_device_specific_zone_configuration",
            CONFIGUREDEVICE => "configure_device",
            _ => "unknown",
        }
    }
}

/// Server-initiated packet.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum Event {
    /// Server's null-terminated name (sent once on connect).
    ServerName(String),

    /// Server's capability flags (sent once on connect).
    ServerFlags(u32),

    /// Device list changed (hotplug, server-side re-detection).
    ///
    /// Pure notification: the actor does *not* re-read the list on its
    /// own — deciding when to pay for a resync is the app's call. Call
    /// [`refresh_device_ids`](crate::session::Client::refresh_device_ids)
    /// for a cheap ID-list re-fetch, or
    /// [`resync`](crate::session::Client::resync) to also re-read the
    /// descriptors of the changed set.
    DeviceListUpdated,

    /// A controller's state changed (mode, color, config, etc.).
    ///
    /// `payload` is the raw `description_data` bytes from the wire. Format
    /// depends on `reason` — see [`signal_reason`]. Use
    /// [`signal_update_colors`](Self::signal_update_colors) as a shortcut for `UPDATELEDS`.
    SignalUpdate {
        /// Controller whose state changed.
        device_id: DeviceId,
        /// Reason code — see [`signal_reason`].
        reason: u32,
        /// Raw payload bytes; format depends on `reason`.
        payload: Vec<u8>,
    },

    /// Server acknowledged a packet we sent.
    ///
    /// Useful for confirming that `set_leds` etc. actually arrived — see
    /// [`AckStatus`]. `acked_packet_id` is the raw u32; compare against
    /// `PacketId::UpdateLeds.as_raw()` or use
    /// [`PacketId::from_raw`](crate::PacketId::from_raw).
    Ack {
        /// Device the acked packet was addressed to.
        device_id: DeviceId,
        /// Raw packet ID of the acked packet.
        acked_packet_id: u32,
        /// Ack outcome.
        status: AckStatus,
    },

    /// Server started detecting devices.
    DetectionStarted,

    /// Detection progress update.
    DetectionProgress {
        /// Detection progress in percent (0–100).
        percent: u32,
        /// Human-readable status message.
        message: String,
    },

    /// Detection finished.
    DetectionComplete,

    /// Active profile changed (server notification).
    ActiveProfileChanged(String),

    /// A profile was loaded by the local client; payload is the full profile JSON.
    ProfileLoaded(String),

    /// A profile is about to load.
    ///
    /// The session actor auto-ACKs this packet **immediately** on
    /// arrival (the ACK bytes are queued for the drain pass, before the
    /// event is broadcast), so the server is never blocked on a slow
    /// consumer. The event is still surfaced for observability —
    /// consumers don't need to ACK anything themselves. Even a push that
    /// lands *during* the handshake is replayed through the same path
    /// once the session is up.
    ProfileAboutToLoad,

    /// Profile list changed; payload is the new list.
    ProfileListUpdated(Vec<String>),

    /// A log entry from the server (LogManager).
    LoggedEntry {
        /// Log severity level.
        log_level: u32,
        /// Line number in the log buffer.
        line: u32,
        /// UNIX timestamp of the entry.
        timestamp: u32,
        /// Source filename.
        filename: String,
        /// Log message text.
        text: String,
    },

    /// A response packet that matched no in-flight request and isn't a
    /// known event — e.g. an unsolicited server packet, or an `Ack` that
    /// matches no queued request.
    ///
    /// A late reply to a *timed-out* request no longer surfaces here: a
    /// request timeout invalidates the session
    /// ([`SessionFault::RequestTimeout`](crate::session::SessionFault::RequestTimeout))
    /// and the socket is dropped, so the old reply physically cannot
    /// arrive on the live one (the tombstone/TTL machinery this variant
    /// used to describe is gone). Surfaced instead of failing the
    /// event stream, so one stray packet can't kill a long-running
    /// consumer. Inspect `packet_id`/`payload` if you care to correlate
    /// it.
    UnknownResponse {
        /// Device the packet was addressed to.
        device_id: DeviceId,
        /// Raw packet ID (see [`PacketId::from_raw`](crate::PacketId::from_raw)).
        packet_id: u32,
        /// Raw payload bytes.
        payload: Vec<u8>,
    },

    /// A subscriber fell behind the event broadcast and `count` events
    /// were dropped for it.
    ///
    /// The broadcast channel uses a drop-*oldest* policy for lagging
    /// receivers (the newest state always wins, which matters for
    /// animation frames and `DeviceListUpdated`).
    /// [`EventStream::next`](crate::session::EventStream::next)
    /// resolves with this marker instead of an I/O error so consumers
    /// know their view may be incomplete and should re-sync (e.g. call
    /// [`refresh_device_ids`] or re-fetch controller data). Callers
    /// reading the raw [`Client::subscribe`](crate::session::Client::subscribe)
    /// channel get tokio's `RecvError::Lagged` instead.
    ///
    /// Per the module's consistency contract, the
    /// snapshot remains the source of truth: after a lag, reconcile
    /// against [`Client::snapshot`](crate::session::Client::snapshot)
    /// (or resync) rather than assuming the dropped events were
    /// inconsequential.
    ///
    /// [`refresh_device_ids`]: crate::session::Client::refresh_device_ids
    Lagged {
        /// How many events were dropped since the last `Lagged` marker.
        count: u64,
    },

    /// The session actor exited — no further events will ever be sent.
    ///
    /// Emitted as the **last** event on every exit path: graceful
    /// [`close`](crate::session::Client::close), all `Client` handles
    /// dropped, a failed first connect, or a fatal session fault with
    /// `auto_reconnect` disabled.
    ///
    /// Without it, a consumer waiting on an
    /// [`event stream`](crate::session::Client::event_stream) (or a raw
    /// [`subscribe`](crate::session::Client::subscribe) channel) would
    /// hang forever after the actor dies: the broadcast sender is kept
    /// alive by every `Client` handle, so the channel never reports
    /// `Closed` while the caller still holds one. Receiving this event
    /// means the session is over — drop the handle and, if you want the
    /// server back, start a new session with
    /// [`connect_with`](crate::session::Client::connect_with).
    SessionClosed,
}

impl Event {
    /// If this is a `SignalUpdate` for `UPDATELEDS`, return the new colors.
    ///
    /// For other reasons, returns `None` — the payload is a serialized
    /// `ControllerData` fragment and needs full parsing.
    pub fn signal_update_colors(&self) -> Option<Vec<Color>> {
        let Self::SignalUpdate {
            reason, payload, ..
        } = self
        else {
            return None;
        };
        if *reason != signal_reason::UPDATELEDS {
            return None;
        }
        let mut r = ByteReader::new(payload);
        let count = r.read_u16().ok()? as usize;
        let mut colors = Vec::with_capacity(count.min(r.remaining() / 4));
        for _ in 0..count {
            colors.push(r.read_u32_color().ok()?);
        }
        if !r.is_empty() {
            log::warn!(
                "{} trailing bytes in SignalUpdate color payload",
                r.remaining()
            );
        }
        Some(colors)
    }

    /// If this is a `SignalUpdate` with reason != `UPDATELEDS`, parse the
    /// payload as a full [`ControllerData`].
    ///
    /// Returns `None` if this is not a `SignalUpdate`, or if the payload is
    /// color data (`UPDATELEDS` reason — use
    /// [`signal_update_colors`](Self::signal_update_colors) for that).
    ///
    /// Per SDK doc, `UPDATELEDS` uses Color Description format; all other
    /// reasons use Device Data format (bare `ControllerData`, without the
    /// leading `data_size` field).
    ///
    /// Prefer [`signal_update_payload`](Self::signal_update_payload) unless
    /// you specifically need the legacy `Option<Result<..>>` shape.
    pub fn signal_update_data(&self) -> Option<Result<ControllerData, ProtocolError>> {
        let Self::SignalUpdate {
            reason, payload, ..
        } = self
        else {
            return None;
        };
        if *reason == signal_reason::UPDATELEDS {
            return None;
        }
        let mut r = ByteReader::new(payload);
        Some(ControllerData::parse_body(&mut r))
    }

    /// Interpret a `SignalUpdate` payload in one flat enum — no nested
    /// `Option<Result<..>>`.
    ///
    /// Returns `None` only when `self` is not a `SignalUpdate`; a
    /// malformed payload surfaces as [`SignalUpdatePayload::ParseErr`].
    ///
    /// # Example
    ///
    /// ```no_run
    /// # use openrgb_rs_helper::{Event, SignalUpdatePayload};
    /// # fn handle(event: Event) {
    /// match event.signal_update_payload() {
    ///     Some(SignalUpdatePayload::Colors(colors)) => { /* new LED colors */ }
    ///     Some(SignalUpdatePayload::Data(data)) => { /* new controller state */ }
    ///     Some(SignalUpdatePayload::ParseErr(err)) => eprintln!("bad payload: {err}"),
    ///     Some(_) => {} // future variant (enum is non_exhaustive)
    ///     None => {} // not a SignalUpdate
    /// }
    /// # }
    /// ```
    pub fn signal_update_payload(&self) -> Option<SignalUpdatePayload> {
        let Self::SignalUpdate {
            reason, payload, ..
        } = self
        else {
            return None;
        };
        if *reason == signal_reason::UPDATELEDS {
            let mut r = ByteReader::new(payload);
            let Ok(count) = r.read_u16() else {
                return Some(SignalUpdatePayload::ParseErr(
                    ProtocolError::UnexpectedEof {
                        needed: 2,
                        got: payload.len(),
                    },
                ));
            };
            let count = count as usize;
            // Cap the allocation by what the payload can actually
            // hold — same policy as `signal_update_colors`. A corrupt
            // header claiming u16::MAX colors must not allocate 256 KB
            // before the read loop discovers the truncation.
            let mut colors = Vec::with_capacity(count.min(r.remaining() / 4));
            for _ in 0..count {
                match r.read_u32_color() {
                    Ok(c) => colors.push(c),
                    Err(e) => return Some(SignalUpdatePayload::ParseErr(e)),
                }
            }
            Some(SignalUpdatePayload::Colors(colors))
        } else {
            let mut r = ByteReader::new(payload);
            match ControllerData::parse_body(&mut r) {
                Ok(data) => Some(SignalUpdatePayload::Data(data)),
                Err(e) => Some(SignalUpdatePayload::ParseErr(e)),
            }
        }
    }
}

/// Flat result of [`Event::signal_update_payload`].
///
/// Replaces the awkward `Option<Result<ControllerData, ProtocolError>>`
/// double-wrap of [`Event::signal_update_data`] with one obvious enum.
#[derive(Debug, Clone)]
#[non_exhaustive]
#[allow(clippy::large_enum_variant)]
pub enum SignalUpdatePayload {
    /// `UPDATELEDS` reason: the new LED colors.
    Colors(Vec<Color>),
    /// Any other reason: the full updated controller descriptor.
    Data(ControllerData),
    /// The payload could not be parsed.
    ParseErr(ProtocolError),
}

/// Status code from an [`Event::Ack`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum AckStatus {
    /// Packet accepted and applied (`0`).
    Ok,
    /// Generic failure (`1`).
    ErrorGeneric,
    /// Packet not supported (`2`).
    ErrorUnsupported,
    /// Not allowed (e.g. remote client trying a local-only action) (`3`).
    ErrorNotAllowed,
    /// Invalid device ID (`4`).
    ErrorInvalidId,
    /// Invalid packet data (`5`).
    ErrorInvalidData,
    /// A status code outside the documented 0–5 range, kept verbatim.
    Unknown(u32),
}

impl AckStatus {
    /// Map a raw wire status code to an [`AckStatus`] variant.
    pub fn from_raw(v: u32) -> Self {
        match v {
            0 => Self::Ok,
            1 => Self::ErrorGeneric,
            2 => Self::ErrorUnsupported,
            3 => Self::ErrorNotAllowed,
            4 => Self::ErrorInvalidId,
            5 => Self::ErrorInvalidData,
            other => Self::Unknown(other),
        }
    }
}

/// Try to interpret a received packet as an [`Event`].
///
/// Returns `None` for packets that are *not* events — i.e. responses to
/// requests we're still awaiting. The client's `request` method uses this
/// classification to route each incoming packet correctly.
pub(crate) fn parse_event(
    packet_id: PacketId,
    device_id: DeviceId,
    payload: &[u8],
) -> Option<Result<Event, ProtocolError>> {
    match packet_id {
        PacketId::SetServerName => Some(parse_server_name(payload)),
        PacketId::SetServerFlags => Some(parse_server_flags(payload)),
        PacketId::DeviceListUpdated => Some(Ok(Event::DeviceListUpdated)),
        PacketId::SignalUpdate => Some(parse_signal_update(device_id, payload)),
        PacketId::Ack => Some(parse_ack(device_id, payload)),
        PacketId::DetectionStarted => Some(Ok(Event::DetectionStarted)),
        PacketId::DetectionProgressChanged => Some(parse_detection_progress(payload)),
        PacketId::DetectionComplete => Some(Ok(Event::DetectionComplete)),
        PacketId::ActiveProfileChanged => {
            Some(parse_null_terminated(payload).map(Event::ActiveProfileChanged))
        }
        PacketId::ProfileLoaded => Some(parse_null_terminated(payload).map(Event::ProfileLoaded)),
        PacketId::ProfileAboutToLoad => Some(Ok(Event::ProfileAboutToLoad)),
        PacketId::ProfileListUpdated => {
            Some(parse_profile_list(payload).map(Event::ProfileListUpdated))
        }
        PacketId::LoggedEntry => Some(parse_logged_entry(payload)),
        _ => None,
    }
}

fn parse_server_name(payload: &[u8]) -> Result<Event, ProtocolError> {
    // Null-terminated string, no length prefix. Delegate to the
    // shared parser instead of duplicating the NUL-scanning logic.
    Ok(Event::ServerName(
        crate::protocol::packets::parse_null_terminated(payload)?,
    ))
}

fn parse_server_flags(payload: &[u8]) -> Result<Event, ProtocolError> {
    let mut r = ByteReader::new(payload);
    Ok(Event::ServerFlags(r.read_u32()?))
}

fn parse_signal_update(device_id: DeviceId, payload: &[u8]) -> Result<Event, ProtocolError> {
    if payload.len() < 8 {
        return Err(ProtocolError::UnexpectedEof {
            needed: 8,
            got: payload.len(),
        });
    }
    let mut r = ByteReader::new(payload);
    let data_size = r.read_u32()?;
    let reason = r.read_u32()?;
    // `data_size` includes itself; a mismatch means the server (or a
    // middlebox) truncated or extended the packet. Not fatal — the
    // tail is still surfaced — but logged so the desync is traceable
    // instead of silently misparsed downstream.
    if data_size as usize != payload.len() {
        log::warn!(
            "SignalUpdate for {device_id:?}: data_size mismatch (declared {data_size}, got {})",
            payload.len()
        );
    }
    let data = payload[8..].to_vec();
    Ok(Event::SignalUpdate {
        device_id,
        reason,
        payload: data,
    })
}

fn parse_ack(device_id: DeviceId, payload: &[u8]) -> Result<Event, ProtocolError> {
    // Format: u32 acked_packet_id, u32 status
    let mut r = ByteReader::new(payload);
    let acked_packet_id = r.read_u32()?;
    let status_raw = r.read_u32()?;
    Ok(Event::Ack {
        device_id,
        acked_packet_id,
        status: AckStatus::from_raw(status_raw),
    })
}

fn parse_detection_progress(payload: &[u8]) -> Result<Event, ProtocolError> {
    // Format: u32 data_size, u32 percent, u16 len, char[len] (null-terminated)
    let mut r = ByteReader::new(payload);
    let declared = r.read_u32()?;
    let percent = r.read_u32()?;
    let message = r.read_string()?;
    // `data_size` includes itself; a mismatch means the payload was
    // truncated or extended in transit. Not fatal — surface the event
    // anyway — but logged so the desync is traceable (same policy as
    // SignalUpdate).
    if declared as usize != payload.len() {
        log::warn!(
            "DetectionProgress: data_size mismatch (declared {declared}, got {})",
            payload.len()
        );
    }
    Ok(Event::DetectionProgress { percent, message })
}

fn parse_logged_entry(payload: &[u8]) -> Result<Event, ProtocolError> {
    let mut r = ByteReader::new(payload);
    let declared = r.read_u32()?;
    let log_level = r.read_u32()?;
    let line = r.read_u32()?;
    let timestamp = r.read_u32()?;
    let filename = r.read_string()?;
    let text = r.read_string()?;
    if declared as usize != payload.len() {
        log::warn!(
            "LoggedEntry: data_size mismatch (declared {declared}, got {})",
            payload.len()
        );
    }
    Ok(Event::LoggedEntry {
        log_level,
        line,
        timestamp,
        filename,
        text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ByteWriter;

    #[test]
    fn parse_ack_ok() {
        let mut w = ByteWriter::new();
        w.write_u32(1050);
        w.write_u32(0);
        let event = parse_event(PacketId::Ack, DeviceId(1), &w.into_bytes())
            .unwrap()
            .unwrap();
        assert_eq!(
            event,
            Event::Ack {
                device_id: DeviceId(1),
                acked_packet_id: 1050,
                status: AckStatus::Ok,
            }
        );
    }

    #[test]
    fn parse_signal_update_with_colors() {
        // data_size is self-inclusive (declared value == total
        // payload length), matching emit_signal_update_colors and the crate
        // convention documented in the README.
        // UPDATELEDS signal: data_size, reason=0, u16 count, 2 colors
        let mut w = ByteWriter::new();
        w.write_u32(0); // data_size patched below: 4 + 4 + 2 + 8 = 18
        w.write_u32(0); // UPDATELEDS
        w.write_u16(2);
        w.write_colors(&[Color::new(255, 0, 0), Color::new(0, 255, 0)]);
        let mut bytes = w.into_bytes();
        let total = bytes.len() as u32;
        bytes[..4].copy_from_slice(&total.to_le_bytes());
        let event = parse_event(PacketId::SignalUpdate, DeviceId(3), &bytes)
            .unwrap()
            .unwrap();
        let colors = event.signal_update_colors().unwrap();
        assert_eq!(colors, vec![Color::new(255, 0, 0), Color::new(0, 255, 0)]);
    }

    #[test]
    fn parse_server_name_null_terminated() {
        let payload = b"my-server\0";
        let event = parse_event(PacketId::SetServerName, DeviceId(0), payload)
            .unwrap()
            .unwrap();
        assert_eq!(event, Event::ServerName("my-server".into()));
    }

    #[test]
    fn non_event_returns_none() {
        assert!(parse_event(PacketId::RequestControllerCount, DeviceId(0), &[]).is_none());
    }

    #[test]
    fn parse_signal_update_short_payload_fails() {
        // Less than 8 bytes — should error, not silently produce empty event.
        let err = parse_event(PacketId::SignalUpdate, DeviceId(1), &[0u8; 5])
            .unwrap()
            .unwrap_err();
        assert!(matches!(err, ProtocolError::UnexpectedEof { .. }));
    }

    #[test]
    fn parse_signal_update_mode_change_parses_as_data() {
        // Build a full ControllerData, then wrap in SignalUpdate format:
        // data_size(u32) + reason(u32 = UPDATEMODE) + device_data
        use crate::protocol::packets::{
            ColorMode, ControllerData, LedData, ModeData, ZoneData, ZoneType,
        };
        use crate::protocol::Color;

        let data = ControllerData {
            device_type: 5,
            name: "Test".into(),
            vendor: "V".into(),
            description: "".into(),
            version: "0".into(),
            serial: "".into(),
            location: "".into(),
            active_mode: 1,
            modes: vec![ModeData {
                name: "Static".into(),
                flags: 0,
                speed_min: 0,
                speed_max: 0,
                brightness_min: 0,
                brightness_max: 100,
                colors_min: 1,
                colors_max: 1,
                speed: 0,
                brightness: 100,
                direction: 0,
                color_mode: ColorMode::PerLed,
                colors: vec![Color::new(255, 0, 0)],
            }],
            zones: vec![ZoneData {
                name: "Z".into(),
                zone_type: ZoneType::Linear,
                leds_min: 1,
                leds_max: 1,
                leds_count: 1,
                matrix: None,
                segments: vec![],
                flags: 0,
                active_mode: -1,
                modes: vec![],
                display_name: "".into(),
            }],
            leds: vec![LedData { name: "L1".into() }],
            colors: vec![Color::new(255, 0, 0)],
            led_display_names: vec![],
            flags: 0,
            display_name: "".into(),
            configuration: "".into(),
        };

        // Serialize body only (parse_body expects no data_size prefix)
        let mut body_writer = ByteWriter::new();
        // Use a trick: build via a temporary ControllerData::serialize and
        // strip the first 4 bytes
        let mut full_writer = ByteWriter::new();
        data.serialize(&mut full_writer).unwrap();
        let full_bytes = full_writer.into_bytes();
        body_writer.write_bytes(&full_bytes[4..]); // skip data_size
        let body_bytes = body_writer.into_bytes();

        // Wrap in SignalUpdate format
        let mut signal_writer = ByteWriter::new();
        let data_size = (8 + body_bytes.len()) as u32;
        signal_writer.write_u32(data_size);
        signal_writer.write_u32(signal_reason::UPDATEMODE);
        signal_writer.write_bytes(&body_bytes);

        let event = parse_event(
            PacketId::SignalUpdate,
            DeviceId(42),
            &signal_writer.into_bytes(),
        )
        .unwrap()
        .unwrap();

        let parsed = event.signal_update_data().unwrap().unwrap();
        assert_eq!(parsed, data);
    }

    #[test]
    fn signal_update_colors_returns_none_for_data_reason() {
        // UPDATEMODE reason — signal_update_colors should return None
        let mut w = ByteWriter::new();
        w.write_u32(8);
        w.write_u32(signal_reason::UPDATEMODE);
        let event = parse_event(PacketId::SignalUpdate, DeviceId(1), &w.into_bytes())
            .unwrap()
            .unwrap();
        assert!(event.signal_update_colors().is_none());
    }

    #[test]
    fn signal_update_payload_flat_enum() {
        // UPDATELEDS reason → Colors variant.
        let mut w = ByteWriter::new();
        w.write_u32(8 + 2 + 4);
        w.write_u32(signal_reason::UPDATELEDS);
        w.write_u16(1);
        w.write_u32_color(Color::new(1, 2, 3));
        let event = parse_event(PacketId::SignalUpdate, DeviceId(1), &w.into_bytes())
            .unwrap()
            .unwrap();
        match event.signal_update_payload().unwrap() {
            SignalUpdatePayload::Colors(colors) => {
                assert_eq!(colors, vec![Color::new(1, 2, 3)]);
            }
            other => panic!("expected Colors, got {other:?}"),
        }

        // Truncated color payload → ParseErr variant, not a panic/None.
        let mut w = ByteWriter::new();
        w.write_u32(8 + 2 + 4);
        w.write_u32(signal_reason::UPDATELEDS);
        w.write_u16(2); // claims 2 colors, provides 0
        let event = parse_event(PacketId::SignalUpdate, DeviceId(1), &w.into_bytes())
            .unwrap()
            .unwrap();
        assert!(matches!(
            event.signal_update_payload().unwrap(),
            SignalUpdatePayload::ParseErr(_)
        ));

        // The worst-case hostile header (u16::MAX colors claimed,
        // none provided) also parses to ParseErr — the allocation is
        // capped by the payload size, same policy as signal_update_colors.
        let mut w = ByteWriter::new();
        w.write_u32(8 + 2);
        w.write_u32(signal_reason::UPDATELEDS);
        w.write_u16(u16::MAX);
        let event = parse_event(PacketId::SignalUpdate, DeviceId(1), &w.into_bytes())
            .unwrap()
            .unwrap();
        assert!(matches!(
            event.signal_update_payload().unwrap(),
            SignalUpdatePayload::ParseErr(_)
        ));

        // Non-event → None.
        let event = Event::DeviceListUpdated;
        assert!(event.signal_update_payload().is_none());
    }

    // ===== Golden-vector byte lock-down tests =====
    // These tests pin the exact wire byte layout for SignalUpdate and Ack,
    // asserting that data_size is self-inclusive (total payload length),
    // field order, and little-endian encoding match the OpenRGB v6 protocol.

    #[test]
    fn golden_signal_update_byte_layout() {
        // Scenario: UPDATELEDS signal with 2 colors (red, green).
        // Expected wire: data_size(u32 LE) | reason(u32 LE) | count(u16 LE) | color1(4B) | color2(4B)
        // data_size includes itself = 4 + 4 + 2 + 8 = 18
        let payload = {
            let mut w = ByteWriter::new();
            w.write_u32(0); // placeholder for data_size
            w.write_u32(signal_reason::UPDATELEDS); // 0 = UpdateLeds
            w.write_u16(2); // 2 colors
            w.write_colors(&[Color::new(255, 0, 0), Color::new(0, 255, 0)]);
            let mut bytes = w.into_bytes();
            let total = bytes.len() as u32;
            bytes[..4].copy_from_slice(&total.to_le_bytes()); // patch data_size
            bytes
        };

        // Golden bytes: ORGB expects 18 bytes total.
        assert_eq!(payload.len(), 18, "SignalUpdate must be exactly 18 bytes");
        assert_eq!(payload[0..4], [18, 0, 0, 0], "data_size=18 LE");
        assert_eq!(payload[4..8], [0, 0, 0, 0], "reason=UPDATELEDS(0) LE");
        assert_eq!(payload[8..10], [2, 0], "count=2 LE");
        assert_eq!(payload[10..14], [255, 0, 0, 0], "color1=(255,0,0)");
        assert_eq!(payload[14..18], [0, 255, 0, 0], "color2=(0,255,0)");

        let event = parse_event(PacketId::SignalUpdate, DeviceId(1), &payload)
            .unwrap()
            .unwrap();
        assert_eq!(
            event,
            Event::SignalUpdate {
                device_id: DeviceId(1),
                reason: signal_reason::UPDATELEDS,
                payload: payload[8..].to_vec(), // data after data_size+reason
            }
        );
    }

    #[test]
    fn golden_ack_byte_layout() {
        // Scenario: Ack for packet_id=1050, status=Ok(0).
        // Expected wire: acked_packet_id(u32 LE) | status(u32 LE)
        // Note: Ack has NO data_size field per the protocol spec.
        let payload = {
            let mut w = ByteWriter::new();
            w.write_u32(1050);
            w.write_u32(0); // AckStatus::Ok
            w.into_bytes()
        };

        assert_eq!(payload.len(), 8, "Ack must be exactly 8 bytes");
        // 1050 = 0x41A, little-endian: [0x1A, 0x04, 0x00, 0x00]
        assert_eq!(
            payload[0..4],
            [0x1A, 0x04, 0x00, 0x00],
            "acked_packet_id=1050 LE"
        );
        assert_eq!(payload[4..8], [0, 0, 0, 0], "status=Ok(0) LE");

        let event = parse_event(PacketId::Ack, DeviceId(2), &payload)
            .unwrap()
            .unwrap();
        assert_eq!(
            event,
            Event::Ack {
                device_id: DeviceId(2),
                acked_packet_id: 1050,
                status: AckStatus::Ok,
            }
        );
    }
}
