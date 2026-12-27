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

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};

use crate::consts::client_flag;
use crate::error::ProtocolError;
use crate::protocol::{
    ByteReader, ByteWriter, DeviceId, Header, PacketId, HEADER_SIZE, MAX_PACKET_SIZE,
};
use crate::session::errors::{Error, SessionFault};

/// The OpenRGB protocol version this crate speaks (v6).
pub const PROTOCOL_VERSION: u32 = 6;

/// Total budget for the `SetClientFlags` → `SetServerFlags` step.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// Run the full handshake over a freshly connected socket pair.
///
/// Returns the server's capability flags on success. Any failure returns
/// an [`Error`] — the caller drops the socket and retries with backoff.
pub(crate) async fn run_handshake(
    read: &mut OwnedReadHalf,
    write: &mut OwnedWriteHalf,
    client_name: &str,
) -> Result<u32, Error> {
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

    wait_for_server_flags(read).await
}

/// Write one full frame (header + payload) to the socket.
///
/// Partial writes resume; only real I/O errors surface — a stall blocks
/// (the write deadline belongs to the steady-state drain loop, not the
/// handshake, which has its own overall budget implicitly via the request
/// path).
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
    let header_bytes = header.serialize();
    write.write_all(&header_bytes).await?;
    if !payload.is_empty() {
        write.write_all(payload).await?;
    }
    write.flush().await?;
    Ok(())
}

/// Send a request frame and read the matching reply frame.
///
/// Handshake-only: the actor's steady-state request path lives in the
/// actor loop itself (single in-flight slot). Frames that are *not* the
/// expected reply (server pushes during negotiation) are skipped — the
/// actor replays nothing, but their semantics are re-derived after the
/// handshake via `refresh_device_ids`.
pub(crate) async fn request_raw(
    read: &mut OwnedReadHalf,
    write: &mut OwnedWriteHalf,
    packet: PacketId,
    device: DeviceId,
    payload: &[u8],
) -> Result<Vec<u8>, Error> {
    write_frame(write, packet, device, payload).await?;
    loop {
        let (header, body) = read_frame(read).await?;
        if header.packet_id == packet && header.device_id == device {
            return Ok(body);
        }
        // Not the reply we're waiting for (a push packet). Surface it as
        // an event later; for the handshake we only need the version.
        log::debug!(
            "handshake: skipping non-reply packet {:?} for device {:?}",
            header.packet_id,
            header.device_id
        );
    }
}

/// Wait for the server's `SetServerFlags` event within the handshake budget.
async fn wait_for_server_flags(read: &mut OwnedReadHalf) -> Result<u32, Error> {
    let deadline = tokio::time::sleep(HANDSHAKE_TIMEOUT);
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            frame = read_frame(read) => {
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
                // Other packets during handshake: ignore (the actor will
                // re-sync state after the handshake completes).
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

/// Read one full frame (header + payload), with diagnosed failures.
pub(crate) async fn read_frame(read: &mut OwnedReadHalf) -> Result<(Header, Vec<u8>), Error> {
    let mut header_buf = [0u8; HEADER_SIZE];
    read.read_exact(&mut header_buf).await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            Error::Session(SessionFault::Eof)
        } else {
            Error::Session(SessionFault::ReadIo(e))
        }
    })?;
    let header = Header::parse(&header_buf).map_err(|e| {
        Error::Session(SessionFault::MalformedHeader {
            reason: e.to_string(),
        })
    })?;
    let size = header.packet_size as usize;
    if size > MAX_PACKET_SIZE as usize {
        return Err(Error::Session(SessionFault::OversizedFrame {
            size: header.packet_size,
            max: MAX_PACKET_SIZE,
        }));
    }
    let mut payload = vec![0u8; size];
    read.read_exact(&mut payload).await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            Error::Session(SessionFault::Eof)
        } else {
            Error::Session(SessionFault::ReadIo(e))
        }
    })?;
    Ok((header, payload))
}
