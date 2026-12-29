//! Device-list synchronization: ID refresh, missing-descriptor backfill
//! and resync with fingerprint diffing.
//!
//! Inherent `Actor` methods in their own file — navigability only; no
//! component split (see the design notes in the parent module).

use std::collections::{HashMap, HashSet};

use tokio::sync::mpsc;

use crate::fingerprint::{DeviceChanges, DeviceFailure, DeviceFingerprint};
use crate::protocol::{ControllerList, DeviceId, PacketId};
use crate::session::command::Command;
use crate::session::errors::{Error, SessionFault};
use crate::session::snapshot::Freshness;

use super::Actor;

impl Actor {
    /// Fetch descriptors for listed devices missing from the cache.
    ///
    /// Returns the per-device failures (device stays uncached; the lazy
    /// fetching on the handle side covers them) instead of swallowing
    /// them. A *session* fault (timeout/EoF/socket death) is returned
    /// **with its original error** so the caller (and ultimately the
    /// user) sees the real cause — EOF, a request timeout, whatever it
    /// was — instead of a generic "session shutdown".
    pub(super) async fn fetch_missing_descriptors(
        &mut self,
        cmd_rx: &mut mpsc::Receiver<Command>,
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
        match self.fetch_controller_data_batch(&missing, cmd_rx).await {
            // A *session* fault (timeout/EoF) drops the socket —
            // propagate the original error so the caller retries the
            // whole connect/refresh knowing *why*. Per-device problems
            // (unparseable reply, rejection) are reported, not fatal:
            // one bad device must not fail the refresh.
            Err(e) => {
                if self.read.is_none() || self.write.is_none() {
                    return Err(e);
                }
                log::warn!("descriptor batch fetch: {e}");
                Ok(Vec::new())
            }
            Ok(failed) => Ok(failed),
        }
    }

    /// Refresh the device list (set-compare; clear cache on change).
    pub(super) async fn refresh_ids_internal(
        &mut self,
        cmd_rx: &mut mpsc::Receiver<Command>,
    ) -> Result<(), Error> {
        if self.read.is_none() || self.write.is_none() {
            return Err(Error::Session(SessionFault::Shutdown));
        }
        // The request carries *no* payload — OpenRGB's own client
        // sends `REQUEST_CONTROLLER_COUNT` with size 0 (the protocol
        // version was already negotiated in the handshake); the server
        // ignores whatever follows the header.
        let reply = self
            .request_on_wire(PacketId::RequestControllerCount, DeviceId(0), &[], cmd_rx)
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
            self.colors.clear();
            self.freshness.clear();
        }
        Ok(())
    }

    /// Resync: refresh IDs + re-fetch all descriptors; diff by fingerprint.
    ///
    /// **Partial commit on per-device problems** — a device whose
    /// descriptor fails to fetch or parse no longer rolls back the whole
    /// resync: the failure is reported in
    /// [`DeviceChanges::failed`](crate::DeviceChanges::failed), and a
    /// device that still had a cached descriptor keeps that entry,
    /// marked stale so the next layout-dependent op re-fetches it. One
    /// bad device (a mangled name, a lying plugin) can therefore no
    /// longer block resync for the entire session. Exception: if the
    /// refresh above saw the ID *set* change it clears the cache, so a
    /// failed device keeps nothing and its old fingerprint (if any)
    /// lands in `removed` — see the `failed` field docs.
    ///
    /// **Session-level problems still abort**: an ID-refresh failure or
    /// a batch/session fault (timeout, socket death) restores the
    /// previous state (ids, cache, freshness) and returns the error —
    /// a half-refreshed ID list would diff wrong.
    ///
    /// The diff is built over fingerprint *sets*, not a collapsed
    /// `fp → id` map: colliding fingerprints (identical serials from bad
    /// firmware) can no longer produce phantom `added`/`id_changed`
    /// entries or duplicate `unchanged` rows.
    pub(super) async fn resync_internal(
        &mut self,
        cmd_rx: &mut mpsc::Receiver<Command>,
    ) -> Result<DeviceChanges, Error> {
        let before_ids = self.ids.clone();
        let before_cache = self.cache.clone();
        let before_colors = self.colors.clone();
        let before_freshness = self.freshness.clone();

        let failed = match self.resync_fetch_all(cmd_rx).await {
            Err(e) => {
                log::warn!("resync failed, rolling back to the previous state: {e}");
                self.ids = before_ids;
                self.cache = before_cache;
                self.colors = before_colors;
                self.freshness = before_freshness;
                return Err(e);
            }
            Ok(failed) => failed,
        };

        // Fingerprint → ids, built from the caches themselves (the cache
        // is the truth). Sorted for determinism.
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
            failed: failed
                .into_iter()
                .map(|(device, e)| DeviceFailure {
                    device,
                    message: e.to_string(),
                })
                .collect(),
        })
    }

    /// Refresh IDs + fetch every descriptor.
    ///
    /// A *session*-level problem (ID refresh failure, batch timeout,
    /// socket death) aborts with `Err` — the caller rolls back.
    /// Per-device failures do **not** abort: they are returned, and for
    /// a device that still has a cached descriptor the entry is kept
    /// and marked stale, so a single bad device cannot drag the rest
    /// of the list down with it.
    pub(super) async fn resync_fetch_all(
        &mut self,
        cmd_rx: &mut mpsc::Receiver<Command>,
    ) -> Result<Vec<(DeviceId, Error)>, Error> {
        self.refresh_ids_internal(cmd_rx).await?;
        let ids = self.ids.clone();
        // Pipeline the descriptor fetches — ~1×RTT for the whole
        // batch instead of N sequential round trips.
        let failed = self.fetch_controller_data_batch(&ids, cmd_rx).await?;
        for (id, e) in &failed {
            log::warn!("resync: descriptor fetch failed for {id:?}: {e}");
            if self.cache.contains_key(id) {
                // Keep the previous descriptor, but force a re-fetch
                // before the next layout-dependent op.
                self.freshness.insert(*id, Freshness::Stale);
            }
        }
        Ok(failed)
    }
}
