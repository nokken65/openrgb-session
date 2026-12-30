//! Actor-owned session state: the descriptor cache, event semantics and
//! snapshot publication.
//!
//! Inherent `Actor` methods in their own file — navigability only; no
//! component split (see the design notes in the parent module).

use std::sync::Arc;

use crate::events::{AckStatus, Event};
use crate::fingerprint::DeviceFingerprint;
use crate::protocol::packets::ControllerData;
use crate::protocol::{ByteReader, Color, DeviceId, PacketId};
use crate::session::snapshot::{Freshness, Snapshot};

use super::Actor;

impl Actor {
    /// Cache one controller descriptor together with its LED colors.
    ///
    /// The two maps are updated as one unit: an entry exists in
    /// `colors` exactly when a descriptor is cached, so every call
    /// that inserts a descriptor must supply the colors that came off
    /// the wire with it.
    ///
    /// Caching a descriptor retires its fingerprint from `retired`:
    /// the device is live under a known ID again, so the fingerprint-
    /// keyed store no longer needs to remember it.
    pub(super) fn cache_controller_data(
        &mut self,
        device: DeviceId,
        data: Arc<ControllerData>,
        colors: Vec<Color>,
    ) {
        let fp = data.fingerprint();
        self.retired.remove(&fp);
        self.cache.insert(device, data);
        self.fingerprints.insert(device, fp);
        self.colors.insert(device, Arc::from(colors));
        self.freshness.insert(device, Freshness::Confirmed);
    }

    /// Cached device IDs whose fingerprint matches, in `DeviceId`
    /// order (the `cache` `BTreeMap` iteration order — stable across
    /// runs). Compares the precomputed fingerprint mirror instead of
    /// rebuilding fingerprints from descriptors on every lookup.
    pub(super) fn find_fingerprint_ids(&self, fp: &DeviceFingerprint) -> Vec<DeviceId> {
        self.cache
            .keys()
            .filter(|id| {
                self.fingerprints
                    .get(*id)
                    .is_some_and(|cached| cached == fp)
            })
            .copied()
            .collect()
    }

