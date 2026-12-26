//! Lighting mode descriptor.

use crate::error::ProtocolError;
use crate::protocol::{ByteReader, ByteWriter, Color};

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
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ModeData {
    /// Human-readable mode name (e.g. `"Static"`).
    pub name: String,
    /// Capability bitfield — see [`mode_flag`](crate::consts::mode_flag).
    pub flags: u32,
    /// Minimum speed the mode accepts.
    pub speed_min: u32,
    /// Maximum speed the mode accepts.
    pub speed_max: u32,
    /// Minimum brightness the mode accepts.
    pub brightness_min: u32,
    /// Maximum brightness the mode accepts.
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

        // A descriptor from broken firmware can arrive with inverted
        // min/max ranges. `serialize` would then reject the mode it just
        // parsed, so it can't be sent back — normalize at parse time
        // instead (swap and log) so a round-trip stays possible.
        let (speed_min, speed_max) = if speed_min > speed_max {
            log::warn!("ModeData {:?}: speed_min > speed_max, swapping", name);
            (speed_max, speed_min)
        } else {
            (speed_min, speed_max)
        };
        let (brightness_min, brightness_max) = if brightness_min > brightness_max {
            log::warn!(
                "ModeData {:?}: brightness_min > brightness_max, swapping",
                name
            );
            (brightness_max, brightness_min)
        } else {
            (brightness_min, brightness_max)
        };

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
    /// `speed_min..=speed_max` (or `brightness` outside
    /// `brightness_min..=brightness_max`) — the server would receive
    /// nonsense. This is called by [`serialize`] so every send path is
    /// covered; call it directly if you want to validate before sending.
    ///
    /// Returns `Ok(())` when all values are within their ranges.
    pub fn validate_ranges(&self) -> Result<(), ProtocolError> {
        if !(self.speed_min..=self.speed_max).contains(&self.speed) {
            return Err(ProtocolError::OutOfRange {
                field: "speed",
                value: self.speed,
                min: self.speed_min,
                max: self.speed_max,
            });
        }
        if !(self.brightness_min..=self.brightness_max).contains(&self.brightness) {
            return Err(ProtocolError::OutOfRange {
                field: "brightness",
                value: self.brightness,
                min: self.brightness_min,
                max: self.brightness_max,
            });
        }
        if self.speed_min > self.speed_max {
            return Err(ProtocolError::OutOfRange {
                field: "speed range",
                value: self.speed_min,
                min: 0,
                max: self.speed_max,
            });
        }
        if self.brightness_min > self.brightness_max {
            return Err(ProtocolError::OutOfRange {
                field: "brightness range",
                value: self.brightness_min,
                min: 0,
                max: self.brightness_max,
            });
        }
        Ok(())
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
}
