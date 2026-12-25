//! Async OpenRGB packet stream over TCP.
//!
//! Named `ProtocolStream` (not `AsyncProtocolStream`) since the sync
//! variant was removed — the `Async` prefix would be redundant.

use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, ToSocketAddrs};

use crate::error::Error;
use crate::protocol::{Header, HEADER_SIZE};

/// Default read timeout per packet.
///
/// If a `request` doesn't get a response in this window, we surface an
/// `io::ErrorKind::TimedOut` instead of hanging forever.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

/// Async OpenRGB packet stream over TCP.
#[derive(Debug)]
pub struct ProtocolStream {
    stream: TcpStream,
    timeout: Duration,
}

impl ProtocolStream {
    /// Open a TCP connection and configure the socket for low-latency
    /// packet exchange.
    ///
    /// Sets `TCP_NODELAY` (kills Nagle's algorithm — critical for high-FPS
    /// LED updates, since our packets are tiny) and applies
    /// [`DEFAULT_TIMEOUT`] to each `read`.
    pub async fn connect(addr: impl ToSocketAddrs) -> Result<Self, Error> {
        let stream = TcpStream::connect(addr).await?;
        stream.set_nodelay(true)?;
        Ok(Self {
            stream,
            timeout: DEFAULT_TIMEOUT,
        })
    }

    /// Override the timeout applied to each `read` call.
    pub fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    /// The remote address this stream is connected to.
    pub fn peer_addr(&self) -> io::Result<SocketAddr> {
        self.stream.peer_addr()
    }

    /// Send one full packet (header + payload).
    pub async fn send(&mut self, header: &Header, payload: &[u8]) -> Result<(), Error> {
        debug_assert_eq!(
            header.packet_size as usize,
            payload.len(),
            "header.packet_size must equal payload length"
        );
        self.stream.write_all(&header.serialize()).await?;
        if !payload.is_empty() {
            self.stream.write_all(payload).await?;
        }
        Ok(())
    }

    /// Read one full packet from the server, with a per-read timeout.
    ///
    /// The timeout applies to the header read and the payload read
    /// separately — a slow-drip server could stretch total time to
    /// `2 * timeout`, but cannot hang forever.
    pub async fn read(&mut self) -> Result<(Header, Vec<u8>), Error> {
        let mut header_buf = [0u8; HEADER_SIZE];
        tokio::time::timeout(self.timeout, self.stream.read_exact(&mut header_buf))
            .await
            .map_err(|_| {
                Error::Io(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "timed out reading packet header",
                ))
            })??;
        let header = Header::parse(&header_buf)?;

        let size = header.packet_size as usize;
        let mut payload = vec![0u8; size];
        if size > 0 {
            tokio::time::timeout(self.timeout, self.stream.read_exact(&mut payload))
                .await
                .map_err(|_| {
                    Error::Io(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "timed out reading packet payload",
                    ))
                })??;
        }
        Ok((header, payload))
    }

    /// Write raw bytes to the socket (one `write_all` for the whole slice).
    ///
    /// Used by the `Command` batch API to send multiple concatenated
    /// packets in a single TCP write.
    pub async fn write_raw(&mut self, bytes: &[u8]) -> Result<(), Error> {
        if !bytes.is_empty() {
            self.stream.write_all(bytes).await?;
        }
        Ok(())
    }

    /// Current per-read timeout.
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Shutdown the write half of the socket, sending FIN to the peer.
    ///
    /// Used by `reconnect` to free the server's accept slot before
    /// opening a new connection. Errors are usually harmless here (the
    /// peer may have already closed), so callers often ignore them.
    pub async fn shutdown(&mut self) -> Result<(), Error> {
        self.stream.shutdown().await?;
        Ok(())
    }
}
