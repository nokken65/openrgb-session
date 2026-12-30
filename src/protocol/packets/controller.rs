//! Full controller descriptor — the payload of `RequestControllerData`.

use crate::error::ProtocolError;
use crate::protocol::data_size::{data_size_reader, DataSizePolicy};
use crate::protocol::{ByteReader, ByteWriter, Color};

use super::led::LedData;
use super::mode::{ModeData, MIN_MODE_SIZE};
use super::zone::{ZoneData, MIN_ZONE_SIZE};

/// Smallest a single string entry can be on the wire: u16 length +
/// NUL. Used to cap LED-list and display-name-list pre-allocation
/// against a lying count.
const MIN_LED_SIZE: usize = 3;

/// Everything a controller advertises about itself.
///
/// Field order and types follow the "Device Data" table in the SDK docs.
/// `data_size` is handled inside `parse`/`serialize` and is **not** stored
/// as a field — it's auto-computed on serialize.
///
/// LED colors are **not** part of the descriptor: they are live state
/// that changes on every animation frame, so the session keeps them in
/// a separate per-device map (see
/// [`Snapshot::colors`](crate::Snapshot::colors)) instead of embedding
/// them here. [`parse`](Self::parse) / [`parse_body`](Self::parse_body)
/// return the wire colors alongside the descriptor; [`serialize`](Self::serialize)
/// takes them as a parameter. Keeping the descriptor immutable lets an
/// UPDATELEDS echo swap the color map without deep-copying the whole
/// descriptor on every frame.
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
    ///
    /// Returns the descriptor and the LED colors it carries — colors
    /// are live state, not part of the descriptor (see the type docs),
    /// but the wire format embeds them, so they leave `parse` as a
    /// separate value.
    ///
    /// The body is parsed up to the declared boundary: bytes beyond
    /// `data_size` are ignored, and a mismatch is warned about rather
    /// than fatal — a server that pads the payload (or miscounts it)
    /// must not make a live device vanish from the cache. An
    /// over-declared size cannot be honored; the parse simply runs to
    /// the end of the payload. A *short* buffer fails on the first
    /// field that does not fit (`UnexpectedEof`) — the parse never
    /// reads past the buffer.
    pub fn parse(payload: &[u8]) -> Result<(Self, Vec<Color>), ProtocolError> {
        let (_, declared) = data_size_reader(payload, DataSizePolicy::Lenient, "ControllerData")?;
        if declared < 4 {
            // Structurally impossible: `data_size` counts itself, so
            // anything below 4 cannot describe a payload at all.
            return Err(ProtocolError::InvalidDataSize(declared));
        }
        // Cheap insurance for `parse_body`, which is also used for bare
        // SignalUpdate bodies: never let it read past the boundary the
        // server itself declared.
        let body = &payload[4..payload.len().min(declared as usize)];
        Self::parse_body(&mut ByteReader::new(body))
    }

    /// Parse a bare Device Data body (no leading `data_size`).
    ///
    /// Used for `SignalUpdate` payloads, where the wire format is
    /// `data_size + reason + device_data` and the device_data starts after
    /// reason. Returns the descriptor and its LED colors (see [`parse`](Self::parse)).
    pub fn parse_body(r: &mut ByteReader<'_>) -> Result<(Self, Vec<Color>), ProtocolError> {
        let device_type = r.read_i32()?;
        let name = r.read_string()?;
        let vendor = r.read_string()?;
        let description = r.read_string()?;
        let version = r.read_string()?;
        let serial = r.read_string()?;
        let location = r.read_string()?;

        let num_modes = r.read_u16()? as usize;
        let active_mode = r.read_i32()?;
        // Cap pre-allocation by the remaining buffer (see MIN_MODE_SIZE /
        // MIN_ZONE_SIZE / MIN_LED_SIZE) so a bogus count from a malicious
        // server can't trigger a huge allocation.
        let mut modes = Vec::with_capacity(num_modes.min(r.remaining() / MIN_MODE_SIZE));
        for _ in 0..num_modes {
            modes.push(ModeData::parse(r)?);
        }

        let num_zones = r.read_u16()? as usize;
        let mut zones = Vec::with_capacity(num_zones.min(r.remaining() / MIN_ZONE_SIZE));
        for _ in 0..num_zones {
            zones.push(ZoneData::parse(r)?);
        }

        let num_leds = r.read_u16()? as usize;
        let mut leds = Vec::with_capacity(num_leds.min(r.remaining() / MIN_LED_SIZE));
        for _ in 0..num_leds {
            leds.push(LedData::parse(r)?);
        }

        let num_colors = r.read_u16()? as usize;
        let colors = r.read_colors(num_colors)?;

        let num_led_display_names = r.read_u16()? as usize;
        let mut led_display_names =
            Vec::with_capacity(num_led_display_names.min(r.remaining() / MIN_LED_SIZE));
        for _ in 0..num_led_display_names {
            led_display_names.push(r.read_string()?);
        }
        let flags = r.read_u32()?;

        let display_name = r.read_string()?;
        let configuration = r.read_string_u32()?;

        // The zones advertise per-zone LED counts; together they should
        // add up to the flat LED list. A mismatch means an inconsistent
        // descriptor (usually buggy firmware) — not fatal, the write path
        // validates against the cached geometry, but worth surfacing.
        // Accumulate in u64: a hostile or buggy server can send many
        // zones with huge per-zone counts, and the sum must not overflow
        // `usize` on 32-bit targets (a panic here would kill the actor).
        let advertised: u64 = zones.iter().map(|z| u64::from(z.leds_count)).sum();
        if advertised != leds.len() as u64 {
            log::warn!(
                "ControllerData {name:?}: zones advertise {advertised} LEDs but the LED list has {}",
                leds.len()
            );
        }

        Ok((
            Self {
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
                led_display_names,
                flags,
                display_name,
                configuration,
            },
            colors,
        ))
    }

    /// Serialize the full `RequestControllerData` payload (prepends `data_size`).
    ///
    /// `colors` are the LED colors to embed in the wire format — they
    /// are not part of `self` (see the type docs).
    pub fn serialize(&self, colors: &[Color], w: &mut ByteWriter) -> Result<(), ProtocolError> {
        // Full payload: [data_size] + [device_data]; data_size includes
        // itself and is back-filled by the helper.
        w.write_data_size_prefixed(|w| {
            w.write_i32(self.device_type);
            w.write_string(&self.name)?;
            w.write_string(&self.vendor)?;
            w.write_string(&self.description)?;
            w.write_string(&self.version)?;
            w.write_string(&self.serial)?;
            w.write_string(&self.location)?;

            w.write_u16_count(self.modes.len())?;
            w.write_i32(self.active_mode);
            for m in &self.modes {
                m.serialize(w)?;
            }

            w.write_u16_count(self.zones.len())?;
            for z in &self.zones {
                z.serialize(w)?;
            }

            w.write_u16_count(self.leds.len())?;
            for l in &self.leds {
                l.serialize(w)?;
            }

            w.write_u16_count(colors.len())?;
            w.write_colors(colors);

            w.write_u16_count(self.led_display_names.len())?;
            for n in &self.led_display_names {
                w.write_string(n)?;
            }
            w.write_u32(self.flags);

            w.write_string(&self.display_name)?;
            w.write_string_u32(&self.configuration)
        })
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

    /// Total LED count across all zones. Parsing warns when this
    /// disagrees with `leds.len()` — the zones advertised a different
    /// number of LEDs than the flat list carries (usually buggy
    /// firmware); the descriptor is kept either way.
    ///
    /// Returns `u64` because the per-zone counts are `u32` and a
    /// (malformed) descriptor can carry many zones: summing in `usize`
    /// could overflow on 32-bit targets.
    pub fn total_leds(&self) -> u64 {
        self.zones.iter().map(|z| u64::from(z.leds_count)).sum()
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
        let colors = vec![Color::new(255, 0, 0)];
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
            led_display_names: vec![],
            flags: 0,
            display_name: "".into(),
            configuration: "".into(),
        };

        let mut w = ByteWriter::new();
        data.serialize(&colors, &mut w).unwrap();
        let bytes = w.into_bytes();

        let (parsed, parsed_colors) = ControllerData::parse(&bytes).unwrap();
        assert_eq!(data, parsed);
        assert_eq!(colors, parsed_colors);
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
            led_display_names: vec!["LED_A".into()],
            flags: 0x01,
            display_name: "My Keyboard".into(),
            configuration: "{}".into(),
        };

        let mut w = ByteWriter::new();
        data.serialize(&[], &mut w).unwrap();
        let bytes = w.into_bytes();

        let (parsed, parsed_colors) = ControllerData::parse(&bytes).unwrap();
        assert_eq!(data, parsed);
        assert!(parsed_colors.is_empty());
    }

    /// Lenient-policy regression: an internal NUL in the name truncates
    /// it (the parse succeeds — the device stays in the cache), and
    /// trailing bytes beyond the declared size are ignored by `parse`
    /// (the mismatch is warned about). A noisy or buggy server must not
    /// make live devices vanish.
    #[test]
    fn parse_tolerates_internal_nul_and_trailing_bytes() {
        let mut w = ByteWriter::new();
        w.write_data_size_prefixed(|w| {
            w.write_i32(1); // device_type
                            // name: u16 length 4 = "a\0b" + terminator
            w.write_bytes(&[4, 0, b'a', 0, b'b', 0]);
            for _ in 0..5 {
                // vendor, description, version, serial, location: empty
                w.write_bytes(&[1, 0, 0]);
            }
            w.write_u16(0); // num_modes
            w.write_i32(-1); // active_mode
            w.write_u16(0); // num_zones
            w.write_u16(0); // num_leds
            w.write_u16(0); // num_colors
            w.write_u16(0); // num_led_display_names
            w.write_u32(0); // flags
            w.write_bytes(&[1, 0, 0]); // display_name (empty)
            w.write_bytes(&[1, 0, 0, 0, 0]); // configuration (u32-prefixed, empty)
            Ok(())
        })
        .unwrap();
        let mut payload = w.into_bytes();

        // Truncated at the internal NUL — the parse succeeds.
        let (parsed, _) = ControllerData::parse(&payload).unwrap();
        assert_eq!(parsed.name, "a");

        // Trailing bytes beyond the declared size: `parse` stops at the
        // declared boundary and never sees them.
        payload.extend_from_slice(&[0xDE, 0xAD, 0xBE]);
        let (parsed, _) = ControllerData::parse(&payload).unwrap();
        assert_eq!(parsed.name, "a");
    }

    /// The body is parsed up to the declared boundary: a descriptor that
    /// reaches past the declared size fails on EOF instead of silently
    /// parsing bytes the server did not account for.
    #[test]
    fn parse_stops_at_declared_boundary() {
        let mut w = ByteWriter::new();
        w.write_data_size_prefixed(|w| {
            w.write_i32(1); // device_type
            w.write_bytes(&[1, 0, 0]); // name: empty
            for _ in 0..5 {
                // vendor, description, version, serial, location: empty
                w.write_bytes(&[1, 0, 0]);
            }
            w.write_u16(0); // num_modes
            w.write_i32(-1); // active_mode
            w.write_u16(0); // num_zones
            w.write_u16(0); // num_leds
            w.write_u16(0); // num_colors
            w.write_u16(0); // num_led_display_names
            w.write_u32(0); // flags
            w.write_bytes(&[1, 0, 0]); // display_name (empty)
            w.write_bytes(&[1, 0, 0, 0, 0]); // configuration (u32-prefixed, empty)
            Ok(())
        })
        .unwrap();
        let mut bytes = w.into_bytes();

        // Under-declare by 8 bytes: the tail (part of display_name and
        // all of configuration) falls outside the declared boundary.
        let declared = u32::from_le_bytes(bytes[..4].try_into().unwrap());
        bytes[..4].copy_from_slice(&(declared - 8).to_le_bytes());
        let err = ControllerData::parse(&bytes).unwrap_err();
        assert!(
            matches!(err, ProtocolError::UnexpectedEof { .. }),
            "expected EOF past the declared boundary, got {err:?}"
        );
    }

    /// Over-declaration cannot be honored — the parse runs to the end of
    /// the payload instead of failing (the mismatch is warned about).
    #[test]
    fn parse_tolerates_over_declaration() {
        let mut w = ByteWriter::new();
        w.write_data_size_prefixed(|w| {
            w.write_i32(1); // device_type
            w.write_bytes(&[1, 0, 0]); // name: empty
            for _ in 0..5 {
                w.write_bytes(&[1, 0, 0]);
            }
            w.write_u16(0); // num_modes
            w.write_i32(-1); // active_mode
            w.write_u16(0); // num_zones
            w.write_u16(0); // num_leds
            w.write_u16(0); // num_colors
            w.write_u16(0); // num_led_display_names
            w.write_u32(0); // flags
            w.write_bytes(&[1, 0, 0]); // display_name (empty)
            w.write_bytes(&[1, 0, 0, 0, 0]); // configuration (u32-prefixed, empty)
            Ok(())
        })
        .unwrap();
        let mut bytes = w.into_bytes();

        // Claim 1 MiB — more than the payload carries.
        bytes[..4].copy_from_slice(&(1024 * 1024u32).to_le_bytes());
        let (parsed, _) = ControllerData::parse(&bytes).unwrap();
        assert_eq!(parsed.device_type, 1);
    }
}
