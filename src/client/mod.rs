//! Clients for the OpenRGB v6 protocol.
//!
//! The library is **async only** — `OpenRgbClient` and `ProtocolStream` both
//! require a Tokio runtime.

pub mod command;
pub mod openrgb_client;
pub mod stream;

pub use command::Command;
pub use openrgb_client::OpenRgbClient;
pub use stream::ProtocolStream;
