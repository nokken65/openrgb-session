//! Device discovery, controller-data cache, and search methods on
//! [`Client`](super::Client).

use std::collections::HashMap;

use crate::error::Error;
use crate::fingerprint::{DeviceChanges, DeviceFingerprint};
use crate::protocol::packets::{ControllerData, ControllerList};
use crate::protocol::{ByteReader, ByteWriter, DeviceId, Header, PacketId};

use super::Client;

impl Client {
    // ── Device list ─────────────────────────────────────────────────────

    /// Currently cached list of device IDs (populated on connect and by
    /// [`refresh_device_ids`](Self::refresh_device_ids)).
    pub fn device_ids(&self) -> &[DeviceId] {
        &self.device_ids
    }

    /// Re-fetch the device list from the server.
    ///
    /// A rescan can reassign IDs: a *new* device may reuse an ID that an
    /// *old* device just released. Keeping the stale entry would make
    /// `find_by_*` return the old name/serial for a brand-new device, so
    /// the cache is dropped entirely whenever the ID set changed. Call
    /// [`sync_controllers`](Self::sync_controllers) afterwards to refill it.
    pub async fn refresh_device_ids(&mut self) -> Result<(), Error> {
        let payload = self
            .request(PacketId::RequestControllerCount, DeviceId(0), &[])
            .await?;
        let list = ControllerList::parse(&payload)?;
        // Compare as *sets*: the server may report the same devices in a
        // different order, which is not a change worth clearing the cache
        // for. Duplicates in the server's list are a protocol violation —
        // logged, and the first occurrence wins.
        let mut new_ids: Vec<DeviceId> = Vec::with_capacity(list.device_ids.len());
        for id in list.device_ids {
            if new_ids.contains(&id) {
                log::warn!("server sent duplicate device ID {id:?}");
                continue;
            }
            new_ids.push(id);
        }
        let old_set: std::collections::HashSet<DeviceId> =
            self.device_ids.iter().copied().collect();
        let new_set: std::collections::HashSet<DeviceId> = new_ids.iter().copied().collect();
        let changed = old_set != new_set;
        self.device_ids = new_ids;
        if changed {
            // Full clear — a subset retain would leave "complete but stale"
            // entries behind when IDs were reused across the rescan.
            self.cache.clear();
            self.fingerprint_index.clear();
            self.stale.clear();
        }
        Ok(())
    }

    // ── Controller data ─────────────────────────────────────────────────

    /// Fetch the full descriptor for one controller and cache it.
    ///
    /// The fetched descriptor is moved into the cache and a clone is
    /// handed back to the caller — the cache and the caller own
    /// independent copies, so later cache mutations (e.g. from a
    /// `SignalUpdate`) never disturb a descriptor the caller is holding.
    pub async fn get_controller_data(&mut self, id: DeviceId) -> Result<ControllerData, Error> {
        let data = self.fetch_controller_data(id).await?;
        self.cache_controller_data(id, data.clone());
        Ok(data)
    }

    /// Wire-level fetch of one controller's descriptor (no caching).
    ///
    /// Shared by [`get_controller_data`](Self::get_controller_data) and
    /// [`resync_devices`](Self::resync_devices) so the request framing and
    /// response parsing can never diverge between the two paths.
    async fn fetch_controller_data(&mut self, id: DeviceId) -> Result<ControllerData, Error> {
        let mut w = ByteWriter::new();
        w.write_u32(super::PROTOCOL_VERSION);
        let payload = w.into_bytes();
        let resp = self
            .request(PacketId::RequestControllerData, id, &payload)
            .await?;
        let mut r = ByteReader::new(&resp);
        let data = ControllerData::parse(&mut r)?;
        if !r.is_empty() {
            // Route through the `log` facade rather than writing to stderr
            // directly — a library must not dictate where diagnostics go.
            // No-op when the host application installs no logger.
            log::warn!("{} trailing bytes in ControllerData", r.remaining());
        }
        Ok(data)
    }

