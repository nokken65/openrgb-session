//! Protocol constants from the RGBController API and SDK docs.
//!
//! Organized by field: `device_type::KEYBOARD`, `mode_flag::HAS_SPEED`,
//! `controller_flag::HIDDEN`, etc.
//!
//! See SDK doc for full descriptions.

/// RGBController `type` field values (device types).
///
/// Prefer the typed [`DeviceType`](crate::DeviceType) enum for new code —
/// it rejects out-of-range values at construction instead of letting
/// `find_by_type(999)` compile. These raw constants stay for wire-level
/// comparisons and backwards compatibility.
pub mod device_type {
    pub const MOTHERBOARD: i32 = 0;
    pub const DRAM: i32 = 1;
    pub const GPU: i32 = 2;
    pub const COOLER: i32 = 3;
    pub const LED_STRIP: i32 = 4;
    pub const KEYBOARD: i32 = 5;
    pub const MOUSE: i32 = 6;
    pub const MOUSEMAT: i32 = 7;
    pub const HEADSET: i32 = 8;
    pub const HEADSET_STAND: i32 = 9;
    pub const GAMEPAD: i32 = 10;
    pub const LIGHT: i32 = 11;
    pub const SPEAKER: i32 = 12;
    pub const VIRTUAL: i32 = 13;
    pub const STORAGE: i32 = 14;
    pub const CASE: i32 = 15;
    pub const MICROPHONE: i32 = 16;
    pub const ACCESSORY: i32 = 17;
    pub const KEYPAD: i32 = 18;
    pub const LAPTOP: i32 = 19;
    pub const MONITOR: i32 = 20;
    pub const UNKNOWN: i32 = 21;
}

/// Typed RGBController device type.
///
/// Covers every value defined by the RGBController API (0–21). Values
/// outside that range — which OpenRGB itself may emit for plugins —
/// are preserved as [`DeviceType::Unknown`] by
/// [`From<i32>`](std::convert::From) rather than being silently
/// coerced, and [`DeviceType::as_raw`] round-trips the original.
///
/// # Example
///
/// ```
/// use openrgb_rs_helper::DeviceType;
/// assert_eq!(DeviceType::from(5), DeviceType::Keyboard);
/// assert_eq!(DeviceType::Keyboard.as_raw(), 5);
/// assert!(matches!(DeviceType::from(999), DeviceType::Unknown(999)));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum DeviceType {
    /// Motherboard (`0`).
    Motherboard,
    /// DRAM (`1`).
    Dram,
    /// GPU (`2`).
    Gpu,
    /// Cooler / AIO (`3`).
    Cooler,
    /// LED strip (`4`).
    LedStrip,
    /// Keyboard (`5`).
    Keyboard,
    /// Mouse (`6`).
    Mouse,
    /// Mousemat (`7`).
    Mousemat,
    /// Headset (`8`).
    Headset,
    /// Headset stand (`9`).
    HeadsetStand,
    /// Gamepad (`10`).
    Gamepad,
    /// Light (`11`).
    Light,
    /// Speaker (`12`).
    Speaker,
    /// Virtual device (`13`).
    Virtual,
    /// Storage (`14`).
    Storage,
    /// Case (`15`).
    Case,
    /// Microphone (`16`).
    Microphone,
    /// Accessory (`17`).
    Accessory,
    /// Keypad (`18`).
    Keypad,
    /// Laptop (`19`).
    Laptop,
    /// Monitor (`20`).
    Monitor,
    /// Unknown (`21`).
    UnknownType,
    /// A value outside the documented 0–21 range, kept verbatim.
    ///
    /// Carries the original `i32` so [`as_raw`](Self::as_raw) round-trips.
    Unknown(i32),
}

impl DeviceType {
    /// The raw wire value for this type.
    pub const fn as_raw(self) -> i32 {
        match self {
            Self::Motherboard => 0,
            Self::Dram => 1,
            Self::Gpu => 2,
            Self::Cooler => 3,
            Self::LedStrip => 4,
            Self::Keyboard => 5,
            Self::Mouse => 6,
            Self::Mousemat => 7,
            Self::Headset => 8,
            Self::HeadsetStand => 9,
            Self::Gamepad => 10,
            Self::Light => 11,
            Self::Speaker => 12,
            Self::Virtual => 13,
            Self::Storage => 14,
            Self::Case => 15,
            Self::Microphone => 16,
            Self::Accessory => 17,
            Self::Keypad => 18,
            Self::Laptop => 19,
            Self::Monitor => 20,
            Self::UnknownType => 21,
            Self::Unknown(v) => v,
        }
    }

