//! Error taxonomy for the actor-based session architecture.
//!
//! Clean separation of failure classes:
//!
//! - [`Error::Session`] — session is unusable; a new TCP session is the only
//!   sound resolution of the resulting wire ambiguity.
//! - [`Error::Protocol`] — malformed / truncated data from the peer.
//! - [`Error::Validation`] — the call is invalid for the current device
//!   state; rejected before a single byte hits the wire. Session healthy.
//! - [`Error::ServerRejected`] — server answered with a non-OK `Ack`.
//! - [`Error::Timeout`] — a deadline expired. Request *and* write
//!   timeouts invalidate the session: delivered bytes cannot be un-sent,
//!   so silently retrying them would duplicate side effects.
//! - [`Error::Io`] — anything else.
//!
//! The machine-readable [`SessionFault`] enum replaces the old
//! string-carrying death cause: supervisors can branch programmatically
//! (`Eof` → backoff; `MalformedHeader` → don't retry blindly).

use std::time::Duration;

use thiserror::Error;

use crate::events::AckStatus;
use crate::protocol::{DeviceId, PacketId};

/// Top-level error type for the session-based client.
///
/// `#[non_exhaustive]`: new variants may be added in any release,
/// so external matches must include a wildcard arm.
#[non_exhaustive]
#[derive(Debug, Error)]
pub enum Error {
    /// The session is unusable; the caller must reconnect (or the actor
    /// auto-reconnects and the call surfaces this anyway).
    ///
    /// Any wire-level uncertainty that cannot be resolved in place makes
    /// the session invalid: v6 has no sequence numbers, so a late reply
    /// from the old session is indistinguishable from a reply to a new
    /// request. A new TCP session physically cannot contain them.
    #[error("session fault: {0}")]
    Session(#[from] SessionFault),

    /// Malformed or truncated data from the peer (parsing failure).
    ///
    /// Framing-level corruptions (bad magic, oversized frames) are
    /// [`SessionFault`](Error::Session) instead — the stream cannot be
    /// resynchronized.
    #[error("protocol error: {0}")]
    Protocol(#[from] crate::error::ProtocolError),

    /// The call is invalid for the current device state.
    ///
    /// Rejected before a single byte hits the wire; the session remains
    /// healthy.
    #[error("validation error: {0}")]
    Validation(#[from] ValidationError),

    /// The server rejected the request with a non-OK `Ack`.
    #[error("server rejected packet {packet:?} for device {device:?}: {status:?}")]
    ServerRejected {
        /// Packet ID of the rejected request.
        packet: PacketId,
        /// Device the request targeted.
        device: DeviceId,
        /// The rejection status the server sent.
        status: AckStatus,
    },

    /// A deadline expired.
    ///
    /// Only the connect and handshake deadlines surface here — both are
    /// retriable (no bytes of the session were committed). A request or
    /// write deadline *invalidates the session* instead and arrives as
    /// [`Error::Session`] with [`SessionFault::RequestTimeout`] /
    /// [`SessionFault::WriteTimeout`]: delivered bytes cannot be un-sent,
    /// so silently retrying them would duplicate side effects.
    /// Validation and rejection errors leave the session healthy.
    #[error("operation timed out after {after:?}")]
    Timeout {
        /// Which operation timed out.
        op: Op,
        /// The deadline that expired.
        after: Duration,
    },

    /// Underlying I/O failure that is not part of a session fault.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

impl Error {
    /// Whether this error means the session is unusable.
    pub fn is_session_fault(&self) -> bool {
        matches!(self, Error::Session(_))
    }
}

/// The session is unusable; a new TCP session is required.
///
/// Machine-readable: supervisors branch programmatically instead of
/// matching on error strings.
#[non_exhaustive]
#[derive(Debug, Error)]
pub enum SessionFault {
    /// Peer closed the connection (EOF).
    #[error("connection closed by peer")]
    Eof,

    /// Framing corruption: bad header magic or malformed header.
    ///
    /// The byte stream cannot be resynchronized — every later frame would
    /// be garbage.
    #[error("malformed packet header: {reason}")]
    MalformedHeader {
        /// Human-readable diagnosis.
        reason: String,
    },

    /// A frame claimed a size beyond the safety limit.
    #[error("oversized frame: {size} bytes exceeds limit {max}")]
    OversizedFrame {
        /// Size claimed by the packet header.
        size: u32,
        /// The limit that was exceeded.
        max: u32,
    },

    /// Write I/O error (connection reset, broken pipe, ...).
    ///
    /// Note: a write *deadline* expiry is [`SessionFault::WriteTimeout`] —
    /// also a fault, because partial delivery cannot be ruled out.
    #[error("write failed: {0}")]
    WriteIo(#[source] std::io::Error),

    /// Read I/O error (connection reset, broken pipe, ...).
    #[error("read failed: {0}")]
    ReadIo(#[source] std::io::Error),

    /// Waiting for a request reply exceeded the deadline.
    ///
    /// The server may have received the request, and its late reply would
    /// be indistinguishable from a reply to a future request — the only
    /// sound resolution is a new session (replaces the old tombstone/TTL
    /// mechanism entirely).
    #[error("request timed out after {0:?}")]
    RequestTimeout(Duration),

    /// The outbound write deadline expired.
    ///
    /// The kernel may have accepted part (or all) of the frame before the
    /// socket stalled, so the delivered-bytes question cannot be answered
    /// in place: the session is invalidated and reconnects.
    /// The old behaviour — keep the offset and silently retry behind the
    /// caller's back — broke the "error means not delivered" contract and
    /// could duplicate FLASH-mutating operations (save_profile,
    /// save_mode, configure).
    #[error("write timed out after {0:?}")]
    WriteTimeout(Duration),

    /// Session was shut down explicitly.
    #[error("session shutdown")]
    Shutdown,

    /// A planned reconnect is rebuilding the session: an explicit
    /// `Client::reconnect()`, or queued work failing because the session
    /// is being replaced. Distinct from [`SessionFault::Shutdown`] so
    /// routine reconnects don't inflate the shutdown counter or tell
    /// waiters the client was closed. The session is unusable until the
    /// new connection is established, like other fatal faults.
    #[error("session is reconnecting")]
    Reconnecting,
}

/// Validation errors: the call is invalid for the current device state.
///
/// Rejected in the actor before serialization; nothing reaches the wire.
#[non_exhaustive]
#[derive(Debug, Clone, Error)]
pub enum ValidationError {
    /// The device is not in the cache (never fetched, or evicted).
    #[error("device {0} is not cached — fetch it with controller_data() first")]
    NoSuchDevice(DeviceId),

    /// Single-LED index out of range.
    #[error("LED index {idx} out of range (device has {count} LEDs)")]
    LedIndex {
        /// Requested LED index.
        idx: u32,
        /// Number of LEDs the device actually has.
        count: u32,
    },

    /// Zone index out of range.
    #[error("zone index {idx} out of range (device has {count} zones)")]
    ZoneIndex {
        /// Requested zone index.
        idx: i32,
        /// Number of zones the device actually has.
        count: usize,
    },

    /// Mode index out of range.
    #[error("mode index {idx} out of range (device has {count} modes)")]
    ModeIndex {
        /// Requested mode index.
        idx: i32,
        /// Number of modes the device actually has.
        count: usize,
    },

    /// The provided color count doesn't match the target geometry.
    #[error("color count mismatch: got {got}, expected {expected}")]
    ColorCount {
        /// Number of colors provided.
        got: usize,
        /// Number of colors expected.
        expected: usize,
    },

    /// Zone resize size out of the zone's `[min, max]` bounds.
    #[error("zone size {got} out of bounds ({min}..={max})")]
    ZoneSize {
        /// Requested size.
        got: u32,
        /// Minimum allowed size.
        min: u32,
        /// Maximum allowed size.
        max: u32,
    },

    /// A negative value where the wire format requires non-negative.
    #[error("{field} value {value} is negative (must be >= 0)")]
    NegativeValue {
        /// Name of the offending field.
        field: &'static str,
        /// The offending value.
        value: i64,
    },

    /// The device does not support the requested feature.
    #[error("feature not supported by device {0}: {1}")]
    FeatureNotSupported(DeviceId, &'static str),

    /// The operation requires the server to have granted local-client status.
    #[error("operation requires local client status (server did not grant it)")]
    NotLocalClient,

    /// The device has no LEDs — nothing to update.
    #[error("device {0} has no LEDs — nothing to update")]
    NoLeds(DeviceId),

    /// The cached layout is not confirmed (pending write or stale).
    ///
    /// Layout-dependent operations refuse to act on unconfirmed geometry.
    #[error("layout for device {0} is not confirmed (pending write or stale)")]
    LayoutUnavailable(DeviceId),
}

/// Which operation an [`Error::Timeout`] refers to.
///
/// Only the retriable deadlines (request/write timeouts are session
/// faults, not [`Error::Timeout`]s) have variants here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Op {
    /// TCP connect.
    Connect,
    /// Protocol handshake (negotiation + client name + flags).
    Handshake,
}

/// Clone helpers: `SessionFault`/`Error` carry `io::Error` (not Clone), so
/// faults are cloned by reconstruction with the same kind and message.
pub(crate) trait CloneFault {
    fn clone_fault(&self) -> SessionFault;
    fn clone_err(&self) -> Error;
}

impl CloneFault for SessionFault {
    fn clone_fault(&self) -> SessionFault {
        match self {
            SessionFault::Eof => SessionFault::Eof,
            SessionFault::MalformedHeader { reason } => SessionFault::MalformedHeader {
                reason: reason.clone(),
            },
            SessionFault::OversizedFrame { size, max } => SessionFault::OversizedFrame {
                size: *size,
                max: *max,
            },
            SessionFault::WriteIo(e) => {
                SessionFault::WriteIo(std::io::Error::new(e.kind(), e.to_string()))
            }
            SessionFault::ReadIo(e) => {
                SessionFault::ReadIo(std::io::Error::new(e.kind(), e.to_string()))
            }
            SessionFault::RequestTimeout(d) => SessionFault::RequestTimeout(*d),
            SessionFault::WriteTimeout(d) => SessionFault::WriteTimeout(*d),
            SessionFault::Shutdown => SessionFault::Shutdown,
            SessionFault::Reconnecting => SessionFault::Reconnecting,
        }
    }

    fn clone_err(&self) -> Error {
        Error::Session(self.clone_fault())
    }
}

impl CloneFault for Error {
    fn clone_fault(&self) -> SessionFault {
        match self {
            Error::Session(f) => f.clone_fault(),
            _ => SessionFault::Shutdown,
        }
    }

    fn clone_err(&self) -> Error {
        match self {
            Error::Session(f) => Error::Session(f.clone_fault()),
            Error::Timeout { op, after } => Error::Timeout {
                op: *op,
                after: *after,
            },
            other => {
                log::debug!("cloning non-clonable error as Io: {other}");
                Error::Io(std::io::Error::other(other.to_string()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_fault_display() {
        let f = SessionFault::Eof;
        assert_eq!(f.to_string(), "connection closed by peer");

        let f = SessionFault::MalformedHeader {
            reason: "bad magic".to_string(),
        };
        assert!(f.to_string().contains("bad magic"));

        let f = SessionFault::OversizedFrame {
            size: 999_999,
            max: 65_535,
        };
        assert!(f.to_string().contains("999999"));
    }

    #[test]
    fn validation_error_display() {
        let e = ValidationError::NoSuchDevice(DeviceId(42));
        assert!(e.to_string().contains("42"));

        let e = ValidationError::LedIndex {
            idx: 100,
            count: 50,
        };
        assert!(e.to_string().contains("100"));
        assert!(e.to_string().contains("50"));
    }

    #[test]
    fn session_fault_detection() {
        let e = Error::Session(SessionFault::Eof);
        assert!(e.is_session_fault());

        let e = Error::Timeout {
            op: Op::Connect,
            after: Duration::from_secs(1),
        };
        assert!(!e.is_session_fault());
    }
}