    /// Cache one controller's descriptor, keeping the fingerprint index in sync.
    ///
    /// A fingerprint identifies one physical device, so IDs previously
    /// mapped to it that are no longer in the device list (a rescan
    /// reassigned IDs, or the same device was re-fetched under a new ID)
    /// are evicted — keeping them would leave the displaced device's data
    /// readable under an old ID.
    ///
    /// Two *live* devices can nonetheless share a fingerprint (identical
    /// serials from bad manufacturer firmware). That is a collision, not
    /// a replacement: the old ID stays in the index and its cache entry
    /// is kept, with a warning logged. Evicting a live device would lose
    /// it silently and make `find_by_*` thrash (the cache would never
    /// hold one entry per device ID again).
    pub(crate) fn cache_controller_data(&mut self, id: DeviceId, data: ControllerData) {
        let fp = data.fingerprint();
        if let Some(old_ids) = self.fingerprint_index.get(&fp) {
            for &old_id in old_ids {
                if old_id == id {
                    continue;
                }
                if self.device_ids.contains(&old_id) {
                    log::warn!(
                        "fingerprint collision: {old_id:?} and {id:?} share fingerprint {fp}; keeping both"
                    );
                } else {
                    self.cache.remove(&old_id);
                }
            }
        }
        {
            let ids = self.fingerprint_index.entry(fp).or_default();
            ids.retain(|old| *old == id || self.device_ids.contains(old));
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        self.cache.insert(id, data);
        // A freshly fetched descriptor is authoritative — the layout can no
        // longer be stale.
        self.stale.remove(&id);
    }

    /// Mark a controller's cached LED layout as stale.
    ///
    /// Used after a geometry change ([`resize_zone`](Self::resize_zone))
    /// invalidates the flat `leds`/`colors` vectors: methods that build
    /// packets from the layout refuse to act until a fresh fetch repopulates
    /// the cache.
    pub(crate) fn mark_stale(&mut self, id: DeviceId) {
        self.stale.insert(id);
    }

    /// Whether the cached descriptor for `id` has a stale LED layout.
    pub(crate) fn is_stale(&self, id: DeviceId) -> bool {
        self.stale.contains(&id)
    }

    /// Remove a controller's cache and fingerprint entries.
    ///
    /// Used when the server rejects a packet ([`Event::Ack`] with a
    /// non-OK status): the optimistic cache update made when the packet
    /// was sent is unconfirmed, so it is dropped rather than kept.
    /// The consumer re-fetches with [`get_controller_data`](Self::get_controller_data).
    pub(crate) fn drop_cache_entry(&mut self, id: DeviceId) {
        if let Some(data) = self.cache.remove(&id) {
            let fp = data.fingerprint();
            if let Some(ids) = self.fingerprint_index.get_mut(&fp) {
                ids.retain(|old| *old != id);
                if ids.is_empty() {
                    self.fingerprint_index.remove(&fp);
                }
            }
        }
    }

    /// Fetch and cache data for every device in `device_ids()`.
    ///
    /// After this returns, [`cached`](Self::cached) and
    /// [`cached_all`](Self::cached_all) are fully populated. Recommended
    /// one-time call after `connect()`.
    pub async fn sync_controllers(&mut self) -> Result<(), Error> {
        let ids: Vec<DeviceId> = self.device_ids.clone();
        for id in ids {
            self.get_controller_data(id).await?;
        }
        Ok(())
    }

    /// Borrow a cached `ControllerData` (populated by
    /// [`get_controller_data`](Self::get_controller_data) or
    /// [`sync_controllers`](Self::sync_controllers)).
    pub fn cached(&self, id: DeviceId) -> Option<&ControllerData> {
        self.cache.get(&id)
    }

    /// Iterate over all cached controllers.
    pub fn cached_all(&self) -> impl Iterator<Item = (DeviceId, &ControllerData)> + '_ {
        self.cache.iter().map(|(id, data)| (*id, data))
    }

    // ── Search ──────────────────────────────────────────────────────────

    /// Find a controller by exact name (case-insensitive).
    ///
    /// Populates the cache on demand if the target isn't already there.
    pub async fn find_by_name(&mut self, name: &str) -> Result<Option<DeviceId>, Error> {
        if let Some(id) = self.search_cache_by_name(name) {
            return Ok(Some(id));
        }
        if self.cache.len() < self.device_ids.len() {
            self.sync_controllers().await?;
        }
        Ok(self.search_cache_by_name(name))
    }

