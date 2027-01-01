//! Lighting mode descriptor.

use crate::error::ProtocolError;
use crate::protocol::{ByteReader, ByteWriter, Color};

/// Smallest a `ModeData` can be on the wire: name string (u16 length +
/// NUL), eleven u32 fields, and the u16 color count. Callers use it to
/// cap mode-list pre-allocation against a lying count — the parse
/// itself still fails on EOF, so this only bounds the wasted
/// reservation.
pub(crate) const MIN_MODE_SIZE: usize = 3 + 11 * 4 + 2;

/// How a mode interprets its color list.
///
/// Values per RGBController API doc.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum ColorMode {
    /// Mode has no configurable colors.
    None,
    /// Per-LED colors, one per LED.
    PerLed,
    /// A fixed list of colors defined by the mode itself.
    ModeSpecific,
    /// Random/cycling color palette.
    Random,
    /// Forward-compatibility.
    Other(u32),
}

impl ColorMode {
    /// Map a raw wire value to a color mode.
    pub const fn from_raw(v: u32) -> Self {
        match v {
            0 => Self::None,
            1 => Self::PerLed,
            2 => Self::ModeSpecific,
            3 => Self::Random,
            other => Self::Other(other),
        }
    }

    /// Raw wire value of this color mode.
    pub const fn as_raw(self) -> u32 {
        match self {
            Self::None => 0,
            Self::PerLed => 1,
            Self::ModeSpecific => 2,
            Self::Random => 3,
            Self::Other(v) => v,
        }
    }
}

/// One lighting mode supported by a controller.
///
/// Field order per Mode Data table in SDK docs (v6 — `mode_value` removed).
///
/// Parsing clamps the *current* `speed`/`brightness` into the advertised
/// range (which may be advertised inverted); the clamped value is what
/// [`serialize`](Self::serialize) sends back. The range bounds themselves
/// are kept exactly as the server reported them.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ModeData {
    /// Human-readable mode name (e.g. `"Static"`).
    pub name: String,
    /// Capability bitfield — see [`mode_flag`](crate::consts::mode_flag).
    pub flags: u32,
    /// Minimum speed the mode accepts.
    ///
    /// May be greater than [`Self::speed_max`]: inverted ranges are a
    /// legitimate convention some controllers use, and the server accepts
    /// values inside either orientation (see [`Self::validate_ranges`]).
    pub speed_min: u32,
    /// Maximum speed the mode accepts. May be less than [`Self::speed_min`]
    /// (inverted range — see [`Self::speed_min`]).
    pub speed_max: u32,
    /// Minimum brightness the mode accepts.
    ///
    /// May be greater than [`Self::brightness_max`] (inverted range — see
    /// [`Self::speed_min`]).
    pub brightness_min: u32,
    /// Maximum brightness the mode accepts. May be less than
    /// [`Self::brightness_min`] (inverted range — see [`Self::speed_min`]).
    pub brightness_max: u32,
    /// Minimum number of colors the mode accepts.
    pub colors_min: u32,
    /// Maximum number of colors the mode accepts.
    pub colors_max: u32,
    /// Current speed value; meaningful when `HAS_SPEED` is set.
    pub speed: u32,
    /// Current brightness value; meaningful when `HAS_BRIGHTNESS` is set.
    pub brightness: u32,
    /// Current direction value.
    pub direction: u32,
    /// How the mode consumes colors.
    pub color_mode: ColorMode,
    /// Mode-specific colors; meaningful when `HAS_MODE_SPECIFIC_COLORS` is set.
    pub colors: Vec<Color>,
}

impl ModeData {
    /// Parse from a Mode Data block.
    pub fn parse(r: &mut ByteReader<'_>) -> Result<Self, ProtocolError> {
        let name = r.read_string()?;
        let flags = r.read_u32()?;
        let speed_min = r.read_u32()?;
        let speed_max = r.read_u32()?;
        let brightness_min = r.read_u32()?;
        let brightness_max = r.read_u32()?;
        let colors_min = r.read_u32()?;
        let colors_max = r.read_u32()?;
        let speed = r.read_u32()?;
        let brightness = r.read_u32()?;
        let direction = r.read_u32()?;
        let color_mode = ColorMode::from_raw(r.read_u32()?);
        let num_colors = r.read_u16()? as usize;
        let mut colors = Vec::with_capacity(num_colors.min(r.remaining() / 4));
        for _ in 0..num_colors {
            colors.push(r.read_u32_color()?);
        }

        // Some controllers advertise inverted ranges (min > max) — a
        // legitimate convention their plugins use, and the OpenRGB server's
        // own UpdateMode validation accepts values inside either orientation.
        // The raw values are kept as-is so a round-trip sends back exactly
        // what the server reported; only the *current* value is clamped into
        // the (sorted) range, and a clamp that actually changes something is
        // observable via a warning.
        let (speed_lo, speed_hi) = (speed_min.min(speed_max), speed_min.max(speed_max));
        if speed < speed_lo || speed > speed_hi {
            log::warn!("ModeData {name:?}: speed {speed} outside range, clamping");
        }
        let speed = speed.clamp(speed_lo, speed_hi);
        let (bright_lo, bright_hi) = (
            brightness_min.min(brightness_max),
            brightness_min.max(brightness_max),
        );
        if brightness < bright_lo || brightness > bright_hi {
            log::warn!("ModeData {name:?}: brightness {brightness} outside range, clamping");
        }
        let brightness = brightness.clamp(bright_lo, bright_hi);

        Ok(Self {
            name,
            flags,
            speed_min,
            speed_max,
            brightness_min,
            brightness_max,
            colors_min,
            colors_max,
            speed,
            brightness,
            direction,
            color_mode,
            colors,
        })
    }

