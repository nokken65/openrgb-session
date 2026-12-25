//! Async `OpenRgbClient` — the sole client type in this crate.
//!
//! # Usage
//!
//! ```no_run
//! # async fn example() -> Result<(), openrgb_rs_helper::Error> {
//! use openrgb_rs_helper::{OpenRgbClient, Color};
//!
//! let mut client = OpenRgbClient::connect("127.0.0.1:6742").await?;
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

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::time::Duration;

use tokio::net::ToSocketAddrs;

use crate::consts::{client_flag, controller_flag, server_flag, zone_flag};
use crate::error::{Error, ProtocolError};
use crate::events::{parse_event, Event};
use crate::fingerprint::{DeviceChanges, DeviceFingerprint};
use crate::protocol::packets::{
    configure, configure_zone, device_info, parse_null_terminated, parse_profile_list, plugin,
    serialize_json, serialize_profile_name, settings, ControllerData, ControllerList,
    HidDeviceInfo, PluginInfo, SaveMode, UpdateMode, UpdateSingleLed, UpdateZoneLeds,
    UpdateZoneMode, UsbDeviceInfo, UsbSerialPort, ZoneData, ZoneSegment,
};
use crate::protocol::{ByteReader, ByteWriter, Color, DeviceId, Header, ModeData, PacketId};

use super::command::Command;
use super::stream::ProtocolStream;

/// Async OpenRGB v6 client.
///
/// Owns one TCP connection and a cache of `ControllerData` populated by
/// [`get_controller_data`](Self::get_controller_data) /
/// [`sync_controllers`](Self::sync_controllers).
///
/// Server-initiated packets (`DeviceListUpdated`, `SignalUpdate`, `Ack`, …)
/// are buffered internally; drain them with [`poll_events`](Self::poll_events)
/// or wait with [`next_event`](Self::next_event).
#[derive(Debug)]
pub struct OpenRgbClient {
    stream: ProtocolStream,
    addr: SocketAddr,
    client_name: String,
    device_ids: Vec<DeviceId>,
    event_buffer: VecDeque<Event>,
    cache: HashMap<DeviceId, ControllerData>,
    server_flags: u32,
}

impl OpenRgbClient {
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

