//! Commands sent from `Client` handles to the session actor over the
//! bounded mpsc channel.
//!
//! The actor is the single writer of session state and processes one
//! command at a time; *within* a command, descriptor fetches pipeline.
//! The one exception: while waiting for a reply, write-only commands
//! ([`Command::is_write_only`]) are still served — see the actor
//! module docs.

use std::sync::Arc;

use tokio::sync::oneshot;

use crate::fingerprint::DeviceChanges;
use crate::protocol::packets::ControllerData;
use crate::protocol::{DeviceId, PacketId};
use crate::session::errors::Error;
use crate::session::handle::RefreshReport;
use crate::session::validation::Target;

/// Commands sent from `Client` handles to the actor.
#[derive(Debug)]
pub enum Command {
    /// LED update (validated; latest-wins coalescing in the outbound buffer).
    SetLeds {
        /// Target device.
        device: DeviceId,
        /// Pre-serialized `UpdateLeds` payload (`u32 data_size`, `u16
        /// num_colors`, colors). The inlet serializes once, so the
        /// drain pass is a pure memcpy and the queue never holds a
        /// `Vec<Color>`.
        payload: Vec<u8>,
        /// Resolves once the frame is accepted by the kernel (or the frame
        /// was coalesced away — then it resolves `Ok(())` immediately).
        reply: oneshot::Sender<Result<(), Error>>,
    },

    /// Send one control packet (mode/config/profile/...), optionally
    /// validated against cached geometry.
    SendControl {
        /// Packet to send.
        packet: PacketId,
        /// Target device.
        device: DeviceId,
        /// Serialized payload.
        payload: Vec<u8>,
        /// Geometry check to run before anything is serialized.
        target: Option<(Target, Option<usize>)>,
        /// Resolves once the frame is accepted by the kernel.
        reply: oneshot::Sender<Result<(), Error>>,
    },

    /// Request-and-reply: send a packet, wait for its response payload.
    Request {
        /// Packet to send.
        packet: PacketId,
        /// Target device.
        device: DeviceId,
        /// Serialized payload.
        payload: Vec<u8>,
        /// Resolves with the reply payload.
        reply: oneshot::Sender<Result<Vec<u8>, Error>>,
    },

    /// Fetch a controller descriptor (wire fetch + cache update).
    ControllerData {
        /// Target device.
        device: DeviceId,
        /// Resolves with the descriptor.
        reply: oneshot::Sender<Result<Arc<ControllerData>, Error>>,
    },

    /// Pipelined descriptor fetch: every request goes on
    /// the wire *before* the first reply is awaited, so a batch of N
    /// devices costs ~1×RTT instead of N sequential round trips.
    ControllerDataBatch {
        /// Devices to fetch (duplicates are harmless — the second reply
        /// for a device is routed through the event path).
        devices: Vec<DeviceId>,
        /// Resolves with the per-device failures `(device, error)`:
        /// healthy devices are cached, per-device parse/rejection
        /// problems come back in the `Ok` list (the session stays
        /// healthy for those); session faults abort with `Err`.
        reply: oneshot::Sender<Result<Vec<(DeviceId, Error)>, Error>>,
    },

    /// Refresh the device list from the server.
    RefreshDeviceIds {
        /// Resolves with the per-device descriptor backfill report.
        reply: oneshot::Sender<Result<RefreshReport, Error>>,
    },

    /// Resync: refresh IDs and re-fetch descriptors; report the changes.
    Resync {
        /// Resolves with the change set.
        reply: oneshot::Sender<Result<DeviceChanges, Error>>,
    },

    /// Ask the server to rescan devices (`RequestRescanDevices`).
    ///
    /// Asynchronous: detection results arrive later as
    /// `DetectionStarted`/`DetectionProgress`/`DetectionComplete` events;
    /// call [`resync`](crate::session::Client::resync) once complete.
    Rescan {
        /// Resolves once the packet was accepted by the kernel.
        reply: oneshot::Sender<Result<(), Error>>,
    },

    /// Force a reconnect.
    Reconnect {
        /// Resolves when the new session is ready (or fails).
        reply: oneshot::Sender<Result<(), Error>>,
    },

    /// Graceful shutdown: bounded write flush, close, exit.
    Close {
        /// Resolves when the actor has exited.
        reply: oneshot::Sender<Result<(), Error>>,
    },
}

impl Command {
    /// Whether the command only queues a frame (or fails validation)
    /// without ever waiting for a wire reply.
    ///
    /// Such commands are safe to serve *while* the actor waits for a
    /// pending reply — that is what keeps an LED animation flowing
    /// during a slow request instead of stalling behind it. Everything
    /// else waits for a reply (or reconnects/closes) and is deferred
    /// until the pending one finishes.
    pub(super) fn is_write_only(&self) -> bool {
        matches!(
            self,
            Command::SetLeds { .. } | Command::SendControl { .. } | Command::Rescan { .. }
        )
    }
}
