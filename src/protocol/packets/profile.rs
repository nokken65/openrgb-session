//! Profile manager payloads: list, save, load, delete, upload, download.

use crate::error::ProtocolError;
use crate::protocol::{ByteReader, ByteWriter};

/// Parse a `ProfileManager` profile list payload.
///
/// Format: `u32 data_size`, `u16 num_profiles`, then each entry is
/// `u16 name_len` + null-terminated string.
///
/// Used by both `RequestProfileList` (response) and
/// `ProfileListUpdated` (event).
pub fn parse_profile_list(payload: &[u8]) -> Result<Vec<String>, ProtocolError> {
    let mut r = ByteReader::new(payload);
    let _data_size = r.read_u32()?;
    let count = r.read_u16()? as usize;
    // Cap by remaining buffer: each entry needs >= 1 byte (just the NUL).
    let mut names = Vec::with_capacity(count.min(r.remaining()));
    for _ in 0..count {
        names.push(r.read_string()?);
    }
    Ok(names)
}

/// Serialize a profile list (mostly for tests/mocks).
pub fn serialize_profile_list(names: &[String], w: &mut ByteWriter) -> Result<(), ProtocolError> {
    let mut inner = ByteWriter::new();
    inner.write_u16(names.len() as u16);
    for name in names {
        inner.write_string(name)?;
    }
    let inner_bytes = inner.into_bytes();
    w.write_u32(4 + inner_bytes.len() as u32);
    w.write_bytes(&inner_bytes);
    Ok(())
}

/// Serialize a profile name for `SaveProfile`, `LoadProfile`, `DeleteProfile`,
/// `DownloadProfile` — a bare null-terminated string (no length prefix).
pub fn serialize_profile_name(name: &str, w: &mut ByteWriter) {
    w.write_bytes(name.as_bytes());
    w.write_u8(0);
}

/// Parse a bare null-terminated string (server response for `DownloadProfile`,
/// `GetActiveProfile`).
pub fn parse_null_terminated(payload: &[u8]) -> Result<String, ProtocolError> {
    let end = payload
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(payload.len());
    let s = std::str::from_utf8(&payload[..end])?;
    Ok(s.to_owned())
}

/// Serialize JSON payload for `UploadProfile` — null-terminated.
pub fn serialize_json(json: &str, w: &mut ByteWriter) {
    serialize_profile_name(json, w);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_list_roundtrip() {
        let names = vec!["Default".to_string(), "Gaming".to_string(), "Office".into()];
        let mut w = ByteWriter::new();
        serialize_profile_list(&names, &mut w).unwrap();
        let bytes = w.into_bytes();
        let parsed = parse_profile_list(&bytes).unwrap();
        assert_eq!(names, parsed);
    }

    #[test]
    fn empty_profile_list() {
        let mut w = ByteWriter::new();
        serialize_profile_list(&[], &mut w).unwrap();
        let bytes = w.into_bytes();
        assert_eq!(parse_profile_list(&bytes).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn profile_name_roundtrip() {
        let mut w = ByteWriter::new();
        serialize_profile_name("My Profile", &mut w);
        let bytes = w.into_bytes();
        assert_eq!(parse_null_terminated(&bytes).unwrap(), "My Profile");
    }
}
