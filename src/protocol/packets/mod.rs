//! Wire-format payloads for individual OpenRGB v6 packets.
//!
//! Each submodule covers one group of packet IDs (LED updates, mode control,
//! zone configuration, profiles, plugins, settings, device info). Types here
//! implement `parse` (from [`ByteReader`](crate::protocol::ByteReader)) and
//! `serialize` (to [`ByteWriter`](crate::protocol::ByteWriter)) helpers.

pub mod configure;
pub mod configure_zone;
pub mod controller;
pub mod controller_list;
pub mod device_info;
pub mod led;
pub mod mode;
pub mod plugin;
pub mod profile;
pub mod settings;
pub mod update_leds;
pub mod update_mode;
pub mod zone;

pub use controller::ControllerData;
pub use controller_list::ControllerList;
pub use device_info::{HidDeviceInfo, UsbDeviceInfo, UsbSerialPort};
pub use led::LedData;
pub use mode::{ColorMode, ModeData};
pub use plugin::PluginInfo;
pub use profile::{
    parse_null_terminated, parse_profile_list, serialize_json, serialize_profile_list,
    serialize_profile_name,
};
pub use update_leds::{UpdateLeds, UpdateSingleLed, UpdateZoneLeds};
pub use update_mode::{SaveMode, UpdateMode, UpdateZoneMode};
pub use zone::{MatrixMap, ZoneData, ZoneSegment, ZoneType};
