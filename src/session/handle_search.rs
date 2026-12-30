//! Search methods on the session [`Client`](super::Client):
//! find-by-name / name-contains / serial / type.
//!
//! All searches run against the snapshot's cached controllers. When the
//! cache is incomplete (fewer descriptors than device IDs), the device
//! list is synced first so searches don't miss devices just because their
//! descriptor hasn't been fetched yet.
//!
//! **Latency:** the completeness sync is *pipelined* —
//! the actor sends every descriptor request before awaiting the first
//! reply, so a cold-cache search costs ~1×RTT for the whole batch (the
//! pre-pipelining code paid `N × RTT`, one in-flight request at a time).
//! Once the descriptors are cached, searches are pure snapshot scans
//! with no I/O.
//!
//! **Determinism:** the snapshot stores descriptors in a
//! `BTreeMap` keyed by [`DeviceId`], so every scan runs in ascending
//! ID order. When several devices share a name or serial, the
//! single-result searches return the *lowest* `DeviceId` — stable
//! across runs and independent of insertion order.

use crate::protocol::DeviceId;
use crate::session::errors::Error;
use crate::session::handle::Client;
use crate::session::snapshot::Snapshot;

impl Client {
    /// Find a controller by exact name (case-insensitive).
    ///
    /// An empty name matches nothing (`Ok(None)`) — matching
    /// "everything" would make the result arbitrary and hide caller
    /// bugs (same policy as [`find_by_name_contains`](Self::find_by_name_contains)).
    ///
    /// Syncs controller descriptors first when the cache is incomplete.
    /// The result reflects the cached view: hotplug changes arrive as
    /// [`Event::DeviceListUpdated`](crate::events::Event::DeviceListUpdated)
    /// and may leave it stale until
    /// [`resync`](Self::resync) / [`refresh_device_ids`](Self::refresh_device_ids).
    pub async fn find_by_name(&self, name: &str) -> Result<Option<DeviceId>, Error> {
        if name.is_empty() {
            return Ok(None);
        }
        self.ensure_cache_complete().await?;
        let snap = self.snapshot();
        Ok(search_by_name(&snap, name))
    }

    /// Find a controller whose name contains the given substring
    /// (case-insensitive).
    ///
    /// An empty substring matches nothing (`Ok(None)`) — "contains
    /// everything" would make the result arbitrary and hide caller bugs.
    ///
    /// The result reflects the cached view: hotplug changes arrive as
    /// [`Event::DeviceListUpdated`](crate::events::Event::DeviceListUpdated)
    /// and may leave it stale until
    /// [`resync`](Self::resync) / [`refresh_device_ids`](Self::refresh_device_ids).
    pub async fn find_by_name_contains(&self, substring: &str) -> Result<Option<DeviceId>, Error> {
        if substring.is_empty() {
            return Ok(None);
        }
        self.ensure_cache_complete().await?;
        let snap = self.snapshot();
        Ok(search_by_name_contains(&snap, substring))
    }

    /// Find a controller by exact serial number.
    ///
    /// An empty serial matches nothing (`Ok(None)`) — devices without a
    /// serial must not be found by an empty needle.
    ///
    /// The result reflects the cached view: hotplug changes arrive as
    /// [`Event::DeviceListUpdated`](crate::events::Event::DeviceListUpdated)
    /// and may leave it stale until
    /// [`resync`](Self::resync) / [`refresh_device_ids`](Self::refresh_device_ids).
    pub async fn find_by_serial(&self, serial: &str) -> Result<Option<DeviceId>, Error> {
        if serial.is_empty() {
            return Ok(None);
        }
        self.ensure_cache_complete().await?;
        let snap = self.snapshot();
        Ok(snap
            .controllers
            .iter()
            .find(|(_, d)| d.serial == serial)
            .map(|(id, _)| *id))
    }

    /// Find all controllers of the given device type.
    ///
    /// Accepts either a raw `i32` or a typed
    /// [`DeviceType`](crate::DeviceType) via `Into<i32>`.
    ///
    /// The result reflects the cached view: hotplug changes arrive as
    /// [`Event::DeviceListUpdated`](crate::events::Event::DeviceListUpdated)
    /// and may leave it stale until
    /// [`resync`](Self::resync) / [`refresh_device_ids`](Self::refresh_device_ids).
    pub async fn find_by_type(&self, device_type: impl Into<i32>) -> Result<Vec<DeviceId>, Error> {
        let device_type = device_type.into();
        self.ensure_cache_complete().await?;
        let snap = self.snapshot();
        Ok(snap
            .controllers
            .iter()
            .filter(|(_, d)| d.device_type == device_type)
            .map(|(id, _)| *id)
            .collect())
    }

    /// Fetch descriptors for every known device ID so searches see the
    /// full picture. No-op when the cache already covers all IDs.
    async fn ensure_cache_complete(&self) -> Result<(), Error> {
        let snap = self.snapshot();
        let missing = snap.ids.iter().any(|id| !snap.controllers.contains_key(id));
        if !missing {
            return Ok(());
        }
        let ids: Vec<DeviceId> = snap.ids.iter().copied().collect();
        drop(snap);
        // One *pipelined* command — the actor puts every
        // request on the wire before awaiting the first reply, so the
        // completeness sync costs ~1×RTT for the whole batch instead of
        // N sequential round trips. A failed fetch leaves that device
        // unsearchable but doesn't fail the whole search — the failures
        // are logged so a silently missing device is diagnosable.
        match self.controller_data_batch(ids).await {
            Ok(failed) => {
                for (id, e) in &failed {
                    log::warn!("search: descriptor fetch failed for {id:?}: {e}");
                }
            }
            // A session-level failure (timeout, socket death) leaves
            // the cache incomplete, so the search below may miss
            // devices — log it like the per-device failures instead of
            // returning a partial result with no diagnostic at all.
            Err(e) => {
                log::warn!("search: completeness sync failed, searching a partial cache: {e}");
            }
        }
        Ok(())
    }
}

