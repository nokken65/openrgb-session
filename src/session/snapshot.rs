//! Snapshot COW (copy-on-write) for device state.
//!
//! The actor is the sole writer of session state. Readers get an `Arc<Snapshot>`
//! via a `RwLock<Arc<Snapshot>>` — cloning the Arc is O(1), no mutex contention.
//!
//! # Freshness model
//!
//! Each device has a [`Freshness`] status:
//! - [`Confirmed`](Freshness::Confirmed) — cache matches server state
//! - [`PendingWrite`](Freshness::PendingWrite) — write in flight, not yet confirmed
//! - [`Stale`](Freshness::Stale) — needs re-fetch before layout-dependent ops

use std::collections::HashMap;
use std::sync::Arc;

use crate::protocol::{ControllerData, DeviceId};

/// Freshness status of a cached controller.
///
/// Determines whether layout-dependent operations (set_leds, set_zone_leds, etc.)
/// can proceed without re-fetching.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freshness {
    /// Cache matches server state — safe to use for layout-dependent ops.
    Confirmed,

    /// Write in flight, not yet confirmed by server or SignalUpdate.
    /// Layout-dependent ops should wait or return LayoutUnavailable.
    PendingWrite,

    /// Cache is stale — must re-fetch before layout-dependent ops.
    Stale,
}

/// Immutable snapshot of session state.
///
/// Published by the actor via `RwLock<Arc<Snapshot>>`. Readers clone the Arc
/// (O(1)) and get a consistent view without blocking writers.
#[derive(Debug, Clone)]
pub struct Snapshot {
    /// Ordered list of known device IDs.
    pub ids: Arc<[DeviceId]>,

    /// Controller data by device ID.
    ///
    /// Wrapped in `Arc` so cloning is O(1) even for large descriptors.
    pub controllers: HashMap<DeviceId, Arc<ControllerData>>,

    /// Freshness status per device.
    pub freshness: HashMap<DeviceId, Freshness>,

    /// Server flags (e.g. LOCAL_CLIENT).
    pub server_flags: u32,

    /// Generation counter — incremented on every reconnect.
    ///
    /// Callers can detect session changes by comparing generation values.
    pub generation: u64,
}

impl Snapshot {
    /// Create an empty snapshot.
    pub fn empty() -> Self {
        Self {
            ids: Arc::from([]),
            controllers: HashMap::new(),
            freshness: HashMap::new(),
            server_flags: 0,
            generation: 0,
        }
    }

    /// Get controller data for a device, if present.
    pub fn controller(&self, id: DeviceId) -> Option<Arc<ControllerData>> {
        self.controllers.get(&id).cloned()
    }

    /// Get freshness status for a device, if present.
    pub fn freshness(&self, id: DeviceId) -> Option<Freshness> {
        self.freshness.get(&id).copied()
    }

    /// Check if a device's layout is available (Confirmed or PendingWrite).
    pub fn layout_available(&self, id: DeviceId) -> bool {
        matches!(
            self.freshness.get(&id),
            Some(Freshness::Confirmed | Freshness::PendingWrite)
        )
    }

    /// Create a new snapshot with updated controllers and freshness.
    ///
    /// This is a COW operation — the original snapshot is unchanged.
    pub fn with_updated(
        &self,
        ids: Arc<[DeviceId]>,
        controllers: HashMap<DeviceId, Arc<ControllerData>>,
        freshness: HashMap<DeviceId, Freshness>,
        server_flags: u32,
    ) -> Self {
        Self {
            ids,
            controllers,
            freshness,
            server_flags,
            generation: self.generation,
        }
    }

    /// Increment the generation counter (called on reconnect).
    pub fn next_generation(&self) -> Self {
        Self {
            ids: self.ids.clone(),
            controllers: self.controllers.clone(),
            freshness: self.freshness.clone(),
            server_flags: self.server_flags,
            generation: self.generation + 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_empty() {
        let snap = Snapshot::empty();
        assert!(snap.ids.is_empty());
        assert!(snap.controllers.is_empty());
        assert_eq!(snap.generation, 0);
    }

    #[test]
    fn snapshot_next_generation() {
        let snap = Snapshot::empty();
        let snap2 = snap.next_generation();
        assert_eq!(snap2.generation, 1);
        assert_eq!(snap.generation, 0); // Original unchanged
    }

    #[test]
    fn freshness_check() {
        let snap = Snapshot::empty();
        assert!(!snap.layout_available(DeviceId(1)));

        let mut freshness = HashMap::new();
        freshness.insert(DeviceId(1), Freshness::Confirmed);
        let snap = Snapshot { freshness, ..snap };
        assert!(snap.layout_available(DeviceId(1)));
        assert!(!snap.layout_available(DeviceId(2)));
    }
}
