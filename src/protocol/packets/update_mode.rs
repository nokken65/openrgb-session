//! Mode update payloads for `UpdateMode`, `SaveMode`, `UpdateZoneMode`.

use crate::error::ProtocolError;
use crate::protocol::packets::ModeData;
use crate::protocol::ByteWriter;

/// Payload of `NET_PACKET_ID_RGBCONTROLLER_UPDATEMODE` (1101).
///
/// Wire format:
///   `u32 data_size`  — total payload size
///   `i32 mode_idx`
///   `ModeData` block
///
/// The `mode` must be a **complete** `ModeData` — the server replaces its
/// internal copy with whatever you send. If you only want to change speed,
/// take the current mode from `ControllerData`, tweak `speed`, then send it.
pub struct UpdateMode;

impl UpdateMode {
    /// Serialize `mode_idx` + full `ModeData` into a writer, including `data_size`.
    pub fn serialize(
        mode_idx: i32,
        mode: &ModeData,
        w: &mut ByteWriter,
    ) -> Result<(), ProtocolError> {
        let mut mw = ByteWriter::new();
        mode.serialize(&mut mw)?;
        let mode_bytes = mw.into_bytes();

        let data_size = 4 + 4 + mode_bytes.len() as u32;
        w.write_u32(data_size);
        w.write_i32(mode_idx);
        w.write_bytes(&mode_bytes);
        Ok(())
    }
}

/// Payload of `NET_PACKET_ID_RGBCONTROLLER_SAVEMODE` (1102).
///
/// Identical wire format to [`UpdateMode`] — just a different packet ID.
/// Saves the current mode to the controller's non-volatile memory.
pub struct SaveMode;

impl SaveMode {
    /// Serialize `mode_idx` + full `ModeData` (same layout as [`UpdateMode`]).
    pub fn serialize(
        mode_idx: i32,
        mode: &ModeData,
        w: &mut ByteWriter,
    ) -> Result<(), ProtocolError> {
        UpdateMode::serialize(mode_idx, mode, w)
    }
}

/// Payload of `NET_PACKET_ID_RGBCONTROLLER_UPDATEZONEMODE` (1103).
///
/// Wire format:
///   `u32 data_size`
///   `i32 zone_idx`
///   `i32 mode_idx`
///   `ModeData` block
///
/// Set `mode_idx = -1` to make the zone defer to the device-level mode.
pub struct UpdateZoneMode;

impl UpdateZoneMode {
    /// Serialize `zone_idx` + `mode_idx` + full `ModeData`, including `data_size`.
    pub fn serialize(
        zone_idx: i32,
        mode_idx: i32,
        mode: &ModeData,
        w: &mut ByteWriter,
    ) -> Result<(), ProtocolError> {
        let mut mw = ByteWriter::new();
        mode.serialize(&mut mw)?;
        let mode_bytes = mw.into_bytes();

        let data_size = 4 + 4 + 4 + mode_bytes.len() as u32;
        w.write_u32(data_size);
        w.write_i32(zone_idx);
        w.write_i32(mode_idx);
        w.write_bytes(&mode_bytes);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Color, ColorMode};

    fn sample_mode() -> ModeData {
        ModeData {
            name: "Static".into(),
            flags: 0,
            speed_min: 0,
            speed_max: 100,
            brightness_min: 0,
            brightness_max: 100,
            colors_min: 1,
            colors_max: 1,
            speed: 50,
            brightness: 100,
            direction: 0,
            color_mode: ColorMode::PerLed,
            colors: vec![Color::new(255, 0, 0)],
        }
    }

    #[test]
    fn update_mode_wire_layout() {
        let mode = sample_mode();
        let mut w = ByteWriter::new();
        UpdateMode::serialize(5, &mode, &mut w).unwrap();
        let bytes = w.into_bytes();

        // data_size at [0..4]
        let data_size = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
        assert_eq!(data_size, bytes.len());
        // mode_idx at [4..8]
        let mode_idx = i32::from_le_bytes(bytes[4..8].try_into().unwrap());
        assert_eq!(mode_idx, 5);

        // Remaining bytes must roundtrip as ModeData
        let mut r = crate::protocol::ByteReader::new(&bytes[8..]);
        let parsed = ModeData::parse(&mut r).unwrap();
        assert!(r.is_empty());
        assert_eq!(mode, parsed);
    }

    #[test]
    fn update_zone_mode_wire_layout() {
        let mode = sample_mode();
        let mut w = ByteWriter::new();
        UpdateZoneMode::serialize(2, 3, &mode, &mut w).unwrap();
        let bytes = w.into_bytes();

        let data_size = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
        assert_eq!(data_size, bytes.len());
        let zone_idx = i32::from_le_bytes(bytes[4..8].try_into().unwrap());
        assert_eq!(zone_idx, 2);
        let mode_idx = i32::from_le_bytes(bytes[8..12].try_into().unwrap());
        assert_eq!(mode_idx, 3);

        let mut r = crate::protocol::ByteReader::new(&bytes[12..]);
        let parsed = ModeData::parse(&mut r).unwrap();
        assert!(r.is_empty());
        assert_eq!(mode, parsed);
    }
}
