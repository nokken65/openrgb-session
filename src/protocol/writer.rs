// Byte-level writer for protocol payloads.

use super::Color;
use crate::error::ProtocolError;

/// A growable buffer that appends protocol primitives.
#[derive(Default)]
pub struct ByteWriter {
    buf: Vec<u8>,
}

impl ByteWriter {
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    pub fn with_capacity(cap: usize) -> Self {
        Self {
            buf: Vec::with_capacity(cap),
        }
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub fn write_u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    pub fn write_u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn write_u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn write_bool(&mut self, v: bool) {
        self.write_u8(v as u8);
    }

    // Write a `u16`-length-prefixed UTF-8 string.
    ///
    // Returns [`ProtocolError::StringTooLong`] if `s.len() > u16::MAX`.
    pub fn write_string(&mut self, s: &str) -> Result<(), ProtocolError> {
        let len = s.len();
        let total = len + 1; // include null terminator
        let total_u16 = u16::try_from(total).map_err(|_| ProtocolError::StringTooLong(len))?;
        self.write_u16(total_u16);
        self.buf.extend_from_slice(s.as_bytes());
        self.buf.push(0);
        Ok(())
    }

    // Write `colors` as 4-byte `RGBColor` entries (`[r, g, b, 0]`).
    pub fn write_colors(&mut self, colors: &[Color]) {
        self.buf.reserve(colors.len() * 4);
        for c in colors {
            self.write_u8(c.r);
            self.write_u8(c.g);
            self.write_u8(c.b);
            self.write_u8(0); // padding
        }
    }

    pub fn write_i32(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    // Write a single color packed as `u32 = 0x00BBGGRR` (OpenRGB RGBColor format).
    pub fn write_u32_color(&mut self, c: Color) {
        let v = (c.r as u32) | ((c.g as u32) << 8) | ((c.b as u32) << 16);
        self.write_u32(v);
    }

    /// Append raw bytes to the buffer.
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Write a `u32`-length-prefixed UTF-8 string (null-terminated, length includes null).
    pub fn write_string_u32(&mut self, s: &str) -> Result<(), ProtocolError> {
        let total = s.len() + 1;
        let total_u32 = u32::try_from(total).map_err(|_| ProtocolError::StringTooLong(s.len()))?;
        self.write_u32(total_u32);
        self.buf.extend_from_slice(s.as_bytes());
        self.buf.push(0);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_primitives_layout() {
        let mut w = ByteWriter::new();
        w.write_u8(0x01);
        w.write_u16(0x0302);
        w.write_u32(0x07060504);
        assert_eq!(w.into_bytes(), [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07]);
    }

    #[test]
    fn write_string_ok() {
        let mut w = ByteWriter::new();
        w.write_string("hello").unwrap();
        assert_eq!(w.into_bytes(), b"\x06\x00hello\0");
    }

    #[test]
    fn write_string_too_long_fails() {
        let mut w = ByteWriter::new();
        let huge = "a".repeat(u16::MAX as usize + 1);
        assert!(matches!(
            w.write_string(&huge).unwrap_err(),
            ProtocolError::StringTooLong(_)
        ));
    }

    #[test]
    fn colors_are_padded_to_four_bytes() {
        let mut w = ByteWriter::new();
        w.write_colors(&[Color::new(255, 0, 0), Color::new(0, 255, 0)]);
        assert_eq!(w.into_bytes(), [255, 0, 0, 0, 0, 255, 0, 0]);
    }

    #[test]
    fn write_i32_roundtrip() {
        let mut w = ByteWriter::new();
        w.write_i32(-42);
        assert_eq!(w.into_bytes(), (-42i32).to_le_bytes());
    }

    #[test]
    fn write_u32_color_packed() {
        let mut w = ByteWriter::new();
        w.write_u32_color(Color::new(0x40, 0x80, 0xFF));
        assert_eq!(w.into_bytes(), 0x00FF8040u32.to_le_bytes());
    }
}
