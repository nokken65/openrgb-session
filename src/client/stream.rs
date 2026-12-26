//! Async OpenRGB packet stream over TCP.
//!
//! Named `ProtocolStream` (not `AsyncProtocolStream`) since the sync
//! variant was removed — the `Async` prefix would be redundant.
//!
//! # Cancel safety
//!
//! Incoming bytes are accumulated in an internal buffer owned by the
//! struct, so a `read` future that is dropped mid-packet — a cancelled
//! `tokio::select!` branch, a fired timeout — loses nothing: the next
//! `read` continues from the buffer and framing stays intact.

use std::io;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpStream, ToSocketAddrs};

use crate::error::{Error, ProtocolError};
use crate::protocol::{Header, HEADER_SIZE, MAX_PACKET_SIZE};

/// Default timeout for reading one complete packet.
///
/// The deadline covers the **whole packet**, not an individual socket
/// read: a peer that dribbles one byte at a time within this window
/// still trips the timeout. On expiry [`read`](ProtocolStream::read)
/// surfaces an [`Error::Timeout`] instead of hanging forever. Partially
/// received packets stay buffered, so a timeout never corrupts framing.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

/// Default timeout for the initial TCP connect.
///
/// [`connect`](ProtocolStream::connect) wraps the socket connect in
/// [`tokio::time::timeout`] with this budget so an unreachable server
/// fails fast instead of hanging for the OS's default (tens of seconds).
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Async OpenRGB packet stream over TCP.
#[derive(Debug)]
pub struct ProtocolStream {
    stream: TcpStream,
    /// Bytes read from the socket but not yet returned as a full packet.
    /// Owned by the struct so partial/cancelled reads lose nothing.
    buf: Vec<u8>,
    timeout: Duration,
}

impl ProtocolStream {
    /// Open a TCP connection and configure the socket for low-latency
    /// packet exchange.
    ///
    /// - Wraps the connect in [`DEFAULT_CONNECT_TIMEOUT`].
    /// - Sets `TCP_NODELAY` (kills Nagle's algorithm — critical for
    ///   high-FPS LED updates, since our packets are tiny).
    /// - Enables TCP keepalive (OS defaults) so half-open connections on
    ///   long-lived bridges are eventually detected.
    ///
    /// Applies [`DEFAULT_TIMEOUT`] to each subsequent `read`.
    pub async fn connect(addr: impl ToSocketAddrs) -> Result<Self, Error> {
        let stream = tokio::time::timeout(DEFAULT_CONNECT_TIMEOUT, TcpStream::connect(addr))
            .await
            .map_err(|_| Error::Timeout(DEFAULT_CONNECT_TIMEOUT))??;
        // Enable keepalive first, then NODELAY — keepalive does a round trip
        // through std::net which could reset other socket options.
        let stream = enable_keepalive(stream)?;
        stream.set_nodelay(true)?;
        Ok(Self {
            stream,
            buf: Vec::new(),
            timeout: DEFAULT_TIMEOUT,
        })
    }

    /// Override the timeout applied to each [`read`](Self::read) call.
    ///
    /// **Note:** once the stream is handed to the connection layer
    /// (`Connection::spawn`), the reader task snapshots the timeout a
    /// single time — later calls here do **not**
    /// affect the client's request/event path. Use this only while
    /// driving a [`ProtocolStream`] directly.
    pub fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    /// The remote address this stream is connected to.
    pub fn peer_addr(&self) -> io::Result<SocketAddr> {
        self.stream.peer_addr()
    }