    /// Check that the mutable `speed`/`brightness` fields stay inside the
    /// mode's advertised ranges.
    ///
    /// `ModeData`'s fields are public, so callers can put `speed` outside
    /// the mode's range (or `brightness` outside it) — the server would
    /// receive nonsense. This is called by [`Self::serialize`] so every send
    /// path is covered; call it directly if you want to validate before
    /// sending.
    ///
    /// Ranges may be advertised inverted (`min > max`); values inside either
    /// orientation are valid, mirroring the OpenRGB server's own validation.
    ///
    /// Returns `Ok(())` when all values are within their ranges.
    pub fn validate_ranges(&self) -> Result<(), ProtocolError> {
        if !Self::value_in_range(self.speed, self.speed_min, self.speed_max) {
            return Err(ProtocolError::OutOfRange {
                field: "speed",
                value: self.speed,
                min: self.speed_min,
                max: self.speed_max,
            });
        }
        if !Self::value_in_range(self.brightness, self.brightness_min, self.brightness_max) {
            return Err(ProtocolError::OutOfRange {
                field: "brightness",
                value: self.brightness,
                min: self.brightness_min,
                max: self.brightness_max,
            });
        }
        Ok(())
    }

    /// Whether `value` lies inside a `min..=max` range that may be
    /// advertised inverted (`min > max`).
    fn value_in_range(value: u32, min: u32, max: u32) -> bool {
        if min <= max {
            (min..=max).contains(&value)
        } else {
            (max..=min).contains(&value)
        }
    }

