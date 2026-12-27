//! Device- and zone-configuration methods on [`Client`](super::Client).

use crate::consts::{controller_flag, zone_flag};
use crate::error::{Error, ProtocolError};
use crate::protocol::packets::{configure, configure_zone, ZoneData, ZoneSegment};
use crate::protocol::{ByteWriter, DeviceId, Header, PacketId};

use super::Client;

impl Client {
    // ── Device configuration ────────────────────────────────────────────

    /// Hide or unhide a controller.
    ///
    /// Hidden controllers stay addressable by `DeviceId` but are filtered
    /// out of OpenRGB GUI. Sets/clears [`controller_flag::HIDDEN`].
    ///
    /// Optimistically updates the cache; the server confirms with a
    /// `SignalUpdate` (reason [`HIDDEN`](crate::signal_reason::HIDDEN) /
    /// [`UNHIDDEN`](crate::signal_reason::UNHIDDEN)) that event-polling
    /// applies to the cache automatically. If the server instead rejects
    /// the packet, the `Ack` handler drops the optimistic cache entry —
    /// see the "Controller-data caching" section of the [`Client`]
    /// module docs.
    pub async fn set_hidden(&mut self, id: DeviceId, hidden: bool) -> Result<(), Error> {
        // Auto-fetch like the other config methods so the optimistic cache
        // update below always has something to update.
        if !self.cache.contains_key(&id) {
            self.get_controller_data(id).await?;
        }
        let mut w = ByteWriter::new();
        configure::serialize_set_hidden(hidden, &mut w);
        let payload = w.into_bytes();
        let header = Header::new(PacketId::SetHidden, id, payload.len() as u32);
        self.conn.send(&header, &payload).await?;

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
        self.conn.send(&header, &payload).await?;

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
        self.conn.send(&header, &payload).await?;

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
        self.conn.send(&header, &payload).await?;
        // No per-zone `configuration` field exists in `ZoneData`, so the
        // cache cannot store the JSON itself. Set the zone-level
        // "manually configured" marker where the flag exists (mirroring
        // the device-level method), and mark the descriptor stale so a
        // layout-dependent consumer re-fetches the server's authoritative
        // state instead of trusting a half-updated cache.
        if let Some(cached) = self.cache.get_mut(&id) {
            if let Ok(idx) = usize::try_from(zone_idx) {
                if let Some(zone) = cached.zones.get_mut(idx) {
                    zone.flags |= zone_flag::MANUALLY_CONFIGURED_DEVICE_SPECIFIC;
                }
            }
        }
        self.mark_stale(id);
        Ok(())
    }

