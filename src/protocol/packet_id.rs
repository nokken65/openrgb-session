// OpenRGB v6 packet IDs.

#[non_exhaustive]
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PacketId {
    RequestControllerCount = 0,
    RequestControllerData = 1,
    Ack = 10,
    RequestProtocolVersion = 40,
    SetClientName = 50,
    SetServerName = 51,
    SetClientFlags = 52,
    SetServerFlags = 53,

    DeviceListUpdated = 100,
    DetectionStarted = 101,
    DetectionProgressChanged = 102,
    DetectionComplete = 103,
    GetI2cBusInfo = 120,
    GetHidDeviceInfo = 121,
    GetUsbDeviceInfo = 122,
    GetSerialPorts = 123,
    GetUsbSerialPorts = 124,
    RequestRescanDevices = 140,

    RequestProfileList = 150,
    RequestSaveProfile = 151,
    RequestLoadProfile = 152,
    RequestDeleteProfile = 153,
    UploadProfile = 154,
    DownloadProfile = 155,
    GetActiveProfile = 156,
    ActiveProfileChanged = 157,
    ProfileLoaded = 158,
    ProfileAboutToLoad = 159,
    ProfileListUpdated = 160,
    ClearActiveProfile = 161,

    GetPluginList = 200,
    PluginSpecific = 201,
    GetSettings = 250,
    GetSettingsSchema = 251,
    ModifySettings = 252,
    SetSettings = 253,
    SaveSettings = 254,
    ClearLogBuffer = 300,
    GetLogBuffer = 301,
    GetLogLevel = 302,
    SetLogLevel = 303,
    LoggedEntry = 304,

    // LED / mode control
    ResizeZone = 1000,
    ClearSegments = 1001,
    AddSegment = 1002,
    ConfigureZone = 1003,
    ConfigureDevice = 1004,
    SetHidden = 1005,
    UpdateLeds = 1050,
    UpdateZoneLeds = 1051,
    UpdateSingleLed = 1052,
    SetCustomMode = 1100,
    UpdateMode = 1101,
    SaveMode = 1102,
    UpdateZoneMode = 1103,
    SetDeviceSpecificConfiguration = 1130,
    SetDeviceSpecificZoneConfiguration = 1131,
    SignalUpdate = 1150,
}

impl PacketId {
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

    pub const fn as_raw(self) -> u32 {
        self as u32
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
}
