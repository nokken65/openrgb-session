//! Device-list synchronization: ID refresh, missing-descriptor backfill
//! and all-or-nothing resync with fingerprint diffing.
//!
//! Inherent `Actor` methods in their own file — navigability only; no
//! component split (see the design notes in the parent module).

use std::collections::{HashMap, HashSet};

use crate::fingerprint::{DeviceChanges, DeviceFingerprint};
use crate::protocol::{ControllerList, DeviceId, PacketId};
use crate::session::errors::{Error, SessionFault};

use super::Actor;

impl Actor {
    /// Fetch descriptors for listed devices missing from the cache.
    ///
    /// Returns the per-device failures (device stays uncached; the lazy
    /// fetching on the handle side covers them) instead of swallowing
    /// them — a *session* fault (timeout/EoF/socket death) is returned
    /// as [`SessionFault::Shutdown`] so the caller retries the whole
    /// connect/refresh.
    pub(super) async fn fetch_missing_descriptors(
        &mut self,
    ) -> Result<Vec<(DeviceId, Error)>, Error> {
        let ids = self.ids.clone();
        // One pipelined batch instead of N sequential round trips.
        let missing: Vec<DeviceId> = ids
            .iter()
            .copied()
            .filter(|id| !self.cache.contains_key(id))
            .collect();
        if missing.is_empty() {
            return Ok(Vec::new());
        }
        match self.fetch_controller_data_batch(&missing).await {
            // A *session* fault (timeout/EoF) drops the socket —
            // surface Shutdown so the caller retries the whole
            // connect/refresh. Per-device problems (unparseable
            // reply, rejection) are reported, not fatal: one bad
            // device must not fail the refresh.
            Err(e) => {
                if self.read.is_none() || self.write.is_none() {
                    return Err(Error::Session(SessionFault::Shutdown));
                }
                log::warn!("descriptor batch fetch: {e}");
                Ok(Vec::new())
            }
            Ok(failed) => Ok(failed),
        }
    }

    /// Refresh the device list (set-compare; clear cache on change).
    pub(super) async fn refresh_ids_internal(&mut self) -> Result<(), Error> {
        if self.read.is_none() || self.write.is_none() {
            return Err(Error::Session(SessionFault::Shutdown));
        }
        // The request carries *no* payload — OpenRGB's own client
        // sends `REQUEST_CONTROLLER_COUNT` with size 0 (the protocol
        // version was already negotiated in the handshake); the server
        // ignores whatever follows the header.
        let reply = self
            .request_on_wire(PacketId::RequestControllerCount, DeviceId(0), &[])
            .await?;
        let list = ControllerList::parse(&reply).map_err(Error::Protocol)?;
        let mut new_ids: Vec<DeviceId> = Vec::with_capacity(list.device_ids.len());
        for id in list.device_ids {
            if new_ids.contains(&id) {
                log::warn!("server sent duplicate device ID {id:?}");
                continue;
            }
            new_ids.push(id);
        }
        let old_set: HashSet<DeviceId> = self.ids.iter().copied().collect();
        let new_set: HashSet<DeviceId> = new_ids.iter().copied().collect();
        let changed = old_set != new_set;
        self.ids = new_ids;
        if changed {
            self.cache.clear();
            self.fingerprints.clear();
            self.freshness.clear();
        }
        Ok(())
    }