    /// Send one full packet (header + payload).
    ///
    /// The header's `packet_size` is rebuilt from `payload.len()` so a
    /// stale size field can never desync the stream. Header and payload
    /// go out as an `IoSlice` pair via `write_all_vectored` — a single
    /// write from the caller's perspective, with **no intermediate
    /// concatenation buffer** (matters for large `UpdateLeds` payloads:
    /// ~2 KB per frame at 500 LEDs).
    ///
    /// # Write semantics (R-8)
    /// This method has **no deadline and no poisoning**: a stalled peer
    /// can block it indefinitely, and a partial write left by a failure
    /// or a cancelled future desynchronizes the wire. All timeout,
    /// cancellation-safety, and poison guarantees live in the connection
    /// layer (`Connection::send` / `Connection::write_raw`), which is the
    /// only supported write path. That is why this is `pub(crate)`.
    // Not called in-crate (all writes go through `Connection`), but kept
    // for crate-level parity and tests of the framing behavior.
    #[allow(dead_code)]
    pub(crate) async fn send(&mut self, header: &Header, payload: &[u8]) -> Result<(), Error> {
        let packet_size = u32::try_from(payload.len()).map_err(|_| {
            Error::Protocol(ProtocolError::PacketTooLarge {
                // Unreachable in practice (payloads are built in memory);
                // clamp so the error message stays well-formed.
                size: u32::MAX,
                max: MAX_PACKET_SIZE,
            })
        })?;
        if packet_size > MAX_PACKET_SIZE {
            return Err(Error::Protocol(ProtocolError::PacketTooLarge {
                size: packet_size,
                max: MAX_PACKET_SIZE,
            }));
        }

        let mut header = *header;
        header.packet_size = packet_size;
        // Vectored write: header + payload leave without copying either
        // into a scratch buffer (matters for large UpdateLeds payloads).
        // Partial-write resumption lives in the shared helper so this
        // path and the connection's write path can't drift apart.
        crate::protocol::write_packet_vectored(&mut self.stream, &header, payload).await
    }

    /// Read one full packet from the server.
    ///
    /// Each socket read attempt is bounded by the current timeout; on
    /// expiry this returns [`Error::Timeout`]. Bytes already received
    /// stay in the internal buffer, so neither a timeout nor dropping
    /// this future mid-packet corrupts the stream — the next `read`
    /// simply continues where the previous one stopped.
    pub async fn read(&mut self) -> Result<(Header, Vec<u8>), Error> {
        let timeout = self.timeout;
        self.read_with_timeout(timeout).await
    }

    /// Read one full packet, bounding the **whole read** by `timeout`
    /// for **this call only**.
    ///
    /// The deadline is computed once, up front, and every socket read
    /// attempt gets only the remaining budget — a peer dribbling data
    /// one byte at a time cannot keep the read alive indefinitely.
    ///
    /// Unlike [`set_timeout`](Self::set_timeout) + [`read`](Self::read),
    /// this never mutates the stream's default timeout — so a cancelled or
    /// timed-out call cannot leave the stream with a stale (e.g. shortened)
    /// timeout for subsequent reads. Partial reads stay buffered either way.
    pub(crate) async fn read_with_timeout(
        &mut self,
        timeout: Duration,
    ) -> Result<(Header, Vec<u8>), Error> {
        // One deadline for the whole packet — not per-read.
        let deadline = Instant::now() + timeout;
        loop {
            // Fast path: a full packet may already be buffered.
            if self.buf.len() >= HEADER_SIZE {
                let header = Header::parse(&self.buf[..HEADER_SIZE])?;
                let total = HEADER_SIZE + header.packet_size as usize;
                if self.buf.len() >= total {
                    let frame: Vec<u8> = self.buf.drain(..total).collect();
                    return Ok((header, frame[HEADER_SIZE..].to_vec()));
                }
            }

            // Deadline may already be spent (e.g. earlier reads consumed
            // the budget without completing the packet).
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(Error::Timeout(timeout));
            }

            // Pull more bytes. `read_buf` appends to `self.buf`, so
            // partial progress survives cancellation and timeouts.
            let n = tokio::time::timeout(remaining, self.stream.read_buf(&mut self.buf))
                .await
                .map_err(|_| Error::Timeout(timeout))?
                .map_err(Error::Io)?;
            if n == 0 {
                return Err(Error::Io(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "connection closed by peer",
                )));
            }
        }
    }

    /// Write raw bytes to the socket (one `write_all` for the whole slice).
    ///
    /// Used by the `Command` batch API to send multiple concatenated
    /// packets in a single TCP write.
    ///
    /// # Write semantics (R-8)
    /// No deadline, no poisoning — see [`send`](Self::send). Only the
    /// connection layer (`Connection::write_raw`) provides bounded,
    /// cancel-safe writes; hence `pub(crate)`.
    #[allow(dead_code)]
    pub(crate) async fn write_raw(&mut self, bytes: &[u8]) -> Result<(), Error> {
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

    /// Split into owned read and write halves.
    ///
    /// Any bytes already buffered in this stream are lost — call this
    /// only on a freshly connected stream, or after draining with
    /// [`read`](Self::read). Used by
    /// the internal `Connection` to hand the read half to a background
    /// reader task.
    pub fn into_split(self) -> (OwnedReadHalf, OwnedWriteHalf) {
        self.stream.into_split()
    }
}

