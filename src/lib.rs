//! # openrgb-session
//!
//! From-scratch Rust client for the OpenRGB SDK, targeting **protocol v6 only**.
//!
//! ## Design notes
//!
//! - **v6 only.** No v4/v5 index-based addressing. Devices have a stable
//!   [`DeviceId`], not an array index.
//! - **One session actor per connection.** A single task owns the socket and
//!   all mutable state; [`Client`] is a cheap `Clone` handle whose methods all
//!   take `&self`. Writes are validated against the cached geometry *inside*
//!   the actor before any byte hits the wire.
//! - **`Result` everywhere.** No panics on malformed server data.
//! - **`#[non_exhaustive]`** on public enums, so we can add variants without
//!   breaking downstream code.

// No `unsafe` anywhere in this crate — enforce it so a future dependency
// bump or refactor can't silently introduce it (free trust signal).
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod error;
pub mod events;
pub mod protocol;
pub mod session;

pub mod consts;

pub mod fingerprint;

pub use consts::DeviceType;
pub use error::ProtocolError;
pub use events::{signal_reason, AckStatus, Event, SignalUpdatePayload};
pub use fingerprint::{DeviceChanges, DeviceFailure, DeviceFingerprint};
pub use protocol::{
    Color, ColorMode, ControllerData, ControllerList, DeviceId, Header, LedData, MatrixMap,
    ModeData, PacketId, PluginIndex, SaveMode, UpdateLeds, UpdateMode, UpdateSingleLed,
    UpdateZoneLeds, UpdateZoneMode, ZoneData, ZoneSegment, ZoneType,
};
pub use session::{
    Addr, Client, Error, EventStream, FaultSnapshot, Freshness, I2cBusInfo, LookupError,
    ProfileLoadStatus, RefreshReport, SessionConfig, SessionFault, Snapshot, StatsSnapshot,
    ValidationError,
};

#[cfg(feature = "test-utils")]
pub mod test_utils;
