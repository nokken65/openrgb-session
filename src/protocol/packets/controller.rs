//! Full controller descriptor — the payload of `RequestControllerData`.

use crate::error::ProtocolError;
use crate::protocol::{ByteReader, ByteWriter, Color};

use super::led::LedData;
use super::mode::ModeData;
use super::zone::ZoneData;

/// Everything a controller advertises about itself.
///
/// Field order and types follow the "Device Data" table in the SDK docs.
/// `data_size` is handled inside `parse`/`serialize` and is **not** stored
/// as a field — it's auto-computed on serialize.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ControllerData {
    /// Raw device type value — see [`device_type`](crate::consts::device_type).
    pub device_type: i32,
    /// Human-readable device name.
    pub name: String,
    /// Vendor name.
    pub vendor: String,
    /// Device description.
    pub description: String,
    /// Firmware / hardware version string.
    pub version: String,
    /// Device serial number (may be empty).
    pub serial: String,
    /// Physical location (e.g. motherboard sensor location).
    pub location: String,
    /// Index of the active mode, or `-1` for custom mode.
    pub active_mode: i32,
    /// Modes the device supports.
    pub modes: Vec<ModeData>,
    /// LED zones on the device.
    pub zones: Vec<ZoneData>,
    /// Individual LED descriptors.
    pub leds: Vec<LedData>,
    /// Current color of every LED, in LED order.
    pub colors: Vec<Color>,
    /// Per-LED display names (may be empty).
    pub led_display_names: Vec<String>,
    /// Controller flags — see [`controller_flag`](crate::consts::controller_flag).
    pub flags: u32,
    /// Device display name (SDK-defined, may be empty).
    pub display_name: String,
    /// Device-specific configuration blob (format is plugin-defined).
    pub configuration: String,
}

impl ControllerData {
    /// Parse a `RequestControllerData` payload (includes leading `data_size`).
    pub fn parse(r: &mut ByteReader<'_>) -> Result<Self, ProtocolError> {
        let data_size = r.read_u32()?;
        if data_size < 4 {
            return Err(ProtocolError::InvalidDataSize(data_size));
        }
        let expected_remaining = (data_size - 4) as usize;
        if r.remaining() != expected_remaining {
            return Err(ProtocolError::DataSizeMismatch {
                declared: data_size,
                actual: (r.remaining() + 4) as u32,
            });
        }
        Self::parse_body(r)
    }

    /// Parse a bare Device Data body (no leading `data_size`).
    ///
    /// Used for `SignalUpdate` payloads, where the wire format is
    /// `data_size + reason + device_data` and the device_data starts after
    /// reason.
    pub fn parse_body(r: &mut ByteReader<'_>) -> Result<Self, ProtocolError> {
        let device_type = r.read_i32()?;
        let name = r.read_string()?;
        let vendor = r.read_string()?;
        let description = r.read_string()?;
        let version = r.read_string()?;
        let serial = r.read_string()?;
        let location = r.read_string()?;

        let num_modes = r.read_u16()? as usize;
        let active_mode = r.read_i32()?;
        // Cap pre-allocation by the remaining buffer so a bogus count
        // from a malicious server can't trigger a huge allocation.
        let mut modes = Vec::with_capacity(num_modes.min(r.remaining()));
        for _ in 0..num_modes {
            modes.push(ModeData::parse(r)?);
        }

        let num_zones = r.read_u16()? as usize;
        let mut zones = Vec::with_capacity(num_zones.min(r.remaining()));
        for _ in 0..num_zones {
            zones.push(ZoneData::parse(r)?);
        }

        let num_leds = r.read_u16()? as usize;
        let mut leds = Vec::with_capacity(num_leds.min(r.remaining()));
        for _ in 0..num_leds {
            leds.push(LedData::parse(r)?);
        }

        let num_colors = r.read_u16()? as usize;
        let colors = r.read_colors(num_colors)?;

        let num_led_display_names = r.read_u16()? as usize;
        let mut led_display_names = Vec::with_capacity(num_led_display_names.min(r.remaining()));
        for _ in 0..num_led_display_names {
            led_display_names.push(r.read_string()?);
        }
        let flags = r.read_u32()?;

        let display_name = r.read_string()?;
        let configuration = r.read_string_u32()?;

        Ok(Self {
            device_type,
            name,
            vendor,
            description,
            version,
            serial,
            location,
            active_mode,
            modes,
            zones,
            leds,
            colors,
            led_display_names,
            flags,
            display_name,
            configuration,
        })
    }

