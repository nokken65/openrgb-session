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

/// Single source of truth for the variant ↔ wire-value correspondence:
/// both lookup tables and the exhaustive test list are generated from
/// this one list, so they cannot drift apart. Values transcribed from
/// the `NET_PACKET_ID_*` constants in the OpenRGB SDK
/// (`NetworkProtocol.h`).
macro_rules! packet_ids {
    ($($variant:ident = $raw:expr;)*) => {
        impl PacketId {
            /// Map a raw wire value to a known packet ID, or `None` if unknown.
            pub fn from_raw(v: u32) -> Option<Self> {
                match v {
                    $($raw => Some(Self::$variant),)*
                    _ => None,
                }
            }

            /// Raw wire value of this packet ID.
            pub const fn as_raw(self) -> u32 {
                match self {
                    $(Self::$variant => $raw,)*
                    Self::Unknown(v) => v,
                }
            }

            /// Every known packet ID (excluding [`Unknown`](Self::Unknown)).
            ///
            /// Generated from the same list as the lookup tables; the
            /// exhaustive round-trip and duplicate tests iterate it.
            #[cfg(test)]
            pub(crate) const ALL_KNOWN: &'static [Self] = &[$(Self::$variant,)*];
        }
    };
}

packet_ids! {
    RequestControllerCount = 0;
    RequestControllerData = 1;
    Ack = 10;
    RequestProtocolVersion = 40;
    SetClientName = 50;
    SetServerName = 51;
    SetClientFlags = 52;
    SetServerFlags = 53;
    DeviceListUpdated = 100;
    DetectionStarted = 101;
    DetectionProgressChanged = 102;
    DetectionComplete = 103;
    GetI2cBusInfo = 120;
    GetHidDeviceInfo = 121;
    GetUsbDeviceInfo = 122;
    GetSerialPorts = 123;
    GetUsbSerialPorts = 124;
    RequestRescanDevices = 140;
    RequestProfileList = 150;
    RequestSaveProfile = 151;
    RequestLoadProfile = 152;
    RequestDeleteProfile = 153;
    UploadProfile = 154;
    DownloadProfile = 155;
    GetActiveProfile = 156;
    ActiveProfileChanged = 157;
    ProfileLoaded = 158;
    ProfileAboutToLoad = 159;
    ProfileListUpdated = 160;
    ClearActiveProfile = 161;
    GetPluginList = 200;
    PluginSpecific = 201;
    GetSettings = 250;
    GetSettingsSchema = 251;
    ModifySettings = 252;
    SetSettings = 253;
    SaveSettings = 254;
    ClearLogBuffer = 300;
    GetLogBuffer = 301;
    GetLogLevel = 302;
    SetLogLevel = 303;
    LoggedEntry = 304;
    ResizeZone = 1000;
    ClearSegments = 1001;
    AddSegment = 1002;
    ConfigureZone = 1003;
    ConfigureDevice = 1004;
    SetHidden = 1005;
    UpdateLeds = 1050;
    UpdateZoneLeds = 1051;
    UpdateSingleLed = 1052;
    SetCustomMode = 1100;
    UpdateMode = 1101;
    SaveMode = 1102;
    UpdateZoneMode = 1103;
    SetDeviceSpecificConfiguration = 1130;
    SetDeviceSpecificZoneConfiguration = 1131;
    SignalUpdate = 1150;
}

impl PacketId {
    /// Whether the server expects the client to answer this packet with an
    /// [`Ack`](Self::Ack) **when it arrives as an inbound frame**.
    ///
    /// This is the auto-ACK table: OpenRGB blocks profile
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

    /// Every known ID round-trips through both tables, and no two IDs
    /// share a wire value. `ALL_KNOWN` and the tables come from the same
    /// macro list, so this mainly guards the wire values themselves.
    #[test]
    fn all_known_ids_roundtrip_without_duplicates() {
        let mut seen = std::collections::HashSet::new();
        for &id in PacketId::ALL_KNOWN {
            assert_eq!(PacketId::from_raw(id.as_raw()), Some(id), "{id:?}");
            assert!(
                seen.insert(id.as_raw()),
                "duplicate wire value {} for {id:?}",
                id.as_raw()
            );
        }
    }

