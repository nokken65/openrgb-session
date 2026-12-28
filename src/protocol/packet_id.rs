//! OpenRGB v6 packet IDs.

/// Known OpenRGB v6 packet identifiers.
///
/// Numeric values match `NET_PACKET_ID_*` constants from the OpenRGB SDK.
/// IDs that are not listed here — e.g. packets added by a future protocol
/// version — are surfaced as [`PacketId::Unknown`] so a forward-compatible
/// client can read and skip them instead of breaking the stream.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PacketId {
    /// Packet ID from a future protocol version we don't know yet.
    ///
    /// The payload is still framed and read correctly, so the stream
    /// stays in sync; callers simply skip such packets.
    Unknown(u32),

    /// List controller IDs (wire id 0).
    RequestControllerCount,
    /// Full data for one controller (wire id 1).
    RequestControllerData,
    /// Acknowledgement of a fire-and-forget packet (wire id 10).
    Ack,
    /// Query protocol version (wire id 40).
    RequestProtocolVersion,
    /// Announce client name (wire id 50).
    SetClientName,
    /// Announce server name (wire id 51).
    SetServerName,
    /// Send client flags (wire id 52).
    SetClientFlags,
    /// Server flags response (wire id 53).
    SetServerFlags,

    /// Controller list changed (wire id 100).
    DeviceListUpdated,
    /// Device detection started (wire id 101).
    DetectionStarted,
    /// Detection progress update (wire id 102).
    DetectionProgressChanged,
    /// Detection finished (wire id 103).
    DetectionComplete,
    /// I2C bus enumeration (wire id 120).
    GetI2cBusInfo,
    /// HID device enumeration (wire id 121).
    GetHidDeviceInfo,
    /// USB device enumeration (wire id 122).
    GetUsbDeviceInfo,
    /// Serial port enumeration (wire id 123).
    GetSerialPorts,
    /// USB serial adapter enumeration (wire id 124).
    GetUsbSerialPorts,
    /// Trigger a rescan (wire id 140).
    RequestRescanDevices,

    /// List saved profiles (wire id 150).
    RequestProfileList,
    /// Save current lighting as a profile (wire id 151).
    RequestSaveProfile,
    /// Load a profile (wire id 152).
    RequestLoadProfile,
    /// Delete a profile (wire id 153).
    RequestDeleteProfile,
    /// Upload profile JSON directly (wire id 154).
    UploadProfile,
    /// Download a profile as JSON (wire id 155).
    DownloadProfile,
    /// Query the active profile (wire id 156).
    GetActiveProfile,
    /// Active profile changed (wire id 157).
    ActiveProfileChanged,
    /// Profile was loaded (wire id 158).
    ProfileLoaded,
    /// Profile is about to be loaded (wire id 159).
    ProfileAboutToLoad,
    /// Profile list changed (wire id 160).
    ProfileListUpdated,
    /// Clear the active profile (wire id 161).
    ClearActiveProfile,

    /// List loaded plugins (wire id 200).
    GetPluginList,
    /// Plugin-specific packet (wire id 201).
    PluginSpecific,
    /// Read a settings key (wire id 250).
    GetSettings,
    /// Read settings schema for a key (wire id 251).
    GetSettingsSchema,
    /// Modify settings (wire id 252).
    ModifySettings,
    /// Replace settings (wire id 253).
    SetSettings,
    /// Persist settings to disk (wire id 254).
    SaveSettings,
    /// Clear the server log buffer (wire id 300).
    ClearLogBuffer,
    /// Read the server log buffer (wire id 301).
    GetLogBuffer,
    /// Query log level (wire id 302).
    GetLogLevel,
    /// Set log level (wire id 303).
    SetLogLevel,
    /// A log entry was emitted (wire id 304).
    LoggedEntry,

    // LED / mode control
    /// Resize a zone (wire id 1000).
    ResizeZone,
    /// Remove all segments from a zone (wire id 1001).
    ClearSegments,
    /// Add a segment to a zone (wire id 1002).
    AddSegment,
    /// Configure a zone (wire id 1003).
    ConfigureZone,
    /// Configure a whole device (wire id 1004).
    ConfigureDevice,
    /// Hide or show a device (wire id 1005).
    SetHidden,
    /// Replace all LED colors of a device (wire id 1050).
    UpdateLeds,
    /// Replace LED colors of a zone (wire id 1051).
    UpdateZoneLeds,
    /// Set a single LED color (wire id 1052).
    UpdateSingleLed,
    /// Switch a device to its custom (user) mode (wire id 1100).
    SetCustomMode,
    /// Update the current mode of a device (wire id 1101).
    UpdateMode,
    /// Persist the current mode (wire id 1102).
    SaveMode,
    /// Update the current mode of a zone (wire id 1103).
    UpdateZoneMode,
    /// Device-specific configuration payload (wire id 1130).
    SetDeviceSpecificConfiguration,
    /// Zone-specific configuration payload (wire id 1131).
    SetDeviceSpecificZoneConfiguration,
    /// Signal state changed on a device (wire id 1150).
    SignalUpdate,
}

