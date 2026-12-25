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
        w.write_u32(self.device_ids.len() as u32);
        for id in &self.device_ids {
            w.write_u32(id.raw());
        }
        Ok(())
    }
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
}
