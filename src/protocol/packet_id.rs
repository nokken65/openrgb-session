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

    RequestControllerCount,
    RequestControllerData,
    Ack,
    RequestProtocolVersion,
    SetClientName,
    SetServerName,
    SetClientFlags,
    SetServerFlags,

    DeviceListUpdated,
    DetectionStarted,
    DetectionProgressChanged,
    DetectionComplete,
    GetI2cBusInfo,
    GetHidDeviceInfo,
    GetUsbDeviceInfo,
    GetSerialPorts,
    GetUsbSerialPorts,
    RequestRescanDevices,

    RequestProfileList,
    RequestSaveProfile,
    RequestLoadProfile,
    RequestDeleteProfile,
    UploadProfile,
    DownloadProfile,
    GetActiveProfile,
    ActiveProfileChanged,
    ProfileLoaded,
    ProfileAboutToLoad,
    ProfileListUpdated,
    ClearActiveProfile,

    GetPluginList,
    PluginSpecific,
    GetSettings,
    GetSettingsSchema,
    ModifySettings,
    SetSettings,
    SaveSettings,
    ClearLogBuffer,
    GetLogBuffer,
    GetLogLevel,
    SetLogLevel,
    LoggedEntry,

    // LED / mode control
    ResizeZone,
    ClearSegments,
    AddSegment,
    ConfigureZone,
    ConfigureDevice,
    SetHidden,
    UpdateLeds,
    UpdateZoneLeds,
    UpdateSingleLed,
    SetCustomMode,
    UpdateMode,
    SaveMode,
    UpdateZoneMode,
    SetDeviceSpecificConfiguration,
    SetDeviceSpecificZoneConfiguration,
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
}
