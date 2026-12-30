//! Configuration payloads: SetHidden, ConfigureDevice,
//! SetDeviceSpecificConfiguration, SetDeviceSpecificZoneConfiguration.
//!
//! Wire formats per SDK docs:
//!
//! - `SetHidden` — 1-byte bool.
//! - `ConfigureDevice` — `data_size(u32) + flags(u32) + name_len(u16) + name+null`.
//! - `SetDeviceSpecificConfiguration` — bare null-terminated JSON string.
//! - `SetDeviceSpecificZoneConfiguration` — `zone_idx(i32) + size(u32) + json+null`.

use crate::error::ProtocolError;
use crate::protocol::ByteWriter;

/// Payload of `NET_PACKET_ID_RGBCONTROLLER_SETHIDDEN` (1005).
pub fn serialize_set_hidden(hidden: bool, w: &mut ByteWriter) {
    w.write_bool(hidden);
}

/// Payload of `NET_PACKET_ID_RGBCONTROLLER_CONFIGUREDEVICE` (1004).
///
/// `name` is the new **display name** (null-terminated). `flags` is the
/// complete new controller flags word — the server replaces its copy.
pub fn serialize_configure_device(
    flags: u32,
    name: &str,
    w: &mut ByteWriter,
) -> Result<(), ProtocolError> {
    let name_len = name.len() + 1; // include null terminator
    let name_len_u16 = u16::try_from(name_len).map_err(|_| ProtocolError::StringTooLong {
        len: name.len(),
        prefix: 16,
        max: u16::MAX as u32,
    })?;
    // Back-filled data_size; a failing body (e.g. an internal NUL in the
    // name) leaves the writer untouched.
    w.write_data_size_prefixed(|w| {
        w.write_u32(flags);
        w.write_u16(name_len_u16);
        w.write_null_terminated(name)
    })
}

/// Payload of `NET_PACKET_ID_RGBCONTROLLER_SETDEVICESPECIFICCONFIGURATION` (1130).
///
/// Bare null-terminated JSON string — payload length goes in the header's
/// `packet_size` field.
pub fn serialize_device_specific_configuration(
    json: &str,
    w: &mut ByteWriter,
) -> Result<(), ProtocolError> {
    w.write_null_terminated(json)
}

/// Payload of `NET_PACKET_ID_RGBCONTROLLER_SETDEVICESPECIFICZONECONFIGURATION` (1131).
///
/// # Errors
///
/// Returns [`ProtocolError::InvalidZoneIndex`] if `zone_idx` is negative —
/// the same rejection the other zone-addressed payloads apply at
/// serialize time, so a negative index can't reach the wire from here.
pub fn serialize_device_specific_zone_configuration(
    zone_idx: i32,
    json: &str,
    w: &mut ByteWriter,
) -> Result<(), ProtocolError> {
    if zone_idx < 0 {
        return Err(ProtocolError::InvalidZoneIndex(zone_idx));
    }
    // Check before writing anything: a NUL in the json must not leave a
    // half-written prefix (zone_idx + size) in the writer.
    if json.contains('\0') {
        return Err(ProtocolError::StringContainsNul);
    }
    let size = json.len() + 1; // include null terminator
    let size_u32 = u32::try_from(size).map_err(|_| ProtocolError::StringTooLong {
        len: json.len(),
        prefix: 32,
        max: u32::MAX,
    })?;
    w.write_i32(zone_idx);
    w.write_u32(size_u32);
    w.write_null_terminated(json)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_hidden_true() {
        let mut w = ByteWriter::new();
        serialize_set_hidden(true, &mut w);
        assert_eq!(w.into_bytes(), [1]);
    }

    #[test]
    fn set_hidden_false() {
        let mut w = ByteWriter::new();
        serialize_set_hidden(false, &mut w);
        assert_eq!(w.into_bytes(), [0]);
    }

    #[test]
    fn configure_device_layout() {
        let mut w = ByteWriter::new();
        serialize_configure_device(0x1234_5678, "My Keyboard", &mut w).unwrap();
        let bytes = w.into_bytes();

        let data_size = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
        assert_eq!(data_size, bytes.len());

        assert_eq!(
            u32::from_le_bytes(bytes[4..8].try_into().unwrap()),
            0x1234_5678
        );

        // "My Keyboard".len() = 11, +1 null = 12
        let name_len = u16::from_le_bytes(bytes[8..10].try_into().unwrap());
        assert_eq!(name_len, 12);

        assert_eq!(&bytes[10..21], b"My Keyboard");
        assert_eq!(bytes[21], 0);
    }

    #[test]
    fn configure_device_empty_name() {
        let mut w = ByteWriter::new();
        serialize_configure_device(0, "", &mut w).unwrap();
        let bytes = w.into_bytes();
        // data_size = 4+4+2+1 = 11
        assert_eq!(bytes.len(), 11);
        assert_eq!(u32::from_le_bytes(bytes[0..4].try_into().unwrap()), 11);
        assert_eq!(u16::from_le_bytes(bytes[8..10].try_into().unwrap()), 1);
        assert_eq!(bytes[10], 0);
    }

    #[test]
    fn device_specific_config_layout() {
        let mut w = ByteWriter::new();
        serialize_device_specific_configuration("{\"a\":1}", &mut w).unwrap();
        let bytes = w.into_bytes();
        assert_eq!(bytes, b"{\"a\":1}\0");
    }

    #[test]
    fn device_specific_zone_config_layout() {
        let mut w = ByteWriter::new();
        serialize_device_specific_zone_configuration(2, "{\"a\":1}", &mut w).unwrap();
        let bytes = w.into_bytes();
        assert_eq!(i32::from_le_bytes(bytes[0..4].try_into().unwrap()), 2);
        // "{\"a\":1}".len() = 7, +1 = 8
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 8);
        assert_eq!(&bytes[8..15], b"{\"a\":1}");
        assert_eq!(bytes[15], 0);
    }

    /// The wire carries a signed `i32`, but a negative zone index can't
    /// be addressed — rejected here like the other zone-addressed
    /// payloads, so the serialize layer is uniform.
    #[test]
    fn device_specific_zone_config_rejects_negative_index() {
        let mut w = ByteWriter::new();
        assert!(matches!(
            serialize_device_specific_zone_configuration(-1, "{}", &mut w),
            Err(ProtocolError::InvalidZoneIndex(-1))
        ));
        assert!(w.is_empty());
    }
}
