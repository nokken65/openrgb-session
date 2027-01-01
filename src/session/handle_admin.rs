//! Administrative methods on the session [`Client`](super::Client):
//! ProfileManager, SettingsManager, LogManager, PluginManager, and
//! device-info queries.
//!
//! These are mostly request/reply or fire-and-forget packets with no
//! device geometry involved, so the unified geometry validator doesn't
//! apply; the local-client gate is checked client-side against the
//! snapshot's `server_flags`.

use std::time::Duration;

#[cfg(feature = "serde")]
use std::collections::BTreeMap;

use crate::consts::server_flag;
use crate::events::Event;
use crate::protocol::packets::{
    device_info, parse_null_terminated, parse_profile_list, plugin, settings, HidDeviceInfo,
    PluginInfo, UsbDeviceInfo, UsbSerialPort,
};
use crate::protocol::{ByteReader, ByteWriter, DeviceId, PacketId};

use crate::session::errors::{Error, ValidationError};
use crate::session::handle::{Client, EventStream};

impl Client {
    /// Whether the server granted local-client status.
    ///
    /// Profile/settings writes require it; checked client-side so remote
    /// clients fail fast with `ValidationError::NotLocalClient` instead of
    /// paying a round-trip for the server's error ACK.
    pub fn is_local_client(&self) -> bool {
        self.server_flags() & server_flag::LOCAL_CLIENT != 0
    }

    /// Fail fast unless the server granted local-client status.
    fn require_local_client(&self) -> Result<(), Error> {
        if self.is_local_client() {
            Ok(())
        } else {
            Err(Error::Validation(ValidationError::NotLocalClient))
        }
    }

    // ── ProfileManager ──────────────────────────────────────────────────

    /// Fetch the list of profiles on the server.
    pub async fn profile_list(&self) -> Result<Vec<String>, Error> {
        let payload = self
            .request(PacketId::RequestProfileList, DeviceId(0), &[])
            .await?;
        parse_profile_list(&payload).map_err(Error::Protocol)
    }

    /// Save the current configuration as a new profile.
    ///
    /// Requires local client status — fails fast with
    /// `ValidationError::NotLocalClient` for remote clients.
    pub async fn save_profile(&self, name: &str) -> Result<(), Error> {
        self.require_local_client()?;
        let mut w = ByteWriter::new();
        crate::protocol::packets::serialize_profile_name(name, &mut w)?;
        let payload = w.into_bytes();
        self.send_control(PacketId::RequestSaveProfile, DeviceId(0), payload, None)
            .await
    }

    /// Load a profile by name (fire-and-forget).
    ///
    /// The server applies the profile asynchronously and pushes
    /// `ProfileLoaded` / `ActiveProfileChanged` / per-device
    /// `SignalUpdate` events; the actor applies their semantics to the
    /// snapshot automatically. Use
    /// [`load_profile_and_refresh`](Self::load_profile_and_refresh) to
    /// wait for confirmation before re-syncing.
    pub async fn load_profile(&self, name: &str) -> Result<(), Error> {
        self.send_load_profile(name).await
    }

    /// Load a profile by name and re-sync the client state after the
    /// server has applied it.
    ///
    /// Subscribes to events *before* the request goes out — the
    /// broadcast has no replay, so subscribing afterwards could miss
    /// the confirmation and burn the whole timeout for nothing. Then
    /// waits (up to [`crate::SessionConfig::profile_load_timeout`], 5s
    /// by default) for the server's `ProfileLoaded` /
    /// `ActiveProfileChanged` confirmation, and finally re-fetches
    /// every controller descriptor in one pipelined batch (~1×RTT for
    /// the whole set). Events consumed while waiting are already
    /// applied to the snapshot by the actor.
    ///
    /// Per-device re-fetch problems are reported in the log (healthy
    /// devices are still cached); a session fault propagates.
    ///
    /// The re-sync runs regardless of the confirmation outcome — the
    /// returned [`ProfileLoadStatus`] reports whether the server
    /// confirmed the load in time.
    pub async fn load_profile_and_refresh(&self, name: &str) -> Result<ProfileLoadStatus, Error> {
        let mut stream = self.event_stream();
        self.send_load_profile(name).await?;
        let status = self.wait_for_profile_confirmation(&mut stream).await;
        // Re-fetch every known descriptor so the snapshot reflects the
        // profile's state.
        let ids: Vec<DeviceId> = self.device_ids().to_vec();
        let failed = self.controller_data_batch(ids).await?;
        for (id, e) in &failed {
            log::warn!("profile refresh: descriptor re-fetch failed for {id:?}: {e}");
        }
        Ok(status)
    }

