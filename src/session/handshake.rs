//! Connection handshake: protocol negotiation, client name, client flags.
//!
//! Runs *inside the actor* on every (re)connect so no packet is ever read
//! twice or lost. The steps mirror the legacy client:
//!
//! 1. `RequestProtocolVersion(PROTOCOL_VERSION)` → reject `< 6`.
//! 2. `SetClientName(name \0)`.
//! 3. `SetClientFlags(...)` and wait for the server's `SetServerFlags`
//!    event within the handshake deadline.

use std::sync::atomic::Ordering;

use tokio::io::AsyncWriteExt;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};

use crate::error::ProtocolError;
use crate::protocol::{
    write_packet_vectored, ByteReader, ByteWriter, DeviceId, Header, PacketId, HEADER_SIZE,
};
use crate::session::errors::Error;
use crate::session::framing;
use crate::session::stats::Stats;

/// The OpenRGB protocol version this crate speaks (v6).
pub const PROTOCOL_VERSION: u32 = 6;

/// Run the full handshake over a freshly connected socket pair.
///
/// `max_frame_size` is the session's configured incoming-frame cap:
/// negotiation frames are held to the same bound as steady state, so a
/// hostile server cannot make the client allocate a huge payload
/// *before* the cap would first apply.
///
/// Returns the server's capability flags **and** every frame that was
/// not the expected reply along the way (server pushes that arrived
/// mid-negotiation, e.g. `SetServerName`). The caller replays them
/// through the normal event path so no packet is ever lost.
/// Any failure returns an [`Error`] — the caller drops the socket and
/// retries with backoff.
///
/// Every byte read from or written to the socket is counted into
/// `stats`: the handshake is the one phase whose traffic bypasses the
/// actor's single read/write counting points, so it counts its own.
pub(crate) async fn run_handshake(
    read: &mut OwnedReadHalf,
    write: &mut OwnedWriteHalf,
    client_name: &str,
    client_flags: u32,
    max_frame_size: u32,
    stats: &Stats,
) -> Result<(u32, Vec<(Header, Vec<u8>)>), Error> {
    // Frames skipped while waiting for the expected replies — replayed
    // by the actor after the handshake.
    let mut skipped: Vec<(Header, Vec<u8>)> = Vec::new();

    // 1. Protocol negotiation.
    let mut w = ByteWriter::new();
    w.write_u32(PROTOCOL_VERSION);
    let payload = w.into_bytes();
    let reply = request_raw(
        read,
        write,
        PacketId::RequestProtocolVersion,
        DeviceId(0),
        &payload,
        &mut skipped,
        max_frame_size,
        stats,
    )
    .await?;
    if reply.len() != 4 {
        // Not a version disagreement — a malformed reply. Report the
        // actual shape, not a fabricated version number.
        return Err(Error::Protocol(ProtocolError::InvalidLength {
            expected: 4,
            actual: reply.len() as u32,
        }));
    }
    let server_version = ByteReader::new(&reply).read_u32()?;
    if server_version < PROTOCOL_VERSION {
        return Err(Error::Protocol(ProtocolError::UnsupportedProtocolVersion(
            server_version,
        )));
    }

    // 2. Client name (NUL-terminated). The writer rejects an internal
    //    NUL: the server reads until the *first* 0x00, so a NUL inside
    //    the name would truncate it and leave the remaining bytes in
    //    the stream — a framing desync on the server side. Failing here
    //    (before anything is sent) keeps the connection clean.
    let mut w = ByteWriter::new();
    w.write_null_terminated(client_name)?;
    let payload = w.into_bytes();
    write_frame(write, PacketId::SetClientName, DeviceId(0), &payload, stats).await?;

    // 3. Client flags + wait for SetServerFlags.
    //    The flag set comes from `SessionConfig::client_flags`
    //    (default: `client_flag::DEFAULT`), not a hardcoded constant.
    let mut w = ByteWriter::new();
    w.write_u32(client_flags);
    let payload = w.into_bytes();
    write_frame(
        write,
        PacketId::SetClientFlags,
        DeviceId(0),
        &payload,
        stats,
    )
    .await?;

    let flags = wait_for_server_flags(read, &mut skipped, max_frame_size, stats).await?;
    Ok((flags, skipped))
}

