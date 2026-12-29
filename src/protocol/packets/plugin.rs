//! PluginManager payloads (IDs 200-201).

use crate::error::ProtocolError;
use crate::protocol::{ByteReader, PluginIndex};

/// One entry in `GetPluginList` response.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PluginInfo {
    /// Plugin name.
    pub name: String,
    /// Plugin description.
    pub description: String,
    /// Plugin version string.
    pub version: String,
    /// Plugin index — pass to `Client::plugin_specific`.
    pub index: PluginIndex,
    /// SDK protocol version the plugin was built against.
    pub protocol_version: u32,
}

/// Parse a `GetPluginList` response payload.
pub fn parse_plugin_list(payload: &[u8]) -> Result<Vec<PluginInfo>, ProtocolError> {
    let mut r = ByteReader::new(payload);
    let data_size = r.read_u32()?;
    // Warn on self-inclusive data_size mismatch (non-fatal),
    // matching the policy in events.rs and device_info.rs.
    if data_size as usize != payload.len() {
        log::warn!(
            "PluginList: data_size mismatch (declared {data_size}, got {})",
            payload.len()
        );
    }
    let count = r.read_u16()? as usize;
    // Cap by remaining buffer: each entry is three strings (u16 length +
    // NUL each) plus two u32s, so a lying count can't force a huge
    // allocation up front.
    const MIN_PLUGIN: usize = 3 * 3 + 2 * 4;
    let mut plugins = Vec::with_capacity(count.min(r.remaining() / MIN_PLUGIN));
    for _ in 0..count {
        let name = r.read_string()?;
        let description = r.read_string()?;
        let version = r.read_string()?;
        let index = r.read_u32()?;
        let protocol_version = r.read_u32()?;
        plugins.push(PluginInfo {
            name,
            description,
            version,
            index: PluginIndex::new(index),
            protocol_version,
        });
    }
    Ok(plugins)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ByteWriter;

    #[test]
    fn plugin_list_roundtrip() {
        let mut w = ByteWriter::new();
        let mut inner = ByteWriter::new();
        inner.write_u16(1);
        inner.write_string("Effects").unwrap();
        inner.write_string("OpenRGB Effects Plugin").unwrap();
        inner.write_string("0.9").unwrap();
        inner.write_u32(1);
        inner.write_u32(4);
        let inner_bytes = inner.into_bytes();
        w.write_u32(4 + inner_bytes.len() as u32);
        w.write_bytes(&inner_bytes);
        let bytes = w.into_bytes();

        let parsed = parse_plugin_list(&bytes).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name, "Effects");
        assert_eq!(parsed[0].description, "OpenRGB Effects Plugin");
        assert_eq!(parsed[0].version, "0.9");
        assert_eq!(parsed[0].index, PluginIndex::new(1));
        assert_eq!(parsed[0].protocol_version, 4);
    }

    #[test]
    fn empty_plugin_list() {
        let mut w = ByteWriter::new();
        w.write_u32(6);
        w.write_u16(0);
        assert_eq!(parse_plugin_list(&w.into_bytes()).unwrap(), vec![]);
    }
}
