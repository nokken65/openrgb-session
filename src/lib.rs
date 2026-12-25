//! # openrgb-v6
//!
//! From-scratch Rust client for the OpenRGB SDK, targeting **protocol v6 only**.
//!
//! ## Design notes
//!
//! - **v6 only.** No v4/v5 index-based addressing. Devices have a stable
//!   [`DeviceId`], not an array index.
//! - **Sync protocol, async client.** Parsing/serialization are sync; `tokio`
//!   lives only in the client layer (added later).
//! - **`Result` everywhere.** No panics on malformed server data.
//! - **`#[non_exhaustive]`** on public enums, so we can add variants without
//!   breaking downstream code.

pub mod client;
pub mod error;
pub mod events;
pub mod protocol;

pub mod color;
pub mod consts;

pub mod fingerprint;

pub use client::{Command, OpenRgbClient, ProtocolStream};
pub use error::{Error, ProtocolError};
pub use events::{signal_reason, AckStatus, Event};
pub use fingerprint::{DeviceChanges, DeviceFingerprint};
pub use protocol::{
    Color, ColorMode, ControllerData, ControllerList, DeviceId, Header, LedData, MatrixMap,
    ModeData, PacketId, UpdateLeds, UpdateSingleLed, UpdateZoneLeds, ZoneData, ZoneSegment,
    ZoneType,
};

#[cfg(feature = "test-utils")]
pub mod test_utils;
