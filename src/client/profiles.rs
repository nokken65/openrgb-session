//! ProfileManager methods on [`Client`](super::Client).

use crate::error::{ClientError, Error};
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
    /// Requires local client status — checked client-side, so a remote
    /// client fails fast with [`ClientError::NotLocalClient`] instead of
    /// paying a round-trip for the server's error ACK.
    ///
    /// # Errors
    ///
    /// [`ClientError::NotLocalClient`] if the server did not grant local
    /// client status ([`Client::is_local_client`]).
    pub async fn save_profile(&mut self, name: &str) -> Result<(), Error> {
        if !self.is_local_client() {
            return Err(Error::Client(ClientError::NotLocalClient));
        }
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
    /// automatically — callers decide when to refresh. Use
    /// [`load_profile_and_refresh`](Self::load_profile_and_refresh) for
    /// the common "load then apply" flow.
    pub async fn load_profile(&mut self, name: &str) -> Result<(), Error> {
        self.send_load_profile(name).await?;
        // Give the server a moment to apply the profile and push its
        // server-initiated packets, then drain them so the event buffer
        // doesn't fill with stale state updates.
        Ok(())
    }

    /// Load a profile by name and immediately refresh the client state.
    ///
    /// Performs the full "load → re-sync" sequence that
    /// [`load_profile`](Self::load_profile) leaves to the caller:
    ///
    /// 1. Sends the load request.
    /// 2. Re-fetches all controllers ([`sync_controllers`](Client::sync_controllers))
    ///    so the cache reflects the profile's state.
    /// 3. Switches every controller to custom mode
    ///    ([`set_custom_mode`](Client::set_custom_mode)) so subsequent
    ///    LED writes take effect.
    ///
    /// # Errors
    ///
    /// Propagates errors from any of the three steps. If a later step
    /// fails, the earlier ones are **not** rolled back.
    pub async fn load_profile_and_refresh(&mut self, name: &str) -> Result<(), Error> {
        self.send_load_profile(name).await?;
        self.sync_controllers().await?;
        for id in self.device_ids().to_vec() {
            self.set_custom_mode(id).await?;
        }
        Ok(())
    }

    /// Fire-and-forget part of profile loading, shared by both entry points.
    async fn send_load_profile(&mut self, name: &str) -> Result<(), Error> {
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
    /// Requires local client status — checked client-side, fails fast
    /// with [`ClientError::NotLocalClient`] for remote clients.
    ///
    /// # Errors
    ///
    /// [`ClientError::NotLocalClient`] if the server did not grant local
    /// client status ([`Client::is_local_client`]).
    pub async fn delete_profile(&mut self, name: &str) -> Result<(), Error> {
        if !self.is_local_client() {
            return Err(Error::Client(ClientError::NotLocalClient));
        }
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
    /// Requires local client status — checked client-side, fails fast
    /// with [`ClientError::NotLocalClient`] for remote clients.
    ///
    /// # Errors
    ///
    /// [`ClientError::NotLocalClient`] if the server did not grant local
    /// client status ([`Client::is_local_client`]).
    pub async fn upload_profile(&mut self, json: &str) -> Result<(), Error> {
        if !self.is_local_client() {
            return Err(Error::Client(ClientError::NotLocalClient));
        }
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
