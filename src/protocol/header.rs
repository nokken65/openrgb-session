//! OpenRGB packet header — 16 bytes, always starts with magic `ORGB`.

use super::packet_id::PacketId;
use super::DeviceId;
use crate::error::ProtocolError;

/// Size of the packet header in bytes.
pub const HEADER_SIZE: usize = 16;

/// Magic bytes at the start of every OpenRGB packet.
pub const MAGIC: [u8; 4] = *b"ORGB";

/// Maximum payload size we'll accept.
///
/// Matches the OpenRGB SDK default (`OPENRGB_SDK_MAX_PACKET_SIZE`,
/// 8 MiB): a stock server may send frames up to that size — e.g. a
/// large log buffer or profile download — so a lower bound here would
/// reject legitimate traffic.
pub const MAX_PACKET_SIZE: u32 = 8 * 1024 * 1024;

/// A parsed OpenRGB packet header.
///
/// # Wire format
///
/// ```text
/// offset  size  field
/// ──────  ────  ────────────────────────────────────────────
/// 0       4     magic         — always "ORGB"
/// 4       4     device_id     — v6: stable device ID
/// 8       4     packet_id     — packet type
/// 12      4     packet_size   — payload length, excl. header
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    /// Payload length in bytes, excluding the 16-byte header.
    pub packet_size: u32,
    /// Target device; `0` for connection-wide packets.
    pub device_id: DeviceId,
    /// Packet type.
    pub packet_id: PacketId,
}

impl Header {
    /// Build a header from its fields.
    pub const fn new(packet_id: PacketId, device_id: DeviceId, packet_size: u32) -> Self {
        Self {
            packet_size,
            device_id,
            packet_id,
        }
    }

    /// Parse a header from a 16-byte buffer.
    ///
    /// Validates the magic and the size limit; returns the corresponding
    /// [`ProtocolError`] on any mismatch. Packet IDs we don't know are
    /// **not** an error — they map to [`PacketId::Unknown`] so callers can
    /// skip them and keep the stream in sync with future protocol versions.
    pub fn parse(bytes: &[u8]) -> Result<Self, ProtocolError> {
        if bytes.len() < HEADER_SIZE {
            return Err(ProtocolError::UnexpectedEof {
                needed: HEADER_SIZE,
                got: bytes.len(),
            });
        }

        // No unwrap/try_into/expect in the
        // production parse path — explicit byte indexing builds the
        // diagnostic array, so a future refactor of the length guard
        // above can never turn this into a reachable panic.
        if bytes[0..4] != MAGIC {
            return Err(ProtocolError::InvalidMagic {
                got: [bytes[0], bytes[1], bytes[2], bytes[3]],
            });
        }

        let device_id_raw = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        let packet_id_raw = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        let packet_size = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);

        let packet_id =
            PacketId::from_raw(packet_id_raw).unwrap_or(PacketId::Unknown(packet_id_raw));

        if packet_size > MAX_PACKET_SIZE {
            return Err(ProtocolError::PacketTooLarge {
                size: packet_size,
                max: MAX_PACKET_SIZE,
            });
        }

        Ok(Self {
            packet_size,
            device_id: DeviceId(device_id_raw),
            packet_id,
        })
    }

    /// Serialize into the 16-byte wire representation.
    pub fn serialize(&self) -> [u8; HEADER_SIZE] {
        let mut out = [0u8; HEADER_SIZE];
        out[0..4].copy_from_slice(&MAGIC);
        out[4..8].copy_from_slice(&self.device_id.raw().to_le_bytes());
        out[8..12].copy_from_slice(&self.packet_id.as_raw().to_le_bytes());
        out[12..16].copy_from_slice(&self.packet_size.to_le_bytes());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let h = Header::new(PacketId::RequestControllerCount, DeviceId(42), 0);
        let bytes = h.serialize();
        let parsed = Header::parse(&bytes).unwrap();
        assert_eq!(h, parsed);
    }

    #[test]
    fn wire_layout_has_magic_first() {
        let h = Header::new(PacketId::UpdateLeds, DeviceId(0x0A0B0C0D), 0x01020304);
        let bytes = h.serialize();
        assert_eq!(&bytes[0..4], b"ORGB");
        assert_eq!(&bytes[4..8], &[0x0D, 0x0C, 0x0B, 0x0A]);
        assert_eq!(&bytes[8..12], &[0x1A, 0x04, 0x00, 0x00]);
        assert_eq!(&bytes[12..16], &[0x04, 0x03, 0x02, 0x01]);
    }

    #[test]
    fn bad_magic_fails() {
        let mut bytes = [0u8; HEADER_SIZE];
        bytes[0..4].copy_from_slice(b"XXXX");
        let err = Header::parse(&bytes).unwrap_err();
        assert!(matches!(err, ProtocolError::InvalidMagic { .. }));
    }

    #[test]
    fn short_buffer_fails() {
        let err = Header::parse(&[0u8; 15]).unwrap_err();
        assert!(matches!(
            err,
            ProtocolError::UnexpectedEof {
                needed: 16,
                got: 15
            }
        ));
    }

    #[test]
    fn unknown_packet_id_maps_to_unknown_variant() {
        let mut bytes = [0u8; HEADER_SIZE];
        bytes[0..4].copy_from_slice(b"ORGB");
        bytes[8..12].copy_from_slice(&9999u32.to_le_bytes());
        // Unknown IDs must parse (forward compatibility) instead of
        // breaking the stream.
        let h = Header::parse(&bytes).unwrap();
        assert_eq!(h.packet_id, PacketId::Unknown(9999));
        assert_eq!(h.packet_id.as_raw(), 9999);
    }

    #[test]
    fn oversized_packet_fails() {
        let mut bytes = [0u8; HEADER_SIZE];
        bytes[0..4].copy_from_slice(b"ORGB");
        bytes[12..16].copy_from_slice(&(MAX_PACKET_SIZE + 1).to_le_bytes());
        let err = Header::parse(&bytes).unwrap_err();
        assert!(matches!(err, ProtocolError::PacketTooLarge { .. }));
    }

    /// The production parse path must not
    /// contain any fallible conversion — hostile or degenerate frames
    /// (all lengths, corrupted fields) are rejected with an error, never
    /// panic. The old `try_into().unwrap()` chain was safe only because
    /// of the length guard above it; this test locks the invariant that
    /// no input can reach a panic in parse.
    #[test]
    fn parse_never_panics_on_hostile_frames() {
        // Every possible truncation of a valid frame (0..=16 bytes).
        let mut valid = [0u8; HEADER_SIZE];
        valid[0..4].copy_from_slice(b"ORGB");
        valid[4..8].copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
        valid[8..12].copy_from_slice(&1050u32.to_le_bytes());
        valid[12..16].copy_from_slice(&20u32.to_le_bytes());
        for len in 0..=HEADER_SIZE {
            let _ = Header::parse(&valid[..len]);
        }

        // Single-byte corruption at every offset: magic broken, IDs and
        // size scrambled — all must return Err or Ok, never panic.
        for offset in 0..HEADER_SIZE {
            for bit in 0..8 {
                let mut bytes = valid;
                bytes[offset] ^= 1u8 << bit;
                let _ = Header::parse(&bytes);
            }
        }

        // All-ones and all-zeros frames.
        let _ = Header::parse(&[0xFF; HEADER_SIZE]);
        let _ = Header::parse(&[0x00; HEADER_SIZE]);
    }
}
