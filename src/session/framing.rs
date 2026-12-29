//! Cancel-safe frame reading.
//!
//! A [`Framer`] keeps *all* partial-read state in its own fields, so the
//! future returned by [`Framer::next_frame`] can be dropped mid-frame
//! (e.g. a `tokio::select!` branch won) without losing bytes that were
//! already pulled from the socket. The old one-shot `read_frame` used
//! local buffers; every cancellation desynchronized the stream and forced
//! a reconnect. One framer per session, reset on every (re)connect.

use tokio::io::{AsyncRead, AsyncReadExt};

use crate::error::ProtocolError;
use crate::protocol::{Header, HEADER_SIZE, MAX_PACKET_SIZE};
use crate::session::errors::{Error, SessionFault};

/// Enforce the wire frame-size limit on an outgoing payload.
///
/// Returns the validated `u32` size for the packet header, or
/// [`ProtocolError::PacketTooLarge`] — the same limit the peer enforces
/// when reading. Checking here (every writer path: handshake frames,
/// inline requests, queued control frames) means an oversized payload
/// never reaches the socket and the session stays healthy.
pub(crate) fn check_frame_size(len: usize) -> Result<u32, Error> {
    let size = u32::try_from(len).map_err(|_| {
        Error::Protocol(ProtocolError::PacketTooLarge {
            size: u32::MAX,
            max: MAX_PACKET_SIZE,
        })
    })?;
    if size > MAX_PACKET_SIZE {
        return Err(Error::Protocol(ProtocolError::PacketTooLarge {
            size,
            max: MAX_PACKET_SIZE,
        }));
    }
    Ok(size)
}

/// Incremental frame reader: header + payload survive future drops.
#[derive(Debug)]
pub(crate) struct Framer {
    header: [u8; HEADER_SIZE],
    header_filled: usize,
    parsed: Option<Header>,
    payload: Vec<u8>,
    payload_filled: usize,
    /// Incoming frames bigger than this fault the session *before* the
    /// payload buffer is allocated — an untrusted header must not be
    /// able to make the client allocate arbitrary memory.
    max_frame_size: u32,
}

impl Framer {
    /// A fresh (empty) framer accepting incoming frames up to
    /// `max_frame_size` bytes.
    pub(crate) fn new(max_frame_size: u32) -> Self {
        Self {
            header: [0u8; HEADER_SIZE],
            header_filled: 0,
            parsed: None,
            payload: Vec::new(),
            payload_filled: 0,
            max_frame_size,
        }
    }

    /// Discard any partial state (call on every new socket).
    pub(crate) fn reset(&mut self) {
        self.header = [0u8; HEADER_SIZE];
        self.header_filled = 0;
        self.parsed = None;
        self.payload.clear();
        self.payload_filled = 0;
    }

    /// Read one full frame, resuming across drops.
    ///
    /// Cancel-safety: if this future is dropped before a frame is complete,
    /// every byte already consumed from `read` stays inside the framer; the
    /// next call continues exactly where the previous one stopped.
    pub(crate) async fn next_frame<R: AsyncRead + Unpin>(
        &mut self,
        read: &mut R,
    ) -> Result<(Header, Vec<u8>), Error> {
        loop {
            // ── Header phase ────────────────────────────────────────────
            if self.header_filled < HEADER_SIZE {
                let n = read
                    .read(&mut self.header[self.header_filled..])
                    .await
                    .map_err(read_err)?;
                if n == 0 {
                    return Err(Error::Session(SessionFault::Eof));
                }
                self.header_filled += n;
                continue;
            }
            if self.parsed.is_none() {
                let header = Header::parse(&self.header).map_err(|e| {
                    Error::Session(SessionFault::MalformedHeader {
                        reason: e.to_string(),
                    })
                })?;
                let size = header.packet_size as usize;
                if size > self.max_frame_size as usize {
                    return Err(Error::Session(SessionFault::OversizedFrame {
                        size: header.packet_size,
                        max: self.max_frame_size,
                    }));
                }
                self.payload = vec![0u8; size];
                self.payload_filled = 0;
                self.parsed = Some(header);
            }

            // ── Payload phase ───────────────────────────────────────────
            if self.payload_filled < self.payload.len() {
                let n = read
                    .read(&mut self.payload[self.payload_filled..])
                    .await
                    .map_err(read_err)?;
                if n == 0 {
                    return Err(Error::Session(SessionFault::Eof));
                }
                self.payload_filled += n;
                continue;
            }

            // A completed payload implies the header-parse branch ran
            // (the payload buffer only exists after it), so `parsed` is
            // always Some here — but degrade into a fault rather than
            // panic if that ever stops holding.
            let Some(header) = self.parsed.take() else {
                self.reset();
                return Err(Error::Session(SessionFault::MalformedHeader {
                    reason: "frame completed without a parsed header".into(),
                }));
            };
            // Take *before* reset — reset clears the buffer.
            let payload = std::mem::take(&mut self.payload);
            self.reset();
            return Ok((header, payload));
        }
    }
}

