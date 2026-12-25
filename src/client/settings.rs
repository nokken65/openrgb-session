//! SettingsManager methods on [`Client`](super::Client).

use crate::error::{ClientError, Error};
use crate::protocol::packets::{parse_null_terminated, settings};
use crate::protocol::{ByteWriter, DeviceId, Header, PacketId};

use super::Client;

impl Client {
    /// Read a settings value by key (returns JSON string).
    pub async fn get_settings(&mut self, key: &str) -> Result<String, Error> {
        let mut w = ByteWriter::new();
        settings::serialize_settings_key(key, &mut w);
        let payload = w.into_bytes();
        let resp = self
            .request(PacketId::GetSettings, DeviceId(0), &payload)
            .await?;
        Ok(parse_null_terminated(&resp)?)
    }

    /// Read the JSON schema for a settings key.
    pub async fn get_settings_schema(&mut self, key: &str) -> Result<String, Error> {
        let mut w = ByteWriter::new();
        settings::serialize_settings_key(key, &mut w);
        let payload = w.into_bytes();
        let resp = self
            .request(PacketId::GetSettingsSchema, DeviceId(0), &payload)
            .await?;
        Ok(parse_null_terminated(&resp)?)
    }

    /// Replace settings (JSON string). Requires local client status.
    ///
    /// Requires local client status — checked client-side, fails fast
    /// with [`ClientError::NotLocalClient`] for remote clients.
    ///
    /// # Errors
    ///
    /// [`ClientError::NotLocalClient`] if the server did not grant local
    /// client status ([`Client::is_local_client`]).
    pub async fn set_settings(&mut self, json: &str) -> Result<(), Error> {
        if !self.is_local_client() {
            return Err(Error::Client(ClientError::NotLocalClient));
        }
        let mut w = ByteWriter::new();
        settings::serialize_settings_json(json, &mut w);
        let payload = w.into_bytes();
        let header = Header::new(PacketId::SetSettings, DeviceId(0), payload.len() as u32);
        self.stream.send(&header, &payload).await
    }

    /// Merge-patch settings (JSON string). Requires local client status.
    ///
    /// Requires local client status — checked client-side, fails fast
    /// with [`ClientError::NotLocalClient`] for remote clients.
    ///
    /// # Errors
    ///
    /// [`ClientError::NotLocalClient`] if the server did not grant local
    /// client status ([`Client::is_local_client`]).
    pub async fn modify_settings(&mut self, json: &str) -> Result<(), Error> {
        if !self.is_local_client() {
            return Err(Error::Client(ClientError::NotLocalClient));
        }
        let mut w = ByteWriter::new();
        settings::serialize_settings_json(json, &mut w);
        let payload = w.into_bytes();
        let header = Header::new(PacketId::ModifySettings, DeviceId(0), payload.len() as u32);
        self.stream.send(&header, &payload).await
    }

    /// Persist settings to disk. Requires local client status.
    ///
    /// Requires local client status — checked client-side, fails fast
    /// with [`ClientError::NotLocalClient`] for remote clients.
    ///
    /// # Errors
    ///
    /// [`ClientError::NotLocalClient`] if the server did not grant local
    /// client status ([`Client::is_local_client`]).
    pub async fn save_settings(&mut self) -> Result<(), Error> {
        if !self.is_local_client() {
            return Err(Error::Client(ClientError::NotLocalClient));
        }
        let header = Header::new(PacketId::SaveSettings, DeviceId(0), 0);
        self.stream.send(&header, &[]).await
    }
}