    /// Resync: refresh IDs + re-fetch all descriptors; diff by fingerprint.
    ///
    /// **All-or-nothing** — if the refresh or any descriptor fetch
    /// fails, the previous state (ids, cache, fingerprints, freshness) is
    /// restored and the error is returned; a partially resynced session
    /// is never committed (the old code logged fetch errors and skipped,
    /// so a live device whose fetch failed landed in `removed` and the
    /// cache kept a partial state).
    ///
    /// The diff is built over fingerprint *sets*, not a collapsed
    /// `fp → id` map: colliding fingerprints (identical serials from bad
    /// firmware) can no longer produce phantom `added`/`id_changed`
    /// entries or duplicate `unchanged` rows.
    pub(super) async fn resync_internal(&mut self) -> Result<DeviceChanges, Error> {
        let before_ids = self.ids.clone();
        let before_cache = self.cache.clone();
        let before_fps = self.fingerprints.clone();
        let before_freshness = self.freshness.clone();

        if let Err(e) = self.resync_fetch_all().await {
            log::warn!("resync failed, rolling back to the previous state: {e}");
            self.ids = before_ids;
            self.cache = before_cache;
            self.fingerprints = before_fps;
            self.freshness = before_freshness;
            return Err(e);
        }

        // Fingerprint → ids, built from the caches themselves (the
        // `fingerprints` index can carry entries for devices that are
        // gone; the cache is the truth). Sorted for determinism.
        let mut before_map: HashMap<DeviceFingerprint, Vec<DeviceId>> = HashMap::new();
        for (id, data) in &before_cache {
            before_map.entry(data.fingerprint()).or_default().push(*id);
        }
        let mut after_map: HashMap<DeviceFingerprint, Vec<DeviceId>> = HashMap::new();
        for (id, data) in &self.cache {
            after_map.entry(data.fingerprint()).or_default().push(*id);
        }
        for ids in before_map.values_mut() {
            ids.sort();
        }
        for ids in after_map.values_mut() {
            ids.sort();
        }

        let before_set: HashSet<DeviceFingerprint> = before_map.keys().cloned().collect();
        let after_set: HashSet<DeviceFingerprint> = after_map.keys().cloned().collect();

        let mut added: Vec<DeviceFingerprint> =
            after_set.difference(&before_set).cloned().collect();
        added.sort();
        let mut removed: Vec<DeviceFingerprint> =
            before_set.difference(&after_set).cloned().collect();
        removed.sort();

        let mut id_changed: Vec<(DeviceFingerprint, DeviceId, DeviceId)> = Vec::new();
        for fp in before_set.intersection(&after_set) {
            let old = &before_map[fp];
            let new = &after_map[fp];
            if old == new {
                continue;
            }
            if old.len() == 1 && new.len() == 1 {
                id_changed.push((fp.clone(), old[0], new[0]));
            } else {
                // Colliding fingerprint: per-device id changes are
                // ambiguous — the set-level diff (present before and
                // after) is the honest answer, and the fingerprint
                // stays in `unchanged`.
                log::warn!(
                    "resync: fingerprint collision ({fp}) changed ids {old:?} → {new:?}; \
                     reporting as unchanged (identity ambiguous)"
                );
            }
        }
        id_changed.sort();

        let changed_ids: HashSet<&DeviceFingerprint> =
            id_changed.iter().map(|(fp, _, _)| fp).collect();
        let mut unchanged: Vec<DeviceFingerprint> = before_set
            .intersection(&after_set)
            .filter(|fp| !changed_ids.contains(fp))
            .cloned()
            .collect();
        unchanged.sort();

        Ok(DeviceChanges {
            added,
            removed,
            id_changed,
            unchanged,
        })
    }

    /// Refresh IDs + fetch every descriptor; any per-device failure or
    /// session fault aborts the whole resync (the caller rolls back).
    pub(super) async fn resync_fetch_all(&mut self) -> Result<(), Error> {
        self.refresh_ids_internal().await?;
        let ids = self.ids.clone();
        // Pipeline the descriptor fetches — ~1×RTT for the whole
        // batch instead of N sequential round trips. Any per-device
        // problem or session fault aborts; resync_internal rolls the
        // state back.
        let failed = self.fetch_controller_data_batch(&ids).await?;
        if let Some((id, e)) = failed.into_iter().next() {
            // Any per-device problem aborts the resync — a half-resynced
            // snapshot would diff wrong. Log the first failure with its
            // device (the parse-path errors don't name it otherwise).
            log::warn!("resync: descriptor fetch failed for {id:?}: {e}");
            return Err(e);
        }
        Ok(())
    }
}