    /// Human-readable name (as used by OpenRGB's UI).
    pub const fn name(self) -> &'static str {
        match self {
            Self::Motherboard => "Motherboard",
            Self::Dram => "DRAM",
            Self::Gpu => "GPU",
            Self::Cooler => "Cooler",
            Self::LedStrip => "LED Strip",
            Self::Keyboard => "Keyboard",
            Self::Mouse => "Mouse",
            Self::Mousemat => "Mousemat",
            Self::Headset => "Headset",
            Self::HeadsetStand => "Headset Stand",
            Self::Gamepad => "Gamepad",
            Self::Light => "Light",
            Self::Speaker => "Speaker",
            Self::Virtual => "Virtual",
            Self::Storage => "Storage",
            Self::Case => "Case",
            Self::Microphone => "Microphone",
            Self::Accessory => "Accessory",
            Self::Keypad => "Keypad",
            Self::Laptop => "Laptop",
            Self::Monitor => "Monitor",
            Self::UnknownType | Self::Unknown(_) => "Unknown",
        }
    }
}

impl From<i32> for DeviceType {
    fn from(v: i32) -> Self {
        match v {
            0 => Self::Motherboard,
            1 => Self::Dram,
            2 => Self::Gpu,
            3 => Self::Cooler,
            4 => Self::LedStrip,
            5 => Self::Keyboard,
            6 => Self::Mouse,
            7 => Self::Mousemat,
            8 => Self::Headset,
            9 => Self::HeadsetStand,
            10 => Self::Gamepad,
            11 => Self::Light,
            12 => Self::Speaker,
            13 => Self::Virtual,
            14 => Self::Storage,
            15 => Self::Case,
            16 => Self::Microphone,
            17 => Self::Accessory,
            18 => Self::Keypad,
            19 => Self::Laptop,
            20 => Self::Monitor,
            21 => Self::UnknownType,
            other => Self::Unknown(other),
        }
    }
}

impl From<DeviceType> for i32 {
    fn from(t: DeviceType) -> Self {
        t.as_raw()
    }
}

/// Mode capability flags (bitfield in `ModeData.flags`).
pub mod mode_flag {
    pub const HAS_SPEED: u32 = 1 << 0;
    pub const HAS_DIRECTION_LR: u32 = 1 << 1;
    pub const HAS_DIRECTION_UD: u32 = 1 << 2;
    pub const HAS_DIRECTION_HV: u32 = 1 << 3;
    pub const HAS_BRIGHTNESS: u32 = 1 << 4;
    pub const HAS_PER_LED_COLORS: u32 = 1 << 5;
    pub const HAS_MODE_SPECIFIC_COLORS: u32 = 1 << 6;
    pub const HAS_RANDOM_COLOR: u32 = 1 << 7;
    pub const CAN_SAVE: u32 = 1 << 8;
    pub const AUTO_SAVES: u32 = 1 << 9;
    pub const REQUIRES_ENTIRE_DEVICE: u32 = 1 << 10;
}

/// Controller flags (bitfield in `ControllerData.flags`).
pub mod controller_flag {
    pub const LOCAL: u32 = 1 << 0;
    pub const REMOTE: u32 = 1 << 1;
    pub const VIRTUAL: u32 = 1 << 2;
    pub const HIDDEN: u32 = 1 << 3;
    pub const RESET_BEFORE_UPDATE: u32 = 1 << 8;
    pub const MANUALLY_CONFIGURABLE_NAME: u32 = 1 << 16;
    pub const MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC: u32 = 1 << 17;
    pub const MANUALLY_CONFIGURED_NAME: u32 = 1 << 24;
    pub const MANUALLY_CONFIGURED_DEVICE_SPECIFIC: u32 = 1 << 25;
}

/// Zone flags (bitfield in `ZoneData.flags`).
pub mod zone_flag {
    pub const MANUALLY_CONFIGURABLE_SIZE_EFFECTS_ONLY: u32 = 1 << 0;
    pub const MANUALLY_CONFIGURABLE_SIZE: u32 = 1 << 1;
    pub const MANUALLY_CONFIGURABLE_NAME: u32 = 1 << 2;
    pub const MANUALLY_CONFIGURABLE_TYPE: u32 = 1 << 3;
    pub const MANUALLY_CONFIGURABLE_MATRIX_MAP: u32 = 1 << 4;
    pub const MANUALLY_CONFIGURABLE_SEGMENTS: u32 = 1 << 5;
    pub const MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC: u32 = 1 << 6;
    pub const MANUALLY_CONFIGURED_SIZE: u32 = 1 << 12;
    pub const MANUALLY_CONFIGURED_NAME: u32 = 1 << 13;
    pub const MANUALLY_CONFIGURED_TYPE: u32 = 1 << 14;
    pub const MANUALLY_CONFIGURED_MATRIX_MAP: u32 = 1 << 15;
    pub const MANUALLY_CONFIGURED_SEGMENTS: u32 = 1 << 16;
    pub const MANUALLY_CONFIGURED_DEVICE_SPECIFIC: u32 = 1 << 17;
    pub const GEOMETRY_MAY_CHANGE: u32 = 1 << 24;
}

