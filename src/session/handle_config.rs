//! Device- and zone-configuration methods on the session
//! [`Client`](super::Client).
//!
//! Geometry validation happens in the actor (invariant I6); the
//! `MANUALLY_CONFIGURABLE_*` capability flags are checked here against the
//! cached descriptor before the packet is built, so unsupported operations
//! fail locally with `ValidationError::FeatureNotSupported`.

use crate::consts::{controller_flag, zone_flag};
use crate::protocol::packets::{configure, configure_zone, ZoneData, ZoneSegment};
use crate::protocol::{ByteWriter, DeviceId, PacketId};
use crate::session::errors::{Error, ValidationError};
use crate::session::handle::Client;
use crate::session::snapshot::Freshness;
use crate::session::validation::Target;

impl Client {
    // ── Device configuration ────────────────────────────────────────────

    /// Hide or unhide a controller.
    ///
    /// Hidden controllers stay addressable by `DeviceId` but are filtered
    /// out of the OpenRGB GUI. Sets/clears [`controller_flag::HIDDEN`].
    ///
    /// The actor applies the server's confirming `SignalUpdate`
    /// automatically, and drops the cached entry on a rejecting `Ack` —
    /// no manual cache juggling is needed by the caller.
    pub async fn set_hidden(&self, device: DeviceId, hidden: bool) -> Result<(), Error> {
        self.ensure_fresh(device).await?;
        let mut w = ByteWriter::new();
        configure::serialize_set_hidden(hidden, &mut w);
        let payload = w.into_bytes();
        self.send_control(PacketId::SetHidden, device, payload, None)
            .await
    }

    /// Configure a controller's display name and flags.
    ///
    /// Requires [`controller_flag::MANUALLY_CONFIGURABLE_NAME`] to be set
    /// on the controller (checked against the cached descriptor).
    ///
    /// `new_flags` is the **complete** new flags word — to change only the
    /// name, pass the current `flags` from
    /// [`cached_controller`](Self::cached_controller).
    pub async fn configure_device(
        &self,
        device: DeviceId,
        new_flags: u32,
        display_name: &str,
    ) -> Result<(), Error> {
        let controller = self.ensure_fresh(device).await?;
        if controller.flags & controller_flag::MANUALLY_CONFIGURABLE_NAME == 0 {
            return Err(Error::Validation(ValidationError::FeatureNotSupported(
                device,
                "controller_flag::MANUALLY_CONFIGURABLE_NAME",
            )));
        }
        let mut w = ByteWriter::new();
        configure::serialize_configure_device(new_flags, display_name, &mut w)
            .map_err(Error::Protocol)?;
        let payload = w.into_bytes();
        self.send_control(PacketId::ConfigureDevice, device, payload, None)
            .await
    }

    /// Send a device-specific configuration JSON to the server.
    ///
    /// Requires [`controller_flag::MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC`].
    /// The JSON schema is device-specific and provided by the server in
    /// [`ControllerData::configuration`](crate::protocol::ControllerData::configuration).
    pub async fn set_device_specific_configuration(
        &self,
        device: DeviceId,
        json: &str,
    ) -> Result<(), Error> {
        let controller = self.ensure_fresh(device).await?;
        if controller.flags & controller_flag::MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC == 0 {
            return Err(Error::Validation(ValidationError::FeatureNotSupported(
                device,
                "controller_flag::MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC",
            )));
        }
        let mut w = ByteWriter::new();
        configure::serialize_device_specific_configuration(json, &mut w)?;
        let payload = w.into_bytes();
        self.send_control(
            PacketId::SetDeviceSpecificConfiguration,
            device,
            payload,
            None,
        )
        .await
    }

    /// Send a device-specific configuration JSON for one zone.
    ///
    /// Requires [`controller_flag::MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC`]
    /// on the controller. `zone_idx` is validated against the cached zone
    /// list by the actor.
    pub async fn set_device_specific_zone_configuration(
        &self,
        device: DeviceId,
        zone_idx: i32,
        json: &str,
    ) -> Result<(), Error> {
        let controller = self.ensure_fresh(device).await?;
        if controller.flags & controller_flag::MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC == 0 {
            return Err(Error::Validation(ValidationError::FeatureNotSupported(
                device,
                "controller_flag::MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC",
            )));
        }
        let mut w = ByteWriter::new();
        configure::serialize_device_specific_zone_configuration(zone_idx, json, &mut w)
            .map_err(Error::Protocol)?;
        let payload = w.into_bytes();
        self.send_control(
            PacketId::SetDeviceSpecificZoneConfiguration,
            device,
            payload,
            Some((Target::DeviceSpecificZone(zone_idx), None)),
        )
        .await
    }

    // ── Zone configuration ──────────────────────────────────────────────