    /// Serialize into a writer, matching the wire field order.
    ///
    /// Validates [`speed`/`brightness` ranges](Self::validate_ranges)
    /// first, so out-of-range values never reach the server.
    pub fn serialize(&self, w: &mut ByteWriter) -> Result<(), ProtocolError> {
        self.validate_ranges()?;
        w.write_string(&self.name)?;
        w.write_u32(self.flags);
        w.write_u32(self.speed_min);
        w.write_u32(self.speed_max);
        w.write_u32(self.brightness_min);
        w.write_u32(self.brightness_max);
        w.write_u32(self.colors_min);
        w.write_u32(self.colors_max);
        w.write_u32(self.speed);
        w.write_u32(self.brightness);
        w.write_u32(self.direction);
        w.write_u32(self.color_mode.as_raw());
        w.write_u16_count(self.colors.len())?;
        for c in &self.colors {
            w.write_u32_color(*c);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let mode = ModeData {
            name: "Static".into(),
            flags: 0b1010,
            speed_min: 0,
            speed_max: 100,
            brightness_min: 0,
            brightness_max: 100,
            colors_min: 1,
            colors_max: 1,
            speed: 50,
            brightness: 75,
            direction: 0,
            color_mode: ColorMode::PerLed,
            colors: vec![Color::new(255, 0, 0), Color::new(0, 255, 0)],
        };
        let mut w = ByteWriter::new();
        mode.serialize(&mut w).unwrap();
        let bytes = w.into_bytes();
        let mut r = ByteReader::new(&bytes);
        let parsed = ModeData::parse(&mut r).unwrap();
        assert!(r.is_empty());
        assert_eq!(mode, parsed);
    }

    #[test]
    fn color_mode_roundtrip() {
        for (raw, expected) in [
            (0u32, ColorMode::None),
            (1, ColorMode::PerLed),
            (2, ColorMode::ModeSpecific),
            (3, ColorMode::Random),
            (42, ColorMode::Other(42)),
        ] {
            assert_eq!(ColorMode::from_raw(raw), expected);
            assert_eq!(expected.as_raw(), raw);
        }
    }

    /// A descriptor with inverted min/max ranges (a legitimate convention
    /// some controllers use) must keep its raw ranges through parse, and
    /// out-of-range current values must be clamped into the sorted range so
    /// serialize() of the parsed mode cannot fail.
    #[test]
    fn inverted_ranges_preserved_at_parse() {
        // Inverted speed range (100 > 0) and brightness out of range.
        let mode = ModeData {
            name: "Inverted".into(),
            flags: 0,
            speed_min: 100,
            speed_max: 0,
            brightness_min: 200,
            brightness_max: 0,
            colors_min: 0,
            colors_max: 0,
            speed: 500, // outside any sane range
            brightness: 999,
            direction: 0,
            color_mode: ColorMode::None,
            colors: vec![],
        };
        let mut w = ByteWriter::new();
        mode.serialize(&mut w).unwrap_err(); // raw struct still invalid
        let bytes = {
            // serialize the *parsed* form instead: build wire bytes manually
            let mut w = ByteWriter::new();
            w.write_string("Inverted").unwrap();
            w.write_u32(0); // flags
            w.write_u32(100); // speed_min
            w.write_u32(0); // speed_max (inverted)
            w.write_u32(200); // brightness_min
            w.write_u32(0); // brightness_max (inverted)
            w.write_u32(0); // colors_min
            w.write_u32(0); // colors_max
            w.write_u32(500); // speed (out of range)
            w.write_u32(999); // brightness (out of range)
            w.write_u32(0); // direction
            w.write_u32(0); // color_mode None
            w.write_u16(0); // no colors
            w.into_bytes()
        };
        let mut r = ByteReader::new(&bytes);
        let parsed = ModeData::parse(&mut r).unwrap();
        // Ranges are kept exactly as advertised — swapping them would make
        // the descriptor fail the server's equality checks on UpdateMode.
        assert_eq!(parsed.speed_min, 100);
        assert_eq!(parsed.speed_max, 0);
        assert_eq!(parsed.brightness_min, 200);
        assert_eq!(parsed.brightness_max, 0);
        // Current values clamped into the sorted ranges.
        assert!(parsed.speed <= 100);
        assert!(parsed.brightness <= 200);
        // Round-trip must now succeed.
        let mut w = ByteWriter::new();
        parsed.serialize(&mut w).unwrap();
    }

    /// validate_ranges accepts inverted ranges with values inside either
    /// orientation, and rejects values outside.
    #[test]
    fn validate_ranges_handles_inverted_ranges() {
        let mut mode = ModeData {
            name: "Inverted".into(),
            flags: 0,
            speed_min: 100,
            speed_max: 0,
            brightness_min: 0,
            brightness_max: 100,
            colors_min: 0,
            colors_max: 0,
            speed: 50, // inside 0..=100 despite the inversion
            brightness: 50,
            direction: 0,
            color_mode: ColorMode::None,
            colors: vec![],
        };
        mode.validate_ranges().unwrap();

        mode.speed = 150; // outside 0..=100
        let err = mode.validate_ranges().unwrap_err();
        match err {
            ProtocolError::OutOfRange { field, .. } => {
                assert_eq!(field, "speed");
            }
            other => panic!("expected OutOfRange, got {other:?}"),
        }
    }

    /// The serde JSON shape is part of the public contract — downstream
    /// consumers persist and cache `ModeData`. Pin the field names, the
    /// snake_case `color_mode` spelling and the colors encoding, and
    /// round-trip both the empty and non-empty color cases.
    #[cfg(feature = "serde")]
    mod serde_roundtrip {
        use super::*;

        fn sample(colors: Vec<Color>) -> ModeData {
            ModeData {
                name: "Static".into(),
                flags: 4096,
                speed_min: 0,
                speed_max: 100,
                brightness_min: 0,
                brightness_max: 100,
                colors_min: 1,
                colors_max: 3,
                speed: 50,
                brightness: 75,
                direction: 1,
                color_mode: ColorMode::PerLed,
                colors,
            }
        }

        #[test]
        fn pins_json_shape_and_roundtrips_colors() {
            let mode = sample(vec![Color::new(255, 0, 0), Color::new(0, 255, 0)]);
            let json = serde_json::to_string(&mode).unwrap();
            // Field order follows the struct declaration; `color_mode`
            // snake_case; colors are `{r, g, b}` objects.
            assert_eq!(
                json,
                r#"{"name":"Static","flags":4096,"speed_min":0,"speed_max":100,"brightness_min":0,"brightness_max":100,"colors_min":1,"colors_max":3,"speed":50,"brightness":75,"direction":1,"color_mode":"per_led","colors":[{"r":255,"g":0,"b":0},{"r":0,"g":255,"b":0}]}"#
            );
            let back: ModeData = serde_json::from_str(&json).unwrap();
            assert_eq!(back, mode);
        }

        #[test]
        fn empty_colors_encode_as_empty_array() {
            let mode = sample(vec![]);
            let json = serde_json::to_string(&mode).unwrap();
            assert!(
                json.contains(r#""colors":[]"#),
                "expected empty colors array, got {json}"
            );
            let back: ModeData = serde_json::from_str(&json).unwrap();
            assert_eq!(back, mode);
        }

        #[test]
        fn color_mode_variants_roundtrip() {
            for color_mode in [
                ColorMode::None,
                ColorMode::PerLed,
                ColorMode::ModeSpecific,
                ColorMode::Random,
                ColorMode::Other(42),
            ] {
                let mut mode = sample(vec![]);
                mode.color_mode = color_mode;
                let json = serde_json::to_string(&mode).unwrap();
                let back: ModeData = serde_json::from_str(&json).unwrap();
                assert_eq!(back.color_mode, color_mode, "via {json}");
            }
        }
    }
}