/// Write one full frame (header + payload) to the socket.
///
/// A single vectored write (header + payload in one `writev`); partial
/// writes resume inside [`write_packet_vectored`]. Only real I/O errors
/// surface — a stall blocks (the write deadline belongs to the
/// steady-state drain loop, not the handshake).
pub(crate) async fn write_frame(
    write: &mut OwnedWriteHalf,
    packet: PacketId,
    device: DeviceId,
    payload: &[u8],
    stats: &Stats,
) -> Result<(), Error> {
    // One size check for every writer path (handshake included).
    let size = framing::check_frame_size(payload.len())?;
    let header = Header::new(packet, device, size);
    write_packet_vectored(write, &header, payload).await?;
    write.flush().await?;
    // `write_packet_vectored` resumes partial writes internally, so a
    // successful call means the whole frame landed.
    stats
        .bytes_tx
        .fetch_add(HEADER_SIZE as u64 + payload.len() as u64, Ordering::Relaxed);
    Ok(())
}

/// Send a request frame and read the matching reply frame.
///
/// Handshake-only: the actor's steady-state request path lives in the
/// actor loop itself (serialized commands, pipelined descriptor batches —
/// see the actor module docs). Frames that are *not* the
/// expected reply (server pushes during negotiation) are collected into
/// `skipped` — the actor replays them through `handle_frame` after the
/// handshake so nothing is lost.
// The eight parameters are eight distinct concepts (the two socket
// halves, the request triple, the skip collector, the frame cap, the
// byte counter); grouping them into a context struct would add a type
// without adding meaning. Single pub(crate) caller chain.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn request_raw(
    read: &mut OwnedReadHalf,
    write: &mut OwnedWriteHalf,
    packet: PacketId,
    device: DeviceId,
    payload: &[u8],
    skipped: &mut Vec<(Header, Vec<u8>)>,
    max_frame_size: u32,
    stats: &Stats,
) -> Result<Vec<u8>, Error> {
    write_frame(write, packet, device, payload, stats).await?;
    loop {
        let (header, body) = framing::read_frame(read, max_frame_size).await?;
        stats.bytes_rx.fetch_add(
            header.packet_size as u64 + HEADER_SIZE as u64,
            Ordering::Relaxed,
        );
        if header.packet_id == packet && header.device_id == device {
            return Ok(body);
        }
        // Not the reply we're waiting for (a push packet) — keep it for
        // the actor to replay after the handshake.
        skipped.push((header, body));
    }
}

/// Wait for the server's `SetServerFlags` event.
///
/// No deadline of its own: the caller wraps the whole handshake in
/// `timeout(cfg.handshake_timeout)`, which is the single budget. An
/// internal hard-coded deadline here would (a) cap the configured budget
/// at that constant and (b) report the wrong `after` value on timeout —
/// both were true before, so the config was silently clipped and the
/// diagnostic lied. A stalled server simply never answers, and the
/// caller's timeout cancels this read.
async fn wait_for_server_flags(
    read: &mut OwnedReadHalf,
    skipped: &mut Vec<(Header, Vec<u8>)>,
    max_frame_size: u32,
    stats: &Stats,
) -> Result<u32, Error> {
    loop {
        let (header, body) = framing::read_frame(read, max_frame_size).await?;
        stats.bytes_rx.fetch_add(
            header.packet_size as u64 + HEADER_SIZE as u64,
            Ordering::Relaxed,
        );
        if header.packet_id == PacketId::SetServerFlags {
            if body.len() != 4 {
                return Err(Error::Protocol(ProtocolError::InvalidLength {
                    expected: 4,
                    actual: body.len() as u32,
                }));
            }
            return Ok(ByteReader::new(&body).read_u32()?);
        }
        // Other packets during handshake: keep them for the
        // actor to replay after the handshake completes.
        skipped.push((header, body));
    }
}
