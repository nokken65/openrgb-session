//! Error hierarchy for the crate.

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
}

/// Errors that occur while parsing or serializing wire-level messages.
#[derive(Debug, Error)]
pub enum ProtocolError {
    /// Buffer ended before we could read the requested number of bytes.
    #[error("unexpected end of buffer: needed {needed} bytes, got {got}")]
    UnexpectedEof { needed: usize, got: usize },

    /// Packet ID does not correspond to any known v6 packet type.
    #[error("unknown packet id: {0}")]
    InvalidPacketId(u32),

    /// Claimed packet size exceeds our safety limit.
    ///
    /// Protects against malicious or corrupt headers causing `vec![0; huge]`
    /// OOM allocations.
    #[error("packet too large: {size} bytes (max {max})")]
    PacketTooLarge { size: u32, max: u32 },

    /// String payload was not valid UTF-8.
    #[error("invalid UTF-8 in string")]
    InvalidUtf8(#[from] std::str::Utf8Error),

    /// Boolean field had a value other than 0 or 1.
    #[error("invalid boolean value {0}, expected 0 or 1")]
    InvalidBool(u8),

    /// String is too long for the u16 length prefix.
    #[error("string too long for u16 length prefix: {0} bytes")]
    StringTooLong(usize),

    /// Server replied with a packet ID we weren't expecting for this request.
    #[error("unexpected packet id: expected {expected:#x}, got {got:#x}")]
    UnexpectedPacketId { expected: u32, got: u32 },

    /// Header magic was not `"ORGB"`.
    #[error("invalid header magic: {got:?}, expected b\"ORGB\"")]
    InvalidMagic { got: [u8; 4] },

    /// Server does not support protocol v6.
    #[error("server protocol version {0} is not supported (need 6+)")]
    UnsupportedProtocolVersion(u32),

    /// `data_size` field does not match actual payload size.
    #[error("data_size mismatch: declared {declared}, but {actual} bytes follow the field")]
    DataSizeMismatch { declared: u32, actual: u32 },

    /// `data_size` is smaller than the size field itself.
    #[error("invalid data_size: {0} (must be >= 4)")]
    InvalidDataSize(u32),

    /// Received a packet while waiting for an event, but it wasn't an event.
    #[error("received packet id {got} while waiting for an event")]
    NotAnEvent { got: u32 },

    /// Required controller capability flag isn't set.
    #[error("feature not supported by this controller: {0}")]
    FeatureNotSupported(&'static str),

    /// A zone index is out of range for the controller.
    #[error("zone index {idx} out of range (controller has {count} zones)")]
    ZoneIndexOutOfRange { idx: usize, count: usize },
}
