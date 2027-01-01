//! Session configuration: everything the actor needs to (re)connect.
//!
//! Kept beside the actor (not inside it) so the connect API and the
//! handles can name `SessionConfig` without referencing actor internals.

use std::time::Duration;

use crate::consts::client_flag;
use crate::protocol::MAX_PACKET_SIZE;
use crate::session::addr::Addr;

/// Default event broadcast capacity.
const DEFAULT_EVENT_CAPACITY: usize = 1024;

/// Default command-channel capacity.
const DEFAULT_COMMAND_CAPACITY: usize = 256;

/// Configuration for a session.
///
/// Construct with [`SessionConfig::new`] and tune with the `with_*`
/// builders (or by assigning the public fields afterwards):
///
/// ```
/// use openrgb_session::SessionConfig;
/// use std::time::Duration;
///
/// let cfg = SessionConfig::new("127.0.0.1:6742")
///     .with_request_timeout(Duration::from_secs(10));
/// ```
///
/// `#[non_exhaustive]`: fields may be added between minor versions, so
/// struct literals are not part of the public contract — outside this
/// crate they do not compile at all.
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
    /// How long the profile-load helpers
    /// ([`load_profile_and_refresh`](crate::session::Client::load_profile_and_refresh)
    /// and
    /// [`load_profile_and_force_custom`](crate::session::Client::load_profile_and_force_custom))
    /// wait for the server's profile-load confirmation (`ProfileLoaded`
    /// / `ActiveProfileChanged`) before falling back to a best-effort
    /// re-sync. Defaults to 5 seconds.
    pub profile_load_timeout: Duration,
    /// Broadcast capacity for event notifications.
    pub event_capacity: usize,
    /// Budget for [`close`](crate::session::Client::close): how long the
    /// caller waits for the actor to exit before giving up with
    /// [`SessionFault::Shutdown`](crate::session::SessionFault::Shutdown).
    /// The actor's final write flush draws from the same budget, and the
    /// wait covers the whole round trip, including a Close command
    /// queued behind a long inline request. Defaults to 5 seconds.
    pub close_timeout: Duration,
    /// Largest incoming frame the client will accept, in bytes. A frame
    /// whose header claims more fails the session *before* its payload
    /// buffer is allocated, so a bogus (or hostile) header cannot make
    /// the client allocate arbitrary memory. Applies from the very
    /// first frame — the negotiation handshake included. Defaults to
    /// the protocol's wire limit
    /// ([`MAX_PACKET_SIZE`](crate::protocol::MAX_PACKET_SIZE)); lower
    /// it to tighten the memory bound, raise it never — values above
    /// the wire limit are clamped down to it.
    pub max_frame_size: u32,
    /// Command-channel capacity. The channel is bounded: a
    /// slow or busy actor applies backpressure to senders instead of
    /// accumulating commands without limit. LED frames still coalesce
    /// latest-wins inside the actor.
    pub command_capacity: usize,
    /// Automatically reconnect after a session fault.
    pub auto_reconnect: bool,
}

impl SessionConfig {
    /// Config for a server at `addr`, all other settings at their
    /// defaults. `addr` accepts `&str`, `String` or
    /// [`std::net::SocketAddr`] via `Into`.
    pub fn new(addr: impl Into<Addr>) -> Self {
        Self {
            addr: addr.into(),
            ..Self::default()
        }
    }

    /// Set the client name shown in the OpenRGB UI.
    pub fn with_client_name(mut self, name: impl Into<String>) -> Self {
        self.client_name = name.into();
        self
    }

    /// Set the client capability flags sent in `SetClientFlags`
    /// during the handshake.
    pub fn with_client_flags(mut self, flags: u32) -> Self {
        self.client_flags = flags;
        self
    }

    /// Set the TCP connect deadline.
    pub fn with_connect_timeout(mut self, d: Duration) -> Self {
        self.connect_timeout = d;
        self
    }

    /// Set the total handshake budget.
    pub fn with_handshake_timeout(mut self, d: Duration) -> Self {
        self.handshake_timeout = d;
        self
    }

    /// Set the per-request reply deadline.
    pub fn with_request_timeout(mut self, d: Duration) -> Self {
        self.request_timeout = d;
        self
    }

    /// Set the total budget for one pipelined descriptor batch fetch.
    pub fn with_batch_timeout(mut self, d: Duration) -> Self {
        self.batch_timeout = d;
        self
    }

    /// Set the per-drain write deadline.
    pub fn with_write_timeout(mut self, d: Duration) -> Self {
        self.write_timeout = d;
        self
    }

    /// Set the total budget for one outbound drain pass.
    pub fn with_drain_timeout(mut self, d: Duration) -> Self {
        self.drain_timeout = d;
        self
    }

    /// Set the profile-load confirmation budget (see
    /// [`profile_load_timeout`](Self::profile_load_timeout)).
    pub fn with_profile_load_timeout(mut self, d: Duration) -> Self {
        self.profile_load_timeout = d;
        self
    }

    /// Set the event broadcast capacity.
    pub fn with_event_capacity(mut self, capacity: usize) -> Self {
        self.event_capacity = capacity;
        self
    }

    /// Set the [`close`](crate::session::Client::close) budget.
    pub fn with_close_timeout(mut self, d: Duration) -> Self {
        self.close_timeout = d;
        self
    }

    /// Set the largest accepted incoming frame (see
    /// [`max_frame_size`](Self::max_frame_size)). Values above the
    /// protocol's wire limit are clamped down to it, so the field
    /// always holds the effective limit.
    pub fn with_max_frame_size(mut self, max: u32) -> Self {
        self.max_frame_size = max.min(MAX_PACKET_SIZE);
        self
    }

    /// Set the command-channel capacity.
    pub fn with_command_capacity(mut self, capacity: usize) -> Self {
        self.command_capacity = capacity;
        self
    }

    /// Control automatic reconnect after a session fault.
    pub fn with_auto_reconnect(mut self, yes: bool) -> Self {
        self.auto_reconnect = yes;
        self
    }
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
            close_timeout: Duration::from_secs(5),
            profile_load_timeout: Duration::from_secs(5),
            max_frame_size: MAX_PACKET_SIZE,
            command_capacity: DEFAULT_COMMAND_CAPACITY,
            auto_reconnect: true,
        }
    }
}
