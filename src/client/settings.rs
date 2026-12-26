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
        self.conn.send(&header, &payload).await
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
        self.conn.send(&header, &payload).await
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
        self.conn.send(&header, &[]).await
    }

    /// Read a settings value and deserialize it into `T`.
    ///
    /// Convenience wrapper over [`get_settings`](Self::get_settings):
    /// fetches the JSON string for `key` and parses it with serde, so
    /// callers don't hand-roll JSON parsing.
    ///
    /// Requires the `serde` feature (which pulls in `serde_json`).
    ///
    /// # Errors
    ///
    /// - [`ClientError::NotLocalClient`] — n/a here; server errors
    ///   propagate from [`get_settings`](Self::get_settings).
    /// - `serde_json::Error` if the server's JSON doesn't match `T`.
    ///
    /// # Error chain
    ///
    /// The original `serde_json::Error` is stringified into
    /// `ProtocolError::InvalidJson` — its type is not preserved as a
    /// `#[source]` (that would pull `serde_json` into the crate's public
    /// error hierarchy). The message still carries the full deserialization
    /// diagnostics (line/column/context).
    #[cfg(feature = "serde")]
    pub async fn get_settings_typed<T: serde::de::DeserializeOwned>(
        &mut self,
        key: &str,
    ) -> Result<T, Error> {
        let json = self.get_settings(key).await?;
        serde_json::from_str(&json).map_err(|e| {
            Error::Protocol(crate::error::ProtocolError::InvalidJson(
                key.to_string(),
                e.to_string(),
            ))
        })
    }
}
