//! Wire-level protocol types for OpenRGB v6.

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
pub use reader::ByteReader;
pub use writer::ByteWriter;

/// An RGB color.
///
/// On the wire, colors are 4 bytes: `[r, g, b, 0]`. The trailing zero is
/// padding OpenRGB includes for historical reasons (aligned to u32).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Color {
    /// Red channel (0–255).
    pub r: u8,
    /// Green channel (0–255).
    pub g: u8,
    /// Blue channel (0–255).
    pub b: u8,
}

impl Color {
    /// Create a color from 8-bit RGB channels.
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }
}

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