/// Read one full frame with a throwaway framer.
///
/// `max_frame_size` bounds the payload the header may claim — a frame
/// over it faults [`SessionFault::OversizedFrame`] *before* any payload
/// buffer is allocated. The handshake passes the session's configured
/// cap, so negotiation is held to the same bound as steady state;
/// test helpers reading client-emitted frames pass the protocol's wire
/// limit. The actor's steady-state path uses a persistent [`Framer`]
/// instead — this helper exists for the one-shot reads where no other
/// branch can cancel a partial frame.
pub(crate) async fn read_frame<R: AsyncRead + Unpin>(
    read: &mut R,
    max_frame_size: u32,
) -> Result<(Header, Vec<u8>), Error> {
    let mut framer = Framer::new(max_frame_size);
    framer.next_frame(read).await
}

fn read_err(e: std::io::Error) -> Error {
    if e.kind() == std::io::ErrorKind::UnexpectedEof {
        Error::Session(SessionFault::Eof)
    } else {
        Error::Session(SessionFault::ReadIo(e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ProtocolError;
    use crate::protocol::PacketId;
    use tokio::io::AsyncWriteExt;

    /// Regression: the shared writer-path size check accepts the
    /// limit and rejects one byte beyond it.
    #[test]
    fn check_frame_size_enforces_limit() {
        assert_eq!(
            check_frame_size(MAX_PACKET_SIZE as usize).unwrap(),
            MAX_PACKET_SIZE
        );
        assert!(matches!(
            check_frame_size(MAX_PACKET_SIZE as usize + 1).unwrap_err(),
            Error::Protocol(ProtocolError::PacketTooLarge { .. })
        ));
    }

    /// A header claiming more than the *caller's* limit faults before
    /// any allocation — the bound is the caller's, not just the wire's.
    #[tokio::test]
    async fn read_frame_enforces_caller_limit() {
        let (mut a, mut b) = tokio::io::duplex(64);
        let header = Header::new(PacketId::GetSettings, crate::protocol::DeviceId(1), 4096);
        b.write_all(&header.serialize()).await.unwrap();
        let e = read_frame(&mut a, 64).await.unwrap_err();
        assert!(matches!(
            e,
            Error::Session(SessionFault::OversizedFrame {
                size: 4096,
                max: 64
            })
        ));
    }

    fn frame_bytes(packet: PacketId, device: u32, payload: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(HEADER_SIZE + payload.len());
        bytes.extend_from_slice(
            &Header::new(
                packet,
                crate::protocol::DeviceId(device),
                payload.len() as u32,
            )
            .serialize(),
        );
        bytes.extend_from_slice(payload);
        bytes
    }

    /// Regression: a future dropped mid-frame must not lose the bytes
    /// already read — the next call resumes and yields the full frame.
    #[tokio::test]
    async fn partial_frame_survives_drop() {
        let (mut a, mut b) = tokio::io::duplex(64);
        let mut framer = Framer::new(MAX_PACKET_SIZE);

        let full = frame_bytes(PacketId::GetSettings, 1, &[0xAA, 0xBB, 0xCC, 0xDD]);
        // Header + half the payload; the rest arrives only after the
        // dropped future would have been re-polled.
        b.write_all(&full[..HEADER_SIZE + 2]).await.unwrap();

        let r = tokio::time::timeout(
            std::time::Duration::from_millis(50),
            framer.next_frame(&mut a),
        )
        .await;
        assert!(r.is_err(), "frame incomplete — future must stay pending");

        // Complete the payload; the framer must resume, not re-read a header.
        b.write_all(&full[HEADER_SIZE + 2..]).await.unwrap();
        let (header, payload) = framer.next_frame(&mut a).await.unwrap();
        assert_eq!(header.packet_id, PacketId::GetSettings);
        assert_eq!(payload, vec![0xAA, 0xBB, 0xCC, 0xDD]);
    }

    /// Two frames back-to-back in one TCP segment must both decode.
    #[tokio::test]
    async fn two_frames_in_one_read() {
        let (mut a, mut b) = tokio::io::duplex(256);
        let mut framer = Framer::new(MAX_PACKET_SIZE);

        let f1 = frame_bytes(PacketId::RequestControllerCount, 0, &[1, 2, 3]);
        let f2 = frame_bytes(PacketId::Ack, 2, &[]);
        b.write_all(&f1).await.unwrap();
        b.write_all(&f2).await.unwrap();

        let (h1, p1) = framer.next_frame(&mut a).await.unwrap();
        assert_eq!(h1.packet_id, PacketId::RequestControllerCount);
        assert_eq!(p1, vec![1, 2, 3]);
        let (h2, p2) = framer.next_frame(&mut a).await.unwrap();
        assert_eq!(h2.packet_id, PacketId::Ack);
        assert!(p2.is_empty());
    }

    /// A closed socket mid-header is EOF, not a hang.
    #[tokio::test]
    async fn eof_mid_frame() {
        let (mut a, mut b) = tokio::io::duplex(64);
        let mut framer = Framer::new(MAX_PACKET_SIZE);
        b.write_all(&[0x4F, 0x52]).await.unwrap(); // "OR" then close
        drop(b);
        let e = framer.next_frame(&mut a).await.unwrap_err();
        assert!(matches!(e, Error::Session(SessionFault::Eof)));
    }
}