impl PacketId {
    /// Map a raw wire value to a known packet ID, or `None` if unknown.
    pub fn from_raw(v: u32) -> Option<Self> {
        Some(match v {
            0 => Self::RequestControllerCount,
            1 => Self::RequestControllerData,
            10 => Self::Ack,
            40 => Self::RequestProtocolVersion,
            50 => Self::SetClientName,
            51 => Self::SetServerName,
            52 => Self::SetClientFlags,
            53 => Self::SetServerFlags,
            100 => Self::DeviceListUpdated,
            101 => Self::DetectionStarted,
            102 => Self::DetectionProgressChanged,
            103 => Self::DetectionComplete,
            120 => Self::GetI2cBusInfo,
            121 => Self::GetHidDeviceInfo,
            122 => Self::GetUsbDeviceInfo,
            123 => Self::GetSerialPorts,
            124 => Self::GetUsbSerialPorts,
            140 => Self::RequestRescanDevices,
            150 => Self::RequestProfileList,
            151 => Self::RequestSaveProfile,
            152 => Self::RequestLoadProfile,
            153 => Self::RequestDeleteProfile,
            154 => Self::UploadProfile,
            155 => Self::DownloadProfile,
            156 => Self::GetActiveProfile,
            157 => Self::ActiveProfileChanged,
            158 => Self::ProfileLoaded,
            159 => Self::ProfileAboutToLoad,
            160 => Self::ProfileListUpdated,
            161 => Self::ClearActiveProfile,
            200 => Self::GetPluginList,
            201 => Self::PluginSpecific,
            250 => Self::GetSettings,
            251 => Self::GetSettingsSchema,
            252 => Self::ModifySettings,
            253 => Self::SetSettings,
            254 => Self::SaveSettings,
            300 => Self::ClearLogBuffer,
            301 => Self::GetLogBuffer,
            302 => Self::GetLogLevel,
            303 => Self::SetLogLevel,
            304 => Self::LoggedEntry,
            1000 => Self::ResizeZone,
            1001 => Self::ClearSegments,
            1002 => Self::AddSegment,
            1003 => Self::ConfigureZone,
            1004 => Self::ConfigureDevice,
            1005 => Self::SetHidden,
            1050 => Self::UpdateLeds,
            1051 => Self::UpdateZoneLeds,
            1052 => Self::UpdateSingleLed,
            1100 => Self::SetCustomMode,
            1101 => Self::UpdateMode,
            1102 => Self::SaveMode,
            1103 => Self::UpdateZoneMode,
            1130 => Self::SetDeviceSpecificConfiguration,
            1131 => Self::SetDeviceSpecificZoneConfiguration,
            1150 => Self::SignalUpdate,
            _ => return None,
        })
    }

