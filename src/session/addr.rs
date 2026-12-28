//! The connect address type ([`Addr`], audit A9).

use std::fmt;
use std::net::SocketAddr;

/// Where to connect: a host name or an IP literal (`"host:port"`).
///
/// The string is resolved with [`std::net::ToSocketAddrs`] on *every*
/// (re)connect, so a DNS change is picked up on reconnect without
/// rebuilding the [`SessionConfig`](crate::SessionConfig). A
/// [`SocketAddr`] is accepted too and stored in its literal form —
/// resolution is a no-op for it, but the code path stays uniform.
///
/// # Examples
///
/// ```
/// use openrgb_rs_helper::Addr;
/// use std::net::SocketAddr;
///
/// let from_str: Addr = "127.0.0.1:6742".into();
/// let from_socket: Addr = "127.0.0.1:6742".parse::<SocketAddr>().unwrap().into();
/// assert_eq!(from_str, from_socket);
/// assert_eq!(from_str.as_str(), "127.0.0.1:6742");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Addr(String);

impl Addr {
    /// Wrap a host:port string.
    pub fn new(addr: impl Into<String>) -> Self {
        Self(addr.into())
    }

    /// The underlying host:port string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for Addr {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

impl From<String> for Addr {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl From<SocketAddr> for Addr {
    fn from(s: SocketAddr) -> Self {
        Self(s.to_string())
    }
}

impl fmt::Display for Addr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_str_and_socket_addr_agree() {
        let a: Addr = "127.0.0.1:6742".into();
        let b: Addr = String::from("127.0.0.1:6742").into();
        let c: Addr = "127.0.0.1:6742".parse::<SocketAddr>().unwrap().into();
        assert_eq!(a, b);
        assert_eq!(a, c);
        assert_eq!(a.as_str(), "127.0.0.1:6742");
        assert_eq!(a.to_string(), "127.0.0.1:6742");
    }

    #[test]
    fn new_accepts_owned_and_borrowed() {
        let owned = Addr::new(String::from("localhost:6742"));
        let borrowed = Addr::new("localhost:6742");
        assert_eq!(owned, borrowed);
    }

    #[test]
    fn ipv6_socket_addr_roundtrips() {
        let addr: Addr = "[::1]:6742".parse::<SocketAddr>().unwrap().into();
        assert_eq!(addr.as_str(), "[::1]:6742");
    }
}
