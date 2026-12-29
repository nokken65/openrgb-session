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
///
/// Unlike the descriptor parsers (which treat `data_size` as a hint),
/// a payload declaring *more* bytes than it actually carries is
/// rejected here: the profile list is small, and over-declaration
/// always signals a bug — in the server or in transit — with no
/// live-device scenario where such a list should be silently
/// accepted. Under-declaration (padding) is tolerated with a warning,
/// since the entries are parsed from the payload itself.
pub fn parse_profile_list(payload: &[u8]) -> Result<Vec<String>, ProtocolError> {
    let mut r = ByteReader::new(payload);
    // The leading data_size counts the whole payload *including* the
    // counter itself (serialize convention: size = 4 + inner.len(), and
    // the counter is part of what it describes), so a well-formed packet
    // has declared == payload.len(). Over-declaration is rejected;
    // under-declaration is tolerated (entries are parsed from the payload
    // itself) but signals a server bug in either direction — surface any
    // skew with a warning.
    let data_size = r.read_u32()?;
    let declared =
        usize::try_from(data_size).map_err(|_| ProtocolError::InvalidDataSize(data_size))?;
    if declared > payload.len() {
        return Err(ProtocolError::InvalidDataSize(data_size));
    }
    if declared != payload.len() {
        log::warn!(
            "profile list data_size {declared} disagrees with payload length ({})",
            payload.len()
        );
    }
    let count = r.read_u16()? as usize;
    // Cap by remaining buffer: each name is a u16 length prefix plus a
    // NUL terminator at minimum.
    const MIN_PROFILE_NAME: usize = 3;
    let mut names = Vec::with_capacity(count.min(r.remaining() / MIN_PROFILE_NAME));
    for _ in 0..count {
        names.push(r.read_string()?);
    }
    Ok(names)
}

/// Serialize a profile list (mostly for tests/mocks).
pub fn serialize_profile_list(names: &[String], w: &mut ByteWriter) -> Result<(), ProtocolError> {
    // Check u16 range before casting (public API — reachable).
    let count = u16::try_from(names.len()).map_err(|_| ProtocolError::TooManyItems {
        count: names.len(),
        max: u32::from(u16::MAX),
    })?;
    let mut inner = ByteWriter::new();
    inner.write_u16(count);
    for name in names {
        inner.write_string(name)?;
    }
    let inner_bytes = inner.into_bytes();
    let size = u32::try_from(4 + inner_bytes.len()).map_err(|_| ProtocolError::PacketTooLarge {
        size: u32::MAX,
        max: crate::protocol::MAX_PACKET_SIZE,
    })?;
    w.write_u32(size);
    w.write_bytes(&inner_bytes);
    Ok(())
}

/// Serialize a profile name for `SaveProfile`, `LoadProfile`, `DeleteProfile`,
/// `DownloadProfile` — a bare null-terminated string (no length prefix).
pub fn serialize_profile_name(name: &str, w: &mut ByteWriter) -> Result<(), ProtocolError> {
    w.write_null_terminated(name)
}

/// Parse a bare null-terminated string (server response for `DownloadProfile`,
/// `GetActiveProfile`).
///
/// Decoding is lossy, same policy as [`ByteReader::read_string`]: a
/// mangled profile name in an event must not break the event stream.
/// A payload without a NUL is decoded lossily too, but warned about —
/// it usually means a truncated response (e.g. profile JSON cut
/// mid-stream), and refusing to show anything would be worse.
pub fn parse_null_terminated(payload: &[u8]) -> Result<String, ProtocolError> {
    match payload.iter().position(|&b| b == 0) {
        Some(end) => Ok(String::from_utf8_lossy(&payload[..end]).into_owned()),
        None => {
            log::warn!(
                "null-terminated payload without NUL terminator ({} bytes) — decoding lossily",
                payload.len()
            );
            Ok(String::from_utf8_lossy(payload).into_owned())
        }
    }
}

/// Serialize JSON payload for `UploadProfile`.
///
/// The profile is a bare null-terminated JSON string on the wire — no
/// length prefix, no special encoding. This exists only as a named alias
/// for `UploadProfile` call sites; it is identical to
/// [`serialize_profile_name`].
pub fn serialize_json(json: &str, w: &mut ByteWriter) -> Result<(), ProtocolError> {
    w.write_null_terminated(json)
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
        serialize_profile_name("My Profile", &mut w).unwrap();
        let bytes = w.into_bytes();
        assert_eq!(parse_null_terminated(&bytes).unwrap(), "My Profile");
    }

    /// Invalid UTF-8 in a profile name decodes lossily instead of
    /// failing the event parse.
    #[test]
    fn profile_name_invalid_utf8_is_lossy() {
        let bytes = [b'A', 0xFF, 0x00];
        assert_eq!(parse_null_terminated(&bytes).unwrap(), "A\u{FFFD}");
    }

    /// A data_size counter claiming more bytes
    /// than the payload carries must be rejected, not silently ignored.
    #[test]
    fn profile_list_rejects_lying_data_size() {
        let names = vec!["Default".to_string()];
        let mut w = ByteWriter::new();
        serialize_profile_list(&names, &mut w).unwrap();
        let mut bytes = w.into_bytes();
        // Corrupt the leading data_size to claim 1 MiB.
        bytes[0..4].copy_from_slice(&(1024 * 1024u32).to_le_bytes());
        let err = parse_profile_list(&bytes).unwrap_err();
        assert!(
            matches!(err, ProtocolError::InvalidDataSize(_)),
            "lying data_size must be rejected, got {err:?}"
        );
    }
}
