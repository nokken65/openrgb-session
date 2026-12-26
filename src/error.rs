//! Error hierarchy for the crate.

use std::time::Duration;

use crate::events::AckStatus;
use crate::protocol::DeviceId;
use thiserror::Error;

/// Top-level error type used throughout the crate.
#[derive(Debug, Error)]
pub enum Error {
    /// Underlying I/O failure (socket closed, connection reset, etc.).
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// Malformed or invalid protocol message.
    #[error("protocol error: {0}")]
    Protocol(#[from] ProtocolError),

    /// An operation (connect, read, request) exceeded its deadline.
    ///
    /// Prefer matching on this variant instead of inspecting
    /// [`Error::Io`] for `ErrorKind::TimedOut`.
    #[error("operation timed out after {0:?}")]
    Timeout(Duration),

    /// The server rejected our request with a non-OK `Ack`.
    ///
    /// Raised immediately when the server answers an error ACK (e.g.
    /// `ErrorInvalidId`) instead of the expected response — no need to
    /// wait for the read timeout.
    #[error("server rejected the request: {0:?}")]
    ServerRejected(AckStatus),

    /// Client-side condition detected before any packet was sent.
    #[error(transparent)]
    Client(#[from] ClientError),
}

/// Errors that occur while parsing or serializing wire-level messages.
#[derive(Debug, Clone, Error)]
pub enum ProtocolError {
    /// Buffer ended before we could read the requested number of bytes.
    #[error("unexpected end of buffer: needed {needed} bytes, got {got}")]
    UnexpectedEof {
        /// Number of bytes the reader still needed.
        needed: usize,
        /// Number of bytes actually available.
        got: usize,
    },

    /// Claimed packet size exceeds our safety limit.
    ///
    /// Protects against malicious or corrupt headers causing `vec![0; huge]`
    /// OOM allocations.
    #[error("packet too large: {size} bytes (max {max})")]
    PacketTooLarge {
        /// Size claimed by the packet header.
        size: u32,
        /// Safety limit that was exceeded.
        max: u32,
    },

    /// String payload was not valid UTF-8.
    #[error("invalid UTF-8 in string")]
    InvalidUtf8(#[from] std::str::Utf8Error),

    /// Boolean field had a value other than 0 or 1.
    #[error("invalid boolean value {0}, expected 0 or 1")]
    InvalidBool(u8),

    /// String is too long for its length prefix.
    ///
    /// `prefix` names the wire field that couldn't hold the length
    /// (`"u16"` or `"u32"`), so the message is accurate for both string
    /// flavors.
    #[error("string too long: {len} bytes (u{prefix} length prefix limit {max})")]
    StringTooLong {
        /// Actual string length in bytes.
        len: usize,
        /// Width of the length prefix on the wire (`16` or `32`).
        prefix: u8,
        /// Maximum allowed by the length prefix.
        max: u32,
    },

    /// Header magic was not `b"ORGB"`.
    #[error("invalid header magic: {got:?}, expected b\"ORGB\"")]
    InvalidMagic {
        /// The four bytes found where `b"ORGB"` was expected.
        got: [u8; 4],
    },

    /// Server does not support protocol v6.
    #[error("server protocol version {0} is not supported (need 6+)")]
    UnsupportedProtocolVersion(u32),

    /// `data_size` field does not match actual payload size.
    #[error("data_size mismatch: declared {declared}, but {actual} bytes follow the field")]
    DataSizeMismatch {
        /// Size declared by the payload's leading field.
        declared: u32,
        /// Size actually observed.
        actual: u32,
    },

    /// `data_size` is smaller than the size field itself.
    #[error("invalid data_size: {0} (must be >= 4)")]
    InvalidDataSize(u32),

    /// Server replied with a packet ID we weren't expecting for this request.
    #[error("unexpected packet id: expected {expected:#x}, got {got:#x}")]
    UnexpectedPacketId {
        /// Packet ID we asked for.
        expected: u32,
        /// Packet ID the server replied with.
        got: u32,
    },

    /// Received a packet while waiting for an event, but it wasn't an event.
    #[error("received packet id {got} while waiting for an event")]
    NotAnEvent {
        /// Raw packet ID of the packet that wasn't an event.
        got: u32,
    },

    /// More items than the wire format's counter field can represent.
    ///
    /// Guards against silent truncation: a `u16` counter wrapping to a
    /// small value would produce a corrupt packet with a lying `data_size`.
    #[error("too many items: {count} (wire counter max is {max})")]
    TooManyItems {
        /// Number of items to serialize.
        count: usize,
        /// Maximum the wire counter field can represent.
        max: u32,
    },

    /// Matrix map `len` field is malformed.
    ///
    /// The wire layout is `u32 height + u32 width + u32 positions...`, so
    /// the length must be at least 8 and `(len - 8)` must be divisible by 4.
    /// Anything else would make the parser eat neighbouring fields.
    #[error("invalid matrix map: length {0} (must be >= 8 and (len - 8) divisible by 4)")]
    InvalidMatrixMap(u16),

    /// Matrix map dimensions don't match the number of positions.
    #[error("matrix map size mismatch: {height}x{width} expects {expected} entries, got {actual}")]
    MatrixMapSizeMismatch {
        /// Matrix map height.
        height: u32,
        /// Matrix map width.
        width: u32,
        /// Expected `height * width` entry count.
        expected: usize,
        /// Actual entry count found.
        actual: usize,
    },

    /// Required controller capability flag isn't set.
    #[error("feature not supported by this controller: {0}")]
    FeatureNotSupported(&'static str),

    /// A zone index is out of range for the controller.
    #[error("zone index {idx} out of range (controller has {count} zones)")]
    ZoneIndexOutOfRange {
        /// Requested zone index.
        idx: usize,
        /// Number of zones the controller actually has.
        count: usize,
    },

    /// Controller data is not in the client's cache.
    ///
    /// This is a client-side state problem, not a server capability
    /// problem — fetch the controller with
    /// [`get_controller_data`](crate::Client::get_controller_data)
    /// first.
    #[error("controller {0:?} is not in the cache — call get_controller_data first")]
    NotCached(DeviceId),

    /// Negative zone index where the wire format carries an unsigned one.
    #[error("invalid zone index {0}: must be >= 0 for this packet")]
    InvalidZoneIndex(i32),

    /// Value is too large for a signed wire field.
    ///
    /// Guards against silent wraparound: e.g. `u32::MAX` cast to `i32`
    /// would travel the wire as `-1`.
    #[error(
        "{field} value {value} is out of range for a signed 32-bit wire field (max {})",
        i32::MAX
    )]
    NegativeValue {
        /// Name of the field that couldn't be represented.
        field: &'static str,
        /// The offending value.
        value: i64,
    },

    /// Server-provided JSON did not deserialize into the requested type.
    ///
    /// Produced by [`get_settings_typed`](crate::Client::get_settings_typed)
    /// when the payload for `key` doesn't match the caller's `T`.
    #[cfg(feature = "serde")]
    #[error("settings JSON for '{0}' is invalid: {1}")]
    InvalidJson(String, String),

    /// A field value falls outside its advertised range.
    ///
    /// Guards `ModeData.speed`/`brightness` (and similar) against public
    /// mutable fields being set outside `min..=max` before sending.
    #[error("{field} value {value} is out of range {min}..={max}")]
    OutOfRange {
        /// Field name (e.g. `"speed"`).
        field: &'static str,
        /// The offending value.
        value: u32,
        /// Lowest accepted value.
        min: u32,
        /// Highest accepted value.
        max: u32,
    },
}

/// Errors for client-side operations that never reach the server.
#[derive(Debug, Error)]
pub enum ClientError {
    /// The operation requires local client status, which this client
    /// does not have.
    ///
    /// Raised client-side before sending, so the caller doesn't pay a
    /// round-trip for a guaranteed [`AckStatus::ErrorNotAllowed`](crate::events::AckStatus::ErrorNotAllowed)
    /// from the server.
    #[error("operation requires local client status (server did not grant {LOCAL_CLIENT})", LOCAL_CLIENT = crate::consts::server_flag::LOCAL_CLIENT)]
    NotLocalClient,

    /// The cached controller descriptor is stale and can't be trusted for
    /// this operation (e.g. its LED layout was invalidated by a geometry
    /// change such as [`resize_zone`](crate::Client::resize_zone)).
    ///
    /// Raised client-side instead of serializing a packet against a known
    /// stale layout. Re-fetch with `get_controller_data` and retry.
    #[error(
        "controller {0:?} has stale cached geometry — re-fetch with get_controller_data and retry"
    )]
    StaleCache(crate::protocol::DeviceId),

    /// A request with the same (packet id, device id) is already awaiting
    /// its reply.
    ///
    /// The v6 protocol matches replies by (packet_id, device_id) alone,
    /// so two concurrent requests to the same target are
    /// indistinguishable on the wire. The second request is rejected
    /// client-side instead of silently stealing the first one's reply
    /// slot.
    #[error(
        "a request with packet id {packet_id:?} for device {device_id:?} is already in flight"
    )]
    DuplicateRequest {
        /// Packet ID of the conflicting request.
        packet_id: crate::protocol::PacketId,
        /// Device ID of the conflicting request.
        device_id: crate::protocol::DeviceId,
    },
}