    /// Find a controller whose name contains the given substring
    /// (case-insensitive).
    ///
    /// Matching is allocation-free: both sides are compared byte-wise
    /// with ASCII case folding, so no lowercased `String` is built per
    /// device per search.
    ///
    /// An empty substring matches nothing (`Ok(None)`) — "contains
    /// everything" would make the result arbitrary and hide caller bugs.
    pub async fn find_by_name_contains(
        &mut self,
        substring: &str,
    ) -> Result<Option<DeviceId>, Error> {
        if substring.is_empty() {
            return Ok(None);
        }
        if let Some(id) = self.search_cache_by_name_contains(substring) {
            return Ok(Some(id));
        }
        if self.cache.len() < self.device_ids.len() {
            self.sync_controllers().await?;
        }
        Ok(self.search_cache_by_name_contains(substring))
    }

    /// Find a controller by exact serial number.
    ///
    /// An empty serial matches nothing (`Ok(None)`) — devices without a
    /// serial must not be found by an empty needle.
    pub async fn find_by_serial(&mut self, serial: &str) -> Result<Option<DeviceId>, Error> {
        if serial.is_empty() {
            return Ok(None);
        }
        if let Some(id) = self
            .cache
            .iter()
            .find(|(_, d)| d.serial == serial)
            .map(|(id, _)| *id)
        {
            return Ok(Some(id));
        }
        if self.cache.len() < self.device_ids.len() {
            self.sync_controllers().await?;
        }
        Ok(self
            .cache
            .iter()
            .find(|(_, d)| d.serial == serial)
            .map(|(id, _)| *id))
    }

    /// Find all controllers of the given device type.
    ///
    /// Accepts either a raw `i32` or a typed
    /// [`DeviceType`](crate::DeviceType) via `Into<i32>`:
    ///
    /// ```no_run
    /// # use openrgb_rs_helper::{Client, DeviceType};
    /// # async fn demo(client: &mut Client) -> Result<(), openrgb_rs_helper::Error> {
    /// let keyboards = client.find_by_type(DeviceType::Keyboard).await?;
    /// let gpus = client.find_by_type(2i32).await?; // raw wire value still works
    /// # let _ = (keyboards, gpus);
    /// # Ok(()) }
    /// ```
    pub async fn find_by_type(
        &mut self,
        device_type: impl Into<i32>,
    ) -> Result<Vec<DeviceId>, Error> {
        let device_type = device_type.into();
        if self.cache.len() < self.device_ids.len() {
            self.sync_controllers().await?;
        }
        Ok(self
            .cache
            .iter()
            .filter(|(_, d)| d.device_type == device_type)
            .map(|(id, _)| *id)
            .collect())
    }

    fn search_cache_by_name(&self, name: &str) -> Option<DeviceId> {
        self.cache
            .iter()
            .find(|(_, d)| d.name.eq_ignore_ascii_case(name))
            .map(|(id, _)| *id)
    }

    /// Case-insensitive substring search over cached controller names,
    /// without allocating a lowercased copy of either string.
    fn search_cache_by_name_contains(&self, substring: &str) -> Option<DeviceId> {
        self.cache
            .iter()
            .find(|(_, d)| ascii_contains_ignore_case(&d.name, substring))
            .map(|(id, _)| *id)
    }

    // ── Fingerprints & resync ──────────────────────────────────────────

    /// Look up a controller by its stable fingerprint.
    ///
    /// O(1) via the fingerprint → ID index maintained alongside the
    /// cache. Only searches the cache — does not fetch. Populate the
    /// cache first with `sync_controllers()` / `get_controller_data()`.
    pub fn find_by_fingerprint(&self, fp: &str) -> Option<DeviceId> {
        self.fingerprint_index
            .get(&DeviceFingerprint::from_raw(fp))
            .and_then(|ids| ids.first().copied())
    }