/// Enable TCP keepalive on a freshly connected stream.
///
/// Long-lived bridges benefit: a half-open connection (cable pulled,
/// server host vanished) is eventually detected by the OS instead of
/// lingering forever. Timings are tuned for local bridges (probe after
/// 60s idle, 10s between probes, 3 probes) instead of the OS defaults
/// (~2 hours idle before the first probe).
///
/// tokio doesn't expose keepalive, so the stream makes a short round trip
/// through `std::net::TcpStream` and `socket2` (which encapsulates the
/// `setsockopt` calls — no `unsafe` in this crate).
fn enable_keepalive(stream: TcpStream) -> Result<TcpStream, Error> {
    use std::time::Duration;

    let std_stream = stream.into_std()?;
    let socket = socket2::Socket::from(std_stream);
    socket.set_keepalive(true)?;
    let keepalive = socket2::TcpKeepalive::new()
        .with_time(Duration::from_secs(60))
        .with_interval(Duration::from_secs(10))
        .with_retries(3);
    // Timing knobs are only available on some platforms; failure here is
    // non-fatal — the plain keepalive above still applies with OS defaults.
    let _ = socket.set_tcp_keepalive(&keepalive);
    let std_stream: std::net::TcpStream = socket.into();
    Ok(TcpStream::from_std(std_stream)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{DeviceId, PacketId};
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;

    /// Helper: bind a listener and connect a client to it.
    async fn pair() -> (TcpListener, ProtocolStream) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let client = tokio::spawn(async move { ProtocolStream::connect(addr).await.unwrap() })
            .await
            .unwrap();
        (listener, client)
    }

    #[tokio::test]
    async fn reads_whole_packet() {
        let (listener, mut client) = pair().await;
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let payload = b"hello".to_vec();
            let header = Header::new(
                PacketId::DeviceListUpdated,
                DeviceId(0),
                payload.len() as u32,
            );
            sock.write_all(&header.serialize()).await.unwrap();
            sock.write_all(&payload).await.unwrap();
        });

        let (header, payload) = client.read().await.unwrap();
        assert_eq!(header.packet_id, PacketId::DeviceListUpdated);
        assert_eq!(payload, b"hello");
        server.await.unwrap();
    }

    /// A timeout mid-packet must not corrupt framing: the bytes read so
    /// far stay buffered and the next `read` completes the packet.
    #[tokio::test]
    async fn timeout_mid_packet_keeps_framing() {
        let (listener, mut client) = pair().await;
        client.set_timeout(Duration::from_millis(100));

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let payload = b"world".to_vec();
            let header = Header::new(PacketId::Ack, DeviceId(3), payload.len() as u32);
            let mut frame = header.serialize().to_vec();
            frame.extend_from_slice(&payload);
            // Drip-feed: 5 bytes, wait, then the rest.
            sock.write_all(&frame[..5]).await.unwrap();
            sock.flush().await.unwrap();
            tokio::time::sleep(Duration::from_millis(300)).await;
            sock.write_all(&frame[5..]).await.unwrap();
            sock.flush().await.unwrap();
        });

        // First read: only 5 bytes arrive in time → timeout, no data lost.
        let err = client.read().await.unwrap_err();
        assert!(matches!(err, Error::Timeout(_)), "got {err:?}");

        // Second read: completes from the buffer + remaining bytes. The
        // server's delayed write lands ~300 ms in, so widen the window —
        // the point is that framing survived, not the timer.
        client.set_timeout(Duration::from_secs(5));
        let (header, payload) = client.read().await.unwrap();
        assert_eq!(header.packet_id, PacketId::Ack);
        assert_eq!(header.device_id, DeviceId(3));
        assert_eq!(payload, b"world");
        server.await.unwrap();
    }

    /// Even a partially received *header* must survive a timeout.
    #[tokio::test]
    async fn timeout_mid_header_keeps_framing() {
        let (listener, mut client) = pair().await;
        client.set_timeout(Duration::from_millis(100));

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let payload = b"!".to_vec();
            let header = Header::new(
                PacketId::DetectionComplete,
                DeviceId(0),
                payload.len() as u32,
            );
            let mut frame = header.serialize().to_vec();
            frame.extend_from_slice(&payload);
            sock.write_all(&frame[..8]).await.unwrap();
            sock.flush().await.unwrap();
            tokio::time::sleep(Duration::from_millis(300)).await;
            sock.write_all(&frame[8..]).await.unwrap();
            sock.flush().await.unwrap();
        });

        let err = client.read().await.unwrap_err();
        assert!(matches!(err, Error::Timeout(_)), "got {err:?}");

        // Widen the window so the server's delayed write lands well within
        // it — the point is that the partial header survived, not the timer.
        client.set_timeout(Duration::from_secs(5));
        let (header, payload) = client.read().await.unwrap();
        assert_eq!(header.packet_id, PacketId::DetectionComplete);
        assert_eq!(payload, b"!");
        server.await.unwrap();
    }

    /// The timeout bounds the *whole packet*, not each individual socket
    /// read: a peer that dribbles data within the window must still trip
    /// the timeout instead of keeping the read alive forever.
    #[tokio::test]
    async fn dribbling_peer_times_out() {
        let (listener, mut client) = pair().await;
        let timeout = Duration::from_millis(300);
        client.set_timeout(timeout);

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let payload = b"dribble".to_vec();
            let header = Header::new(PacketId::Ack, DeviceId(1), payload.len() as u32);
            let mut frame = header.serialize().to_vec();
            frame.extend_from_slice(&payload);

            // Send one byte every 100 ms — each read succeeds, so a
            // per-read timer would never fire. Total: ~1.6 s > 300 ms.
            for byte in &frame {
                sock.write_all(std::slice::from_ref(byte)).await.unwrap();
                sock.flush().await.unwrap();
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        });

        let start = std::time::Instant::now();
        let err = client.read().await.unwrap_err();
        assert!(matches!(err, Error::Timeout(_)), "got {err:?}");

        // The whole read must finish near the timeout, not after every byte.
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "read took {:?}, expected a timeout around {timeout:?}",
            start.elapsed()
        );

        let _ = server.await;
    }

    #[tokio::test]
    async fn peer_close_returns_eof_error() {
        let (listener, mut client) = pair().await;
        let server = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            drop(sock); // FIN
        });

        let err = client.read().await.unwrap_err();
        assert!(matches!(
            err,
            Error::Io(ref e) if e.kind() == io::ErrorKind::UnexpectedEof
        ));
        server.await.unwrap();
    }

    /// Audit 06 regression: a peer that dies *mid-frame* (partial bytes
    /// already on the wire, then RST/FIN) must surface an I/O error —
    /// never a panic, never a silently-truncated "successful" read. The
    /// buffered partial bytes are irrelevant at that point: the stream
    /// is dead and the caller must reconnect (Connection poisoning, H-2,
    /// covers the write side of the same hazard).
    #[tokio::test]
    async fn abrupt_close_mid_frame_returns_io_error() {
        let (listener, mut client) = pair().await;
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let payload = b"abcdef".to_vec();
            let header = Header::new(PacketId::Ack, DeviceId(1), payload.len() as u32);
            let mut frame = header.serialize().to_vec();
            frame.extend_from_slice(&payload);
            // Send only the first 10 bytes of a 22-byte frame, then die
            // abruptly (SO_LINGER=0 → RST, not FIN).
            sock.write_all(&frame[..10]).await.unwrap();
            sock.flush().await.unwrap();
            #[allow(deprecated)]
            sock.set_linger(Some(Duration::ZERO)).unwrap();
            drop(sock);
        });

        let err = client.read().await.unwrap_err();
        assert!(
            matches!(err, Error::Io(_)),
            "mid-frame death must surface as Io error, got {err:?}"
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn send_rebuilds_packet_size_from_payload() {
        let (listener, mut client) = pair().await;
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 16 + 3];
            sock.read_exact(&mut buf).await.unwrap();
            let header = Header::parse(&buf[..16]).unwrap();
            assert_eq!(header.packet_id, PacketId::UpdateLeds);
            assert_eq!(header.packet_size, 3); // fixed up by `send`
            assert_eq!(&buf[16..], b"abc");
        });

        // Deliberately wrong packet_size in the header — `send` corrects it.
        let bad_header = Header::new(PacketId::UpdateLeds, DeviceId(1), 999);
        client.send(&bad_header, b"abc").await.unwrap();
        server.await.unwrap();
    }
}