/// Segment flags (bitfield in `ZoneSegment.flags`).
pub mod segment_flag {
    pub const GROUP_START: u32 = 1 << 0;
    pub const GROUP_MEMBER: u32 = 1 << 1;
}

/// Client flags (bitfield in `SetClientFlags` packet, ID 52).
pub mod client_flag {
    pub const SUPPORTS_RGBCONTROLLER: u32 = 1 << 0;
    pub const SUPPORTS_LOGMANAGER: u32 = 1 << 1;
    pub const SUPPORTS_PROFILEMANAGER: u32 = 1 << 2;
    pub const SUPPORTS_PLUGINMANAGER: u32 = 1 << 3;
    pub const SUPPORTS_SETTINGSMANAGER: u32 = 1 << 4;
    pub const REQUEST_LOCAL_CLIENT: u32 = 1 << 16;
}

/// Server flags (bitfield in `SetServerFlags` packet, ID 53).
pub mod server_flag {
    pub const SUPPORTS_RGBCONTROLLER: u32 = 1 << 0;
    pub const SUPPORTS_LOGMANAGER: u32 = 1 << 1;
    pub const SUPPORTS_PROFILEMANAGER: u32 = 1 << 2;
    pub const SUPPORTS_PLUGINMANAGER: u32 = 1 << 3;
    pub const SUPPORTS_SETTINGSMANAGER: u32 = 1 << 4;
    pub const SUPPORTS_DETECTION: u32 = 1 << 5;
    pub const SUPPORTS_DEVICE_INFO: u32 = 1 << 6;
    pub const LOCAL_CLIENT: u32 = 1 << 16;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_type_roundtrips() {
        for raw in 0..=21 {
            let t = DeviceType::from(raw);
            assert_eq!(t.as_raw(), raw, "mismatch for {raw}");
        }
        // Out-of-range values are preserved, not coerced.
        assert_eq!(DeviceType::from(999), DeviceType::Unknown(999));
        assert_eq!(DeviceType::from(-1).as_raw(), -1);
    }

    #[test]
    fn device_type_i32_into() {
        assert_eq!(i32::from(DeviceType::Keyboard), 5);
        assert_eq!(i32::from(DeviceType::Unknown(42)), 42);
    }

    #[test]
    fn no_duplicate_bit_positions_in_flags() {
        // Sanity check: within each flag module, all bits should be distinct.
        // (We can't check cross-module because they're separate namespaces.)
        fn distinct(bits: &[u32]) {
            let mut seen = std::collections::HashSet::new();
            for &b in bits {
                assert!(seen.insert(b), "duplicate bit value: {b:#x}");
            }
        }

        distinct(&[
            mode_flag::HAS_SPEED,
            mode_flag::HAS_DIRECTION_LR,
            mode_flag::HAS_DIRECTION_UD,
            mode_flag::HAS_DIRECTION_HV,
            mode_flag::HAS_BRIGHTNESS,
            mode_flag::HAS_PER_LED_COLORS,
            mode_flag::HAS_MODE_SPECIFIC_COLORS,
            mode_flag::HAS_RANDOM_COLOR,
            mode_flag::CAN_SAVE,
            mode_flag::AUTO_SAVES,
            mode_flag::REQUIRES_ENTIRE_DEVICE,
        ]);

        distinct(&[
            controller_flag::LOCAL,
            controller_flag::REMOTE,
            controller_flag::VIRTUAL,
            controller_flag::HIDDEN,
            controller_flag::RESET_BEFORE_UPDATE,
            controller_flag::MANUALLY_CONFIGURABLE_NAME,
            controller_flag::MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC,
            controller_flag::MANUALLY_CONFIGURED_NAME,
            controller_flag::MANUALLY_CONFIGURED_DEVICE_SPECIFIC,
        ]);

        distinct(&[
            zone_flag::MANUALLY_CONFIGURABLE_SIZE_EFFECTS_ONLY,
            zone_flag::MANUALLY_CONFIGURABLE_SIZE,
            zone_flag::MANUALLY_CONFIGURABLE_NAME,
            zone_flag::MANUALLY_CONFIGURABLE_TYPE,
            zone_flag::MANUALLY_CONFIGURABLE_MATRIX_MAP,
            zone_flag::MANUALLY_CONFIGURABLE_SEGMENTS,
            zone_flag::MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC,
            zone_flag::MANUALLY_CONFIGURED_SIZE,
            zone_flag::MANUALLY_CONFIGURED_NAME,
            zone_flag::MANUALLY_CONFIGURED_TYPE,
            zone_flag::MANUALLY_CONFIGURED_MATRIX_MAP,
            zone_flag::MANUALLY_CONFIGURED_SEGMENTS,
            zone_flag::MANUALLY_CONFIGURED_DEVICE_SPECIFIC,
            zone_flag::GEOMETRY_MAY_CHANGE,
        ]);
    }
}