    /// Resize a zone's LED count.
    ///
    /// Requires `zone_flag::MANUALLY_CONFIGURABLE_SIZE` (or
    /// `MANUALLY_CONFIGURABLE_SIZE_EFFECTS_ONLY`) on the zone. The controller
    /// is fetched into cache on demand if not present.
    ///
    /// Updates the zone descriptor optimistically and **invalidates** the
    /// controller-level `leds`/`colors` layout (the wire protocol gives no
    /// way to know how the resize redistributes LEDs across zones). The
    /// server's `SignalUpdate` confirms the new geometry and is applied to
    /// the cache automatically by event polling; until then, re-fetch with
    /// [`get_controller_data`](super::Client::get_controller_data).
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::NegativeValue`] if `zone_idx` or `new_size`
    /// is negative — the wire format carries signed 32-bit ints, matching
    /// the C++ `ResizeZone(int, int)` API.
    ///
    /// # Validation
    ///
    /// Validates `new_size` against the zone's `leds_min..=leds_max`
    /// bounds from the cached descriptor before serializing. If the cache is
    /// missing or stale, fetches first. Out-of-range sizes are rejected with
    /// [`ProtocolError::OutOfRange`] rather than sent to the server.
    pub async fn resize_zone(
        &mut self,
        id: DeviceId,
        zone_idx: i32,
        new_size: i32,
    ) -> Result<(), Error> {
        if !self.cache.contains_key(&id) || self.is_stale(id) {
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

        // Bounds-check against cached geometry in the u32
        // domain. A negative `new_size` is rejected *before* any cast,
        // with a `NegativeValue` diagnostic carrying the actual signed
        // value (an `OutOfRange { value: 0 }` would be
        // self-contradictory for an input of -1), and the comparison
        // uses the zones' native u32 bounds — no permissive i32
        // fallbacks that would let any non-negative size through when
        // the bounds exceed i32::MAX.
        if new_size < 0 {
            return Err(Error::Protocol(ProtocolError::NegativeValue {
                field: "new_size",
                value: i64::from(new_size),
            }));
        }
        let new_size_u32 = new_size as u32; // safe: new_size >= 0 checked above
        if let Ok(idx) = usize::try_from(zone_idx) {
            if let Some(zone) = self.cache.get(&id).and_then(|c| c.zones.get(idx)) {
                if new_size_u32 < zone.leds_min || new_size_u32 > zone.leds_max {
                    return Err(Error::Protocol(ProtocolError::OutOfRange {
                        field: "zone size",
                        value: new_size_u32,
                        min: zone.leds_min,
                        max: zone.leds_max,
                    }));
                }
            }
        }

        let mut w = ByteWriter::new();
        configure_zone::serialize_resize_zone(zone_idx, new_size, &mut w)?;
        let payload = w.into_bytes();
        let header = Header::new(PacketId::ResizeZone, id, payload.len() as u32);
        self.conn.send(&header, &payload).await?;

        if let Some(cached) = self.cache.get_mut(&id) {
            if let Ok(idx) = usize::try_from(zone_idx) {
                if let Some(zone) = cached.zones.get_mut(idx) {
                    zone.leds_count = new_size as u32;
                    zone.flags |= zone_flag::MANUALLY_CONFIGURED_SIZE;
                }
            }
            // The controller-level `leds`/`colors`/`led_display_names`
            // vectors are a flat layout spanning all zones; the wire
            // protocol gives no way to know how the resize redistributes
            // LEDs across zones, so they can't be updated accurately here.
            // Drop them and mark the descriptor stale — layout-dependent
            // methods (e.g. `set_all_leds`) refuse to act until a fresh
            // fetch repopulates the cache. The server's `SignalUpdate`
            // (applied automatically by event polling) or an explicit
            // `get_controller_data` clears the marker. This keeps
            // `total_leds()` consistent with the zone descriptors.
            cached.leds.clear();
            cached.colors.clear();
            cached.led_display_names.clear();
            self.mark_stale(id);
        }
        Ok(())
    }

    /// Clear all segments from a zone.
    ///
    /// Requires `zone_flag::MANUALLY_CONFIGURABLE_SEGMENTS` on the zone.
    pub async fn clear_segments(&mut self, id: DeviceId, zone_idx: i32) -> Result<(), Error> {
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
        configure_zone::serialize_clear_segments(zone_idx, &mut w)?;
        let payload = w.into_bytes();
        let header = Header::new(PacketId::ClearSegments, id, payload.len() as u32);
        self.conn.send(&header, &payload).await?;

        if let Some(cached) = self.cache.get_mut(&id) {
            if let Ok(idx) = usize::try_from(zone_idx) {
                if let Some(zone) = cached.zones.get_mut(idx) {
                    zone.segments.clear();
                    zone.flags &= !zone_flag::MANUALLY_CONFIGURED_SEGMENTS;
                }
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
        zone_idx: i32,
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
        self.conn.send(&header, &payload).await?;

        if let Some(cached) = self.cache.get_mut(&id) {
            if let Ok(idx) = usize::try_from(zone_idx) {
                if let Some(zone) = cached.zones.get_mut(idx) {
                    zone.segments.push(segment.clone());
                    zone.flags |= zone_flag::MANUALLY_CONFIGURED_SEGMENTS;
                }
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
        zone_idx: i32,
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
        self.conn.send(&header, &payload).await?;

        if let Some(cached) = self.cache.get_mut(&id) {
            if let Ok(idx) = usize::try_from(zone_idx) {
                if let Some(cached_zone) = cached.zones.get_mut(idx) {
                    *cached_zone = zone.clone();
                }
            }
        }
        Ok(())
    }

    /// Look up a zone's flags from the cache.
    fn zone_flags(&self, id: DeviceId, zone_idx: i32) -> Result<u32, Error> {
        let data = self
            .cache
            .get(&id)
            .ok_or(Error::Protocol(ProtocolError::NotCached(id)))?;
        let idx =
            usize::try_from(zone_idx).map_err(|_| ProtocolError::InvalidZoneIndex(zone_idx))?;
        let zone =
            data.zones
                .get(idx)
                .ok_or(Error::Protocol(ProtocolError::ZoneIndexOutOfRange {
                    idx,
                    count: data.zones.len(),
                }))?;
        Ok(zone.flags)
    }
}
