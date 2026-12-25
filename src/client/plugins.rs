//! PluginManager methods on [`Client`](super::Client).

use crate::error::Error;
use crate::protocol::packets::{plugin, PluginInfo};
use crate::protocol::{ByteWriter, DeviceId, PacketId, PluginIndex};

use super::Client;

impl Client {
    /// List installed plugins.
    pub async fn plugin_list(&mut self) -> Result<Vec<PluginInfo>, Error> {
        let payload = self
            .request(PacketId::GetPluginList, DeviceId(0), &[])
            .await?;
        Ok(plugin::parse_plugin_list(&payload)?)
    }

    /// Send a plugin-specific message; waits for the reply.
    ///
    /// `plugin_index` comes from [`PluginInfo::index`]; `packet_type` is
    /// defined by the plugin (see its SDK docs, e.g. Effects plugin).
    /// If the plugin doesn't reply, the stream timeout fires.
    pub async fn plugin_specific(
        &mut self,
        plugin_index: PluginIndex,
        packet_type: u32,
        data: &[u8],
    ) -> Result<Vec<u8>, Error> {
        let mut w = ByteWriter::new();
        w.write_u32(packet_type);
        w.write_bytes(data);
        let payload = w.into_bytes();
        self.request(
            PacketId::PluginSpecific,
            DeviceId(plugin_index.raw()),
            &payload,
        )
        .await
    }
}
