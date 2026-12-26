//! Device info query payloads (IDs 120-124).

use crate::error::ProtocolError;
use crate::protocol::ByteReader;

/// I2C bus info. Format of each entry isn't documented — returns raw bytes
/// after the count. `count` entries in the raw blob.
pub fn parse_i2c_bus_info(payload: &[u8]) -> Result<(u16, Vec<u8>), ProtocolError> {
    let mut r = ByteReader::new(payload);
    let data_size = r.read_u32()?;
    let count = r.read_u16()?;
    // L-13: data_size is self-inclusive; a mismatch means the payload was
    // truncated or extended in transit. Log (not fatal) — the raw blob is
    // still surfaced — matching the policy in events.rs.
    if data_size as usize != payload.len() {
        log::warn!(
            "I2cBusInfo: data_size mismatch (declared {data_size}, got {})",
            payload.len()
        );
    }
    Ok((count, payload[6..].to_vec()))
}

/// One HID device entry from a `GetHidDeviceInfo` response.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct HidDeviceInfo {
    /// USB vendor ID.
    pub vendor_id: u16,
    /// USB product ID.
    pub product_id: u16,
    /// HID release number.
    pub release_number: u16,
    /// HID usage page.
    pub usage_page: u16,
    /// HID usage within the usage page.
    pub usage: u16,
    /// HID interface number.
    pub interface_number: i32,
    /// Device serial number.
    pub serial_number: String,
    /// Manufacturer name.
    pub manufacturer: String,
    /// Product name.
    pub product: String,
    /// System device path.
    pub path: String,
}

/// Parse a `GetHidDeviceInfo` response payload.
pub fn parse_hid_device_info(payload: &[u8]) -> Result<Vec<HidDeviceInfo>, ProtocolError> {
    let mut r = ByteReader::new(payload);
    let data_size = r.read_u32()?;
    // L-13: warn on self-inclusive data_size mismatch (non-fatal).
    if data_size as usize != payload.len() {
        log::warn!(
            "HidDeviceInfo: data_size mismatch (declared {data_size}, got {})",
            payload.len()
        );
    }
    let count = r.read_u16()? as usize;
    // Cap the pre-allocation by the remaining buffer: every entry needs
    // at least 10 bytes of fixed fields, so a lying count can't force a
    // huge allocation up front (the parse itself still fails on EOF).
    let mut devices = Vec::with_capacity(count.min(r.remaining() / 10));
    for _ in 0..count {
        devices.push(HidDeviceInfo {
            vendor_id: r.read_u16()?,
            product_id: r.read_u16()?,
            release_number: r.read_u16()?,
            usage_page: r.read_u16()?,
            usage: r.read_u16()?,
            interface_number: r.read_i32()?,
            serial_number: r.read_string()?,
            manufacturer: r.read_string()?,
            product: r.read_string()?,
            path: r.read_string()?,
        });
    }
    Ok(devices)
}

/// One USB device entry from a `GetUsbDeviceInfo` response.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct UsbDeviceInfo {
    /// USB vendor ID.
    pub vendor_id: u16,
    /// USB product ID.
    pub product_id: u16,
    /// Device serial number.
    pub serial_number: String,
    /// Manufacturer name.
    pub manufacturer: String,
    /// Product name.
    pub product: String,
}

/// Parse a `GetUsbDeviceInfo` response payload.
pub fn parse_usb_device_info(payload: &[u8]) -> Result<Vec<UsbDeviceInfo>, ProtocolError> {
    let mut r = ByteReader::new(payload);
    let data_size = r.read_u32()?;
    // L-13: warn on self-inclusive data_size mismatch (non-fatal).
    if data_size as usize != payload.len() {
        log::warn!(
            "UsbDeviceInfo: data_size mismatch (declared {data_size}, got {})",
            payload.len()
        );
    }
    let count = r.read_u16()? as usize;
    // Cap by remaining buffer: each entry needs >= 4 bytes of fixed fields.
    let mut devices = Vec::with_capacity(count.min(r.remaining() / 4));
    for _ in 0..count {
        devices.push(UsbDeviceInfo {
            vendor_id: r.read_u16()?,
            product_id: r.read_u16()?,
            serial_number: r.read_string()?,
            manufacturer: r.read_string()?,
            product: r.read_string()?,
        });
    }
    Ok(devices)
}