        let server_version = negotiate_protocol(&mut stream).await?;
        if server_version < 6 {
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
            cache: HashMap::new(),
            server_flags: 0,
        };
        client.send_client_flags().await?;
        client.refresh_device_ids().await?;
        Ok(client)
    }

    // ── Device list ─────────────────────────────────────────────────────

    /// Currently cached list of device IDs (populated on connect and by
    /// [`refresh_device_ids`](Self::refresh_device_ids)).
    pub fn device_ids(&self) -> &[DeviceId] {
        &self.device_ids
    }

    /// Re-fetch the device list from the server.
    ///
    /// Also drops cached `ControllerData` for devices that are no longer
    /// present.
    pub async fn refresh_device_ids(&mut self) -> Result<(), Error> {
        let payload = self
            .request(PacketId::RequestControllerCount, DeviceId(0), &[])
            .await?;
        let list = ControllerList::parse(&payload)?;
        self.device_ids = list.device_ids;
        self.cache.retain(|id, _| self.device_ids.contains(id));
        Ok(())
    }

    // ── Controller data ─────────────────────────────────────────────────

    /// Fetch the full descriptor for one controller and cache it.
    pub async fn get_controller_data(&mut self, id: DeviceId) -> Result<ControllerData, Error> {
        let mut w = ByteWriter::new();
        w.write_u32(6); // highest protocol version we support
        let payload = w.into_bytes();
        let resp = self
            .request(PacketId::RequestControllerData, id, &payload)
            .await?;
        let mut r = ByteReader::new(&resp);
        let data = ControllerData::parse(&mut r)?;
        if !r.is_empty() {
            eprintln!(
                "warning: {} trailing bytes in ControllerData",
                r.remaining()
            );
        }
        self.cache.insert(id, data.clone());
        Ok(data)
    }

    /// Fetch and cache data for every device in `device_ids()`.
    ///
    /// After this returns, [`cached`](Self::cached) and
    /// [`cached_all`](Self::cached_all) are fully populated. Recommended
    /// one-time call after `connect()`.
    pub async fn sync_controllers(&mut self) -> Result<(), Error> {
        let ids: Vec<DeviceId> = self.device_ids.clone();
        for id in ids {
            self.get_controller_data(id).await?;
        }
        Ok(())
    }

    /// Borrow a cached `ControllerData` (populated by
    /// [`get_controller_data`](Self::get_controller_data) or
    /// [`sync_controllers`](Self::sync_controllers)).
    pub fn cached(&self, id: DeviceId) -> Option<&ControllerData> {
        self.cache.get(&id)
    }

    /// Iterate over all cached controllers.
    pub fn cached_all(&self) -> impl Iterator<Item = (DeviceId, &ControllerData)> + '_ {
        self.cache.iter().map(|(id, data)| (*id, data))
    }

    /// Find a controller by exact name (case-insensitive).
    ///
    /// Populates the cache on demand if the target isn't already there.
    pub async fn find_by_name(&mut self, name: &str) -> Result<Option<DeviceId>, Error> {
        if let Some(id) = self.search_cache_by_name(name) {
            return Ok(Some(id));
        }
        if self.cache.len() < self.device_ids.len() {
            self.sync_controllers().await?;
        }
        Ok(self.search_cache_by_name(name))
    }

    /// Find a controller whose name contains the given substring
    /// (case-insensitive).
    pub async fn find_by_name_contains(
        &mut self,
        substring: &str,
    ) -> Result<Option<DeviceId>, Error> {
        let lower = substring.to_ascii_lowercase();
        if let Some(id) = self
            .cache
            .iter()
            .find(|(_, d)| d.name.to_ascii_lowercase().contains(&lower))
            .map(|(id, _)| *id)
        {
            return Ok(Some(id));
        }
        if self.cache.len() < self.device_ids.len() {
            self.sync_controllers().await?;
        }
        Ok(self
            .cache
            .iter()
            .find(|(_, d)| d.name.to_ascii_lowercase().contains(&lower))
            .map(|(id, _)| *id))
    }

    /// Find a controller by exact serial number.
    pub async fn find_by_serial(&mut self, serial: &str) -> Result<Option<DeviceId>, Error> {
        if let Some(id) = self
            .cache
            .iter()
            .find(|(_, d)| d.serial == serial)
            .map(|(id, _)| *id)
        {
            return Ok(Some(id));
        }
        if self.cache.len() < self.device_ids.len() {
            self.sync_controllers().await?;
        }
        Ok(self
            .cache
            .iter()
            .find(|(_, d)| d.serial == serial)
            .map(|(id, _)| *id))
    }

    /// Find all controllers of the given device type.
    ///
    /// Device types per RGBController API: `0=Motherboard`, `1=DRAM`,
    /// `2=GPU`, `3=Cooler`, `4=LED Strip`, `5=Keyboard`, `6=Mouse`,
    /// `7=Mousemat`, `8=Headset`, `9=Headset Stand`, `10=Gamepad`,
    /// `11=Light`, `12=Speaker`, `13=Virtual`, `14=Storage`, `15=Case`,
    /// `16=Microphone`, `17=Accessory`, `18=Keypad`, `19=Laptop`,
    /// `20=Monitor`, `21=Unknown`.
    pub async fn find_by_type(&mut self, device_type: i32) -> Result<Vec<DeviceId>, Error> {
        if self.cache.len() < self.device_ids.len() {
            self.sync_controllers().await?;
        }
        Ok(self
            .cache
            .iter()
            .filter(|(_, d)| d.device_type == device_type)
            .map(|(id, _)| *id)
            .collect())
    }

    fn search_cache_by_name(&self, name: &str) -> Option<DeviceId> {
        self.cache
            .iter()
            .find(|(_, d)| d.name.eq_ignore_ascii_case(name))
            .map(|(id, _)| *id)
    }

    // ── LED updates ─────────────────────────────────────────────────────

    /// Update all LED colors on one controller (fire-and-forget).
    ///
    /// **Fire-and-forget**: does not wait for a server response. This is
    /// intentional — the typical use case is a high-FPS color loop, and
    /// waiting for ACKs would add a full round-trip per frame.
    pub async fn set_leds(&mut self, id: DeviceId, colors: &[Color]) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        crate::protocol::UpdateLeds::serialize_colors(colors, &mut w)?;
        let payload = w.into_bytes();
        let header = Header::new(PacketId::UpdateLeds, id, payload.len() as u32);
        self.stream.send(&header, &payload).await
    }

    /// Update only LEDs in one zone. Colors are relative to the zone.
    ///
    /// Saves traffic vs [`set_leds`](Self::set_leds) when a controller has
    /// many zones and you're only touching a few.
    pub async fn set_zone_leds(
        &mut self,
        id: DeviceId,
        zone_idx: u32,
        colors: &[Color],
    ) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        UpdateZoneLeds::serialize(zone_idx, colors, &mut w)?;
        let payload = w.into_bytes();
        let header = Header::new(PacketId::UpdateZoneLeds, id, payload.len() as u32);
        self.stream.send(&header, &payload).await
    }

    /// Update a single LED by its index in the controller's LED array.
    ///
    /// Smallest LED packet (16-byte header + 8-byte payload), but the
    /// server processes it one at a time — for many LEDs, prefer
    /// [`set_leds`](Self::set_leds).
    pub async fn set_led(&mut self, id: DeviceId, led_idx: u32, color: Color) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        UpdateSingleLed::serialize(led_idx, color, &mut w);
        let payload = w.into_bytes();
        let header = Header::new(PacketId::UpdateSingleLed, id, payload.len() as u32);
        self.stream.send(&header, &payload).await
    }

    /// Set every LED on a controller to the same color.
    ///
    /// Uses the cache to determine the LED count; fetches if not cached.
    pub async fn set_all_leds(&mut self, id: DeviceId, color: Color) -> Result<(), Error> {
        if !self.cache.contains_key(&id) {
            self.get_controller_data(id).await?;
        }
        let count = self.cache[&id].leds.len();
        self.set_leds(id, &vec![color; count]).await
    }

    // ── Mode control ────────────────────────────────────────────────────

    /// Change the active mode of a controller.
    ///
    /// `mode_idx` is the index into [`ControllerData::modes`]; `mode` is
    /// the **complete** mode data (server replaces its copy with yours).
    /// If you only want to tweak speed/brightness, take the current mode
    /// from `ControllerData`, modify it, then send.
    pub async fn set_mode(
        &mut self,
        id: DeviceId,
        mode_idx: i32,
        mode: &ModeData,
    ) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        UpdateMode::serialize(mode_idx, mode, &mut w)?;
        let payload = w.into_bytes();
        let header = Header::new(PacketId::UpdateMode, id, payload.len() as u32);
        self.stream.send(&header, &payload).await
    }

    /// Save the current mode to the controller's non-volatile memory.
    ///
    /// Same wire format as [`set_mode`](Self::set_mode). Many controllers
    /// write to flash — don't call this in a hot loop.
    pub async fn save_mode(
        &mut self,
        id: DeviceId,
        mode_idx: i32,
        mode: &ModeData,
    ) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        SaveMode::serialize(mode_idx, mode, &mut w)?;
        let payload = w.into_bytes();
        let header = Header::new(PacketId::SaveMode, id, payload.len() as u32);
        self.stream.send(&header, &payload).await
    }

    /// Change the active mode of a specific zone.
    ///
    /// Set `mode_idx = -1` to make the zone defer to the device-level mode.
    pub async fn set_zone_mode(
        &mut self,
        id: DeviceId,
        zone_idx: i32,
        mode_idx: i32,
        mode: &ModeData,
    ) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        UpdateZoneMode::serialize(zone_idx, mode_idx, mode, &mut w)?;
        let payload = w.into_bytes();
        let header = Header::new(PacketId::UpdateZoneMode, id, payload.len() as u32);
        self.stream.send(&header, &payload).await
    }

    /// Switch a controller into "custom mode" — the direct per-LED control
    /// mode. Most controllers ignore `set_leds` until this has been sent.
    pub async fn set_custom_mode(&mut self, id: DeviceId) -> Result<(), Error> {
        let header = Header::new(PacketId::SetCustomMode, id, 0);
        self.stream.send(&header, &[]).await
    }

    // ── Command batch ───────────────────────────────────────────────────

    /// Execute a batch of fire-and-forget commands as a single TCP write.
    ///
    /// See [`Command`] for the builder API. Nothing in the batch expects
    /// a reply, so this never blocks on the server's response.
    pub async fn execute(&mut self, command: Command) -> Result<(), Error> {
        let mut buf = Vec::new();
        command.write_into(&mut buf);
        self.stream.write_raw(&buf).await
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
    /// ⚠️ **Not cancel-safe**: if dropped mid-`select!`, partial socket
    /// reads are lost. For select-with-other-futures patterns, wrap client
    /// in `Arc<tokio::sync::Mutex<...>>` and accept that a cancelled
    /// `next_event` may leave the stream in an unknown state.
    ///
    /// ⚠️ Do not call while a request is in flight — the client is not
    /// multiplexed.
    pub async fn next_event(&mut self) -> Result<Event, Error> {
        if let Some(e) = self.event_buffer.pop_front() {
            return Ok(e);
        }
        let (resp_header, resp_payload) = self.stream.read().await?;

        // Авто-ACK на ProfileAboutToLoad — ДО буферизации события.
        if resp_header.packet_id == PacketId::ProfileAboutToLoad {
            // ACK payload: u32 acked_packet_id + u32 status_code
            let mut w = ByteWriter::new();
            w.write_u32(PacketId::ProfileAboutToLoad.as_raw()); // = 159
            w.write_u32(0); // NET_PACKET_STATUS_OK
            let payload = w.into_bytes();
            let header = Header::new(PacketId::Ack, DeviceId(0), payload.len() as u32);
            // Ошибку отправки игнорируем — если ACK не дошёл, сервер сам разберётся
            let _ = self.stream.send(&header, &payload).await;
        }
        if let Some(result) =
            parse_event(resp_header.packet_id, resp_header.device_id, &resp_payload)
        {
            return result.map_err(Error::Protocol);
        }
        Err(Error::Protocol(ProtocolError::NotAnEvent {
            got: resp_header.packet_id.as_raw(),
        }))
    }

    /// Wait for the next event, or return `Ok(None)` after `timeout`.
    ///
    /// Buffered events are returned immediately (without waiting).
    /// Otherwise blocks on the socket for up to `timeout`, then returns
    /// `Ok(None)` if no packet arrived.
    ///
    /// ⚠️ If the timeout fires mid-read (header or payload partially read),
    /// the stream may be left in an unknown state. The caller should
    /// reconnect. In practice this is rare — OpenRGB sends whole packets.
    ///
    /// ⚠️ **Not cancel-safe** for the same reason as
    /// [`next_event`](Self::next_event).
    pub async fn next_event_timeout(&mut self, timeout: Duration) -> Result<Option<Event>, Error> {
        if let Some(e) = self.event_buffer.pop_front() {
            return Ok(Some(e));
        }

        let prev = self.stream.timeout();
        self.stream.set_timeout(timeout);
        let result = self.stream.read().await;
        self.stream.set_timeout(prev);

        match result {
            Ok((resp_header, resp_payload)) => {
                if resp_header.packet_id == PacketId::ProfileAboutToLoad {
                    let mut w = ByteWriter::new();
                    w.write_u32(PacketId::ProfileAboutToLoad.as_raw());
                    w.write_u32(0);
                    let payload = w.into_bytes();
                    let header = Header::new(PacketId::Ack, DeviceId(0), payload.len() as u32);
                    let _ = self.stream.send(&header, &payload).await;
                }
                if let Some(result) =
                    parse_event(resp_header.packet_id, resp_header.device_id, &resp_payload)
                {
                    return Ok(Some(result?));
                }
                Err(Error::Protocol(ProtocolError::NotAnEvent {
                    got: resp_header.packet_id.as_raw(),
                }))
            }
            Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::TimedOut => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn buffer_event(&mut self, event: Event) {
        const MAX: usize = 1024;
        if self.event_buffer.len() >= MAX {
            self.event_buffer.pop_front();
        }
        self.event_buffer.push_back(event);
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

        let server_version = negotiate_protocol(&mut stream).await?;
        if server_version < 6 {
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
        self.server_flags = 0;
        self.send_client_flags().await?;
        self.refresh_device_ids().await?;
        Ok(())
    }

    // ── Device configuration ────────────────────────────────────────────

    /// Hide or unhide a controller.
    ///
    /// Hidden controllers stay addressable by `DeviceId` but are filtered
    /// out of OpenRGB GUI. Sets/clears [`controller_flag::HIDDEN`].
    ///
    /// Optimistically updates the cache; the server also sends a
    /// `SignalUpdate` with reason [`HIDDEN`](crate::signal_reason::HIDDEN)
    /// or [`UNHIDDEN`](crate::signal_reason::UNHIDDEN).
    pub async fn set_hidden(&mut self, id: DeviceId, hidden: bool) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        configure::serialize_set_hidden(hidden, &mut w);
        let payload = w.into_bytes();
        let header = Header::new(PacketId::SetHidden, id, payload.len() as u32);
        self.stream.send(&header, &payload).await?;

        if let Some(cached) = self.cache.get_mut(&id) {
            if hidden {
                cached.flags |= controller_flag::HIDDEN;
            } else {
                cached.flags &= !controller_flag::HIDDEN;
            }
        }
        Ok(())
    }

    /// Configure a controller's display name and flags.
    ///
    /// Requires [`controller_flag::MANUALLY_CONFIGURABLE_NAME`] to be set on
    /// the controller. If the controller isn't in the cache, it's fetched
    /// automatically.
    ///
    /// `new_flags` is the **complete** new flags word — to change only the
    /// name, pass `client.cached(id).unwrap().flags`. After this call, the
    /// server sets [`controller_flag::MANUALLY_CONFIGURED_NAME`] and uses
    /// `display_name` instead of `name` in GUI output.
    pub async fn configure_device(
        &mut self,
        id: DeviceId,
        new_flags: u32,
        display_name: &str,
    ) -> Result<(), Error> {
        if !self.cache.contains_key(&id) {
            self.get_controller_data(id).await?;
        }
        let flags = self.cache[&id].flags;
        if flags & controller_flag::MANUALLY_CONFIGURABLE_NAME == 0 {
            return Err(Error::Protocol(ProtocolError::FeatureNotSupported(
                "controller_flag::MANUALLY_CONFIGURABLE_NAME",
            )));
        }

        let mut w = ByteWriter::new();
        configure::serialize_configure_device(new_flags, display_name, &mut w)?;
        let payload = w.into_bytes();
        let header = Header::new(PacketId::ConfigureDevice, id, payload.len() as u32);
        self.stream.send(&header, &payload).await?;

        if let Some(cached) = self.cache.get_mut(&id) {
            cached.flags = new_flags | controller_flag::MANUALLY_CONFIGURED_NAME;
            cached.display_name = display_name.to_string();
        }
        Ok(())
    }

    /// Send a device-specific configuration JSON to the server.
    ///
    /// Requires [`controller_flag::MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC`] —
    /// checked against the cache (fetches if not cached).
    ///
    /// The JSON schema is device-specific and provided by the server in
    /// [`ControllerData::configuration`](crate::ControllerData::configuration).
    pub async fn set_device_specific_configuration(
        &mut self,
        id: DeviceId,
        json: &str,
    ) -> Result<(), Error> {
        if !self.cache.contains_key(&id) {
            self.get_controller_data(id).await?;
        }
        let flags = self.cache[&id].flags;
        if flags & controller_flag::MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC == 0 {
            return Err(Error::Protocol(ProtocolError::FeatureNotSupported(
                "controller_flag::MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC",
            )));
        }

        let mut w = ByteWriter::new();
        configure::serialize_device_specific_configuration(json, &mut w);
        let payload = w.into_bytes();
        let header = Header::new(
            PacketId::SetDeviceSpecificConfiguration,
            id,
            payload.len() as u32,
        );
        self.stream.send(&header, &payload).await?;

        if let Some(cached) = self.cache.get_mut(&id) {
            cached.flags |= controller_flag::MANUALLY_CONFIGURED_DEVICE_SPECIFIC;
            cached.configuration = json.to_string();
        }
        Ok(())
    }

    /// Send a device-specific configuration JSON for one zone.
    ///
    /// Requires [`controller_flag::MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC`] on
    /// the controller. `zone_idx` is the index into
    /// [`ControllerData::zones`](crate::ControllerData::zones).
    pub async fn set_device_specific_zone_configuration(
        &mut self,
        id: DeviceId,
        zone_idx: i32,
        json: &str,
    ) -> Result<(), Error> {
        if !self.cache.contains_key(&id) {
            self.get_controller_data(id).await?;
        }
        let flags = self.cache[&id].flags;
        if flags & controller_flag::MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC == 0 {
            return Err(Error::Protocol(ProtocolError::FeatureNotSupported(
                "controller_flag::MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC",
            )));
        }

        let mut w = ByteWriter::new();
        configure::serialize_device_specific_zone_configuration(zone_idx, json, &mut w)?;
        let payload = w.into_bytes();
        let header = Header::new(
            PacketId::SetDeviceSpecificZoneConfiguration,
            id,
            payload.len() as u32,
        );
        self.stream.send(&header, &payload).await?;
        Ok(())
    }

    // ── Internals ───────────────────────────────────────────────────────

    /// Send a request and wait for the matching response.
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

            // Совпадение ID — это наш ответ, возвращаем.
            if resp_header.packet_id == packet_id {
                return Ok(resp_payload);
            }

            // Авто-ACK на ProfileAboutToLoad — ДО буферизации события.
            if resp_header.packet_id == PacketId::ProfileAboutToLoad {
                let mut w = ByteWriter::new();
                w.write_u32(PacketId::ProfileAboutToLoad.as_raw());
                w.write_u32(0);
                let payload = w.into_bytes();
                let header = Header::new(PacketId::Ack, DeviceId(0), payload.len() as u32);
                let _ = self.stream.send(&header, &payload).await;
            }
            if let Some(result) =
                parse_event(resp_header.packet_id, resp_header.device_id, &resp_payload)
            {
                self.buffer_event(result?);
                continue;
            }
            return Err(Error::Protocol(ProtocolError::UnexpectedPacketId {
                expected: packet_id.as_raw(),
                got: resp_header.packet_id.as_raw(),
            }));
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

    // ── Profile manager ──────────────────────────────────────────────────

    /// Fetch the list of profiles on the server.
    pub async fn profile_list(&mut self) -> Result<Vec<String>, Error> {
        let payload = self
            .request(PacketId::RequestProfileList, DeviceId(0), &[])
            .await?;
        Ok(parse_profile_list(&payload)?)
    }

    /// Save the current configuration as a new profile.
    ///
    /// Requires local client status — call `request_local_client().await?`
    /// first if you haven't already.
    pub async fn save_profile(&mut self, name: &str) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        serialize_profile_name(name, &mut w);
        let payload = w.into_bytes();
        let header = Header::new(
            PacketId::RequestSaveProfile,
            DeviceId(0),
            payload.len() as u32,
        );
        self.stream.send(&header, &payload).await
    }

    /// Load a profile by name.
    ///
    /// After loading, the server's controller states change. You should
    /// re-fetch all controllers (`sync_controllers`) and call `set_custom_mode`
    /// on each to apply the new state. This method does **not** do that
    /// automatically — callers decide when to refresh.
    pub async fn load_profile(&mut self, name: &str) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        serialize_profile_name(name, &mut w);
        let payload = w.into_bytes();
        let header = Header::new(
            PacketId::RequestLoadProfile,
            DeviceId(0),
            payload.len() as u32,
        );
        self.stream.send(&header, &payload).await
    }

    /// Delete a profile by name.
    ///
    /// Requires local client status.
    pub async fn delete_profile(&mut self, name: &str) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        serialize_profile_name(name, &mut w);
        let payload = w.into_bytes();
        let header = Header::new(
            PacketId::RequestDeleteProfile,
            DeviceId(0),
            payload.len() as u32,
        );
        self.stream.send(&header, &payload).await
    }

    /// Upload a JSON-formatted profile to the server.
    ///
    /// Requires local client status.
    pub async fn upload_profile(&mut self, json: &str) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        serialize_json(json, &mut w);
        let payload = w.into_bytes();
        let header = Header::new(PacketId::UploadProfile, DeviceId(0), payload.len() as u32);
        self.stream.send(&header, &payload).await
    }

    /// Download a profile as JSON from the server.
    pub async fn download_profile(&mut self, name: &str) -> Result<String, Error> {
        let mut w = ByteWriter::new();
        serialize_profile_name(name, &mut w);
        let payload = w.into_bytes();
        let resp = self
            .request(PacketId::DownloadProfile, DeviceId(0), &payload)
            .await?;
        Ok(parse_null_terminated(&resp)?)
    }

    /// Get the name of the active profile (empty string if none).
    pub async fn get_active_profile(&mut self) -> Result<String, Error> {
        let payload = self
            .request(PacketId::GetActiveProfile, DeviceId(0), &[])
            .await?;
        Ok(parse_null_terminated(&payload)?)
    }

    /// Clear the active profile.
    pub async fn clear_active_profile(&mut self) -> Result<(), Error> {
        let header = Header::new(PacketId::ClearActiveProfile, DeviceId(0), 0);
        self.stream.send(&header, &[]).await
    }

    // ── Zone geometry ───────────────────────────────────────────────────

    /// Resize a zone's LED count.
    ///
    /// Requires `zone_flag::MANUALLY_CONFIGURABLE_SIZE` (or
    /// `MANUALLY_CONFIGURABLE_SIZE_EFFECTS_ONLY`) on the zone. The controller
    /// is fetched into cache on demand if not present.
    pub async fn resize_zone(
        &mut self,
        id: DeviceId,
        zone_idx: u32,
        new_size: u32,
    ) -> Result<(), Error> {
        if !self.cache.contains_key(&id) {
            self.get_controller_data(id).await?;
        }
        let flags = self.zone_flags(id, zone_idx)?;
        let configurable = zone_flag::MANUALLY_CONFIGURABLE_SIZE
            | zone_flag::MANUALLY_CONFIGURABLE_SIZE_EFFECTS_ONLY;
        if flags & configurable == 0 {
            return Err(Error::Protocol(ProtocolError::FeatureNotSupported(
                "zone_flag::MANUALLY_CONFIGURABLE_SIZE",
            )));
        }

        let mut w = ByteWriter::new();
        configure_zone::serialize_resize_zone(zone_idx, new_size, &mut w);
        let payload = w.into_bytes();
        let header = Header::new(PacketId::ResizeZone, id, payload.len() as u32);
        self.stream.send(&header, &payload).await?;

        if let Some(cached) = self.cache.get_mut(&id) {
            if let Some(zone) = cached.zones.get_mut(zone_idx as usize) {
                zone.leds_count = new_size;
                zone.flags |= zone_flag::MANUALLY_CONFIGURED_SIZE;
            }
        }
        Ok(())
    }

    /// Clear all segments from a zone.
    ///
    /// Requires `zone_flag::MANUALLY_CONFIGURABLE_SEGMENTS` on the zone.
    pub async fn clear_segments(&mut self, id: DeviceId, zone_idx: u32) -> Result<(), Error> {
        if !self.cache.contains_key(&id) {
            self.get_controller_data(id).await?;
        }
        let flags = self.zone_flags(id, zone_idx)?;
        if flags & zone_flag::MANUALLY_CONFIGURABLE_SEGMENTS == 0 {
            return Err(Error::Protocol(ProtocolError::FeatureNotSupported(
                "zone_flag::MANUALLY_CONFIGURABLE_SEGMENTS",
            )));
        }

        let mut w = ByteWriter::new();
        configure_zone::serialize_clear_segments(zone_idx, &mut w);
        let payload = w.into_bytes();
        let header = Header::new(PacketId::ClearSegments, id, payload.len() as u32);
        self.stream.send(&header, &payload).await?;

        if let Some(cached) = self.cache.get_mut(&id) {
            if let Some(zone) = cached.zones.get_mut(zone_idx as usize) {
                zone.segments.clear();
                zone.flags &= !zone_flag::MANUALLY_CONFIGURED_SEGMENTS;
            }
        }
        Ok(())
    }

    /// Append a segment to a zone.
    ///
    /// Requires `zone_flag::MANUALLY_CONFIGURABLE_SEGMENTS` on the zone.
    pub async fn add_segment(
        &mut self,
        id: DeviceId,
        zone_idx: u32,
        segment: &ZoneSegment,
    ) -> Result<(), Error> {
        if !self.cache.contains_key(&id) {
            self.get_controller_data(id).await?;
        }
        let flags = self.zone_flags(id, zone_idx)?;
        if flags & zone_flag::MANUALLY_CONFIGURABLE_SEGMENTS == 0 {
            return Err(Error::Protocol(ProtocolError::FeatureNotSupported(
                "zone_flag::MANUALLY_CONFIGURABLE_SEGMENTS",
            )));
        }

        let mut w = ByteWriter::new();
        configure_zone::serialize_add_segment(zone_idx, segment, &mut w)?;
        let payload = w.into_bytes();
        let header = Header::new(PacketId::AddSegment, id, payload.len() as u32);
        self.stream.send(&header, &payload).await?;

        if let Some(cached) = self.cache.get_mut(&id) {
            if let Some(zone) = cached.zones.get_mut(zone_idx as usize) {
                zone.segments.push(segment.clone());
                zone.flags |= zone_flag::MANUALLY_CONFIGURED_SEGMENTS;
            }
        }
        Ok(())
    }

    /// Replace a zone's configuration.
    ///
    /// `zone` is the complete new zone descriptor. The server decides which
    /// properties to update based on the `MANUALLY_CONFIGURED_*` flags in
    /// `zone.flags` — set those flags to mark what you're changing.
    ///
    /// Requires at least one `MANUALLY_CONFIGURABLE_*` flag on the current
    /// zone; returns `FeatureNotSupported` if none is set.
    pub async fn configure_zone(
        &mut self,
        id: DeviceId,
        zone_idx: u32,
        zone: &ZoneData,
    ) -> Result<(), Error> {
        if !self.cache.contains_key(&id) {
            self.get_controller_data(id).await?;
        }
        let flags = self.zone_flags(id, zone_idx)?;
        let any_configurable = zone_flag::MANUALLY_CONFIGURABLE_SIZE
            | zone_flag::MANUALLY_CONFIGURABLE_SIZE_EFFECTS_ONLY
            | zone_flag::MANUALLY_CONFIGURABLE_NAME
            | zone_flag::MANUALLY_CONFIGURABLE_TYPE
            | zone_flag::MANUALLY_CONFIGURABLE_MATRIX_MAP
            | zone_flag::MANUALLY_CONFIGURABLE_SEGMENTS
            | zone_flag::MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC;
        if flags & any_configurable == 0 {
            return Err(Error::Protocol(ProtocolError::FeatureNotSupported(
                "no MANUALLY_CONFIGURABLE_* flags on zone",
            )));
        }

        let mut w = ByteWriter::new();
        configure_zone::serialize_configure_zone(zone_idx, zone, &mut w)?;
        let payload = w.into_bytes();
        let header = Header::new(PacketId::ConfigureZone, id, payload.len() as u32);
        self.stream.send(&header, &payload).await?;

        if let Some(cached) = self.cache.get_mut(&id) {
            if let Some(cached_zone) = cached.zones.get_mut(zone_idx as usize) {
                *cached_zone = zone.clone();
            }
        }
        Ok(())
    }

    /// Look up a zone's flags from the cache.
    fn zone_flags(&self, id: DeviceId, zone_idx: u32) -> Result<u32, Error> {
        let data = self.cache.get(&id).ok_or({
            Error::Protocol(ProtocolError::FeatureNotSupported(
                "controller not in cache — call get_controller_data first",
            ))
        })?;
        let idx = zone_idx as usize;
        let zone = data.zones.get(idx).ok_or({
            Error::Protocol(ProtocolError::ZoneIndexOutOfRange {
                idx,
                count: data.zones.len(),
            })
        })?;
        Ok(zone.flags)
    }

    // ── SettingsManager ────────────────────────────────────────────────

    /// Read a settings value by key (returns JSON string).
    pub async fn get_settings(&mut self, key: &str) -> Result<String, Error> {
        let mut w = ByteWriter::new();
        settings::serialize_settings_key(key, &mut w);
        let payload = w.into_bytes();
        let resp = self
            .request(PacketId::GetSettings, DeviceId(0), &payload)
            .await?;
        Ok(parse_null_terminated(&resp)?)
    }

    /// Read the JSON schema for a settings key.
    pub async fn get_settings_schema(&mut self, key: &str) -> Result<String, Error> {
        let mut w = ByteWriter::new();
        settings::serialize_settings_key(key, &mut w);
        let payload = w.into_bytes();
        let resp = self
            .request(PacketId::GetSettingsSchema, DeviceId(0), &payload)
            .await?;
        Ok(parse_null_terminated(&resp)?)
    }

    /// Replace settings (JSON string). Requires local client status.
    pub async fn set_settings(&mut self, json: &str) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        settings::serialize_settings_json(json, &mut w);
        let payload = w.into_bytes();
        let header = Header::new(PacketId::SetSettings, DeviceId(0), payload.len() as u32);
        self.stream.send(&header, &payload).await
    }

    /// Merge-patch settings (JSON string). Requires local client status.
    pub async fn modify_settings(&mut self, json: &str) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        settings::serialize_settings_json(json, &mut w);
        let payload = w.into_bytes();
        let header = Header::new(PacketId::ModifySettings, DeviceId(0), payload.len() as u32);
        self.stream.send(&header, &payload).await
    }

    /// Persist settings to disk. Requires local client status.
    pub async fn save_settings(&mut self) -> Result<(), Error> {
        let header = Header::new(PacketId::SaveSettings, DeviceId(0), 0);
        self.stream.send(&header, &[]).await
    }

    // ── Fingerprints & resync ──────────────────────────────────────────

    /// Look up a controller by its stable fingerprint.
    ///
    /// Only searches the cache — does not fetch. Populate the cache
    /// first with `sync_controllers()` / `get_controller_data()`.
    pub fn find_by_fingerprint(&self, fp: &str) -> Option<DeviceId> {
        self.cache
            .iter()
            .find(|(_, data)| data.fingerprint().as_str() == fp)
            .map(|(id, _)| *id)
    }

    /// Re-fetch the device list and all controller data, returning a diff
    /// keyed by stable [`DeviceFingerprint`] (not `DeviceId`).
    ///
    /// **Atomic on error:** if any request fails, the cache is left
    /// untouched (the old snapshot stays usable).
    ///
    /// **Does not wait for a rescan to finish.** If you triggered
    /// `rescan_devices()`, wait for `Event::DetectionComplete` (or
    /// `DeviceListUpdated` after it settles) before calling this —
    /// otherwise you'll diff against a half-populated list.
    ///
    /// # Example
    ///
    /// ```no_run
    /// # use openrgb_rs_helper::*;
    /// # async fn demo(client: &mut OpenRgbClient) -> Result<(), Error> {
    /// let changes = client.resync_devices().await?;
    /// for (fp, old, new) in &changes.id_changed {
    ///     println!("{fp}: {old:?} -> {new:?}");
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn resync_devices(&mut self) -> Result<DeviceChanges, Error> {
        // Snapshot before — keyed by fingerprint.
        let before: HashMap<DeviceFingerprint, DeviceId> = self
            .cache
            .iter()
            .map(|(id, data)| (data.fingerprint(), *id))
            .collect();

        // Fetch fresh list.
        let list_payload = self
            .request(PacketId::RequestControllerCount, DeviceId(0), &[])
            .await?;
        let list = ControllerList::parse(&list_payload)?;

        // Fetch all controller data into a fresh map (no mutation of
        // `self.cache` until all fetches succeed).
        let mut new_cache: HashMap<DeviceId, ControllerData> =
            HashMap::with_capacity(list.device_ids.len());
        for &id in &list.device_ids {
            let mut w = ByteWriter::new();
            w.write_u32(6);
            let payload = w.into_bytes();
            let resp = self
                .request(PacketId::RequestControllerData, id, &payload)
                .await?;
            let mut r = ByteReader::new(&resp);
            let data = ControllerData::parse(&mut r)?;
            new_cache.insert(id, data);
        }

        // Commit both atomically.
        self.device_ids = list.device_ids;
        self.cache = new_cache;

        // Diff.
        let after: HashMap<DeviceFingerprint, DeviceId> = self
            .cache
            .iter()
            .map(|(id, data)| (data.fingerprint(), *id))
            .collect();

        let mut changes = DeviceChanges::default();
        for (fp, new_id) in &after {
            match before.get(fp) {
                Some(old_id) if old_id == new_id => changes.unchanged.push(fp.clone()),
                Some(old_id) => changes.id_changed.push((fp.clone(), *old_id, *new_id)),
                None => changes.added.push(fp.clone()),
            }
        }
        for fp in before.keys() {
            if !after.contains_key(fp) {
                changes.removed.push(fp.clone());
            }
        }
        Ok(changes)
    }

    // ── PluginManager ──────────────────────────────────────────────────

    /// List installed plugins.
    pub async fn plugin_list(&mut self) -> Result<Vec<PluginInfo>, Error> {
        let payload = self
            .request(PacketId::GetPluginList, DeviceId(0), &[])
            .await?;
        Ok(plugin::parse_plugin_list(&payload)?)
    }

    /// Send a plugin-specific message; waits for the reply.
    ///
    /// `plugin_index` comes from [`PluginInfo::index`]; `packet_type` is
    /// defined by the plugin (see its SDK docs, e.g. Effects plugin).
    /// If the plugin doesn't reply, the stream timeout fires.
    pub async fn plugin_specific(
        &mut self,
        plugin_index: u32,
        packet_type: u32,
        data: &[u8],
    ) -> Result<Vec<u8>, Error> {
        let mut w = ByteWriter::new();
        w.write_u32(packet_type);
        w.write_bytes(data);
        let payload = w.into_bytes();
        self.request(PacketId::PluginSpecific, DeviceId(plugin_index), &payload)
            .await
    }

    // ── LogManager ─────────────────────────────────────────────────────

    /// Clear the server's log buffer.
    pub async fn clear_log_buffer(&mut self) -> Result<(), Error> {
        let header = Header::new(PacketId::ClearLogBuffer, DeviceId(0), 0);
        self.stream.send(&header, &[]).await
    }

    /// Ask server to start sending `LoggedEntry` events.
    pub async fn get_log_buffer(&mut self) -> Result<(), Error> {
        let header = Header::new(PacketId::GetLogBuffer, DeviceId(0), 0);
        self.stream.send(&header, &[]).await
    }

    /// Get the current log level.
    pub async fn get_log_level(&mut self) -> Result<u32, Error> {
        let payload = self
            .request(PacketId::GetLogLevel, DeviceId(0), &[])
            .await?;
        let mut r = ByteReader::new(&payload);
        Ok(r.read_u32()?)
    }

    /// Set the log level on the server.
    pub async fn set_log_level(&mut self, level: u32) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        w.write_u32(level);
        let payload = w.into_bytes();
        let header = Header::new(PacketId::SetLogLevel, DeviceId(0), payload.len() as u32);
        self.stream.send(&header, &payload).await
    }

    // ── Device info queries & rescan ───────────────────────────────────

    /// Ask the server to rescan devices.
    pub async fn rescan_devices(&mut self) -> Result<(), Error> {
        let header = Header::new(PacketId::RequestRescanDevices, DeviceId(0), 0);
        self.stream.send(&header, &[]).await
    }

    /// Query I2C bus info. Returns `(count, raw_bytes)` — format of each
    /// entry is undocumented in the SDK.
    pub async fn i2c_bus_info(&mut self) -> Result<(u16, Vec<u8>), Error> {
        let payload = self
            .request(PacketId::GetI2cBusInfo, DeviceId(0), &[])
            .await?;
        Ok(device_info::parse_i2c_bus_info(&payload)?)
    }

    /// Query attached HID devices.
    pub async fn hid_device_info(&mut self) -> Result<Vec<HidDeviceInfo>, Error> {
        let payload = self
            .request(PacketId::GetHidDeviceInfo, DeviceId(0), &[])
            .await?;
        Ok(device_info::parse_hid_device_info(&payload)?)
    }

    /// Query attached USB devices.
    pub async fn usb_device_info(&mut self) -> Result<Vec<UsbDeviceInfo>, Error> {
        let payload = self
            .request(PacketId::GetUsbDeviceInfo, DeviceId(0), &[])
            .await?;
        Ok(device_info::parse_usb_device_info(&payload)?)
    }

    /// Query available serial ports.
    pub async fn serial_ports(&mut self) -> Result<Vec<String>, Error> {
        let payload = self
            .request(PacketId::GetSerialPorts, DeviceId(0), &[])
            .await?;
        Ok(device_info::parse_serial_ports(&payload)?)
    }

    /// Query USB serial port info.
    pub async fn usb_serial_ports(&mut self) -> Result<Vec<UsbSerialPort>, Error> {
        let payload = self
            .request(PacketId::GetUsbSerialPorts, DeviceId(0), &[])
            .await?;
        Ok(device_info::parse_usb_serial_ports(&payload)?)
    }
}

