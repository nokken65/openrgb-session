//! Administrative methods on the session [`Client`](super::Client):
//! ProfileManager, SettingsManager, LogManager, PluginManager, and
//! device-info queries.
//!
//! These are mostly request/reply or fire-and-forget packets with no
//! device geometry involved, so the unified geometry validator doesn't
//! apply; the local-client gate is checked client-side against the
//! snapshot's `server_flags`.

use std::time::Duration;

use crate::consts::server_flag;
use crate::events::Event;
use crate::protocol::packets::{
    device_info, parse_null_terminated, parse_profile_list, plugin, settings, HidDeviceInfo,
    PluginInfo, UsbDeviceInfo, UsbSerialPort,
};
use crate::protocol::{ByteReader, ByteWriter, DeviceId, PacketId};

use crate::session::errors::{Error, ValidationError};
use crate::session::handle::{Client, EventStream};

/// How long profile-load helpers wait for the server's confirmation
/// (`ProfileLoaded` / `ActiveProfileChanged`) before re-syncing
/// best-effort.
const PROFILE_LOAD_TIMEOUT: Duration = Duration::from_secs(5);

impl Client {
    /// Whether the server granted local-client status.
    ///
    /// Profile/settings writes require it; checked client-side so remote
    /// clients fail fast with `ValidationError::NotLocalClient` instead of
    /// paying a round-trip for the server's error ACK.
    pub async fn is_local_client(&self) -> bool {
        self.server_flags() & server_flag::LOCAL_CLIENT != 0
    }

    /// Fail fast unless the server granted local-client status.
    async fn require_local_client(&self) -> Result<(), Error> {
        if self.is_local_client().await {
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
        self.require_local_client().await?;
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
    /// waits (up to a bounded 5-second timeout) for the server's
    /// `ProfileLoaded` / `ActiveProfileChanged` confirmation, and
    /// finally re-fetches every controller descriptor in one
    /// pipelined batch (~1×RTT for the whole set). Events consumed
    /// while waiting are already applied to the snapshot by the
    /// actor.
    ///
    /// Per-device re-fetch problems are reported in the log (healthy
    /// devices are still cached); a session fault propagates.
    pub async fn load_profile_and_refresh(&self, name: &str) -> Result<(), Error> {
        let mut stream = self.event_stream();
        self.send_load_profile(name).await?;
        self.wait_for_profile_confirmation(&mut stream).await;
        // Re-fetch every known descriptor so the snapshot reflects the
        // profile's state.
        let ids: Vec<DeviceId> = self.device_ids().to_vec();
        let failed = self.controller_data_batch(ids).await?;
        for (id, e) in &failed {
            log::warn!("profile refresh: descriptor re-fetch failed for {id:?}: {e}");
        }
        Ok(())
    }

    /// [`load_profile_and_refresh`](Self::load_profile_and_refresh)
    /// followed by switching every controller to custom mode — for callers
    /// that write LEDs directly afterwards.
    pub async fn load_profile_and_force_custom(&self, name: &str) -> Result<(), Error> {
        self.load_profile_and_refresh(name).await?;
        let ids: Vec<DeviceId> = self.device_ids().to_vec();
        for id in ids {
            self.set_custom_mode(id).await?;
        }
        Ok(())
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
    /// Returns `true` when `ProfileLoaded` or `ActiveProfileChanged`
    /// arrived within [`PROFILE_LOAD_TIMEOUT`]. Other events don't count
    /// as confirmation; a timeout logs a warning and returns `false` —
    /// the caller may still re-sync on a best-effort basis.
    async fn wait_for_profile_confirmation(&self, stream: &mut EventStream) -> bool {
        let deadline = tokio::time::Instant::now() + PROFILE_LOAD_TIMEOUT;
        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                log::warn!("timed out waiting for profile-load confirmation");
                return false;
            }
            let sleep = tokio::time::sleep_until(deadline.min(now + Duration::from_millis(100)));
            tokio::pin!(sleep);
            tokio::select! {
                ev = stream.next() => {
                    match ev {
                        Ok(Event::ProfileLoaded(_)) | Ok(Event::ActiveProfileChanged(_)) => {
                            return true;
                        }
                        // Anything else — including the Lagged marker,
                        // whose dropped slots are not a confirmation —
                        // is not a confirmation: keep waiting. An Err
                        // means the event channel closed and the session
                        // is gone.
                        Ok(_) => continue,
                        Err(_) => return false,
                    }
                }
                _ = &mut sleep => {
                    if tokio::time::Instant::now() >= deadline {
                        log::warn!("timed out waiting for profile-load confirmation");
                        return false;
                    }
                }
            }
        }
    }

    /// Delete a profile by name. Requires local client status.
    pub async fn delete_profile(&self, name: &str) -> Result<(), Error> {
        self.require_local_client().await?;
        let mut w = ByteWriter::new();
        crate::protocol::packets::serialize_profile_name(name, &mut w)?;
        let payload = w.into_bytes();
        self.send_control(PacketId::RequestDeleteProfile, DeviceId(0), payload, None)
            .await
    }

    /// Upload a JSON-formatted profile to the server. Requires local client status.
    pub async fn upload_profile(&self, json: &str) -> Result<(), Error> {
        self.require_local_client().await?;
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
    pub async fn get_settings_schema(&self, key: &str) -> Result<String, Error> {
        let mut w = ByteWriter::new();
        settings::serialize_settings_key(key, &mut w)?;
        let payload = w.into_bytes();
        let resp = self
            .request(PacketId::GetSettingsSchema, DeviceId(0), &payload)
            .await?;
        parse_null_terminated(&resp).map_err(Error::Protocol)
    }

    /// Replace settings (JSON string). Requires local client status.
    pub async fn set_settings(&self, json: &str) -> Result<(), Error> {
        self.require_local_client().await?;
        let mut w = ByteWriter::new();
        settings::serialize_settings_json(json, &mut w)?;
        let payload = w.into_bytes();
        self.send_control(PacketId::SetSettings, DeviceId(0), payload, None)
            .await
    }

    /// Merge-patch settings (JSON string). Requires local client status.
    pub async fn modify_settings(&self, json: &str) -> Result<(), Error> {
        self.require_local_client().await?;
        let mut w = ByteWriter::new();
        settings::serialize_settings_json(json, &mut w)?;
        let payload = w.into_bytes();
        self.send_control(PacketId::ModifySettings, DeviceId(0), payload, None)
            .await
    }

    /// Persist settings to disk. Requires local client status.
    pub async fn save_settings(&self) -> Result<(), Error> {
        self.require_local_client().await?;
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

/// Result of [`Client::i2c_bus_info`](Self::i2c_bus_info).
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
