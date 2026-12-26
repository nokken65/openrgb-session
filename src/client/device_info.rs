//! Device-info query methods on [`Client`](super::Client).
//!
//! These mirror the SDK's hardware-info payloads (I2C, HID, USB, serial).

use crate::error::Error;
use crate::protocol::packets::{device_info, HidDeviceInfo, UsbDeviceInfo, UsbSerialPort};
use crate::protocol::{DeviceId, PacketId};

use super::Client;

/// Result of [`Client::i2c_bus_info`].
///
/// The per-entry layout is undocumented in the SDK, so the payload is
/// exposed as raw bytes plus the wire-level entry count.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct I2cBusInfo {
    /// Number of I2C bus entries the server reported.
    pub count: u16,
    /// Raw entry bytes, in the order the server sent them.
    pub raw: Vec<u8>,
}

impl Client {
    /// Query I2C bus info.
    ///
    /// Returns the raw blob following the wire `count` field. The format
    /// of each entry is undocumented in the SDK, so only the raw bytes
    /// are exposed — the entry count itself is available via the
    /// `count` field of the returned [`I2cBusInfo`](Self::i2c_bus_info).
    pub async fn i2c_bus_info(&mut self) -> Result<I2cBusInfo, Error> {
        let payload = self
            .request(PacketId::GetI2cBusInfo, DeviceId(0), &[])
            .await?;
        let (count, raw) = device_info::parse_i2c_bus_info(&payload)?;
        Ok(I2cBusInfo { count, raw })
    }

    /// Query attached HID devices.
    pub async fn hid_device_info(&mut self) -> Result<Vec<HidDeviceInfo>, Error> {
        let payload = self
            .request(PacketId::GetHidDeviceInfo, DeviceId(0), &[])
            .await?;
        Ok(device_info::parse_hid_device_info(&payload)?)
    }

    /// Query attached USB devices.
    pub async fn usb_device_info(&mut self) -> Result<Vec<UsbDeviceInfo>, Error> {
        let payload = self
            .request(PacketId::GetUsbDeviceInfo, DeviceId(0), &[])
            .await?;
        Ok(device_info::parse_usb_device_info(&payload)?)
    }

    /// Query available serial ports.
    pub async fn serial_ports(&mut self) -> Result<Vec<String>, Error> {
        let payload = self
            .request(PacketId::GetSerialPorts, DeviceId(0), &[])
            .await?;
        Ok(device_info::parse_serial_ports(&payload)?)
    }

    /// Query USB serial port info.
    pub async fn usb_serial_ports(&mut self) -> Result<Vec<UsbSerialPort>, Error> {
        let payload = self
            .request(PacketId::GetUsbSerialPorts, DeviceId(0), &[])
            .await?;
        Ok(device_info::parse_usb_serial_ports(&payload)?)
    }
}