    /// Apply event semantics to state (the actor is the sole writer).
    ///
    /// Returns whether any state changed — the caller publishes the
    /// snapshot only then (no pointless map clones for events
    /// that touch nothing, e.g. an OK Ack or an unknown-device push).
    pub(super) fn apply_event(&mut self, event: &Event) -> bool {
        match event {
            Event::SignalUpdate {
                device_id,
                reason,
                payload: _,
            } if *reason == crate::events::signal_reason::UPDATELEDS => {
                // The server pushes the new LED colors — both for our
                // own writes and for other clients'. Apply them to the
                // color map and confirm a pending LED
                // write. Geometry is *not* blessed: a Stale descriptor
                // (e.g. after a resize) stays Stale — the payload
                // carries colors only. The descriptor itself is never
                // touched, so this hot path is one map insert instead
                // of a deep copy of the whole descriptor.
                let Some(colors) = event.signal_update_colors() else {
                    log::warn!("unparseable UPDATELEDS payload for {device_id:?}");
                    return false;
                };
                if !self.cache.contains_key(device_id) {
                    return false; // device not cached — nothing to apply to
                }
                self.colors.insert(*device_id, Arc::from(colors));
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
                    Ok((data, colors)) => {
                        if r.remaining() > 0 {
                            log::warn!(
                                "SignalUpdate payload for {device_id:?} has {} trailing bytes",
                                r.remaining()
                            );
                        }
                        self.cache_controller_data(*device_id, Arc::new(data), colors);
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
            } if *status == AckStatus::ErrorInvalidId => {
                // The server rejected the device ID itself — everything
                // keyed by that ID describes a device that is not there
                // (anymore). Drop the whole ID-keyed view, whatever the
                // rejected packet was — this arm deliberately sits
                // before the UpdateMode arm: an ErrorInvalidId for an
                // UpdateMode would otherwise be consumed by the
                // mode-patch logic and the dead ID would survive.
                // Without the eviction, a write to a dead device keeps
                // passing validation (the ID entry says the device
                // exists) and keeps "succeeding" at the queue level
                // while the server rejects every frame. The descriptor,
                // if cached, moves to `retired` keyed by fingerprint —
                // the part of the identity that survives renumbering —
                // so a resync still reports the device as removed or
                // id_changed instead of losing it.
                let known = self.ids.contains(device_id);
                if let Some(data) = self.cache.remove(device_id) {
                    self.retired.insert(data.fingerprint(), (*device_id, data));
                }
                self.ids.retain(|id| id != device_id);
                self.fingerprints.remove(device_id);
                self.colors.remove(device_id);
                self.freshness.remove(device_id);
                // An in-flight mode switch for a dead ID can never be
                // confirmed: dropping the queue here keeps a stale mode
                // index from being consumed by a future UpdateMode Ack
                // after the ID is reassigned to another device.
                self.pending_mode.remove(device_id);
                log::warn!(
                    "server rejected device ID {device_id:?} (packet {acked_packet_id:#x}): {status:?}; device dropped from the ID-keyed view"
                );
                known
            }
            Event::Ack {
                device_id,
                acked_packet_id,
                status,
            } if PacketId::from_raw(*acked_packet_id) == Some(PacketId::UpdateMode) => {
                // Local echo of a mode switch *we* requested: an OK
                // Ack patches the cached `active_mode` so the snapshot
                // doesn't keep reporting the old mode when the server
                // never pushes a descriptor update of its own.
                //
                // The head is popped for *any* status: the server
                // answers in request order, so the head is the request
                // this Ack confirms. A rejected switch has nothing to
                // patch, but its entry must be consumed — a mark left
                // behind would be consumed by the *next* request's Ack.
                let mode_idx = match self.pending_mode.get_mut(device_id) {
                    Some(queue) => queue.pop_front(),
                    None => return false, // not ours — nothing to do
                };
                let Some(mode_idx) = mode_idx else {
                    return false; // already consumed — nothing to do
                };
                if self
                    .pending_mode
                    .get(device_id)
                    .is_some_and(|q| q.is_empty())
                {
                    self.pending_mode.remove(device_id);
                }
                if *status != AckStatus::Ok {
                    return false; // rejected switch — nothing to patch
                }
                let Some(entry) = self.cache.get_mut(device_id) else {
                    return false; // descriptor not cached — nothing to patch
                };
                Arc::make_mut(entry).active_mode = mode_idx;
                true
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
                    // Preserve the descriptor in `retired`, keyed by
                    // fingerprint — the same treatment an invalid-ID
                    // eviction gets. The ID stays listed here, but if
                    // the server later renumbers the device, the
                    // fingerprint is the only thing that can still tie
                    // the old ID to the new one: without it the resync
                    // would report the device as `added` with no
                    // matching `removed`/`id_changed`. Re-caching under
                    // any ID retires the entry again (see
                    // `cache_controller_data`), so this is
                    // self-healing.
                    if let Some(data) = self.cache.remove(device_id) {
                        self.retired.insert(data.fingerprint(), (*device_id, data));
                    }
                    self.fingerprints.remove(device_id);
                    self.colors.remove(device_id);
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
            // condition, and each event stream delivers the marker to
            // its own lagging consumer. Subscriber lag does
            // not affect the actor's cache.
            _ => false,
        }
    }

    /// Publish the current state as a new snapshot (COW swap).
    ///
    /// Wait-free `ArcSwap` store — the actor is the only writer and
    /// readers only clone an `Arc` on `load()`. The old tokio
    /// try-write-and-spin could *silently skip* the publication after 64
    /// failed spins, leaving the snapshot behind; a store cannot. And
    /// unlike the `RwLock` it replaced, there is no poison to ignore: a
    /// panicked reader can never wedge the publisher.
    ///
    /// # Publication policy
    ///
    /// Publish where state becomes visible to users, never inside a
    /// burst of mutations:
    ///
    /// - **Reply boundary** — a command that changes state publishes
    ///   right before its reply, so a caller never observes a stale
    ///   snapshot after awaiting the command. Internal helpers
    ///   (descriptor fetch, batch fetch, ID refresh, resync) only
    ///   mutate; their command handler publishes once for the whole
    ///   operation.
    /// - **Event boundary** — a state-changing event publishes before
    ///   it is broadcast (the consistency contract in
    ///   [`crate::events`]: the snapshot must already reflect an
    ///   event's semantics when the event is observed).
    /// - **Connect** — a (re)connect publishes once at the end, so
    ///   the whole session state (IDs, cache, colors, freshness)
    ///   swaps atomically instead of trickling out half-built.
    ///
    /// Everything else (write-only commands that only queue frames,
    /// events that change no state) does not publish: there is no
    /// state change to make visible, and a swap would only cost the
    /// map clones.
    pub(super) fn publish_snapshot(&self) {
        let snap = Snapshot {
            ids: self.ids.clone().into_boxed_slice().into(),
            controllers: self.cache.clone(),
            colors: self.colors.clone(),
            freshness: self.freshness.clone(),
            server_flags: self.server_flags,
            generation: self.generation,
        };
        self.shared.snapshot.store(Arc::new(snap));
    }
}