/// Send `RequestProtocolVersion(6)` and parse the server's reply.
///
/// Assumes the stream is fresh (no packets in flight).
async fn negotiate_protocol(stream: &mut ProtocolStream) -> Result<u32, Error> {
    let mut w = ByteWriter::new();
    w.write_u32(6);
    let payload = w.into_bytes();
    let header = Header::new(
        PacketId::RequestProtocolVersion,
        DeviceId(0),
        payload.len() as u32,
    );
    stream.send(&header, &payload).await?;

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
            return Ok(r.read_u32()?);
        }
        // Unsolicited packets during negotiation — ignore.
        if parse_event(resp_header.packet_id, resp_header.device_id, &resp_payload).is_some() {
            continue;
        }
        return Err(Error::Protocol(ProtocolError::UnexpectedPacketId {
            expected: PacketId::RequestProtocolVersion.as_raw(),
            got: resp_header.packet_id.as_raw(),
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::packets::{ColorMode, LedData, ModeData, ZoneData, ZoneType};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// Helper: mock server handshake (RequestProtocolVersion + SetClientName).
    /// Returns the socket ready to handle subsequent packets.
    async fn mock_handshake(sock: &mut tokio::net::TcpStream) {
        let mut buf = [0u8; 16];
        // RequestProtocolVersion
        sock.read_exact(&mut buf).await.unwrap();
        let h = Header::parse(&buf).unwrap();
        assert_eq!(h.packet_id, PacketId::RequestProtocolVersion);
        let mut vbuf = [0u8; 4];
        sock.read_exact(&mut vbuf).await.unwrap();
        let mut w = ByteWriter::new();
        w.write_u32(6);
        let payload = w.into_bytes();
        let resp = Header::new(PacketId::RequestProtocolVersion, DeviceId(0), 4);
        sock.write_all(&resp.serialize()).await.unwrap();
        sock.write_all(&payload).await.unwrap();

        // SetClientName
        sock.read_exact(&mut buf).await.unwrap();
        let h = Header::parse(&buf).unwrap();
        assert_eq!(h.packet_id, PacketId::SetClientName);
        let mut p = vec![0u8; h.packet_size as usize];
        sock.read_exact(&mut p).await.unwrap();

        // SetClientFlags (client → server)
        sock.read_exact(&mut buf).await.unwrap();
        let h = Header::parse(&buf).unwrap();
        assert_eq!(h.packet_id, PacketId::SetClientFlags);
        let mut fbuf = vec![0u8; h.packet_size as usize];
        sock.read_exact(&mut fbuf).await.unwrap();

        // Server responds with SetServerFlags (local client, no capability)
        let mut w = ByteWriter::new();
        w.write_u32(crate::consts::server_flag::LOCAL_CLIENT);
        let payload = w.into_bytes();
        let resp = Header::new(PacketId::SetServerFlags, DeviceId(0), payload.len() as u32);
        sock.write_all(&resp.serialize()).await.unwrap();
        sock.write_all(&payload).await.unwrap();
    }

    fn mock_controller(id: u32) -> ControllerData {
        ControllerData {
            device_type: 5,
            name: format!("Mock {id}"),
            vendor: "Test".into(),
            description: "".into(),
            version: "0".into(),
            serial: "".into(),
            location: "".into(),
            active_mode: 0,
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
                colors: vec![],
            }],
            zones: vec![ZoneData {
                name: "Zone".into(),
                zone_type: ZoneType::Linear,
                leds_min: 1,
                leds_max: 3,
                leds_count: 3,
                matrix: None,
                segments: vec![],
                flags: 0,
                active_mode: -1,
                modes: vec![],
                display_name: "".into(),
            }],
            leds: vec![
                LedData { name: "L1".into() },
                LedData { name: "L2".into() },
                LedData { name: "L3".into() },
            ],
            colors: vec![],
            led_display_names: vec![],
            flags: 0,
            display_name: "".into(),
            configuration: "".into(),
        }
    }

    async fn mock_controller_count(sock: &mut tokio::net::TcpStream, ids: Vec<DeviceId>) {
        let mut buf = [0u8; 16];
        sock.read_exact(&mut buf).await.unwrap();
        let h = Header::parse(&buf).unwrap();
        assert_eq!(h.packet_id, PacketId::RequestControllerCount);
        assert_eq!(h.packet_size, 0);

        let mut w = ByteWriter::new();
        ControllerList { device_ids: ids }
            .serialize(&mut w)
            .unwrap();
        let payload = w.into_bytes();
        let resp = Header::new(
            PacketId::RequestControllerCount,
            DeviceId(0),
            payload.len() as u32,
        );
        sock.write_all(&resp.serialize()).await.unwrap();
        sock.write_all(&payload).await.unwrap();
    }

    #[tokio::test]
    async fn connect_and_list_controllers() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            mock_handshake(&mut sock).await;
            mock_controller_count(&mut sock, vec![DeviceId(1), DeviceId(2), DeviceId(42)]).await;
        });

        let client = OpenRgbClient::connect(addr).await.unwrap();
        assert_eq!(
            client.device_ids(),
            &[DeviceId(1), DeviceId(2), DeviceId(42)]
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn get_data_and_set_leds() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            mock_handshake(&mut sock).await;
            mock_controller_count(&mut sock, vec![DeviceId(7)]).await;

            let mut buf = [0u8; 16];

            // RequestControllerData(7)
            sock.read_exact(&mut buf).await.unwrap();
            let h = Header::parse(&buf).unwrap();
            assert_eq!(h.packet_id, PacketId::RequestControllerData);
            assert_eq!(h.device_id, DeviceId(7));
            assert_eq!(h.packet_size, 4);
            let mut vbuf = [0u8; 4];
            sock.read_exact(&mut vbuf).await.unwrap();

            let data = mock_controller(7);
            let mut w = ByteWriter::new();
            data.serialize(&mut w).unwrap();
            let payload = w.into_bytes();
            let resp = Header::new(
                PacketId::RequestControllerData,
                DeviceId(7),
                payload.len() as u32,
            );
            sock.write_all(&resp.serialize()).await.unwrap();
            sock.write_all(&payload).await.unwrap();

            // SetCustomMode(7)
            sock.read_exact(&mut buf).await.unwrap();
            let h = Header::parse(&buf).unwrap();
            assert_eq!(h.packet_id, PacketId::SetCustomMode);
            assert_eq!(h.device_id, DeviceId(7));

            // UpdateLeds(7): 18 bytes payload
            sock.read_exact(&mut buf).await.unwrap();
            let h = Header::parse(&buf).unwrap();
            assert_eq!(h.packet_id, PacketId::UpdateLeds);
            assert_eq!(h.device_id, DeviceId(7));
            let mut payload = vec![0u8; h.packet_size as usize];
            sock.read_exact(&mut payload).await.unwrap();
            assert_eq!(payload.len(), 18);
        });

        let mut client = OpenRgbClient::connect(addr).await.unwrap();
        assert_eq!(client.device_ids(), &[DeviceId(7)]);
        let data = client.get_controller_data(DeviceId(7)).await.unwrap();
        assert_eq!(data.name, "Mock 7");
        assert_eq!(data.leds.len(), 3);
        client.set_custom_mode(DeviceId(7)).await.unwrap();
        client
            .set_leds(DeviceId(7), &[Color::new(255, 0, 0); 3])
            .await
            .unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn execute_sends_batch_in_one_write() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            mock_handshake(&mut sock).await;
            mock_controller_count(&mut sock, vec![DeviceId(1), DeviceId(2)]).await;

            // 2 devices × [SetCustomMode(16) + UpdateLeds(16+14=30)] = 92
            let mut expected = [0u8; 92];
            sock.read_exact(&mut expected).await.unwrap();

            let h = Header::parse(&expected[0..16]).unwrap();
            assert_eq!(h.packet_id, PacketId::SetCustomMode);
            assert_eq!(h.device_id, DeviceId(1));

            let h = Header::parse(&expected[16..32]).unwrap();
            assert_eq!(h.packet_id, PacketId::UpdateLeds);
            assert_eq!(h.device_id, DeviceId(1));
            assert_eq!(h.packet_size, 14);

            let h = Header::parse(&expected[46..62]).unwrap();
            assert_eq!(h.packet_id, PacketId::SetCustomMode);
            assert_eq!(h.device_id, DeviceId(2));

            let h = Header::parse(&expected[62..78]).unwrap();
            assert_eq!(h.packet_id, PacketId::UpdateLeds);
            assert_eq!(h.device_id, DeviceId(2));
            assert_eq!(h.packet_size, 14);
        });

        let mut client = OpenRgbClient::connect(addr).await.unwrap();
        let colors = [Color::new(255, 0, 0), Color::new(0, 255, 0)];
        client
            .execute(
                Command::new()
                    .set_custom_mode(DeviceId(1))
                    .set_leds(DeviceId(1), &colors)
                    .set_custom_mode(DeviceId(2))
                    .set_leds(DeviceId(2), &colors),
            )
            .await
            .unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn sync_controllers_caches_all() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            mock_handshake(&mut sock).await;
            mock_controller_count(&mut sock, vec![DeviceId(1), DeviceId(2)]).await;

            for id in [DeviceId(1), DeviceId(2)] {
                let mut buf = [0u8; 16];
                sock.read_exact(&mut buf).await.unwrap();
                let h = Header::parse(&buf).unwrap();
                assert_eq!(h.packet_id, PacketId::RequestControllerData);
                assert_eq!(h.device_id, id);
                let mut vbuf = [0u8; 4];
                sock.read_exact(&mut vbuf).await.unwrap();

                let data = mock_controller(id.raw());
                let mut w = ByteWriter::new();
                data.serialize(&mut w).unwrap();
                let payload = w.into_bytes();
                let resp = Header::new(PacketId::RequestControllerData, id, payload.len() as u32);
                sock.write_all(&resp.serialize()).await.unwrap();
                sock.write_all(&payload).await.unwrap();
            }
        });

        let mut client = OpenRgbClient::connect(addr).await.unwrap();
        client.sync_controllers().await.unwrap();

        let cached: Vec<DeviceId> = client.cached_all().map(|(id, _)| id).collect();
        assert_eq!(cached.len(), 2);
        assert!(client.cached(DeviceId(1)).is_some());
        assert!(client.cached(DeviceId(2)).is_some());

        server.await.unwrap();
    }

    #[tokio::test]
    async fn set_hidden_sends_and_updates_cache() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            mock_handshake(&mut sock).await;
            mock_controller_count(&mut sock, vec![DeviceId(7)]).await;

            // RequestControllerData(7) — triggered by set_hidden via cache miss? No,
            // set_hidden does NOT auto-fetch. We cache-update only if present.
            // So no get_controller_data here.
            let mut buf = [0u8; 16];
            sock.read_exact(&mut buf).await.unwrap();
            let h = Header::parse(&buf).unwrap();
            assert_eq!(h.packet_id, PacketId::SetHidden);
            assert_eq!(h.device_id, DeviceId(7));
            assert_eq!(h.packet_size, 1);
            let mut payload = [0u8; 1];
            sock.read_exact(&mut payload).await.unwrap();
            assert_eq!(payload[0], 1);
        });

        let mut client = OpenRgbClient::connect(addr).await.unwrap();
        client.set_hidden(DeviceId(7), true).await.unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn configure_device_requires_flag() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            mock_handshake(&mut sock).await;
            mock_controller_count(&mut sock, vec![DeviceId(7)]).await;

            // configure_device auto-fetches on cache miss → RequestControllerData
            let mut buf = [0u8; 16];
            sock.read_exact(&mut buf).await.unwrap();
            let h = Header::parse(&buf).unwrap();
            assert_eq!(h.packet_id, PacketId::RequestControllerData);
            let mut vbuf = [0u8; 4];
            sock.read_exact(&mut vbuf).await.unwrap();

            // mock_controller(7) has flags = 0 → no MANUALLY_CONFIGURABLE_NAME
            let data = mock_controller(7);
            let mut w = ByteWriter::new();
            data.serialize(&mut w).unwrap();
            let payload = w.into_bytes();
            let resp = Header::new(
                PacketId::RequestControllerData,
                DeviceId(7),
                payload.len() as u32,
            );
            sock.write_all(&resp.serialize()).await.unwrap();
            sock.write_all(&payload).await.unwrap();
        });

        let mut client = OpenRgbClient::connect(addr).await.unwrap();
        let err = client
            .configure_device(DeviceId(7), 0, "New Name")
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            Error::Protocol(ProtocolError::FeatureNotSupported(_))
        ));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn resize_zone_sends_packet() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            mock_handshake(&mut sock).await;
            mock_controller_count(&mut sock, vec![DeviceId(7)]).await;

            // resize_zone auto-fetches on cache miss
            let mut buf = [0u8; 16];
            sock.read_exact(&mut buf).await.unwrap();
            let h = Header::parse(&buf).unwrap();
            assert_eq!(h.packet_id, PacketId::RequestControllerData);
            let mut vbuf = [0u8; 4];
            sock.read_exact(&mut vbuf).await.unwrap();

            let mut data = mock_controller(7);
            data.zones[0].flags = crate::consts::zone_flag::MANUALLY_CONFIGURABLE_SIZE;
            let mut w = ByteWriter::new();
            data.serialize(&mut w).unwrap();
            let payload = w.into_bytes();
            let resp = Header::new(
                PacketId::RequestControllerData,
                DeviceId(7),
                payload.len() as u32,
            );
            sock.write_all(&resp.serialize()).await.unwrap();
            sock.write_all(&payload).await.unwrap();

            // ResizeZone
            sock.read_exact(&mut buf).await.unwrap();
            let h = Header::parse(&buf).unwrap();
            assert_eq!(h.packet_id, PacketId::ResizeZone);
            assert_eq!(h.device_id, DeviceId(7));
            assert_eq!(h.packet_size, 8);
            let mut payload = [0u8; 8];
            sock.read_exact(&mut payload).await.unwrap();
            assert_eq!(i32::from_le_bytes(payload[0..4].try_into().unwrap()), 0);
            assert_eq!(i32::from_le_bytes(payload[4..8].try_into().unwrap()), 47);
        });

        let mut client = OpenRgbClient::connect(addr).await.unwrap();
        client.resize_zone(DeviceId(7), 0, 47).await.unwrap();
        assert_eq!(client.cached(DeviceId(7)).unwrap().zones[0].leds_count, 47);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn resize_zone_rejects_zone_without_flag() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            mock_handshake(&mut sock).await;
            mock_controller_count(&mut sock, vec![DeviceId(7)]).await;

            // Fetch happens
            let mut buf = [0u8; 16];
            sock.read_exact(&mut buf).await.unwrap();
            let h = Header::parse(&buf).unwrap();
            assert_eq!(h.packet_id, PacketId::RequestControllerData);
            let mut vbuf = [0u8; 4];
            sock.read_exact(&mut vbuf).await.unwrap();

            // mock_controller has zone flags = 0 → no configurable size
            let data = mock_controller(7);
            let mut w = ByteWriter::new();
            data.serialize(&mut w).unwrap();
            let payload = w.into_bytes();
            let resp = Header::new(
                PacketId::RequestControllerData,
                DeviceId(7),
                payload.len() as u32,
            );
            sock.write_all(&resp.serialize()).await.unwrap();
            sock.write_all(&payload).await.unwrap();
            // No further packets — client should error before sending
        });

        let mut client = OpenRgbClient::connect(addr).await.unwrap();
        let err = client.resize_zone(DeviceId(7), 0, 47).await.unwrap_err();
        assert!(matches!(
            err,
            Error::Protocol(ProtocolError::FeatureNotSupported(_))
        ));
        server.await.unwrap();
    }
}
