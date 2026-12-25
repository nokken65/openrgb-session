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
    /// New colors for every LED, in LED order.
    pub colors: Vec<Color>,
}

impl UpdateLeds {
    /// Build an `UpdateLeds` payload from a color list.
    pub fn new(colors: Vec<Color>) -> Self {
        Self { colors }
    }

    /// Serialize into a writer, including the `data_size` prefix.
    pub fn serialize(&self, w: &mut ByteWriter) -> Result<(), ProtocolError> {
        Self::serialize_colors(&self.colors, w)
    }

    /// Serialize without requiring a `Vec<Color>` allocation.
    ///
    /// Returns [`ProtocolError::TooManyItems`] if `colors` exceeds the
    /// `u16` wire counter instead of silently truncating the count.
    pub fn serialize_colors(colors: &[Color], w: &mut ByteWriter) -> Result<(), ProtocolError> {
        let n = colors.len();
        // Validate the counter *before* writing anything: a wrapped u16
        // would produce a corrupt packet whose data_size lies.
        u16::try_from(n).map_err(|_| ProtocolError::TooManyItems {
            count: n,
            max: u16::MAX as u32,
        })?;
        // data_size = payload total = 4 (self) + 2 (num_colors) + 4*n.
        // Fits a u32 because n is now bounded by u16::MAX.
        let data_size = 4 + 2 + 4 * n;
        w.write_u32(data_size as u32);
        w.write_u16(n as u16);
        w.write_colors(colors);
        Ok(())
    }

    /// Serialize a repeated color `count` times without materializing the
    /// color vector — used by `set_all_leds` in hot loops.
    ///
    /// Same wire format and validation as [`serialize_colors`](Self::serialize_colors).
    pub fn serialize_repeated(
        color: Color,
        count: usize,
        w: &mut ByteWriter,
    ) -> Result<(), ProtocolError> {
        u16::try_from(count).map_err(|_| ProtocolError::TooManyItems {
            count,
            max: u16::MAX as u32,
        })?;
        let data_size = 4 + 2 + 4 * count;
        w.write_u32(data_size as u32);
        w.write_u16(count as u16);
        for _ in 0..count {
            w.write_color(color);
        }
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
    /// Serialize `zone_idx` + colors into a writer, including `data_size`.
    ///
    /// `zone_idx` is signed at the API level (consistent with the other
    /// zone-addressed packets) but the wire field is unsigned — a negative
    /// index is rejected with [`ProtocolError::InvalidZoneIndex`].
    pub fn serialize(
        zone_idx: i32,
        colors: &[Color],
        w: &mut ByteWriter,
    ) -> Result<(), ProtocolError> {
        let zone_idx =
            u32::try_from(zone_idx).map_err(|_| ProtocolError::InvalidZoneIndex(zone_idx))?;
        let n = colors.len();
        // Validate before writing — wire order is data_size, zone_idx,
        // num_colors, colors.
        u16::try_from(n).map_err(|_| ProtocolError::TooManyItems {
            count: n,
            max: u16::MAX as u32,
        })?;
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
    /// Serialize `led_idx` + color into a writer (no `data_size` prefix).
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

    #[test]
    fn too_many_colors_rejected() {
        let colors = vec![Color::new(0, 0, 0); u16::MAX as usize + 1];
        let mut w = ByteWriter::new();
        assert!(matches!(
            UpdateLeds::serialize_colors(&colors, &mut w).unwrap_err(),
            ProtocolError::TooManyItems { .. }
        ));
    }

    #[test]
    fn negative_zone_idx_rejected() {
        let mut w = ByteWriter::new();
        assert!(matches!(
            UpdateZoneLeds::serialize(-1, &[], &mut w).unwrap_err(),
            ProtocolError::InvalidZoneIndex(-1)
        ));
    }
}
