//! Mode-control methods on the session [`Client`](super::Client).
//!
//! Every method is validated **in the actor** against the cached geometry
//! before serialization (invariant I6). The audit gaps are closed here:
//! `set_mode.mode_idx` and `save_mode.mode_idx` (the FLASH hazard) are
//! checked against the cached mode count, not trusted.

use crate::protocol::packets::{SaveMode, UpdateMode, UpdateZoneMode};
use crate::protocol::{ByteWriter, DeviceId, ModeData, PacketId};
use crate::session::errors::Error;
use crate::session::handle::Client;
use crate::session::validation::Target;

impl Client {
    /// Change the active mode of a controller.
    ///
    /// `mode_idx` is the index into
    /// [`ControllerData::modes`](crate::protocol::ControllerData::modes);
    /// `mode` is the **complete** mode data (server replaces its copy with
    /// yours). If you only want to tweak speed/brightness, take the current
    /// mode from [`controller_data`](Self::controller_data), modify it,
    /// then send.
    ///
    /// `mode_idx` must be a valid index: the server rejects negative
    /// indexes (`UpdateMode(-1)` → `ERROR_INVALID_DATA` — there is no
    /// custom-mode sentinel at device level). To switch a controller to
    /// custom mode use [`set_custom_mode`](Self::set_custom_mode).
    pub async fn set_mode(
        &self,
        device: DeviceId,
        mode_idx: i32,
        mode: &ModeData,
    ) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        UpdateMode::serialize(mode_idx, mode, &mut w).map_err(Error::Protocol)?;
        let payload = w.into_bytes();
        self.send_control(
            PacketId::UpdateMode,
            device,
            payload,
            Some((Target::Mode(mode_idx), None)),
        )
        .await
    }

    /// Save the current mode to the controller's non-volatile memory.
    ///
    /// Same wire format as [`set_mode`](Self::set_mode). Many controllers
    /// write to flash — don't call this in a hot loop. The `mode_idx` is
    /// validated here (no custom-mode sentinel): a bogus flash write is
    /// never issued.
    pub async fn save_mode(
        &self,
        device: DeviceId,
        mode_idx: i32,
        mode: &ModeData,
    ) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        SaveMode::serialize(mode_idx, mode, &mut w).map_err(Error::Protocol)?;
        let payload = w.into_bytes();
        self.send_control(
            PacketId::SaveMode,
            device,
            payload,
            Some((Target::SaveMode(mode_idx), None)),
        )
        .await
    }

    /// Change the active mode of a specific zone.
    ///
    /// Set `mode_idx = -1` to make the zone defer to the device-level mode.
    /// Otherwise the index is validated against the **zone's** mode list
    /// (zone indices are per-zone, not device-wide).
    pub async fn set_zone_mode(
        &self,
        device: DeviceId,
        zone_idx: i32,
        mode_idx: i32,
        mode: &ModeData,
    ) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        UpdateZoneMode::serialize(zone_idx, mode_idx, mode, &mut w).map_err(Error::Protocol)?;
        let payload = w.into_bytes();
        self.send_control(
            PacketId::UpdateZoneMode,
            device,
            payload,
            Some((Target::ZoneMode(zone_idx, mode_idx), None)),
        )
        .await
    }

    /// Switch a controller into "custom mode" — the direct per-LED control
    /// mode. Most controllers ignore `set_leds` until this has been sent.
    pub async fn set_custom_mode(&self, device: DeviceId) -> Result<(), Error> {
        self.send_control(
            PacketId::SetCustomMode,
            device,
            Vec::new(),
            Some((Target::CustomMode, None)),
        )
        .await
    }
}