    /// Re-fetch the device list and all controller data, returning a diff
    /// keyed by stable [`DeviceFingerprint`] (not `DeviceId`).
    ///
    /// **Atomic on error:** if any request fails, the cache is left
    /// untouched (the old snapshot stays usable).
    ///
    /// **Does not wait for a rescan to finish.** If you triggered
    /// `rescan_devices()`, wait for `Event::DetectionComplete` (or
    /// `DeviceListUpdated` after it settles) before calling this —
    /// otherwise you'll diff against a half-populated list.
    ///
    /// # Example
    ///
    /// ```no_run
    /// # use openrgb_rs_helper::*;
    /// # async fn demo(client: &mut Client) -> Result<(), Error> {
    /// let changes = client.resync_devices().await?;
    /// for (fp, old, new) in &changes.id_changed {
    ///     println!("{fp}: {old:?} -> {new:?}");
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn resync_devices(&mut self) -> Result<DeviceChanges, Error> {
        // Snapshot before — the fp→ID lists are flattened to one ID per
        // fingerprint. L-16: on fingerprint collisions the *smallest* ID
        // wins (deterministic), instead of relying on Vec order, so the
        // diff doesn't flip between runs when IDs are reassigned.
        let before: HashMap<DeviceFingerprint, DeviceId> = self
            .fingerprint_index
            .iter()
            .filter_map(|(fp, ids)| ids.iter().min().map(|id| (fp.clone(), *id)))
            .collect();

        // Fetch fresh list.
        let list_payload = self
            .request(PacketId::RequestControllerCount, DeviceId(0), &[])
            .await?;
        let list = ControllerList::parse(&list_payload)?;

        // Fetch all controller data into a fresh map (no mutation of
        // `self.cache` until all fetches succeed). Goes through the same
        // wire-level fetch as `get_controller_data`.
        let mut new_cache: HashMap<DeviceId, ControllerData> =
            HashMap::with_capacity(list.device_ids.len());
        let mut new_index: HashMap<DeviceFingerprint, Vec<DeviceId>> =
            HashMap::with_capacity(list.device_ids.len());
        for &id in &list.device_ids {
            let data = self.fetch_controller_data(id).await?;
            new_index.entry(data.fingerprint()).or_default().push(id);
            new_cache.insert(id, data);
        }

        // Commit both atomically.
        self.device_ids = list.device_ids;
        self.cache = new_cache;
        self.fingerprint_index = new_index;
        self.stale.clear();

        // Diff. L-16: same deterministic rule — on collisions keep the
        // smallest ID (matching the `before` map's policy).
        let mut after: HashMap<DeviceFingerprint, DeviceId> = HashMap::new();
        for (id, data) in &self.cache {
            let fp = data.fingerprint();
            match after.get(&fp) {
                Some(&existing) if existing <= *id => {}
                _ => {
                    after.insert(fp, *id);
                }
            }
        }

        let mut changes = DeviceChanges::default();
        // Iterate in sorted fingerprint order so the diff is deterministic
        // (HashMap iteration order would make logs and tests flaky).
        let mut fps: Vec<_> = after.keys().collect();
        fps.sort();
        for fp in fps {
            let new_id = after[fp];
            match before.get(fp) {
                Some(old_id) if *old_id == new_id => changes.unchanged.push(fp.clone()),
                Some(old_id) => changes.id_changed.push((fp.clone(), *old_id, new_id)),
                None => changes.added.push(fp.clone()),
            }
        }
        let mut removed: Vec<_> = before
            .keys()
            .filter(|fp| !after.contains_key(*fp))
            .collect();
        removed.sort();
        for fp in removed {
            changes.removed.push(fp.clone());
        }
        Ok(changes)
    }

    // ── Rescan ──────────────────────────────────────────────────────────

    /// Ask the server to rescan devices.
    pub async fn rescan_devices(&mut self) -> Result<(), Error> {
        let header = Header::new(PacketId::RequestRescanDevices, DeviceId(0), 0);
        self.conn.send(&header, &[]).await
    }
}

/// Case-insensitive ASCII substring check, without allocating.
///
/// Non-ASCII bytes never match ASCII case-folded needles, so they simply
/// fail to match — same result as `to_ascii_lowercase().contains()`,
/// minus the `String` allocation per candidate.
fn ascii_contains_ignore_case(haystack: &str, needle: &str) -> bool {
    let hay = haystack.as_bytes();
    let needle = needle.as_bytes();
    if needle.is_empty() {
        return true;
    }
    if needle.len() > hay.len() {
        return false;
    }
    'outer: for i in 0..=(hay.len() - needle.len()) {
        for (h, n) in hay[i..][..needle.len()].iter().zip(needle) {
            if !h.eq_ignore_ascii_case(n) {
                continue 'outer;
            }
        }
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::ascii_contains_ignore_case;

    #[test]
    fn substring_case_insensitive() {
        assert!(ascii_contains_ignore_case("MSI Mystic Light", "mystic"));
        assert!(ascii_contains_ignore_case("MSI Mystic Light", "MSI"));
        assert!(ascii_contains_ignore_case("MSI Mystic Light", "LIGHT"));
        assert!(!ascii_contains_ignore_case("MSI Mystic Light", "razer"));
        assert!(ascii_contains_ignore_case("anything", ""));
        assert!(!ascii_contains_ignore_case("ab", "abc"));
    }
}
