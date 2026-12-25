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

// No `unsafe` anywhere in this crate — enforce it so a future dependency
// bump or refactor can't silently introduce it (free trust signal).
#![forbid(unsafe_code)]

// NOTE (review item #44): `#![warn(missing_docs)]` is intentionally not
// enabled yet. The crate documents its modules and functions thoroughly,
// but ~280 public struct fields / enum variants are still undocumented,
// so the lint would emit a wall of warnings (and fail a `clippy -D
// warnings` CI gate). Document those fields first, then flip this on.

pub mod client;
pub mod error;
pub mod events;
pub mod protocol;

pub mod color;
pub mod consts;

pub mod fingerprint;

pub use client::{Client, Command, ProtocolStream};
pub use consts::DeviceType;
pub use error::{ClientError, Error, ProtocolError};
pub use events::{signal_reason, AckStatus, Event, SignalUpdatePayload};
pub use fingerprint::{DeviceChanges, DeviceFingerprint};
pub use protocol::{
    Color, ColorMode, ControllerData, ControllerList, DeviceId, Header, LedData, MatrixMap,
    ModeData, PacketId, UpdateLeds, UpdateSingleLed, UpdateZoneLeds, ZoneData, ZoneSegment,
    ZoneType,
};

#[cfg(feature = "test-utils")]
pub mod test_utils;
