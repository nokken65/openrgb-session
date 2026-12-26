//! Mode-control and command-batch methods on [`Client`](super::Client).

use crate::client::command::Command;
use crate::error::Error;
use crate::protocol::packets::{SaveMode, UpdateMode, UpdateZoneMode};
use crate::protocol::{ByteWriter, DeviceId, Header, ModeData, PacketId};

use super::Client;

impl Client {
    /// Change the active mode of a controller.
    ///
    /// `mode_idx` is the index into
    /// [`ControllerData::modes`](crate::ControllerData::modes); `mode` is
    /// the **complete** mode data (server replaces its copy with yours).
    /// If you only want to tweak speed/brightness, take the current mode
    /// from `ControllerData`, modify it, then send.
    pub async fn set_mode(
        &mut self,
        id: DeviceId,
        mode_idx: i32,
        mode: &ModeData,
    ) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        UpdateMode::serialize(mode_idx, mode, &mut w)?;
        let payload = w.into_bytes();
        let header = Header::new(PacketId::UpdateMode, id, payload.len() as u32);
        self.conn.send(&header, &payload).await
    }

    /// Save the current mode to the controller's non-volatile memory.
    ///
    /// Same wire format as [`set_mode`](Self::set_mode). Many controllers
    /// write to flash — don't call this in a hot loop.
    pub async fn save_mode(
        &mut self,
        id: DeviceId,
        mode_idx: i32,
        mode: &ModeData,
    ) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        SaveMode::serialize(mode_idx, mode, &mut w)?;
        let payload = w.into_bytes();
        let header = Header::new(PacketId::SaveMode, id, payload.len() as u32);
        self.conn.send(&header, &payload).await
    }

    /// Change the active mode of a specific zone.
    ///
    /// Set `mode_idx = -1` to make the zone defer to the device-level mode.
    pub async fn set_zone_mode(
        &mut self,
        id: DeviceId,
        zone_idx: i32,
        mode_idx: i32,
        mode: &ModeData,
    ) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        UpdateZoneMode::serialize(zone_idx, mode_idx, mode, &mut w)?;
        let payload = w.into_bytes();
        let header = Header::new(PacketId::UpdateZoneMode, id, payload.len() as u32);
        self.conn.send(&header, &payload).await
    }

    /// Switch a controller into "custom mode" — the direct per-LED control
    /// mode. Most controllers ignore `set_leds` until this has been sent.
    pub async fn set_custom_mode(&mut self, id: DeviceId) -> Result<(), Error> {
        let header = Header::new(PacketId::SetCustomMode, id, 0);
        self.conn.send(&header, &[]).await
    }

    /// Execute a batch of fire-and-forget commands as a single TCP write.
    ///
    /// See [`Command`] for the builder API. Nothing in the batch expects
    /// a reply, so this never blocks on the server's response.
    pub async fn execute(&mut self, command: Command) -> Result<(), Error> {
        let mut buf = std::mem::take(&mut self.cmd_scratch);
        buf.clear();
        // L-11: restore the scratch buffer on serialization error too —
        // the `?` operator would otherwise drop the taken buffer.
        if let Err(e) = command.write_into(&mut buf) {
            self.cmd_scratch = buf;
            return Err(e);
        }
        let result = self.conn.write_raw(&buf).await;
        self.cmd_scratch = buf;
        result
    }

    /// Execute an already-built batch without consuming it, reusing the
    /// client's internal scratch buffer — the zero-allocation path for
    /// high-FPS animation loops.
    ///
    /// Equivalent to [`execute`](Self::execute) but takes `&Command`, so
    /// a reusable [`Command`] (built with the `push_*` methods) can be
    /// sent every frame without rebuilding or re-allocating it.
    pub async fn execute_ref(&mut self, command: &Command) -> Result<(), Error> {
        let mut buf = std::mem::take(&mut self.cmd_scratch);
        buf.clear();
        if let Err(e) = command.write_into(&mut buf) {
            self.cmd_scratch = buf;
            return Err(e);
        }
        let result = self.conn.write_raw(&buf).await;
        self.cmd_scratch = buf;
        result
    }
}