    /// Resize a zone's LED count.
    ///
    /// Requires `zone_flag::MANUALLY_CONFIGURABLE_SIZE` (or
    /// `MANUALLY_CONFIGURABLE_SIZE_EFFECTS_ONLY`) on the zone.
    ///
    /// # Validation
    ///
    /// `new_size` is validated against the zone's `leds_min..=leds_max`
    /// bounds in the actor before serialization; a negative size is
    /// rejected with `ValidationError::NegativeValue` carrying the actual
    /// signed value.
    pub async fn resize_zone(
        &self,
        device: DeviceId,
        zone_idx: i32,
        new_size: i32,
    ) -> Result<(), Error> {
        let controller = self.ensure_fresh(device).await?;
        let idx = usize::try_from(zone_idx).map_err(|_| ValidationError::NegativeValue {
            field: "zone_idx",
            value: i64::from(zone_idx),
        })?;
        let zone = controller
            .zones
            .get(idx)
            .ok_or(ValidationError::ZoneIndex {
                idx: zone_idx,
                count: controller.zones.len(),
            })?;
        let configurable = zone_flag::MANUALLY_CONFIGURABLE_SIZE
            | zone_flag::MANUALLY_CONFIGURABLE_SIZE_EFFECTS_ONLY;
        if zone.flags & configurable == 0 {
            return Err(Error::Validation(ValidationError::FeatureNotSupported(
                device,
                "zone_flag::MANUALLY_CONFIGURABLE_SIZE",
            )));
        }
        let mut w = ByteWriter::new();
        configure_zone::serialize_resize_zone(zone_idx, new_size, &mut w)
            .map_err(Error::Protocol)?;
        let payload = w.into_bytes();
        self.send_control(
            PacketId::ResizeZone,
            device,
            payload,
            Some((Target::ResizeZone(zone_idx, new_size), None)),
        )
        .await
    }

    /// Clear all segments from a zone.
    ///
    /// Requires `zone_flag::MANUALLY_CONFIGURABLE_SEGMENTS` on the zone.
    pub async fn clear_segments(&self, device: DeviceId, zone_idx: i32) -> Result<(), Error> {
        let controller = self.ensure_fresh(device).await?;
        Self::require_zone_flag(
            device,
            &controller,
            zone_idx,
            zone_flag::MANUALLY_CONFIGURABLE_SEGMENTS,
        )?;
        let mut w = ByteWriter::new();
        configure_zone::serialize_clear_segments(zone_idx, &mut w).map_err(Error::Protocol)?;
        let payload = w.into_bytes();
        self.send_control(
            PacketId::ClearSegments,
            device,
            payload,
            Some((Target::ConfigureZone(zone_idx), None)),
        )
        .await
    }

    /// Append a segment to a zone.
    ///
    /// Requires `zone_flag::MANUALLY_CONFIGURABLE_SEGMENTS` on the zone.
    pub async fn add_segment(
        &self,
        device: DeviceId,
        zone_idx: i32,
        segment: &ZoneSegment,
    ) -> Result<(), Error> {
        let controller = self.ensure_fresh(device).await?;
        Self::require_zone_flag(
            device,
            &controller,
            zone_idx,
            zone_flag::MANUALLY_CONFIGURABLE_SEGMENTS,
        )?;
        let mut w = ByteWriter::new();
        configure_zone::serialize_add_segment(zone_idx, segment, &mut w)
            .map_err(Error::Protocol)?;
        let payload = w.into_bytes();
        self.send_control(
            PacketId::AddSegment,
            device,
            payload,
            Some((Target::ConfigureZone(zone_idx), None)),
        )
        .await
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
        &self,
        device: DeviceId,
        zone_idx: i32,
        zone: &ZoneData,
    ) -> Result<(), Error> {
        let controller = self.ensure_fresh(device).await?;
        let any_configurable = zone_flag::MANUALLY_CONFIGURABLE_SIZE
            | zone_flag::MANUALLY_CONFIGURABLE_SIZE_EFFECTS_ONLY
            | zone_flag::MANUALLY_CONFIGURABLE_NAME
            | zone_flag::MANUALLY_CONFIGURABLE_TYPE
            | zone_flag::MANUALLY_CONFIGURABLE_MATRIX_MAP
            | zone_flag::MANUALLY_CONFIGURABLE_SEGMENTS
            | zone_flag::MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC;
        Self::require_zone_flag(device, &controller, zone_idx, any_configurable)?;
        let mut w = ByteWriter::new();
        configure_zone::serialize_configure_zone(zone_idx, zone, &mut w)
            .map_err(Error::Protocol)?;
        let payload = w.into_bytes();
        self.send_control(
            PacketId::ConfigureZone,
            device,
            payload,
            Some((Target::ConfigureZone(zone_idx), None)),
        )
        .await
    }

    // ── Helpers ─────────────────────────────────────────────────────────

    /// Return a cached descriptor, fetching from the wire when missing or
    /// stale (a config call with no descriptor to check flags against is
    /// useless).
    async fn ensure_fresh(
        &self,
        device: DeviceId,
    ) -> Result<std::sync::Arc<crate::protocol::packets::ControllerData>, Error> {
        let snap = self.snapshot().await;
        let stale = matches!(snap.freshness(device), Some(Freshness::Stale) | None);
        if stale || !snap.controllers.contains_key(&device) {
            return self.controller_data(device).await;
        }
        Ok(std::sync::Arc::clone(
            snap.controllers.get(&device).expect("checked above"),
        ))
    }

    /// Check a capability flag on a zone's descriptor.
    fn require_zone_flag(
        device: DeviceId,
        controller: &crate::protocol::packets::ControllerData,
        zone_idx: i32,
        flag: u32,
    ) -> Result<(), Error> {
        let idx = usize::try_from(zone_idx).map_err(|_| ValidationError::NegativeValue {
            field: "zone_idx",
            value: i64::from(zone_idx),
        })?;
        let zone = controller
            .zones
            .get(idx)
            .ok_or(ValidationError::ZoneIndex {
                idx: zone_idx,
                count: controller.zones.len(),
            })?;
        if zone.flags & flag == 0 {
            return Err(Error::Validation(ValidationError::FeatureNotSupported(
                device,
                "zone_flag::MANUALLY_CONFIGURABLE_*",
            )));
        }
        Ok(())
    }
}
