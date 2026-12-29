//! Wire-level protocol types for OpenRGB v6.

pub mod color;
pub(crate) mod data_size;
pub mod header;
pub mod packet_id;
pub mod packets;
pub mod reader;
pub mod writer;

pub use color::Color;
pub use header::{Header, HEADER_SIZE, MAX_PACKET_SIZE};
pub use packet_id::PacketId;
pub use packets::{
    ColorMode, ControllerData, ControllerList, LedData, MatrixMap, ModeData, SaveMode, UpdateLeds,
    UpdateMode, UpdateSingleLed, UpdateZoneLeds, UpdateZoneMode, ZoneData, ZoneSegment, ZoneType,
};
pub use reader::ByteReader;
pub use writer::ByteWriter;

/// Unique device identifier in protocol v6.
///
/// In v4/v5, devices were addressed by array index (0, 1, 2…). In v6 they
/// have a stable 32-bit ID that survives device list reordering (e.g. when
/// a USB device is plugged in or unplugged). Using a newtype makes it
/// impossible to accidentally mix up an index and an ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct DeviceId(pub u32);

impl DeviceId {
    /// Wrap a raw u32 into a `DeviceId`.
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    /// Unwrap into the raw u32 value (as it appears on the wire).
    pub const fn raw(self) -> u32 {
        self.0
    }
}

impl core::fmt::Display for DeviceId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "DeviceId({})", self.0)
    }
}

/// Plugin index in the `GetPluginList` response.
///
/// `PluginSpecific` packets are addressed by putting this index in the
/// packet's device-ID field. Like [`DeviceId`], it's a newtype so a raw
/// device ID can't be passed where a plugin index is expected (and vice
/// versa).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct PluginIndex(pub u32);

impl PluginIndex {
    /// Wrap a raw u32 into a `PluginIndex`.
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    /// Unwrap into the raw u32 value (as it appears on the wire).
    pub const fn raw(self) -> u32 {
        self.0
    }
}

impl core::fmt::Display for PluginIndex {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.0.fmt(f)
    }
}

/// Send one packet (header + payload) as a vectored write, resuming from
/// partial writes so a short write can never desync the stream.
///
/// Shared by the session actor's request path and the outbound drain so the
/// two can't drift apart. `write_vectored` may stop part-way; per-slice
/// offsets track progress and the loop resumes from there.
///
/// Returns a plain [`std::io::Error`]: this function is wire-level plumbing
/// and knows nothing about session-level fault classification (the actor
/// maps I/O failures to [`SessionFault`](crate::session::errors::SessionFault)
/// itself).
pub async fn write_packet_vectored<W>(
    w: &mut W,
    header: &Header,
    payload: &[u8],
) -> Result<(), std::io::Error>
where
    W: tokio::io::AsyncWrite + Unpin,
{
    use std::io::{ErrorKind, IoSlice};
    use tokio::io::AsyncWriteExt;

    let header_bytes = header.serialize();
    let total = [header_bytes.len(), payload.len()];
    let mut off = [0usize, 0usize];
    loop {
        let written = {
            let buffers = [
                IoSlice::new(&header_bytes[off[0]..]),
                IoSlice::new(&payload[off[1]..]),
            ];
            w.write_vectored(&buffers).await?
        };
        if written == 0 {
            return Err(std::io::Error::new(
                ErrorKind::WriteZero,
                "write zeroed while sending packet",
            ));
        }
        // Advance the offsets past what was written.
        let mut consumed = written;
        for i in 0..2 {
            if consumed == 0 {
                break;
            }
            let remaining_in_slice = total[i] - off[i];
            if remaining_in_slice <= consumed {
                consumed -= remaining_in_slice;
                off[i] = total[i];
            } else {
                off[i] += consumed;
                consumed = 0;
            }
        }
        if off[0] >= total[0] && off[1] >= total[1] {
            return Ok(());
        }
    }
}
