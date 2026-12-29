//! Mode-control methods on the session [`Client`](super::Client).
//!
//! Every method is validated **in the actor** against the cached geometry
//! before serialization. The gaps are closed here:
//! `set_mode.mode_idx`, the `set_zone_mode` indexes and `save_mode.mode_idx`
//! (the FLASH hazard) are checked against the cached mode list — never
//! trusted — and `save_mode` additionally requires the mode to advertise
//! [`mode_flag::CAN_SAVE`] and not auto-save. The server saves blindly and
//! never checks those flags, so the client-side gate is the only protection
//! against pointless or impossible flash writes.
//!
//! All three geometry-dependent methods fetch the descriptor first when it
//! is missing or stale (the internal `ensure_descriptor` gate);
//! [`set_custom_mode`](Client::set_custom_mode) is the deliberate
//! exception — its packet carries no geometry, so it needs no descriptor.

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
    ///
    /// Fetches the descriptor first when it is missing or stale, so the
    /// index is always validated against fresh mode data.
    pub async fn set_mode(
        &self,
        device: DeviceId,
        mode_idx: i32,
        mode: &ModeData,
    ) -> Result<(), Error> {
        self.ensure_descriptor(device).await?;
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
    /// write to flash — don't call this in a hot loop.
    ///
    /// # Validation
    ///
    /// The actor checks `mode_idx` against the cached mode list and the
    /// mode's save flags. A mode without [`mode_flag::CAN_SAVE`], or one
    /// that auto-saves ([`mode_flag::AUTO_SAVES`]), is rejected with
    /// [`ValidationError::FeatureNotSupported`] before anything reaches
    /// the wire — the server never checks these flags itself.
    ///
    /// Fetches the descriptor first when it is missing or stale, so the
    /// flags are always the device's current ones.
    ///
    /// [`mode_flag::CAN_SAVE`]: crate::consts::mode_flag::CAN_SAVE
    /// [`mode_flag::AUTO_SAVES`]: crate::consts::mode_flag::AUTO_SAVES
    /// [`ValidationError::FeatureNotSupported`]:
    ///     crate::session::ValidationError::FeatureNotSupported
    pub async fn save_mode(
        &self,
        device: DeviceId,
        mode_idx: i32,
        mode: &ModeData,
    ) -> Result<(), Error> {
        self.ensure_descriptor(device).await?;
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
    ///
    /// Fetches the descriptor first when it is missing or stale.
    pub async fn set_zone_mode(
        &self,
        device: DeviceId,
        zone_idx: i32,
        mode_idx: i32,
        mode: &ModeData,
    ) -> Result<(), Error> {
        self.ensure_descriptor(device).await?;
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
    ///
    /// Needs no descriptor (the packet carries no geometry), so unlike the
    /// other mode methods this one never triggers a lazy fetch.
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