/// Case-insensitive exact-name search over a snapshot.
fn search_by_name(snap: &Snapshot, name: &str) -> Option<DeviceId> {
    snap.controllers
        .iter()
        .find(|(_, d)| d.name.eq_ignore_ascii_case(name))
        .map(|(id, _)| *id)
}

/// Case-insensitive substring search over a snapshot, allocation-free
/// (byte-wise ASCII case folding, no lowercased copies).
fn search_by_name_contains(snap: &Snapshot, substring: &str) -> Option<DeviceId> {
    snap.controllers
        .iter()
        .find(|(_, d)| ascii_contains_ignore_case(&d.name, substring))
        .map(|(id, _)| *id)
}

/// ASCII case-insensitive substring test without allocation.
fn ascii_contains_ignore_case(haystack: &str, needle: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() {
        return true;
    }
    if n.len() > h.len() {
        return false;
    }
    for i in 0..=(h.len() - n.len()) {
        let mut matched = true;
        for j in 0..n.len() {
            let hc = h[i + j].to_ascii_lowercase();
            let nc = n[j].to_ascii_lowercase();
            if hc != nc {
                matched = false;
                break;
            }
        }
        if matched {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{ControllerData, DeviceId};

    fn mock(name: &str) -> ControllerData {
        ControllerData {
            device_type: 5,
            name: name.to_string(),
            vendor: "Mock".to_string(),
            description: String::new(),
            version: String::new(),
            serial: String::new(),
            location: String::new(),
            active_mode: 0,
            modes: vec![],
            zones: vec![],
            leds: vec![],
            led_display_names: vec![],
            flags: 0,
            display_name: String::new(),
            configuration: String::new(),
        }
    }

    #[test]
    fn ascii_contains_ignore_case_basics() {
        assert!(ascii_contains_ignore_case("Razer Keyboard", "raz"));
        assert!(ascii_contains_ignore_case("Razer Keyboard", "BOARD"));
        assert!(!ascii_contains_ignore_case("Razer", "kb"));
        assert!(ascii_contains_ignore_case("anything", ""));
        assert!(!ascii_contains_ignore_case("ab", "abc"));
    }

    #[test]
    fn search_by_name_exact_case_insensitive() {
        let mut snap = Snapshot::empty();
        let c = mock("Razer Keyboard");
        snap.controllers.insert(DeviceId(7), std::sync::Arc::new(c));
        assert_eq!(search_by_name(&snap, "razer keyboard"), Some(DeviceId(7)));
        assert_eq!(search_by_name(&snap, "RAZER KEYBOARD"), Some(DeviceId(7)));
        assert_eq!(search_by_name(&snap, "keyboard"), None);
    }

    #[test]
    fn search_by_name_contains_substring() {
        let mut snap = Snapshot::empty();
        let c = mock("Logitech G Pro");
        snap.controllers.insert(DeviceId(3), std::sync::Arc::new(c));
        assert_eq!(search_by_name_contains(&snap, "g pr"), Some(DeviceId(3)));
        assert_eq!(search_by_name_contains(&snap, "zzz"), None);
    }

    /// Regression: `controllers` is a `BTreeMap`, so iteration order
    /// follows `DeviceId` regardless of insertion order — every snapshot
    /// scan (searches, fingerprint diffs, user code) is reproducible.
    #[test]
    fn controllers_iterate_in_device_id_order() {
        let mut snap = Snapshot::empty();
        // Deliberately insert out of order.
        snap.controllers
            .insert(DeviceId(9), std::sync::Arc::new(mock("A")));
        snap.controllers
            .insert(DeviceId(2), std::sync::Arc::new(mock("B")));
        snap.controllers
            .insert(DeviceId(7), std::sync::Arc::new(mock("C")));

        let ids: Vec<DeviceId> = snap.controllers.keys().copied().collect();
        assert_eq!(ids, vec![DeviceId(2), DeviceId(7), DeviceId(9)]);
    }

    /// Regression: with duplicate device names the name-based
    /// searches resolve to the *lowest* `DeviceId` (BTreeMap iteration
    /// order) instead of whichever entry the hash map happened to hit
    /// first — the result no longer depends on insertion order.
    #[test]
    fn duplicate_names_resolve_to_lowest_device_id() {
        let mut snap = Snapshot::empty();
        snap.controllers
            .insert(DeviceId(5), std::sync::Arc::new(mock("Twin")));
        snap.controllers
            .insert(DeviceId(2), std::sync::Arc::new(mock("Twin")));
        snap.controllers
            .insert(DeviceId(8), std::sync::Arc::new(mock("Twin")));

        assert_eq!(search_by_name(&snap, "Twin"), Some(DeviceId(2)));
        assert_eq!(search_by_name_contains(&snap, "twin"), Some(DeviceId(2)));
        // Re-inserting in the opposite order must not change the answer.
        let mut snap2 = Snapshot::empty();
        snap2
            .controllers
            .insert(DeviceId(8), std::sync::Arc::new(mock("Twin")));
        snap2
            .controllers
            .insert(DeviceId(2), std::sync::Arc::new(mock("Twin")));
        snap2
            .controllers
            .insert(DeviceId(5), std::sync::Arc::new(mock("Twin")));
        assert_eq!(search_by_name(&snap2, "Twin"), Some(DeviceId(2)));
    }
}
