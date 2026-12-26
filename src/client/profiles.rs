//! ProfileManager methods on [`Client`](super::Client).

use std::time::Duration;

use crate::error::{ClientError, Error};
use crate::events::Event;
use crate::protocol::packets::{
    parse_null_terminated, parse_profile_list, serialize_json, serialize_profile_name,
};
use crate::protocol::{ByteWriter, DeviceId, Header, PacketId};

use super::Client;

/// How long [`load_profile_and_refresh`](Client::load_profile_and_refresh)
/// waits for the server's profile-load confirmation (`ProfileLoaded` /
/// `ActiveProfileChanged`) before re-syncing on a best-effort basis.
const PROFILE_LOAD_TIMEOUT: Duration = Duration::from_secs(5);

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
        self.conn.send(&header, &payload).await
    }

    /// Load a profile by name.
    ///
    /// Fire-and-forget: the request is sent, but the server applies the
    /// profile asynchronously and pushes `ProfileLoaded` /
    /// `ActiveProfileChanged` / per-device `SignalUpdate` events when
    /// done. Use [`load_profile_and_refresh`](Self::load_profile_and_refresh)
    /// to wait for that confirmation before re-syncing state.
    pub async fn load_profile(&mut self, name: &str) -> Result<(), Error> {
        self.send_load_profile(name).await
    }

    /// Load a profile by name and re-sync the client state after the
    /// server has applied it.
    ///
    /// Sequence:
    ///
    /// 1. Sends the load request.
    /// 2. Waits (up to a short internal timeout) for the server's
    ///    `ProfileLoaded` or `ActiveProfileChanged` confirmation —
    ///    syncing before that lands races the profile application and
    ///    captures pre-profile state. Events consumed while waiting are
    ///    applied to the cache automatically (see
    ///    [`next_event_timeout`](Client::next_event_timeout)).
    /// 3. Re-fetches all controllers ([`sync_controllers`](Client::sync_controllers))
    ///    so the cache reflects the profile's state.
    ///
    /// Unlike the old behavior, controller modes are **not** forced to
    /// custom — the profile's own modes are preserved. If you need
    /// custom mode afterwards (e.g. to write LEDs directly), call
    /// [`load_profile_and_force_custom`](Self::load_profile_and_force_custom).
    ///
    /// If the confirmation doesn't arrive in time, this logs a warning
    /// and still re-syncs (best-effort) rather than failing the load.
    ///
    /// # Errors
    ///
    /// Propagates errors from the send and re-sync steps. If a later
    /// step fails, the earlier ones are **not** rolled back.
    pub async fn load_profile_and_refresh(&mut self, name: &str) -> Result<(), Error> {
        self.send_load_profile(name).await?;
        self.wait_for_profile_confirmation().await;
        self.sync_controllers().await?;
        Ok(())
    }

    /// [`Self::load_profile_and_refresh`] followed by switching every controller
    /// to custom mode — for callers that write LEDs directly afterwards.
    ///
    /// Note this kicks every device out of the profile's own modes; only
    /// use it when you know you'll overwrite the lighting yourself.
    pub async fn load_profile_and_force_custom(&mut self, name: &str) -> Result<(), Error> {
        self.load_profile_and_refresh(name).await?;
        for id in self.device_ids().to_vec() {
            self.set_custom_mode(id).await?;
        }
        Ok(())
    }

    /// Wait for the server's profile-load confirmation event.
    ///
    /// Returns `true` when `ProfileLoaded` or `ActiveProfileChanged`
    /// arrived within [`PROFILE_LOAD_TIMEOUT`]. Other events consumed
    /// while waiting are applied to the cache (via
    /// [`next_event_timeout`](Client::next_event_timeout)) but don't
    /// count as confirmation; a timeout logs a warning and returns
    /// `false` — the caller may still re-sync on a best-effort basis.
    async fn wait_for_profile_confirmation(&mut self) -> bool {
        let deadline = std::time::Instant::now() + PROFILE_LOAD_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                log::warn!("timed out waiting for profile-load confirmation");
                return false;
            }
            match self
                .next_event_timeout(remaining.min(Duration::from_millis(100)))
                .await
            {
                Ok(Some(Event::ProfileLoaded(_))) | Ok(Some(Event::ActiveProfileChanged(_))) => {
                    return true;
                }
                Ok(Some(_)) => continue,
                Ok(None) => continue,
                Err(e) => {
                    log::warn!("error while waiting for profile-load confirmation: {e}");
                    return false;
                }
            }
        }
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
        self.conn.send(&header, &payload).await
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
        self.conn.send(&header, &payload).await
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
        self.conn.send(&header, &payload).await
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
        self.conn.send(&header, &[]).await
    }
}
