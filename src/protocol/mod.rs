//! Wire-level protocol types for OpenRGB v6.

pub mod color;
pub mod header;
pub mod packet_id;
pub mod packets;
pub mod reader;
pub mod writer;

pub use header::{Header, HEADER_SIZE, MAX_PACKET_SIZE};
pub use packet_id::PacketId;
pub use packets::{
    ColorMode, ControllerData, ControllerList, LedData, MatrixMap, ModeData, SaveMode, UpdateLeds,
    UpdateMode, UpdateSingleLed, UpdateZoneLeds, UpdateZoneMode, ZoneData, ZoneSegment, ZoneType,
};
pub use color::Color;
pub use reader::ByteReader;
pub use writer::ByteWriter;

/// Unique device identifier in protocol v6.
///
/// In v4/v5, devices were addressed by array index (0, 1, 2…). In v6 they
/// have a stable 32-bit ID that survives device list reordering (e.g. when
/// a USB device is plugged in or unplugged). Using a newtype makes it
/// impossible to accidentally mix up an index and an ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct DeviceId(pub u32);

impl DeviceId {
    /// Wrap a raw u32 into a `DeviceId`.
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    /// Unwrap into the raw u32 value (as it appears on the wire).
    pub const fn raw(self) -> u32 {
        self.0
    }
}

/// Plugin index in the `GetPluginList` response.
///
/// `PluginSpecific` packets are addressed by putting this index in the
/// packet's device-ID field. Like [`DeviceId`], it's a newtype so a raw
/// device ID can't be passed where a plugin index is expected (and vice
/// versa).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct PluginIndex(pub u32);

impl PluginIndex {
    /// Wrap a raw u32 into a `PluginIndex`.
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    /// Unwrap into the raw u32 value (as it appears on the wire).
    pub const fn raw(self) -> u32 {
        self.0
    }
}

impl core::fmt::Display for PluginIndex {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.0.fmt(f)
    }
}