    /// Raw wire value of this packet ID.
    pub const fn as_raw(self) -> u32 {
        match self {
            Self::Unknown(v) => v,
            Self::RequestControllerCount => 0,
            Self::RequestControllerData => 1,
            Self::Ack => 10,
            Self::RequestProtocolVersion => 40,
            Self::SetClientName => 50,
            Self::SetServerName => 51,
            Self::SetClientFlags => 52,
            Self::SetServerFlags => 53,
            Self::DeviceListUpdated => 100,
            Self::DetectionStarted => 101,
            Self::DetectionProgressChanged => 102,
            Self::DetectionComplete => 103,
            Self::GetI2cBusInfo => 120,
            Self::GetHidDeviceInfo => 121,
            Self::GetUsbDeviceInfo => 122,
            Self::GetSerialPorts => 123,
            Self::GetUsbSerialPorts => 124,
            Self::RequestRescanDevices => 140,
            Self::RequestProfileList => 150,
            Self::RequestSaveProfile => 151,
            Self::RequestLoadProfile => 152,
            Self::RequestDeleteProfile => 153,
            Self::UploadProfile => 154,
            Self::DownloadProfile => 155,
            Self::GetActiveProfile => 156,
            Self::ActiveProfileChanged => 157,
            Self::ProfileLoaded => 158,
            Self::ProfileAboutToLoad => 159,
            Self::ProfileListUpdated => 160,
            Self::ClearActiveProfile => 161,
            Self::GetPluginList => 200,
            Self::PluginSpecific => 201,
            Self::GetSettings => 250,
            Self::GetSettingsSchema => 251,
            Self::ModifySettings => 252,
            Self::SetSettings => 253,
            Self::SaveSettings => 254,
            Self::ClearLogBuffer => 300,
            Self::GetLogBuffer => 301,
            Self::GetLogLevel => 302,
            Self::SetLogLevel => 303,
            Self::LoggedEntry => 304,
            Self::ResizeZone => 1000,
            Self::ClearSegments => 1001,
            Self::AddSegment => 1002,
            Self::ConfigureZone => 1003,
            Self::ConfigureDevice => 1004,
            Self::SetHidden => 1005,
            Self::UpdateLeds => 1050,
            Self::UpdateZoneLeds => 1051,
            Self::UpdateSingleLed => 1052,
            Self::SetCustomMode => 1100,
            Self::UpdateMode => 1101,
            Self::SaveMode => 1102,
            Self::UpdateZoneMode => 1103,
            Self::SetDeviceSpecificConfiguration => 1130,
            Self::SetDeviceSpecificZoneConfiguration => 1131,
            Self::SignalUpdate => 1150,
        }
    }

    /// Whether the server expects the client to answer this packet with an
    /// [`Ack`](Self::Ack) **when it arrives as an inbound frame**.
    ///
    /// This is the auto-ACK table (audit v3 §2.3): OpenRGB blocks profile
    /// loading until every client acknowledges `ProfileAboutToLoad`, so a
    /// client that forgets to reply deadlocks the server's load path. The
    /// actor replies with [`Ack`](Self::Ack) automatically for every ID in
    /// this table — keep it in one place so adding a new packet cannot be
    /// forgotten in a scattered comparison.
    ///
    /// Outbound Ack semantics are the inverse direction and are handled by
    /// the request/reply machinery, not here.
    pub fn requires_inbound_ack(self) -> bool {
        matches!(self, Self::ProfileAboutToLoad)
    }