    /// [`load_profile_and_refresh`](Self::load_profile_and_refresh)
    /// followed by switching every controller to custom mode — for callers
    /// that write LEDs directly afterwards.
    pub async fn load_profile_and_force_custom(
        &self,
        name: &str,
    ) -> Result<ProfileLoadStatus, Error> {
        let status = self.load_profile_and_refresh(name).await?;
        let ids: Vec<DeviceId> = self.device_ids().to_vec();
        for id in ids {
            self.set_custom_mode(id).await?;
        }
        Ok(status)
    }

    /// Fire-and-forget part of profile loading, shared by both entry points.
    async fn send_load_profile(&self, name: &str) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        crate::protocol::packets::serialize_profile_name(name, &mut w)?;
        let payload = w.into_bytes();
        self.send_control(PacketId::RequestLoadProfile, DeviceId(0), payload, None)
            .await
    }

    /// Wait for the server's profile-load confirmation on an existing
    /// event stream.
    ///
    /// The stream must be created *before* the load request is sent: the
    /// broadcast has no replay, so a confirmation arriving between the
    /// send and the stream creation would be lost, and the wait would
    /// burn its whole timeout for nothing.
    ///
    /// Returns [`ProfileLoadStatus::Confirmed`] when `ProfileLoaded` or
    /// `ActiveProfileChanged` arrived within
    /// [`crate::SessionConfig::profile_load_timeout`]. Other events
    /// don't count as confirmation; a timeout (or a closed event
    /// channel) logs a warning and yields [`ProfileLoadStatus::TimedOut`]
    /// — the caller may still re-sync on a best-effort basis.
    async fn wait_for_profile_confirmation(&self, stream: &mut EventStream) -> ProfileLoadStatus {
        let deadline = tokio::time::Instant::now() + self.cfg.profile_load_timeout;
        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                log::warn!("timed out waiting for profile-load confirmation");
                return ProfileLoadStatus::TimedOut;
            }
            let sleep = tokio::time::sleep_until(deadline.min(now + Duration::from_millis(100)));
            tokio::pin!(sleep);
            tokio::select! {
                ev = stream.next() => {
                    match ev {
                        Ok(Event::ProfileLoaded(_)) | Ok(Event::ActiveProfileChanged(_)) => {
                            return ProfileLoadStatus::Confirmed;
                        }
                        // Anything else — including the Lagged marker,
                        // whose dropped slots are not a confirmation —
                        // is not a confirmation: keep waiting. An Err
                        // means the event channel closed and the session
                        // is gone.
                        Ok(_) => continue,
                        Err(_) => return ProfileLoadStatus::TimedOut,
                    }
                }
                _ = &mut sleep => {
                    if tokio::time::Instant::now() >= deadline {
                        log::warn!("timed out waiting for profile-load confirmation");
                        return ProfileLoadStatus::TimedOut;
                    }
                }
            }
        }
    }

    /// Delete a profile by name. Requires local client status.
    pub async fn delete_profile(&self, name: &str) -> Result<(), Error> {
        self.require_local_client()?;
        let mut w = ByteWriter::new();
        crate::protocol::packets::serialize_profile_name(name, &mut w)?;
        let payload = w.into_bytes();
        self.send_control(PacketId::RequestDeleteProfile, DeviceId(0), payload, None)
            .await
    }

    /// Upload a JSON-formatted profile to the server. Requires local client status.
    pub async fn upload_profile(&self, json: &str) -> Result<(), Error> {
        self.require_local_client()?;
        let mut w = ByteWriter::new();
        crate::protocol::packets::serialize_json(json, &mut w)?;
        let payload = w.into_bytes();
        self.send_control(PacketId::UploadProfile, DeviceId(0), payload, None)
            .await
    }

    /// Download a profile as JSON from the server.
    pub async fn download_profile(&self, name: &str) -> Result<String, Error> {
        let mut w = ByteWriter::new();
        crate::protocol::packets::serialize_profile_name(name, &mut w)?;
        let payload = w.into_bytes();
        let resp = self
            .request(PacketId::DownloadProfile, DeviceId(0), &payload)
            .await?;
        parse_null_terminated(&resp).map_err(Error::Protocol)
    }

    /// Get the name of the active profile (empty string if none).
    pub async fn get_active_profile(&self) -> Result<String, Error> {
        let payload = self
            .request(PacketId::GetActiveProfile, DeviceId(0), &[])
            .await?;
        parse_null_terminated(&payload).map_err(Error::Protocol)
    }

    /// Clear the active profile.
    pub async fn clear_active_profile(&self) -> Result<(), Error> {
        self.send_control(PacketId::ClearActiveProfile, DeviceId(0), Vec::new(), None)
            .await
    }

    // ── SettingsManager ─────────────────────────────────────────────────

    /// Read a settings value by key (returns JSON string).
    pub async fn get_settings(&self, key: &str) -> Result<String, Error> {
        let mut w = ByteWriter::new();
        settings::serialize_settings_key(key, &mut w)?;
        let payload = w.into_bytes();
        let resp = self
            .request(PacketId::GetSettings, DeviceId(0), &payload)
            .await?;
        parse_null_terminated(&resp).map_err(Error::Protocol)
    }

    /// Read the JSON schema for a settings key.
    ///
    /// The empty key returns the *root* schema: the whole settings
    /// schema, including each section's `local_only` and `ignore_filter`
    /// flags. Per-section schemas carry only that section's
    /// `properties`, so the root schema is the only place a network
    /// client can see which sections the server refuses to write; the
    /// `serde`-gated `network_writable_sections` helper summarizes it
    /// per section.
    pub async fn get_settings_schema(&self, key: &str) -> Result<String, Error> {
        let mut w = ByteWriter::new();
        settings::serialize_settings_key(key, &mut w)?;
        let payload = w.into_bytes();
        let resp = self
            .request(PacketId::GetSettingsSchema, DeviceId(0), &payload)
            .await?;
        parse_null_terminated(&resp).map_err(Error::Protocol)
    }

    /// Which settings sections can be written over the network.
    ///
    /// The server registers some settings sections as *local-only*:
    /// writes to them are dropped even by a local client, silently —
    /// the server still ACKs the packet with OK, so a write that looks
    /// successful changes nothing. The `Server` section (holding
    /// `default_host`/`default_port`) is local-only by design: letting
    /// the network re-point the server would be a hijack vector.
    ///
    /// UIs that offer settings editing should consult this map first and
    /// skip unwritable sections instead of rendering dead controls.
    ///
    /// Reads the root schema (the empty key of
    /// [`get_settings_schema`](Self::get_settings_schema)) and maps each
    /// section to `!local_only`. One round-trip, no caching.
    ///
    /// Requires the `serde` feature (parses the schema with `serde_json`).
    #[cfg(feature = "serde")]
    pub async fn network_writable_sections(&self) -> Result<BTreeMap<String, bool>, Error> {
        let schema = self.get_settings_schema("").await?;
        parse_writable_sections(&schema)
    }

    /// Replace settings (JSON string). Requires local client status.
    ///
    /// Local client status is necessary but not sufficient: the server
    /// also drops writes to sections it registered as *local-only*
    /// (e.g. `Server`). Such writes are dropped silently — the server
    /// still ACKs the packet with OK, so `Ok(())` here only means the
    /// frame was sent. The flag is visible only in the root schema from
    /// [`get_settings_schema`](Self::get_settings_schema) with an empty
    /// key; the `serde`-gated `network_writable_sections` helper
    /// summarizes it per section.
    pub async fn set_settings(&self, json: &str) -> Result<(), Error> {
        self.require_local_client()?;
        let mut w = ByteWriter::new();
        settings::serialize_settings_json(json, &mut w)?;
        let payload = w.into_bytes();
        self.send_control(PacketId::SetSettings, DeviceId(0), payload, None)
            .await
    }

    /// Merge-patch settings (JSON string). Requires local client status.
    ///
    /// Same silent-drop caveat as [`set_settings`](Self::set_settings):
    /// sections registered as local-only on the server refuse network
    /// writes even from a local client, without an error.
    pub async fn modify_settings(&self, json: &str) -> Result<(), Error> {
        self.require_local_client()?;
        let mut w = ByteWriter::new();
        settings::serialize_settings_json(json, &mut w)?;
        let payload = w.into_bytes();
        self.send_control(PacketId::ModifySettings, DeviceId(0), payload, None)
            .await
    }

    /// Persist settings to disk. Requires local client status.
    ///
    /// This only flushes what the server already holds: values in
    /// local-only sections (see [`modify_settings`](Self::modify_settings))
    /// cannot be changed over the network, so they are never affected by
    /// a save.
    pub async fn save_settings(&self) -> Result<(), Error> {
        self.require_local_client()?;
        self.send_control(PacketId::SaveSettings, DeviceId(0), Vec::new(), None)
            .await
    }

    /// Read a settings value and deserialize it into `T`.
    ///
    /// Requires the `serde` feature (which pulls in `serde_json`).
    #[cfg(feature = "serde")]
    pub async fn get_settings_typed<T: serde::de::DeserializeOwned>(
        &self,
        key: &str,
    ) -> Result<T, Error> {
        let json = self.get_settings(key).await?;
        serde_json::from_str(&json).map_err(|e| {
            Error::Protocol(crate::error::ProtocolError::InvalidJson(
                key.to_string(),
                e.to_string(),
            ))
        })
    }

    // ── LogManager ──────────────────────────────────────────────────────

    /// Clear the server's log buffer.
    pub async fn clear_log_buffer(&self) -> Result<(), Error> {
        self.send_control(PacketId::ClearLogBuffer, DeviceId(0), Vec::new(), None)
            .await
    }

    /// Request the server's log buffer; entries arrive as
    /// [`Event::LoggedEntry`](crate::events::Event::LoggedEntry) notifications.
    pub async fn get_log_buffer(&self) -> Result<(), Error> {
        self.send_control(PacketId::GetLogBuffer, DeviceId(0), Vec::new(), None)
            .await
    }

    /// Get the current log level.
    pub async fn get_log_level(&self) -> Result<u32, Error> {
        let payload = self
            .request(PacketId::GetLogLevel, DeviceId(0), &[])
            .await?;
        let mut r = ByteReader::new(&payload);
        r.read_u32().map_err(Error::Protocol)
    }

    /// Set the log level on the server.
    pub async fn set_log_level(&self, level: u32) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        w.write_u32(level);
        let payload = w.into_bytes();
        self.send_control(PacketId::SetLogLevel, DeviceId(0), payload, None)
            .await
    }

    // ── PluginManager ───────────────────────────────────────────────────

    /// List installed plugins.
    pub async fn plugin_list(&self) -> Result<Vec<PluginInfo>, Error> {
        let payload = self
            .request(PacketId::GetPluginList, DeviceId(0), &[])
            .await?;
        plugin::parse_plugin_list(&payload).map_err(Error::Protocol)
    }

    /// Send a plugin-specific message; waits for the reply.
    ///
    /// `plugin_index` comes from [`PluginInfo::index`]; `packet_type` is
    /// defined by the plugin (see its SDK docs, e.g. Effects plugin).
    /// If the plugin doesn't reply, the request timeout fires — a
    /// session fault under the unified failure model.
    pub async fn plugin_specific(
        &self,
        plugin_index: crate::protocol::PluginIndex,
        packet_type: u32,
        data: &[u8],
    ) -> Result<Vec<u8>, Error> {
        let mut w = ByteWriter::new();
        w.write_u32(packet_type);
        w.write_bytes(data);
        let payload = w.into_bytes();
        self.request(
            PacketId::PluginSpecific,
            DeviceId(plugin_index.raw()),
            &payload,
        )
        .await
    }

    // ── Device-info queries ─────────────────────────────────────────────

    /// Query I2C bus info.
    ///
    /// The per-entry layout is undocumented in the SDK, so the payload is
    /// exposed as raw bytes plus the wire-level entry count.
    pub async fn i2c_bus_info(&self) -> Result<I2cBusInfo, Error> {
        let payload = self
            .request(PacketId::GetI2cBusInfo, DeviceId(0), &[])
            .await?;
        let (count, raw) = device_info::parse_i2c_bus_info(&payload).map_err(Error::Protocol)?;
        Ok(I2cBusInfo { count, raw })
    }

    /// Query attached HID devices.
    pub async fn hid_device_info(&self) -> Result<Vec<HidDeviceInfo>, Error> {
        let payload = self
            .request(PacketId::GetHidDeviceInfo, DeviceId(0), &[])
            .await?;
        device_info::parse_hid_device_info(&payload).map_err(Error::Protocol)
    }

    /// Query attached USB devices.
    pub async fn usb_device_info(&self) -> Result<Vec<UsbDeviceInfo>, Error> {
        let payload = self
            .request(PacketId::GetUsbDeviceInfo, DeviceId(0), &[])
            .await?;
        device_info::parse_usb_device_info(&payload).map_err(Error::Protocol)
    }

    /// Query available serial ports.
    pub async fn serial_ports(&self) -> Result<Vec<String>, Error> {
        let payload = self
            .request(PacketId::GetSerialPorts, DeviceId(0), &[])
            .await?;
        device_info::parse_serial_ports(&payload).map_err(Error::Protocol)
    }

    /// Query USB serial port info.
    pub async fn usb_serial_ports(&self) -> Result<Vec<UsbSerialPort>, Error> {
        let payload = self
            .request(PacketId::GetUsbSerialPorts, DeviceId(0), &[])
            .await?;
        device_info::parse_usb_serial_ports(&payload).map_err(Error::Protocol)
    }
}

