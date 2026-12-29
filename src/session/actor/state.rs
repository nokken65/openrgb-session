//! Actor-owned session state: the descriptor cache, event semantics and
//! snapshot publication.
//!
//! Inherent `Actor` methods in their own file — navigability only (audit
//! v3 §1.2: no component split; see the design notes in the parent
//! module).

use std::sync::Arc;

use crate::events::{AckStatus, Event};
use crate::protocol::packets::ControllerData;
use crate::protocol::{ByteReader, DeviceId, PacketId};
use crate::session::snapshot::{Freshness, Snapshot};

use super::Actor;

impl Actor {
    /// Cache one controller descriptor, keeping the fingerprint index in sync.
    pub(super) fn cache_controller_data(&mut self, device: DeviceId, data: Arc<ControllerData>) {
        let fp = data.fingerprint();
        if let Some(old_ids) = self.fingerprints.get(&fp) {
            for old in old_ids.clone() {
                if old != device && !self.ids.contains(&old) {
                    self.cache.remove(&old);
                }
            }
        }
        let entry = self.fingerprints.entry(fp).or_default();
        if !entry.contains(&device) {
            entry.push(device);
        }
        self.cache.insert(device, data);
        self.freshness.insert(device, Freshness::Confirmed);
    }

    /// Apply event semantics to state (the actor is the sole writer).
    ///
    /// Returns whether any state changed — the caller publishes the
    /// snapshot only then (audit A7: no pointless map clones for events
    /// that touch nothing, e.g. an OK Ack or an unknown-device push).
    pub(super) fn apply_event(&mut self, event: &Event) -> bool {
        match event {
            Event::SignalUpdate {
                device_id,
                reason,
                payload: _,
            } if *reason == crate::events::signal_reason::UPDATELEDS => {
                // A3: the server pushes the new LED colors — both for our
                // own writes and for other clients'. Apply them to the
                // cached descriptor (the old code returned here and left
                // `colors` frozen forever) and confirm a pending LED
                // write. Geometry is *not* blessed: a Stale descriptor
                // (e.g. after a resize) stays Stale — the payload carries
                // colors only.
                let Some(colors) = event.signal_update_colors() else {
                    log::warn!("unparseable UPDATELEDS payload for {device_id:?}");
                    return false;
                };
                let Some(entry) = self.cache.get_mut(device_id) else {
                    return false; // device not cached — nothing to apply to
                };
                Arc::make_mut(entry).colors = colors;
                if self.freshness.get(device_id) == Some(&Freshness::PendingWrite) {
                    self.freshness.insert(*device_id, Freshness::Confirmed);
                }
                true
            }
            Event::SignalUpdate {
                device_id,
                reason: _,
                payload,
            } => {
                if !self.ids.contains(device_id) {
                    log::debug!("ignoring SignalUpdate for unknown device {device_id:?}");
                    return false;
                }
                let mut r = ByteReader::new(payload);
                match ControllerData::parse_body(&mut r) {
                    Ok(data) => {
                        if r.remaining() > 0 {
                            log::warn!(
                                "SignalUpdate payload for {device_id:?} has {} trailing bytes",
                                r.remaining()
                            );
                        }
                        self.cache_controller_data(*device_id, Arc::new(data));
                        true
                    }
                    Err(e) => {
                        log::warn!("unparseable SignalUpdate payload for {device_id:?}: {e}");
                        false
                    }
                }
            }
            Event::Ack {
                device_id,
                acked_packet_id,
                status,
            } if *status != AckStatus::Ok => {
                if PacketId::from_raw(*acked_packet_id).is_some_and(|id| id.mutates_cache()) {
                    log::warn!(
                        "server rejected cache-mutating packet {acked_packet_id:#x} for {device_id:?}: {status:?}; dropping optimistic cache entry"
                    );
                    self.cache.remove(device_id);
                    self.freshness.insert(*device_id, Freshness::Stale);
                    return true;
                }
                false
            }
            Event::ServerFlags(flags) => {
                if self.server_flags == *flags {
                    return false;
                }
                self.server_flags = *flags;
                true
            }
            // `Event::Lagged` never arrives here: lag is a *receiver-side*
            // condition, and `Client::next_event` delivers the marker to
            // the lagging caller itself (audit A4). Subscriber lag does
            // not affect the actor's cache.
            _ => false,
        }
    }

    /// Publish the current state as a new snapshot (COW swap).
    ///
    /// A7: wait-free `ArcSwap` store — the actor is the only writer and
    /// readers only clone an `Arc` on `load()`. The old tokio
    /// try-write-and-spin could *silently skip* the publication after 64
    /// failed spins, leaving the snapshot behind; a store cannot. And
    /// unlike the `RwLock` it replaced, there is no poison to ignore: a
    /// panicked reader can never wedge the publisher (audit v3 §3.2).
    pub(super) fn publish_snapshot(&self) {
        let snap = Snapshot {
            ids: self.ids.clone().into_boxed_slice().into(),
            controllers: self.cache.clone(),
            freshness: self.freshness.clone(),
            server_flags: self.server_flags,
            generation: self.generation,
        };
        self.shared.snapshot.store(Arc::new(snap));
    }
}
