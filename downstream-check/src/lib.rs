//! API contract check from an external crate's perspective.
//!
//! Everything here must keep compiling: it pins the shapes downstream
//! code relies on (config construction, handle types, error trait
//! impls). A break here is a breaking change for users, even when the
//! in-crate test suite stays green. `#[non_exhaustive]` rules only
//! apply across crate boundaries, so in-crate tests of the library
//! cannot catch this class of breakage.

#[cfg(test)]
mod api_contract {
    use openrgb_rs_helper::{Addr, Client, Error, SessionConfig};
    use std::time::Duration;

    fn assert_send_sync<T: Send + Sync>() {}

    /// The config must be constructible without a struct literal:
    /// `#[non_exhaustive]` forbids literals outside the defining crate,
    /// so `new` + `with_*` (or field assignment) are the only public ways.
    #[test]
    fn config_is_constructible_externally() {
        let cfg = SessionConfig::new("127.0.0.1:6742")
            .with_client_name("downstream-check")
            .with_client_flags(0)
            .with_connect_timeout(Duration::from_secs(1))
            .with_handshake_timeout(Duration::from_secs(2))
            .with_request_timeout(Duration::from_secs(7))
            .with_batch_timeout(Duration::from_secs(8))
            .with_write_timeout(Duration::from_secs(3))
            .with_drain_timeout(Duration::from_secs(9))
            .with_event_capacity(16)
            .with_command_capacity(4)
            .with_auto_reconnect(false);
        assert_eq!(cfg.addr.as_str(), "127.0.0.1:6742");
        assert_eq!(cfg.request_timeout, Duration::from_secs(7));
        assert!(!cfg.auto_reconnect);

        // A `SocketAddr` works as well as a string.
        let socket: std::net::SocketAddr = "127.0.0.1:6742".parse().unwrap();
        let cfg = SessionConfig::new(socket);
        assert_eq!(cfg.addr.as_str(), "127.0.0.1:6742");
        let cfg = SessionConfig::new(Addr::new("host.example:6742"));
        assert_eq!(cfg.addr.as_str(), "host.example:6742");

        // Direct field mutation stays public API too.
        let mut cfg = SessionConfig::default();
        cfg.addr = "192.168.0.5:6742".into();
        cfg.request_timeout = Duration::from_secs(11);
        assert_eq!(cfg.addr.as_str(), "192.168.0.5:6742");
        assert_eq!(cfg.request_timeout, Duration::from_secs(11));
    }

    /// Handles are shareable across tasks, and the error type is a real
    /// `std::error::Error` (boxed interop, `anyhow`, ...).
    #[test]
    fn public_types_are_send_sync_and_error() {
        assert_send_sync::<Client>();
        assert_send_sync::<SessionConfig>();
        fn _assert_error_impl<E: std::error::Error>() {}
        _assert_error_impl::<Error>();
    }
}
