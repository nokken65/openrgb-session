//! ProfileManager methods on [`Client`](super::Client).

use crate::error::Error;
use crate::protocol::packets::{
    parse_null_terminated, parse_profile_list, serialize_json, serialize_profile_name,
};
use crate::protocol::{ByteWriter, DeviceId, Header, PacketId};

use super::Client;

impl Client {
    /// Fetch the list of profiles on the server.
    pub async fn profile_list(&mut self) -> Result<Vec<String>, Error> {
        let payload = self
            .request(PacketId::RequestProfileList, DeviceId(0), &[])
            .await?;
        Ok(parse_profile_list(&payload)?)
    }

    /// Save the current configuration as a new profile.
    ///
    /// Requires local client status — call `request_local_client().await?`
    /// first if you haven't already.
    pub async fn save_profile(&mut self, name: &str) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        serialize_profile_name(name, &mut w);
        let payload = w.into_bytes();
        let header = Header::new(
            PacketId::RequestSaveProfile,
            DeviceId(0),
            payload.len() as u32,
        );
        self.stream.send(&header, &payload).await
    }

    /// Load a profile by name.
    ///
    /// After loading, the server's controller states change. You should
    /// re-fetch all controllers (`sync_controllers`) and call `set_custom_mode`
    /// on each to apply the new state. This method does **not** do that
    /// automatically — callers decide when to refresh.
    pub async fn load_profile(&mut self, name: &str) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        serialize_profile_name(name, &mut w);
        let payload = w.into_bytes();
        let header = Header::new(
            PacketId::RequestLoadProfile,
            DeviceId(0),
            payload.len() as u32,
        );
        self.stream.send(&header, &payload).await
    }

    /// Delete a profile by name.
    ///
    /// Requires local client status.
    pub async fn delete_profile(&mut self, name: &str) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        serialize_profile_name(name, &mut w);
        let payload = w.into_bytes();
        let header = Header::new(
            PacketId::RequestDeleteProfile,
            DeviceId(0),
            payload.len() as u32,
        );
        self.stream.send(&header, &payload).await
    }

    /// Upload a JSON-formatted profile to the server.
    ///
    /// Requires local client status.
    pub async fn upload_profile(&mut self, json: &str) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        serialize_json(json, &mut w);
        let payload = w.into_bytes();
        let header = Header::new(PacketId::UploadProfile, DeviceId(0), payload.len() as u32);
        self.stream.send(&header, &payload).await
    }

    /// Download a profile as JSON from the server.
    pub async fn download_profile(&mut self, name: &str) -> Result<String, Error> {
        let mut w = ByteWriter::new();
        serialize_profile_name(name, &mut w);
        let payload = w.into_bytes();
        let resp = self
            .request(PacketId::DownloadProfile, DeviceId(0), &payload)
            .await?;
        Ok(parse_null_terminated(&resp)?)
    }

    /// Get the name of the active profile (empty string if none).
    pub async fn get_active_profile(&mut self) -> Result<String, Error> {
        let payload = self
            .request(PacketId::GetActiveProfile, DeviceId(0), &[])
            .await?;
        Ok(parse_null_terminated(&payload)?)
    }

    /// Clear the active profile.
    pub async fn clear_active_profile(&mut self) -> Result<(), Error> {
        let header = Header::new(PacketId::ClearActiveProfile, DeviceId(0), 0);
        self.stream.send(&header, &[]).await
    }
}
