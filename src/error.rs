//! Wire-level error type.
//!
//! The session/client error hierarchy lives in
//! [`session::errors`](crate::session::errors) — [`Error` there][crate::session::Error]
//! is the type every public client method returns. This module holds
//! only [`ProtocolError`]: failures of parsing/serializing wire messages,
//! wrapped by the session error as `Error::Protocol`.
//!
//! (The old root `Error` enum — a parallel hierarchy with `Io`/`Protocol`/
//! `Timeout`/`ServerRejected` — removed: two public error
//! trees confused everyone, and only the session one is real.)

use thiserror::Error;

/// Errors that occur while parsing or serializing wire-level messages.
///
/// `#[non_exhaustive]`: new variants may be added in any release,
/// so external matches must include a wildcard arm.
#[non_exhaustive]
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

    /// Wire body length doesn't match the fixed size the packet format
    /// requires.
    ///
    /// Distinct from [`ProtocolError::DataSizeMismatch`]: that variant is
    /// about a payload's own leading `data_size` field disagreeing with
    /// the bytes that follow it; this one is about the body itself being
    /// the wrong size for a fixed-format packet (e.g. a truncated
    /// `SetServerFlags`).
    #[error("invalid body length: {actual} bytes (expected {expected})")]
    InvalidLength {
        /// Size the packet format requires.
        expected: u32,
        /// Size actually observed.
        actual: u32,
    },

    /// `data_size` is smaller than the size field itself.
    #[error("invalid data_size: {0} (must be >= 4)")]
    InvalidDataSize(u32),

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

    /// A request expected a data response, but the server answered with an
    /// OK Ack and no payload — the data never arrived.
    #[error("server acknowledged the request with OK but sent no data")]
    EmptyAckForDataRequest,

    /// A string destined for the wire contains an internal NUL byte.
    ///
    /// The v6 wire format is null-terminated, so an embedded NUL would
    /// truncate the string server-side (or desynchronize framing).
    #[error("string contains a null byte")]
    StringContainsNul,

    /// Negative zone index where the wire format carries an unsigned one.
    #[error("invalid zone index {0}: must be >= 0 for this packet")]
    InvalidZoneIndex(i32),

    /// A value that must be non-negative on the wire is negative.
    ///
    /// Guards against silent sign flip: values like a zone's `new_size`
    /// travel the wire as unsigned-looking fields and would be
    /// misinterpreted by the server. Negative zone *indices* are
    /// rejected with [`Self::InvalidZoneIndex`] instead.
    #[error("{field} value {value} is negative (must be >= 0 for this packet)")]
    NegativeValue {
        /// Name of the offending field (e.g. `"new_size"`).
        field: &'static str,
        /// The offending value.
        value: i64,
    },

    /// Server-provided JSON did not deserialize into the expected shape.
    ///
    /// Produced by the `serde`-gated settings helpers
    /// ([`get_settings_typed`](crate::session::Client::get_settings_typed),
    /// [`network_writable_sections`](crate::session::Client::network_writable_sections))
    /// when a server payload doesn't match what the caller expects.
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
