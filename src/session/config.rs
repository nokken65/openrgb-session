//! Session configuration: everything the actor needs to (re)connect.
//!
//! Kept beside the actor (not inside it) so the connect API and the
//! handles can name `SessionConfig` without referencing actor internals.

use std::time::Duration;

use crate::consts::client_flag;
use crate::session::addr::Addr;

/// Default event broadcast capacity.
const DEFAULT_EVENT_CAPACITY: usize = 1024;

/// Default command-channel capacity.
const DEFAULT_COMMAND_CAPACITY: usize = 256;

/// Configuration for a session.
///
/// `#[non_exhaustive]`: fields may be added between minor versions —
/// construct with a struct literal that ends in `..Default::default()`
/// (the functional-update form keeps working when new fields appear).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct SessionConfig {
    /// Server address (accepts `&str`, `String` or
    /// [`std::net::SocketAddr`] via `Into`). Re-resolved on every
    /// (re)connect, so DNS changes are picked up without rebuilding the
    /// config.
    pub addr: Addr,
    /// Client name shown in the OpenRGB UI.
    pub client_name: String,
    /// Client capability flags sent in `SetClientFlags` during the
    /// handshake. Defaults to
    /// [`client_flag::DEFAULT`](crate::consts::client_flag::DEFAULT):
    /// every supported API + `REQUEST_LOCAL_CLIENT`. Narrowing the
    /// set disables the corresponding server APIs; clearing
    /// `REQUEST_LOCAL_CLIENT` makes OpenRGB never grant `LOCAL_CLIENT`,
    /// so profile/settings writes fail fast with
    /// [`ValidationError::NotLocalClient`](crate::session::ValidationError::NotLocalClient).
    pub client_flags: u32,
    /// Deadline for the TCP connect attempt (a server that
    /// accepts but never answers must not hang the actor forever).
    pub connect_timeout: Duration,
    /// Total budget for the whole handshake (negotiation + client name +
    /// client/server flags).
    pub handshake_timeout: Duration,
    /// Per-request reply deadline.
    pub request_timeout: Duration,
    /// Total (non-resettable) budget for one pipelined descriptor
    /// batch fetch inside the actor. [`request_timeout`](Self::request_timeout)
    /// is an *idle* deadline reset by every received frame — including
    /// unrelated pushes — so a server that pushes often enough would
    /// otherwise keep a stalled batch alive forever. This budget
    /// bounds the whole batch regardless of traffic. Expiry is a
    /// session fault, like a request timeout.
    pub batch_timeout: Duration,
    /// Per-drain write deadline. Expiry is a *session fault*
    /// ([`SessionFault::WriteTimeout`](crate::session::SessionFault::WriteTimeout)):
    /// the kernel may have taken part of the frame, so "not delivered"
    /// cannot be claimed and silently retrying would duplicate side
    /// effects.
    pub write_timeout: Duration,
    /// Total budget for one outbound drain pass: every
    /// single write is bounded by [`write_timeout`](Self::write_timeout),
    /// but a peer that accepts bytes dribblingly (a little every few
    /// seconds) would otherwise stretch the drain — and with it the
    /// actor loop — indefinitely. Expiry is a session fault.
    pub drain_timeout: Duration,
    /// Broadcast capacity for event notifications.
    pub event_capacity: usize,
    /// Command-channel capacity. The channel is bounded: a
    /// slow or busy actor applies backpressure to senders instead of
    /// accumulating commands without limit. LED frames still coalesce
    /// latest-wins inside the actor.
    pub command_capacity: usize,
    /// Automatically reconnect after a session fault.
    pub auto_reconnect: bool,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            addr: Addr::new("127.0.0.1:6742"),
            client_name: "openrgb-v6".to_string(),
            client_flags: client_flag::DEFAULT,
            connect_timeout: Duration::from_secs(5),
            handshake_timeout: Duration::from_secs(10),
            request_timeout: Duration::from_secs(5),
            batch_timeout: Duration::from_secs(30),
            write_timeout: Duration::from_secs(5),
            drain_timeout: Duration::from_secs(30),
            event_capacity: DEFAULT_EVENT_CAPACITY,
            command_capacity: DEFAULT_COMMAND_CAPACITY,
            auto_reconnect: true,
        }
    }
}