    /// Wire values pinned to the `NET_PACKET_ID_*` constants of the
    /// OpenRGB SDK (`NetworkProtocol.h`, cross-checked against the
    /// release_1.1 tag). A typo in the table list fails here rather
    /// than silently talking the wrong numbers on the wire.
    #[test]
    fn wire_values_match_openrgb_sdk() {
        let golden: &[(PacketId, u32)] = &[
            (PacketId::RequestControllerCount, 0),
            (PacketId::RequestControllerData, 1),
            (PacketId::Ack, 10),
            (PacketId::RequestProtocolVersion, 40),
            (PacketId::SetClientName, 50),
            (PacketId::SetServerName, 51),
            (PacketId::SetClientFlags, 52),
            (PacketId::SetServerFlags, 53),
            (PacketId::DeviceListUpdated, 100),
            (PacketId::DetectionStarted, 101),
            (PacketId::DetectionProgressChanged, 102),
            (PacketId::DetectionComplete, 103),
            (PacketId::GetI2cBusInfo, 120),
            (PacketId::GetHidDeviceInfo, 121),
            (PacketId::GetUsbDeviceInfo, 122),
            (PacketId::GetSerialPorts, 123),
            (PacketId::GetUsbSerialPorts, 124),
            (PacketId::RequestRescanDevices, 140),
            (PacketId::RequestProfileList, 150),
            (PacketId::RequestSaveProfile, 151),
            (PacketId::RequestLoadProfile, 152),
            (PacketId::RequestDeleteProfile, 153),
            (PacketId::UploadProfile, 154),
            (PacketId::DownloadProfile, 155),
            (PacketId::GetActiveProfile, 156),
            (PacketId::ActiveProfileChanged, 157),
            (PacketId::ProfileLoaded, 158),
            (PacketId::ProfileAboutToLoad, 159),
            (PacketId::ProfileListUpdated, 160),
            (PacketId::ClearActiveProfile, 161),
            (PacketId::GetPluginList, 200),
            (PacketId::PluginSpecific, 201),
            (PacketId::GetSettings, 250),
            (PacketId::GetSettingsSchema, 251),
            (PacketId::ModifySettings, 252),
            (PacketId::SetSettings, 253),
            (PacketId::SaveSettings, 254),
            (PacketId::ClearLogBuffer, 300),
            (PacketId::GetLogBuffer, 301),
            (PacketId::GetLogLevel, 302),
            (PacketId::SetLogLevel, 303),
            (PacketId::LoggedEntry, 304),
            (PacketId::ResizeZone, 1000),
            (PacketId::ClearSegments, 1001),
            (PacketId::AddSegment, 1002),
            (PacketId::ConfigureZone, 1003),
            (PacketId::ConfigureDevice, 1004),
            (PacketId::SetHidden, 1005),
            (PacketId::UpdateLeds, 1050),
            (PacketId::UpdateZoneLeds, 1051),
            (PacketId::UpdateSingleLed, 1052),
            (PacketId::SetCustomMode, 1100),
            (PacketId::UpdateMode, 1101),
            (PacketId::SaveMode, 1102),
            (PacketId::UpdateZoneMode, 1103),
            (PacketId::SetDeviceSpecificConfiguration, 1130),
            (PacketId::SetDeviceSpecificZoneConfiguration, 1131),
            (PacketId::SignalUpdate, 1150),
        ];
        assert_eq!(golden.len(), PacketId::ALL_KNOWN.len());
        for &(id, raw) in golden {
            assert_eq!(id.as_raw(), raw, "{id:?}");
            assert_eq!(PacketId::from_raw(raw), Some(id), "{id:?}");
        }
    }

    #[test]
    fn unknown_variant_roundtrips() {
        let id = PacketId::Unknown(12345);
        assert_eq!(id.as_raw(), 12345);
        // `from_raw` only knows the official IDs.
        assert_eq!(PacketId::from_raw(12345), None);
    }

    /// The auto-ACK table — exactly the packets the server blocks on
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

    /// Cache-mutating packets (structure changes) vs LED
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
