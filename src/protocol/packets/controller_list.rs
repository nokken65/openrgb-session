//! `RequestControllerCount` payload — the list of connected device IDs.

use crate::error::ProtocolError;
use crate::protocol::{ByteReader, ByteWriter, DeviceId};

/// Response to `NET_PACKET_ID_REQUEST_CONTROLLER_COUNT` (0).
///
/// In v6 the server returns **both** the count and the list of device IDs
/// (v4/v5 returned only the count). The count is redundant — it equals
/// `device_ids.len()` — but stays on the wire for the server's convenience.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ControllerList {
    /// IDs of all controllers the server currently exposes.
    pub device_ids: Vec<DeviceId>,
}

impl ControllerList {
    /// Parse from a `RequestControllerCount` response payload.
    pub fn parse(bytes: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = ByteReader::new(bytes);
        let count = r.read_u32()? as usize;
        // Cap the pre-allocation by the remaining buffer (4 bytes per ID)
        // so a bogus count can't trigger a huge allocation.
        let mut device_ids = Vec::with_capacity(count.min(r.remaining() / 4));
        for _ in 0..count {
            device_ids.push(DeviceId::new(r.read_u32()?));
        }
        Ok(Self { device_ids })
    }

    /// Serialize into a writer, matching the wire field order.
    pub fn serialize(&self, w: &mut ByteWriter) -> Result<(), ProtocolError> {
        // Checked conversion — the bare `as u32` cast
        // would silently truncate a >u32::MAX list.
        let count = checked_count(self.device_ids.len())?;
        w.write_u32(count);
        for id in &self.device_ids {
            w.write_u32(id.raw());
        }
        Ok(())
    }
}

/// Convert a device-list length to the wire's u32 count field,
/// rejecting anything that would silently truncate. Extracted so the
/// guard is directly unit-testable (allocating a >u32::MAX `Vec` in a
/// test is impractical).
fn checked_count(len: usize) -> Result<u32, ProtocolError> {
    u32::try_from(len).map_err(|_| ProtocolError::TooManyItems {
        count: len,
        max: u32::MAX,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let list = ControllerList {
            device_ids: vec![DeviceId(1), DeviceId(42), DeviceId(0xDEAD_BEEF)],
        };
        let mut w = ByteWriter::new();
        list.serialize(&mut w).unwrap();
        let bytes = w.into_bytes();
        let parsed = ControllerList::parse(&bytes).unwrap();
        assert_eq!(list, parsed);
    }

    #[test]
    fn empty() {
        let bytes = [0u8; 4];
        let parsed = ControllerList::parse(&bytes).unwrap();
        assert!(parsed.device_ids.is_empty());
    }

    /// The serializer's count guard itself: `checked_count` — the
    /// exact function `serialize` runs — must reject an oversized
    /// length with TooManyItems instead of silently truncating via
    /// `as u32`. (Allocating a >u32::MAX `Vec` in a test is
    /// impractical, so the shared guard is exercised directly.)
    ///
    /// Only possible on 64-bit: on 32-bit `usize` is already 32 bits
    /// wide, so no length can overflow the wire's u32 count field and
    /// every value must convert.
    #[test]
    fn serialize_rejects_oversized_count() {
        if cfg!(target_pointer_width = "64") {
            match checked_count(usize::MAX) {
                Err(ProtocolError::TooManyItems { count, max }) => {
                    assert_eq!(count, usize::MAX);
                    assert_eq!(max, u32::MAX);
                }
                other => panic!("expected TooManyItems, got {other:?}"),
            }
        } else {
            assert_eq!(checked_count(usize::MAX).unwrap(), u32::MAX);
        }
        // And the happy path still converts.
        assert_eq!(checked_count(3).unwrap(), 3);
    }
}
