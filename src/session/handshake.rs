//! Connection handshake: protocol negotiation, client name, client flags.
//!
//! Runs *inside the actor* on every (re)connect so no packet is ever read
//! twice or lost. The steps mirror the legacy client:
//!
//! 1. `RequestProtocolVersion(PROTOCOL_VERSION)` → reject `< 6`.
//! 2. `SetClientName(name \0)`.
//! 3. `SetClientFlags(...)` and wait for the server's `SetServerFlags`
//!    event within the handshake deadline.

use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};

use crate::consts::client_flag;
use crate::error::ProtocolError;
use crate::protocol::{
    write_packet_vectored, ByteReader, ByteWriter, DeviceId, Header, PacketId, MAX_PACKET_SIZE,
};
use crate::session::errors::Error;
use crate::session::framing;

/// The OpenRGB protocol version this crate speaks (v6).
pub const PROTOCOL_VERSION: u32 = 6;

/// Total budget for the `SetClientFlags` → `SetServerFlags` step.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// Run the full handshake over a freshly connected socket pair.
///
/// Returns the server's capability flags **and** every frame that was
/// not the expected reply along the way (server pushes that arrived
/// mid-negotiation, e.g. `SetServerName`). The caller replays them
/// through the normal event path so no packet is ever lost (audit A5).
/// Any failure returns an [`Error`] — the caller drops the socket and
/// retries with backoff.
pub(crate) async fn run_handshake(
    read: &mut OwnedReadHalf,
    write: &mut OwnedWriteHalf,
    client_name: &str,
) -> Result<(u32, Vec<(Header, Vec<u8>)>), Error> {
    // Frames skipped while waiting for the expected replies — replayed
    // by the actor after the handshake (audit A5).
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
    )
    .await?;
    if reply.len() != 4 {
        return Err(Error::Protocol(ProtocolError::UnsupportedProtocolVersion(
            u32::MAX,
        )));
    }
    let server_version = ByteReader::new(&reply).read_u32()?;
    if server_version < PROTOCOL_VERSION {
        return Err(Error::Protocol(ProtocolError::UnsupportedProtocolVersion(
            server_version,
        )));
    }

    // 2. Client name (NUL-terminated).
    let mut payload = Vec::with_capacity(client_name.len() + 1);
    payload.extend_from_slice(client_name.as_bytes());
    payload.push(0);
    write_frame(write, PacketId::SetClientName, DeviceId(0), &payload).await?;

    // 3. Client flags + wait for SetServerFlags.
    let flags = client_flag::SUPPORTS_RGBCONTROLLER
        | client_flag::SUPPORTS_LOGMANAGER
        | client_flag::SUPPORTS_PROFILEMANAGER
        | client_flag::SUPPORTS_PLUGINMANAGER
        | client_flag::SUPPORTS_SETTINGSMANAGER
        | client_flag::REQUEST_LOCAL_CLIENT;
    let mut w = ByteWriter::new();
    w.write_u32(flags);
    let payload = w.into_bytes();
    write_frame(write, PacketId::SetClientFlags, DeviceId(0), &payload).await?;

    let flags = wait_for_server_flags(read, &mut skipped).await?;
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
) -> Result<(), Error> {
    let size = u32::try_from(payload.len()).map_err(|_| {
        Error::Protocol(ProtocolError::PacketTooLarge {
            size: u32::MAX,
            max: MAX_PACKET_SIZE,
        })
    })?;
    let header = Header::new(packet, device, size);
    write_packet_vectored(write, &header, payload).await?;
    write.flush().await?;
    Ok(())
}

/// Send a request frame and read the matching reply frame.
///
/// Handshake-only: the actor's steady-state request path lives in the
/// actor loop itself (single in-flight slot). Frames that are *not* the
/// expected reply (server pushes during negotiation) are collected into
/// `skipped` — the actor replays them through `handle_frame` after the
/// handshake so nothing is lost (audit A5).
pub(crate) async fn request_raw(
    read: &mut OwnedReadHalf,
    write: &mut OwnedWriteHalf,
    packet: PacketId,
    device: DeviceId,
    payload: &[u8],
    skipped: &mut Vec<(Header, Vec<u8>)>,
) -> Result<Vec<u8>, Error> {
    write_frame(write, packet, device, payload).await?;
    loop {
        let (header, body) = framing::read_frame(read).await?;
        if header.packet_id == packet && header.device_id == device {
            return Ok(body);
        }
        // Not the reply we're waiting for (a push packet) — keep it for
        // the actor to replay after the handshake (audit A5).
        skipped.push((header, body));
    }
}

/// Wait for the server's `SetServerFlags` event within the handshake budget.
async fn wait_for_server_flags(
    read: &mut OwnedReadHalf,
    skipped: &mut Vec<(Header, Vec<u8>)>,
) -> Result<u32, Error> {
    let deadline = tokio::time::sleep(HANDSHAKE_TIMEOUT);
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            frame = framing::read_frame(read) => {
                let (header, body) = frame?;
                if header.packet_id == PacketId::SetServerFlags {
                    if body.len() != 4 {
                        return Err(Error::Protocol(ProtocolError::DataSizeMismatch {
                            declared: 4,
                            actual: body.len() as u32,
                        }));
                    }
                    return Ok(ByteReader::new(&body).read_u32()?);
                }
                // Other packets during handshake: keep them for the
                // actor to replay after the handshake completes (A5).
                skipped.push((header, body));
            }
            _ = &mut deadline => {
                return Err(Error::Timeout {
                    op: crate::session::errors::Op::Handshake,
                    after: HANDSHAKE_TIMEOUT,
                });
            }
        }
    }
}
