//! SettingsManager payloads (IDs 250-254).

use crate::error::ProtocolError;
use crate::protocol::ByteWriter;

/// Serialize a key for `GetSettings` / `GetSettingsSchema` (null-terminated).
pub fn serialize_settings_key(key: &str, w: &mut ByteWriter) -> Result<(), ProtocolError> {
    w.write_null_terminated(key)
}

/// Serialize a JSON value for `SetSettings` / `ModifySettings` (null-terminated).
///
/// The exact JSON structure is server-defined — see OpenRGB's
/// `SettingsManager` for the expected key/value layout.
pub fn serialize_settings_json(json: &str, w: &mut ByteWriter) -> Result<(), ProtocolError> {
    w.write_null_terminated(json)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Keys go on the wire as-is — the `OpenRGB/`-style prefix used
    /// inside the server's own config is NOT part of the protocol key,
    /// so the test uses a bare key.
    #[test]
    fn settings_key_terminated() {
        let mut w = ByteWriter::new();
        serialize_settings_key("LogManager/log_level", &mut w).unwrap();
        let b = w.into_bytes();
        assert!(b.ends_with(&[0]));
        assert_eq!(&b[..b.len() - 1], b"LogManager/log_level");
    }

    #[test]
    fn settings_json_terminated() {
        let mut w = ByteWriter::new();
        serialize_settings_json("{\"a\":1}", &mut w).unwrap();
        assert_eq!(w.into_bytes(), b"{\"a\":1}\0");
    }
}