/// Parse a `GetSerialPorts` response payload.
pub fn parse_serial_ports(payload: &[u8]) -> Result<Vec<String>, ProtocolError> {
    let mut r = ByteReader::new(payload);
    let data_size = r.read_u32()?;
    // L-13: warn on self-inclusive data_size mismatch (non-fatal).
    if data_size as usize != payload.len() {
        log::warn!(
            "SerialPorts: data_size mismatch (declared {data_size}, got {})",
            payload.len()
        );
    }
    let count = r.read_u16()? as usize;
    // Cap by remaining buffer: each string needs >= 1 byte (just the NUL).
    let mut ports = Vec::with_capacity(count.min(r.remaining()));
    for _ in 0..count {
        ports.push(r.read_string()?);
    }
    Ok(ports)
}

/// One USB serial port entry from a `GetUsbSerialPorts` response.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct UsbSerialPort {
    /// USB vendor ID.
    pub vendor_id: u16,
    /// USB product ID.
    pub product_id: u16,
    /// Serial port device path (e.g. `/dev/ttyUSB0`).
    pub port_path: String,
    /// Underlying USB device path.
    pub usb_path: String,
}

/// Parse a `GetUsbSerialPorts` response payload.
pub fn parse_usb_serial_ports(payload: &[u8]) -> Result<Vec<UsbSerialPort>, ProtocolError> {
    let mut r = ByteReader::new(payload);
    let data_size = r.read_u32()?;
    // L-13: warn on self-inclusive data_size mismatch (non-fatal).
    if data_size as usize != payload.len() {
        log::warn!(
            "UsbSerialPorts: data_size mismatch (declared {data_size}, got {})",
            payload.len()
        );
    }
    let count = r.read_u16()? as usize;
    // Cap by remaining buffer: each entry needs >= 4 bytes of fixed fields.
    let mut ports = Vec::with_capacity(count.min(r.remaining() / 4));
    for _ in 0..count {
        ports.push(UsbSerialPort {
            vendor_id: r.read_u16()?,
            product_id: r.read_u16()?,
            port_path: r.read_string()?,
            usb_path: r.read_string()?,
        });
    }
    Ok(ports)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ByteWriter;

    #[test]
    fn hid_device_roundtrip() {
        let mut w = ByteWriter::new();
        w.write_u32(0); // data_size placeholder
        w.write_u16(1);
        w.write_u16(0x1234);
        w.write_u16(0x5678);
        w.write_u16(1);
        w.write_u16(0xFF00);
        w.write_u16(0x01);
        w.write_i32(2);
        w.write_string("SN").unwrap();
        w.write_string("Mfg").unwrap();
        w.write_string("Prod").unwrap();
        w.write_string("/dev/hidraw0").unwrap();
        let mut bytes = w.into_bytes();
        let total = bytes.len() as u32;
        bytes[0..4].copy_from_slice(&total.to_le_bytes());

        let parsed = parse_hid_device_info(&bytes).unwrap();
        assert_eq!(parsed.len(), 1);
        let d = &parsed[0];
        assert_eq!(d.vendor_id, 0x1234);
        assert_eq!(d.product_id, 0x5678);
        assert_eq!(d.interface_number, 2);
        assert_eq!(d.serial_number, "SN");
        assert_eq!(d.path, "/dev/hidraw0");
    }

    #[test]
    fn serial_ports_roundtrip() {
        let mut w = ByteWriter::new();
        w.write_u32(0);
        w.write_u16(2);
        w.write_string("/dev/ttyS0").unwrap();
        w.write_string("/dev/ttyUSB0").unwrap();
        let mut bytes = w.into_bytes();
        let total = bytes.len() as u32;
        bytes[0..4].copy_from_slice(&total.to_le_bytes());

        let parsed = parse_serial_ports(&bytes).unwrap();
        assert_eq!(parsed, vec!["/dev/ttyS0", "/dev/ttyUSB0"]);
    }
}
