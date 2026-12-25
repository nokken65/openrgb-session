//! LED descriptor.

use crate::error::ProtocolError;
use crate::protocol::{ByteReader, ByteWriter};

/// One addressable LED.
///
/// In v6 the `led_value` field is gone — only the name remains.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct LedData {
    /// Human-readable LED name (e.g. `"Logo"`, `"Key W"`).
    pub name: String,
}

impl LedData {
    /// Parse from a `RequestControllerData` payload.
    pub fn parse(r: &mut ByteReader<'_>) -> Result<Self, ProtocolError> {
        Ok(Self {
            name: r.read_string()?,
        })
    }

    /// Serialize into a writer, matching the wire field order.
    pub fn serialize(&self, w: &mut ByteWriter) -> Result<(), ProtocolError> {
        w.write_string(&self.name)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let led = LedData {
            name: "LED 1".into(),
        };
        let mut w = ByteWriter::new();
        led.serialize(&mut w).unwrap();
        let bytes = w.into_bytes();
        let mut r = ByteReader::new(&bytes);
        let parsed = LedData::parse(&mut r).unwrap();
        assert!(r.is_empty());
        assert_eq!(led, parsed);
    }
}
