//! Byte-level writer for protocol payloads.
//!
//! All integers are little-endian, matching the OpenRGB wire format.

use super::Color;
use crate::error::ProtocolError;

/// A growable buffer that appends protocol primitives.
#[derive(Default)]
pub struct ByteWriter {
    buf: Vec<u8>,
}

impl ByteWriter {
    /// Create an empty writer.
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    /// Create an empty writer with pre-allocated capacity.
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            buf: Vec::with_capacity(cap),
        }
    }

    /// Consume the writer and return the accumulated bytes.
    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }

    /// Append everything written so far to an existing buffer.
    ///
    /// Lets callers serialize into a scratch [`ByteWriter`] and splice the
    /// result into a larger frame (e.g. a batch of queued control frames)
    /// without an intermediate `Vec` — this saves one allocation; the bytes
    /// are still copied into `buf` via `extend_from_slice`.
    pub fn append_to(self, buf: &mut Vec<u8>) {
        buf.reserve(self.buf.len());
        buf.extend_from_slice(&self.buf);
    }

    /// Current number of bytes written.
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// Whether nothing has been written yet.
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// Append one unsigned byte.
    pub fn write_u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    /// Append a little-endian `u16`.
    pub fn write_u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    /// Append a little-endian `u32`.
    pub fn write_u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    /// Append a boolean as a single byte (0 or 1).
    pub fn write_bool(&mut self, v: bool) {
        self.write_u8(v as u8);
    }

    /// Write a `u16`-length-prefixed UTF-8 string.
    ///
    /// Returns [`ProtocolError::StringTooLong`] if `s.len() + 1` exceeds
    /// `u16::MAX`, or [`ProtocolError::StringContainsNul`] if `s` contains
    /// an internal NUL — the wire format is null-terminated, so an
    /// embedded NUL would truncate the string server-side.
    pub fn write_string(&mut self, s: &str) -> Result<(), ProtocolError> {
        if s.contains('\0') {
            return Err(ProtocolError::StringContainsNul);
        }
        let len = s.len();
        let total = len + 1; // include null terminator
        let total_u16 = u16::try_from(total).map_err(|_| ProtocolError::StringTooLong {
            len,
            prefix: 16,
            max: u16::MAX as u32,
        })?;
        self.write_u16(total_u16);
        self.buf.extend_from_slice(s.as_bytes());
        self.buf.push(0);
        Ok(())
    }

    /// Write `colors` as 4-byte `RGBColor` entries (`[r, g, b, 0]`).
    ///
    /// Delegates the packing to [`Color::to_u32`] so the wire layout and
    /// the `u32 = 0x00BBGGRR` format can never drift apart.
    pub fn write_colors(&mut self, colors: &[Color]) {
        self.buf.reserve(colors.len() * 4);
        for c in colors {
            self.buf.extend_from_slice(&c.to_u32().to_le_bytes());
        }
    }

    /// Write a single color as a 4-byte `RGBColor` entry (`[r, g, b, 0]`).
    ///
    /// Delegates packing to [`Color::to_u32`], same as
    /// [`write_colors`](Self::write_colors).
    pub fn write_color(&mut self, c: Color) {
        self.buf.extend_from_slice(&c.to_u32().to_le_bytes());
    }

    /// Append a little-endian `i32`.
    pub fn write_i32(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    /// Write a null-terminated string: raw bytes followed by a `0x00` byte.
    ///
    /// This is the wire format for settings keys, profile names, client
    /// names, and JSON blobs — strings without a length prefix.
    ///
    /// Returns [`ProtocolError::StringContainsNul`] if `s` contains an
    /// internal NUL: the peer reads until the *first* `0x00`,
    /// so an embedded NUL would silently truncate the string server-side
    /// (or, worse, shift the framing of what follows). Same policy as
    /// [`write_string`](Self::write_string).
    pub fn write_null_terminated(&mut self, s: &str) -> Result<(), ProtocolError> {
        if s.contains('\0') {
            return Err(ProtocolError::StringContainsNul);
        }
        self.write_bytes(s.as_bytes());
        self.write_u8(0);
        Ok(())
    }

    /// Append an item count as a `u16` wire counter.
    ///
    /// Returns [`ProtocolError::TooManyItems`] instead of silently
    /// truncating — a wrapped counter would produce a corrupt packet
    /// whose `data_size` lies.
    pub fn write_u16_count(&mut self, v: usize) -> Result<(), ProtocolError> {
        let v = u16::try_from(v).map_err(|_| ProtocolError::TooManyItems {
            count: v,
            max: u16::MAX as u32,
        })?;
        self.write_u16(v);
        Ok(())
    }

    /// Write a `u32 data_size` (which **includes the size field itself**)
    /// followed by the payload produced by `body`.
    ///
    /// `body` writes everything that follows the size field — including
    /// any intermediate fields (e.g. `mode_idx` in `UpdateMode`) — and
    /// the size is back-filled afterwards. This removes the hand-computed
    /// `data_size = 4 + ... + len` arithmetic that a whole class of bugs
    /// came from when a field was added but the size was not updated.
    ///
    /// Error-atomic: on any failure — a failing `body`, or a body larger
    /// than `u32::MAX` bytes — the writer is truncated back to its
    /// pre-call state (no corrupt placeholder prefix left behind) and the
    /// error is returned.
    pub fn write_data_size_prefixed<F>(&mut self, body: F) -> Result<(), ProtocolError>
    where
        F: FnOnce(&mut ByteWriter) -> Result<(), ProtocolError>,
    {
        let size_pos = self.buf.len();
        self.write_u32(0); // placeholder, back-filled below
        let size = match body(self) {
            Ok(()) => self.buf.len() - size_pos,
            Err(e) => {
                self.buf.truncate(size_pos);
                return Err(e);
            }
        };
        let size = u32::try_from(size).map_err(|_| {
            self.buf.truncate(size_pos);
            ProtocolError::TooManyItems {
                count: size,
                max: u32::MAX,
            }
        })?;
        self.buf[size_pos..size_pos + 4].copy_from_slice(&size.to_le_bytes());
        Ok(())
    }

    /// Write a single color packed as `u32 = 0x00BBGGRR` (OpenRGB RGBColor format).
    pub fn write_u32_color(&mut self, c: Color) {
        self.write_u32(c.to_u32());
    }

    /// Append raw bytes to the buffer.
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Write a `u32`-length-prefixed UTF-8 string (null-terminated, length includes null).
    ///
    /// Rejects internal NUL bytes with
    /// [`ProtocolError::StringContainsNul`], same as
    /// [`write_string`](Self::write_string).
    pub fn write_string_u32(&mut self, s: &str) -> Result<(), ProtocolError> {
        if s.contains('\0') {
            return Err(ProtocolError::StringContainsNul);
        }
        let len = s.len();
        let total = len + 1;
        let total_u32 = u32::try_from(total).map_err(|_| ProtocolError::StringTooLong {
            len,
            prefix: 32,
            max: u32::MAX,
        })?;
        self.write_u32(total_u32);
        self.buf.extend_from_slice(s.as_bytes());
        self.buf.push(0);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The size is back-filled and includes the size field itself.
    #[test]
    fn write_data_size_prefixed_backfills() {
        let mut w = ByteWriter::new();
        w.write_data_size_prefixed(|w| {
            w.write_u32(0xAABBCCDD);
            w.write_u16(0x1122);
            Ok(())
        })
        .unwrap();
        // body = 4 + 2 = 6 bytes; data_size includes its own 4 bytes → 10.
        let mut expected = vec![0x0A, 0x00, 0x00, 0x00];
        expected.extend_from_slice(&0xAABBCCDDu32.to_le_bytes());
        expected.extend_from_slice(&0x1122u16.to_le_bytes());
        assert_eq!(w.into_bytes(), expected);
    }

    /// A failing body leaves the writer exactly as it was — no
    /// corrupt placeholder prefix.
    #[test]
    fn write_data_size_prefixed_error_is_atomic() {
        let mut w = ByteWriter::new();
        w.write_u8(0x42);
        let err = w
            .write_data_size_prefixed(|w| {
                w.write_u32(1);
                Err(ProtocolError::StringContainsNul)
            })
            .unwrap_err();
        assert!(matches!(err, ProtocolError::StringContainsNul));
        assert_eq!(w.len(), 1, "writer must be truncated back");
        assert_eq!(w.into_bytes(), vec![0x42]);
    }

    /// The prefix composes — existing content stays before it.
    #[test]
    fn write_data_size_prefixed_offsets() {
        let mut w = ByteWriter::new();
        w.write_u16(0x0102);
        w.write_data_size_prefixed(|w| {
            w.write_u8(0xFF);
            Ok(())
        })
        .unwrap();
        // size field at offset 2 counts from there: 4 (self) + 1 = 5.
        assert_eq!(w.into_bytes(), [0x02, 0x01, 0x05, 0x00, 0x00, 0x00, 0xFF]);
    }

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

    /// Regression: an internal NUL must be rejected, not silently
    /// truncated server-side (the peer reads until the *first* 0x00).
    #[test]
    fn write_null_terminated_rejects_internal_nul() {
        let mut w = ByteWriter::new();
        assert!(matches!(
            w.write_null_terminated("ab\0cd").unwrap_err(),
            ProtocolError::StringContainsNul
        ));
        w.write_null_terminated("ok").unwrap();
        assert_eq!(w.into_bytes(), b"ok\0");
    }

    #[test]
    fn write_string_too_long_fails() {
        let mut w = ByteWriter::new();
        let huge = "a".repeat(u16::MAX as usize + 1);
        assert!(matches!(
            w.write_string(&huge).unwrap_err(),
            ProtocolError::StringTooLong { .. }
        ));
    }

    #[test]
    fn write_u16_count_rejects_overflow() {
        let mut w = ByteWriter::new();
        assert!(matches!(
            w.write_u16_count(u16::MAX as usize + 1).unwrap_err(),
            ProtocolError::TooManyItems { .. }
        ));
        w.write_u16_count(300).unwrap();
        assert_eq!(w.into_bytes(), 300u16.to_le_bytes());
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
