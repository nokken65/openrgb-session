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

    /// Refresh the device list (set-compare; on change the ID-keyed
    /// view is rebuilt, descriptors are retained by fingerprint).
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
            // The ID set changed: IDs may have been reassigned to
            // different devices, so the ID-keyed view (cache/colors/
            // freshness) is meaningless and the fetch that follows
            // rebuilds it. The descriptors themselves are *not*
            // destroyed: they move to `retired`, keyed by fingerprint
            // — the part of the identity that survives reassignment.
            // A device whose re-fetch fails stays known there, so a
            // resync reports it as failed instead of removed (see
            // `resync_internal`).
            for (id, data) in std::mem::take(&mut self.cache) {
                self.retired.insert(data.fingerprint(), (id, data));
            }
            self.fingerprints.clear();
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
    /// longer block resync for the entire session. A device whose
    /// fetch fails *and* whose ID just changed keeps nothing in the
    /// cache, but its fingerprint survives in `retired` and is kept
    /// out of [`DeviceChanges::removed`](crate::DeviceChanges::removed)
    /// — the diff only reports a fingerprint as removed when its
    /// absence can be confirmed (see below).
    ///
    /// **Session-level problems still abort**: an ID-refresh failure or
    /// a batch/session fault (timeout, socket death) restores the
    /// previous state — IDs, cache, fingerprints, colors, freshness,
    /// retired — and returns the error; a half-refreshed ID list would
    /// diff wrong.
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
        let before_fingerprints = self.fingerprints.clone();
        let before_colors = self.colors.clone();
        let before_freshness = self.freshness.clone();
        let before_retired = self.retired.clone();

        let failed = match self.resync_fetch_all(cmd_rx).await {
            Err(e) => {
                log::warn!("resync failed, rolling back to the previous state: {e}");
                self.ids = before_ids;
                self.cache = before_cache;
                self.fingerprints = before_fingerprints;
                self.colors = before_colors;
                self.freshness = before_freshness;
                self.retired = before_retired;
                return Err(e);
            }
            Ok(failed) => failed,
        };

        // Fingerprint → ids, built from the cached-fingerprint mirrors
        // (computed once per descriptor fetch, not rebuilt per diff).
        // Sorted for determinism. Fingerprints known but not currently
        // cached — devices a previous resync could not fetch, retained
        // in `retired` — seed the "before" side, so a device that failed
        // one resync and succeeds the next is reported as
        // id_changed/unchanged instead of added. (The two stores never
        // hold the same fingerprint: caching a descriptor retires it
        // from `retired`.)
        let mut before_map: HashMap<DeviceFingerprint, Vec<DeviceId>> = HashMap::new();
        for (id, fp) in &before_fingerprints {
            before_map.entry(fp.clone()).or_default().push(*id);
        }
        for (fp, (id, _)) in &before_retired {
            before_map.entry(fp.clone()).or_default().push(*id);
        }
        let mut after_map: HashMap<DeviceFingerprint, Vec<DeviceId>> = HashMap::new();
        for (id, fp) in &self.fingerprints {
            after_map.entry(fp.clone()).or_default().push(*id);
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

        // A fingerprint missing from the current cache is reported as
        // removed only when its absence can be confirmed. With
        // per-device failures in this round, a missing fingerprint may
        // belong to a device that is still present under an ID whose
        // descriptor fetch failed — those stay in `retired` and are
        // reported by a later resync: a clean pass either re-fetches
        // them (id_changed/unchanged) or, seeing no fetch for them at
        // all, confirms they are gone (removed).
        let unconfirmed: HashSet<DeviceFingerprint> = if failed.is_empty() {
            HashSet::new()
        } else {
            self.retired.keys().cloned().collect()
        };
        let mut removed: Vec<DeviceFingerprint> = before_set
            .difference(&after_set)
            .filter(|fp| !unconfirmed.contains(fp))
            .cloned()
            .collect();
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
    ///
    /// A clean pass (no per-device failures) also drops every
    /// remaining retired descriptor: every listed device was fetched
    /// (and caching a descriptor retires its fingerprint from
    /// `retired`), so anything left there belongs to a device that
    /// is genuinely gone.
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
        if failed.is_empty() {
            // Clean pass: every present device's fingerprint is cached
            // now, and `retired` never holds a cached fingerprint — so
            // whatever is left there is gone for good. (With failures
            // the pass is not clean: a retired fingerprint may be a
            // device whose fetch just failed, so it stays.)
            self.retired.clear();
        }
        Ok(failed)
    }
}