/// Whether the server confirmed a profile load in time.
///
/// Returned by [`Client::load_profile_and_refresh`] and
/// [`Client::load_profile_and_force_custom`]: the descriptor re-sync
/// runs either way, so a timeout is not an error — the caller decides
/// whether an unconfirmed load matters for its use case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProfileLoadStatus {
    /// The server sent `ProfileLoaded` / `ActiveProfileChanged` within
    /// [`crate::SessionConfig::profile_load_timeout`].
    Confirmed,
    /// No confirmation arrived within
    /// [`crate::SessionConfig::profile_load_timeout`], or the session's
    /// event channel closed first. The re-sync still ran, on a
    /// best-effort basis.
    TimedOut,
}

/// Result of [`Client::i2c_bus_info`](crate::Client::i2c_bus_info).
///
/// The per-entry layout is undocumented in the SDK, so the payload is
/// exposed as raw bytes plus the wire-level entry count.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct I2cBusInfo {
    /// Number of I2C bus entries the server reported.
    pub count: u16,
    /// Raw entry bytes, in the order the server sent them — bounded by
    /// the payload's declared `data_size`, so trailing bytes beyond what
    /// the server accounted for are not surfaced as entries.
    pub raw: Vec<u8>,
}

/// Map each section of the root settings schema to whether it can be
/// written over the network (`!local_only`).
///
/// The root schema is a JSON object keyed by section name; each value
/// carries that section's schema, including the `local_only` flag that
/// per-section schemas omit. A missing flag means writable.
#[cfg(feature = "serde")]
fn parse_writable_sections(schema: &str) -> Result<BTreeMap<String, bool>, Error> {
    let invalid = |msg: String| {
        Error::Protocol(crate::error::ProtocolError::InvalidJson(
            "settings_schema".to_string(),
            msg,
        ))
    };
    let value: serde_json::Value =
        serde_json::from_str(schema).map_err(|e| invalid(e.to_string()))?;
    let obj = value
        .as_object()
        .ok_or_else(|| invalid("root schema is not a JSON object".to_string()))?;
    let mut out = BTreeMap::new();
    for (section, section_schema) in obj {
        let local_only = section_schema
            .get("local_only")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        out.insert(section.clone(), !local_only);
    }
    Ok(out)
}

#[cfg(all(test, feature = "serde"))]
mod tests {
    use super::parse_writable_sections;

    #[test]
    fn maps_section_flags_to_writability() {
        let schema = r#"{
            "Detectors": {"local_only": false, "ignore_filter": true},
            "LogManager": {"local_only": false, "ignore_filter": false},
            "Server": {"local_only": true, "ignore_filter": false}
        }"#;
        let map = parse_writable_sections(schema).unwrap();
        assert_eq!(
            map.into_iter().collect::<Vec<_>>(),
            vec![
                ("Detectors".to_string(), true),
                ("LogManager".to_string(), true),
                ("Server".to_string(), false),
            ]
        );
    }

    #[test]
    fn missing_flag_means_writable() {
        let map = parse_writable_sections(r#"{"Server": {"properties": {}}}"#).unwrap();
        assert_eq!(map.get("Server"), Some(&true));
    }

    #[test]
    fn rejects_malformed_schemas() {
        assert!(parse_writable_sections("not json").is_err());
        assert!(parse_writable_sections("[]").is_err());
        assert!(parse_writable_sections("null").is_err());
    }
}