    /// Whether a successful send of this packet changes the server-side
    /// *structure* of the device (zones, segments, configuration) and thus
    /// invalidates the cached [`ControllerData`](crate::ControllerData).
    ///
    /// The session actor uses this to mark the cached descriptor stale
    /// before the write lands, so the next layout-dependent call
    /// re-fetches instead of acting on a possibly wrong cached layout.
    /// LED writes ([`UpdateLeds`](Self::UpdateLeds) & friends) only change
    /// colors and are *not* cache-mutating.
    ///
    /// Unknown IDs return `false` (conservative: nothing known to mutate).
    pub fn mutates_cache(self) -> bool {
        matches!(
            self,
            Self::ResizeZone
                | Self::ClearSegments
                | Self::AddSegment
                | Self::ConfigureZone
                | Self::ConfigureDevice
                | Self::SetHidden
                | Self::SetDeviceSpecificConfiguration
                | Self::SetDeviceSpecificZoneConfiguration
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_ids_roundtrip() {
        let ids = [
            PacketId::RequestProfileList,
            PacketId::RequestSaveProfile,
            PacketId::RequestLoadProfile,
            PacketId::RequestDeleteProfile,
            PacketId::UploadProfile,
            PacketId::DownloadProfile,
            PacketId::GetActiveProfile,
            PacketId::ActiveProfileChanged,
            PacketId::ProfileLoaded,
            PacketId::ProfileAboutToLoad,
            PacketId::ProfileListUpdated,
            PacketId::ClearActiveProfile,
        ];
        for id in ids {
            assert_eq!(PacketId::from_raw(id.as_raw()), Some(id));
        }
    }

    #[test]
    fn client_flags_id() {
        assert_eq!(PacketId::from_raw(52), Some(PacketId::SetClientFlags));
    }

    #[test]
    fn device_config_ids_roundtrip() {
        for id in [
            PacketId::ConfigureDevice,
            PacketId::SetHidden,
            PacketId::SetDeviceSpecificConfiguration,
            PacketId::SetDeviceSpecificZoneConfiguration,
        ] {
            assert_eq!(PacketId::from_raw(id.as_raw()), Some(id));
        }
    }

    #[test]
    fn zone_config_ids_roundtrip() {
        for id in [
            PacketId::ClearSegments,
            PacketId::AddSegment,
            PacketId::ConfigureZone,
        ] {
            assert_eq!(PacketId::from_raw(id.as_raw()), Some(id));
        }
    }

    #[test]
    fn unknown_variant_roundtrips() {
        let id = PacketId::Unknown(12345);
        assert_eq!(id.as_raw(), 12345);
        // `from_raw` only knows the official IDs.
        assert_eq!(PacketId::from_raw(12345), None);
    }

    /// §2.3: the auto-ACK table — exactly the packets the server blocks on
    /// until the client acknowledges them.
    #[test]
    fn requires_inbound_ack_table() {
        assert!(PacketId::ProfileAboutToLoad.requires_inbound_ack());
        for id in [
            PacketId::Unknown(999),
            PacketId::RequestControllerCount,
            PacketId::Ack,
            PacketId::RequestLoadProfile,
            PacketId::ProfileLoaded,
            PacketId::UpdateLeds,
            PacketId::SignalUpdate,
        ] {
            assert!(!id.requires_inbound_ack(), "{id:?} must not auto-ack");
        }
    }

    /// §5.2/audit A2: cache-mutating packets (structure changes) vs LED
    /// writes (color-only).
    #[test]
    fn mutates_cache_table() {
        for id in [
            PacketId::ResizeZone,
            PacketId::ClearSegments,
            PacketId::AddSegment,
            PacketId::ConfigureZone,
            PacketId::ConfigureDevice,
            PacketId::SetHidden,
            PacketId::SetDeviceSpecificConfiguration,
            PacketId::SetDeviceSpecificZoneConfiguration,
        ] {
            assert!(id.mutates_cache(), "{id:?} must mutate the cache");
        }
        for id in [
            PacketId::Unknown(999),
            PacketId::UpdateLeds,
            PacketId::UpdateZoneLeds,
            PacketId::UpdateSingleLed,
            PacketId::SetCustomMode,
            PacketId::UpdateMode,
            PacketId::RequestControllerData,
        ] {
            assert!(!id.mutates_cache(), "{id:?} must not mutate the cache");
        }
    }
}
