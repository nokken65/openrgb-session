//! Byte-level reader for protocol payloads.
//!
//! All integers are little-endian, matching the OpenRGB wire format.

use super::Color;
use crate::error::ProtocolError;

/// A cursor over a byte slice that yields protocol primitives.
///
/// Slices returned by the internal `take` helper have the lifetime of the
/// underlying buffer, not of `&mut self`, so the reader can keep advancing
/// while callers hold onto parsed data.
#[derive(Debug)]
pub struct ByteReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> ByteReader<'a> {
    /// Create a reader positioned at the start of `buf`.
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    /// Number of bytes left to read.
    pub fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    /// Whether the reader has consumed the whole buffer.
    pub fn is_empty(&self) -> bool {
        self.remaining() == 0
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], ProtocolError> {
        let remaining = self.remaining();
        if remaining < n {
            return Err(ProtocolError::UnexpectedEof {
                needed: n,
                got: remaining,
            });
        }
        let slice = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(slice)
    }

    /// Read one unsigned byte.
    pub fn read_u8(&mut self) -> Result<u8, ProtocolError> {
        Ok(self.take(1)?[0])
    }

    /// Read `n` bytes as a slice borrowed from the buffer.
    ///
    /// Fails with [`ProtocolError::UnexpectedEof`] if fewer than `n`
    /// bytes remain. Useful for consuming a trailing blob (e.g. an
    /// undocumented raw payload) without hardcoding its offset.
    pub fn read_bytes(&mut self, n: usize) -> Result<&'a [u8], ProtocolError> {
        self.take(n)
    }

    /// Read a little-endian `u16`.
    pub fn read_u16(&mut self) -> Result<u16, ProtocolError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    /// Read a little-endian `u32`.
    pub fn read_u32(&mut self) -> Result<u32, ProtocolError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Read a boolean byte; errors on any value other than 0 or 1.
    pub fn read_bool(&mut self) -> Result<bool, ProtocolError> {
        match self.read_u8()? {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(ProtocolError::InvalidBool(other)),
        }
    }

    /// Read a `u16`-length-prefixed string (null-terminated; the length
    /// includes the terminator).
    ///
    /// Decoding is **lossy**: OpenRGB's C++ side treats
    /// strings as raw byte sequences, so one mangled name (old firmware,
    /// driver bug) must not fail the whole `ControllerData` parse and
    /// make a device vanish from the cache. Invalid byte sequences decode
    /// to `U+FFFD`.
    ///
    /// An *internal* NUL byte truncates the string at its first
    /// occurrence (with a warning): the wire format is C strings, so
    /// bytes after an internal NUL are invisible to the server — the
    /// prefix is the faithful reading. Parsed strings therefore never
    /// contain a NUL, which also means they always pass the writer's
    /// NUL rejection — no parse→serialize asymmetry.
    pub fn read_string(&mut self) -> Result<String, ProtocolError> {
        let len = self.read_u16()? as usize;
        let bytes = self.take(len)?;
        // Protocol strings are u16-length-prefixed AND null-terminated;
        // the length includes the terminator. Strip it before decoding.
        let bytes = match bytes.last() {
            Some(0) => &bytes[..bytes.len() - 1],
            _ => bytes,
        };
        Ok(sanitize_nul(bytes).into_owned())
    }

    /// Read `count` 4-byte `RGBColor` entries (`[r, g, b, 0]`).
    ///
    /// The trailing padding byte is ignored; packing is delegated to
    /// [`Color::from_u32`] so reader and writer can't drift apart.
    pub fn read_colors(&mut self, count: usize) -> Result<Vec<Color>, ProtocolError> {
        // Cap the pre-allocation by what the buffer can actually hold
        // (4 bytes per color) so a malicious count can't OOM us.
        let capacity = count.min(self.remaining() / 4);
        let mut colors = Vec::with_capacity(capacity);
        for _ in 0..count {
            colors.push(Color::from_u32(self.read_u32()?));
        }
        Ok(colors)
    }

    /// Read a little-endian `i32`.
    pub fn read_i32(&mut self) -> Result<i32, ProtocolError> {
        let b = self.take(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Read a single RGBColor packed as `u32 = 0x00BBGGRR` (little-endian on wire).
    ///
    /// OpenRGB's `RGBColor` type is `0x00BBGGRR` — red in the lowest byte.
    /// When serialized little-endian, wire bytes are `[r, g, b, 0]`, which
    /// matches `read_colors`.
    pub fn read_u32_color(&mut self) -> Result<Color, ProtocolError> {
        Ok(Color::from_u32(self.read_u32()?))
    }

    /// Read a `u32`-length-prefixed string (null-terminated, length includes
    /// null). Decoding is lossy and internal NULs truncate — see
    /// [`read_string`](Self::read_string).
    pub fn read_string_u32(&mut self) -> Result<String, ProtocolError> {
        let len = self.read_u32()? as usize;
        let bytes = self.take(len)?;
        let bytes = match bytes.last() {
            Some(0) => &bytes[..bytes.len() - 1],
            _ => bytes,
        };
        Ok(sanitize_nul(bytes).into_owned())
    }
}

/// Lossy-decode a wire string, truncating at the first internal NUL
/// (with a warning). The wire format is C strings: bytes after an
/// internal NUL are invisible to the server, so the prefix before it is
/// the faithful reading — dropping the whole parse (the old policy)
/// would make one mangled device name take the device (and, through
/// resync, the whole session) down instead.
fn sanitize_nul(bytes: &[u8]) -> std::borrow::Cow<'_, str> {
    match bytes.iter().position(|b| *b == 0) {
        Some(i) => {
            log::warn!("protocol string contains an internal NUL; truncated at byte {i}");
            String::from_utf8_lossy(&bytes[..i])
        }
        None => String::from_utf8_lossy(bytes),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_primitives() {
        let data = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07];
        let mut r = ByteReader::new(&data);
        assert_eq!(r.read_u8().unwrap(), 0x01);
        assert_eq!(r.read_u16().unwrap(), 0x0302);
        assert_eq!(r.read_u32().unwrap(), 0x07060504);
        assert!(r.is_empty());
    }

    #[test]
    fn eof_returns_error() {
        let mut r = ByteReader::new(&[0x01, 0x02]);
        let err = r.read_u32().unwrap_err();
        assert!(matches!(
            err,
            ProtocolError::UnexpectedEof { needed: 4, got: 2 }
        ));
    }

    #[test]
    fn read_bytes_takes_slice_and_errors_on_short_buffer() {
        let mut r = ByteReader::new(&[1, 2, 3, 4, 5]);
        assert_eq!(r.read_u8().unwrap(), 1);
        assert_eq!(r.read_bytes(3).unwrap(), &[2, 3, 4]);
        assert_eq!(r.read_bytes(1).unwrap(), &[5]);
        assert!(r.is_empty());
        let err = r.read_bytes(1).unwrap_err();
        assert!(matches!(
            err,
            ProtocolError::UnexpectedEof { needed: 1, got: 0 }
        ));
    }

    #[test]
    fn read_string_ok() {
        let mut data = vec![0x06, 0x00]; // length = 6 (includes null)
        data.extend_from_slice(b"hello");
        data.push(0);
        let mut r = ByteReader::new(&data);
        assert_eq!(r.read_string().unwrap(), "hello");
    }

    /// Invalid UTF-8 decodes lossily (one `U+FFFD` per invalid
    /// sequence) instead of failing the parse — a single mangled device
    /// name must not make the device vanish from the cache.
    #[test]
    fn read_string_invalid_utf8_is_lossy() {
        let mut data = vec![0x03, 0x00]; // length = 3 (2 bytes + null)
        data.extend_from_slice(&[0xFF, 0xFE]);
        data.push(0);
        let mut r = ByteReader::new(&data);
        assert_eq!(r.read_string().unwrap(), "\u{FFFD}\u{FFFD}");
    }

    /// Valid bytes around an invalid one survive; only the broken
    /// sequence is replaced.
    #[test]
    fn read_string_mixed_valid_invalid_utf8() {
        let mut data = vec![0x03, 0x00]; // length = 3 ("A" + 0xC3 + null)
        data.extend_from_slice(&[b'A', 0xC3]); // 0xC3 expects a continuation byte
        data.push(0);
        let mut r = ByteReader::new(&data);
        assert_eq!(r.read_string().unwrap(), "A\u{FFFD}");
    }

    /// Same lossy policy for the u32-prefixed variant.
    #[test]
    fn read_string_u32_invalid_utf8_is_lossy() {
        let mut data = vec![0x03, 0x00, 0x00, 0x00]; // u32 length = 3
        data.extend_from_slice(&[0xFF, 0xFE]);
        data.push(0);
        let mut r = ByteReader::new(&data);
        assert_eq!(r.read_string_u32().unwrap(), "\u{FFFD}\u{FFFD}");
    }

    #[test]
    fn read_colors_skips_padding() {
        let data = [255, 0, 0, 0, 0, 255, 0, 0];
        let mut r = ByteReader::new(&data);
        let colors = r.read_colors(2).unwrap();
        assert_eq!(colors[0], Color::new(255, 0, 0));
        assert_eq!(colors[1], Color::new(0, 255, 0));
    }

    #[test]
    fn bool_rejects_non_binary() {
        let mut r = ByteReader::new(&[2]);
        assert!(matches!(
            r.read_bool().unwrap_err(),
            ProtocolError::InvalidBool(2)
        ));
    }

    #[test]
    fn read_i32_roundtrip() {
        let bytes = (-42i32).to_le_bytes();
        let mut r = ByteReader::new(&bytes);
        assert_eq!(r.read_i32().unwrap(), -42);
    }

    #[test]
    fn read_u32_color_packed() {
        // 0x00FF8040 means B=0xFF, G=0x80, R=0x40 (0x00BBGGRR format)
        let bytes = 0x00FF8040u32.to_le_bytes();
        let mut r = ByteReader::new(&bytes);
        assert_eq!(r.read_u32_color().unwrap(), Color::new(0x40, 0x80, 0xFF));
    }

    /// Strings with INTERNAL NUL bytes are truncated at the first NUL
    /// (the bytes after it are invisible to a C consumer anyway) instead
    /// of failing the parse — one mangled device name must not take the
    /// whole `ControllerData` down.
    #[test]
    fn read_string_truncates_at_internal_nul() {
        // "he\0llo" — internal NUL at byte 2.
        let mut data = vec![0x06, 0x00];
        data.extend_from_slice(b"he\0llo");
        data.push(0);
        let mut r = ByteReader::new(&data);
        assert_eq!(r.read_string().unwrap(), "he");
    }

    /// Same truncation policy for the u32-prefixed variant.
    #[test]
    fn read_string_u32_truncates_at_internal_nul() {
        let mut data = vec![0x06, 0x00, 0x00, 0x00]; // u32 length = 6
        data.extend_from_slice(b"he\0llo");
        data.push(0);
        let mut r = ByteReader::new(&data);
        assert_eq!(r.read_string_u32().unwrap(), "he");
    }
}