    /// Serialize the full `RequestControllerData` payload (prepends `data_size`).
    pub fn serialize(&self, w: &mut ByteWriter) -> Result<(), ProtocolError> {
        // Build device_data separately so we can prepend its size.
        let mut dw = ByteWriter::new();
        dw.write_i32(self.device_type);
        dw.write_string(&self.name)?;
        dw.write_string(&self.vendor)?;
        dw.write_string(&self.description)?;
        dw.write_string(&self.version)?;
        dw.write_string(&self.serial)?;
        dw.write_string(&self.location)?;

        dw.write_u16_count(self.modes.len())?;
        dw.write_i32(self.active_mode);
        for m in &self.modes {
            m.serialize(&mut dw)?;
        }

        dw.write_u16_count(self.zones.len())?;
        for z in &self.zones {
            z.serialize(&mut dw)?;
        }

        dw.write_u16_count(self.leds.len())?;
        for l in &self.leds {
            l.serialize(&mut dw)?;
        }

        dw.write_u16_count(self.colors.len())?;
        dw.write_colors(&self.colors);

        dw.write_u16_count(self.led_display_names.len())?;
        for n in &self.led_display_names {
            dw.write_string(n)?;
        }
        dw.write_u32(self.flags);

        dw.write_string(&self.display_name)?;
        dw.write_string_u32(&self.configuration)?;

        let device_bytes = dw.into_bytes();

        // Full payload: [data_size] + [device_data]. data_size includes itself.
        let data_size = 4 + device_bytes.len() as u32;
        w.write_u32(data_size);
        w.write_bytes(&device_bytes);
        Ok(())
    }

    /// Find a mode by exact name.
    pub fn find_mode(&self, name: &str) -> Option<(usize, &ModeData)> {
        self.modes.iter().enumerate().find(|(_, m)| m.name == name)
    }

    /// Find a mode by name, case-insensitive.
    pub fn find_mode_ci(&self, name: &str) -> Option<(usize, &ModeData)> {
        self.modes
            .iter()
            .enumerate()
            .find(|(_, m)| m.name.eq_ignore_ascii_case(name))
    }

    /// Total LED count across all zones (should equal `leds.len()`).
    pub fn total_leds(&self) -> usize {
        self.zones.iter().map(|z| z.leds_count as usize).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::packets::mode::ColorMode;
    use crate::protocol::packets::zone::{MatrixMap, ZoneSegment, ZoneType};

    fn empty_mode() -> ModeData {
        ModeData {
            name: "Static".into(),
            flags: 0,
            speed_min: 0,
            speed_max: 0,
            brightness_min: 0,
            brightness_max: 100,
            colors_min: 1,
            colors_max: 1,
            speed: 0,
            brightness: 100,
            direction: 0,
            color_mode: ColorMode::PerLed,
            colors: vec![Color::new(255, 0, 0)],
        }
    }

    #[test]
    fn roundtrip_minimal() {
        let data = ControllerData {
            device_type: 0,
            name: "Test".into(),
            vendor: "Acme".into(),
            description: "Test Controller".into(),
            version: "1.0".into(),
            serial: "ABC123".into(),
            location: "USB".into(),
            active_mode: 0,
            modes: vec![empty_mode()],
            zones: vec![ZoneData {
                name: "Zone".into(),
                zone_type: ZoneType::Single,
                leds_min: 1,
                leds_max: 1,
                leds_count: 1,
                matrix: None,
                segments: vec![],
                flags: 0,
                active_mode: -1,
                modes: vec![],
                display_name: "".into(),
            }],
            leds: vec![LedData {
                name: "LED1".into(),
            }],
            colors: vec![Color::new(255, 0, 0)],
            led_display_names: vec![],
            flags: 0,
            display_name: "".into(),
            configuration: "".into(),
        };

        let mut w = ByteWriter::new();
        data.serialize(&mut w).unwrap();
        let bytes = w.into_bytes();

        let mut r = ByteReader::new(&bytes);
        let parsed = ControllerData::parse(&mut r).unwrap();
        assert!(r.is_empty(), "trailing {} bytes", r.remaining());
        assert_eq!(data, parsed);
    }

    #[test]
    fn roundtrip_with_matrix_and_segments() {
        let data = ControllerData {
            device_type: 5, // Keyboard
            name: "Rich".into(),
            vendor: "V".into(),
            description: "D".into(),
            version: "2".into(),
            serial: "".into(),
            location: "L".into(),
            active_mode: 0,
            modes: vec![],
            zones: vec![ZoneData {
                name: "M".into(),
                zone_type: ZoneType::Matrix,
                leds_min: 4,
                leds_max: 4,
                leds_count: 4,
                matrix: Some(MatrixMap {
                    height: 2,
                    width: 2,
                    positions: vec![0, 1, 2, 3],
                }),
                segments: vec![ZoneSegment {
                    name: "Top".into(),
                    segment_type: 1,
                    start_idx: 0,
                    leds_count: 2,
                    matrix: None,
                    flags: 0,
                }],
                flags: 0,
                active_mode: -1,
                modes: vec![],
                display_name: "".into(),
            }],
            leds: vec![],
            colors: vec![],
            led_display_names: vec!["LED_A".into()],
            flags: 0x01,
            display_name: "My Keyboard".into(),
            configuration: "{}".into(),
        };

        let mut w = ByteWriter::new();
        data.serialize(&mut w).unwrap();
        let bytes = w.into_bytes();

        let mut r = ByteReader::new(&bytes);
        let parsed = ControllerData::parse(&mut r).unwrap();
        assert!(r.is_empty());
        assert_eq!(data, parsed);
    }
}
