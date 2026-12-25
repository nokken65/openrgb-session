//! `UpdateLeds` payload — client → server, replaces all LED colors.

use crate::error::ProtocolError;
use crate::protocol::{ByteWriter, Color};

/// Payload of `NET_PACKET_ID_RGBCONTROLLER_UPDATELEDS` (1050).
///
/// Wire format:
///   `u32 data_size` — total payload size (including this field itself)
///   `u16 num_colors`
///   `[r, g, b, 0] * num_colors`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateLeds {
    pub colors: Vec<Color>,
}

impl UpdateLeds {
    pub fn new(colors: Vec<Color>) -> Self {
        Self { colors }
    }

    pub fn serialize(&self, w: &mut ByteWriter) -> Result<(), ProtocolError> {
        Self::serialize_colors(&self.colors, w)
    }

    /// Serialize without requiring a `Vec<Color>` allocation.
    pub fn serialize_colors(colors: &[Color], w: &mut ByteWriter) -> Result<(), ProtocolError> {
        let n = colors.len();
        // data_size = payload total = 4 (self) + 2 (num_colors) + 4*n
        let data_size = 4 + 2 + 4 * n;
        w.write_u32(data_size as u32);
        w.write_u16(n as u16);
        w.write_colors(colors);
        Ok(())
    }
}

/// Payload of `NET_PACKET_ID_RGBCONTROLLER_UPDATEZONELEDS` (1051).
///
/// Updates LEDs in **one zone only**. Colors are relative to the zone,
/// not the controller's LED array.
///
/// Wire format:
///   `u32 data_size`  — total payload size
///   `u32 zone_idx`
///   `u16 num_colors`
///   `[r, g, b, 0] * num_colors`
pub struct UpdateZoneLeds;

impl UpdateZoneLeds {
    pub fn serialize(
        zone_idx: u32,
        colors: &[Color],
        w: &mut ByteWriter,
    ) -> Result<(), ProtocolError> {
        let n = colors.len();
        let data_size = 4 + 4 + 2 + 4 * n;
        w.write_u32(data_size as u32);
        w.write_u32(zone_idx);
        w.write_u16(n as u16);
        w.write_colors(colors);
        Ok(())
    }
}

/// Payload of `NET_PACKET_ID_RGBCONTROLLER_UPDATESINGLELED` (1052).
///
/// Smallest LED update — 8 bytes total. Note: **no `data_size` field**;
/// the payload is just `led_idx + RGBColor`.
///
/// Wire format:
///   `u32 led_idx`
///   `u32 RGBColor`
pub struct UpdateSingleLed;

impl UpdateSingleLed {
    pub fn serialize(led_idx: u32, color: Color, w: &mut ByteWriter) {
        w.write_u32(led_idx);
        w.write_u32_color(color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_layout() {
        let u = UpdateLeds::new(vec![Color::new(255, 0, 0), Color::new(0, 255, 0)]);
        let mut w = ByteWriter::new();
        u.serialize(&mut w).unwrap();
        let bytes = w.into_bytes();
        // data_size = 4 + 2 + 8 = 14 (LE) = [0x0E, 0, 0, 0]
        // num_colors = 2 (LE u16) = [0x02, 0x00]
        // colors = [R, G, B, 0] * 2
        assert_eq!(
            bytes,
            [
                0x0E, 0x00, 0x00, 0x00, // data_size = 14
                0x02, 0x00, // num_colors = 2
                0xFF, 0x00, 0x00, 0x00, // red
                0x00, 0xFF, 0x00, 0x00, // green
            ]
        );
    }

    #[test]
    fn empty_payload() {
        let u = UpdateLeds::new(vec![]);
        let mut w = ByteWriter::new();
        u.serialize(&mut w).unwrap();
        assert_eq!(w.into_bytes(), [0x06, 0x00, 0x00, 0x00, 0x00, 0x00]);
    }

    #[test]
    fn update_zone_leds_wire_layout() {
        let colors = [Color::new(255, 0, 0), Color::new(0, 255, 0)];
        let mut w = ByteWriter::new();
        UpdateZoneLeds::serialize(2, &colors, &mut w).unwrap();
        let bytes = w.into_bytes();
        // data_size = 4 + 4 + 2 + 8 = 18
        assert_eq!(bytes.len(), 18);
        assert_eq!(u32::from_le_bytes(bytes[0..4].try_into().unwrap()), 18);
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 2);
        assert_eq!(u16::from_le_bytes(bytes[8..10].try_into().unwrap()), 2);
        assert_eq!(&bytes[10..14], &[255, 0, 0, 0]);
        assert_eq!(&bytes[14..18], &[0, 255, 0, 0]);
    }

    #[test]
    fn update_single_led_wire_layout() {
        let mut w = ByteWriter::new();
        UpdateSingleLed::serialize(7, Color::new(255, 0, 0), &mut w);
        let bytes = w.into_bytes();
        assert_eq!(bytes.len(), 8);
        assert_eq!(u32::from_le_bytes(bytes[0..4].try_into().unwrap()), 7);
        // RGBColor = 0x00BBGGRR, so red = 0x000000FF
        assert_eq!(&bytes[4..8], &[0xFF, 0x00, 0x00, 0x00]);
    }
}
