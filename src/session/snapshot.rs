//! Snapshot COW (copy-on-write) for device state.
//!
//! The actor is the sole writer of session state. Readers get an owned
//! `Arc<Snapshot>` via a wait-free atomic load (`ArcSwap`) — no locks,
//! no contention.
//!
//! # Freshness model
//!
//! Each device has a [`Freshness`] status:
//! - [`Confirmed`](Freshness::Confirmed) — cache matches server state
//! - [`PendingWrite`](Freshness::PendingWrite) — write in flight, not yet confirmed
//! - [`Stale`](Freshness::Stale) — needs re-fetch before layout-dependent ops

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use crate::protocol::{Color, ControllerData, DeviceId};

/// Freshness status of a cached controller.
///
/// Determines whether layout-dependent operations (set_leds, set_zone_leds, etc.)
/// can proceed without re-fetching.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Freshness {
    /// Cache matches server state — safe to use for layout-dependent ops.
    Confirmed,

    /// Write in flight, not yet confirmed by server or SignalUpdate.
    /// The layout stays usable — layout-dependent ops proceed (see
    /// [`Snapshot::layout_available`]) — it is the LED *colors* that
    /// are not yet confirmed; the server's UPDATELEDS echo clears
    /// this state.
    PendingWrite,

    /// Cache is stale — layout-dependent ops re-fetch before use.
    ///
    /// Set when a write (mode/zone/config change) goes out without
    /// being followed by the server's layout refresh. A stock OpenRGB
    /// server (protocol v6) pushes a full descriptor via its update
    /// signal right after applying such a write, which clears `Stale`
    /// on arrival — so in practice the entry rarely stays stale for
    /// long. Against servers that do not signal (or for writes the
    /// server ignores outright — e.g. resizing a zone that does not
    /// support manual size), the mark persists until the next
    /// layout-dependent call, which then costs one extra fetch and
    /// self-heals. Either way a wrong-sized packet is never sent.
    Stale,
}

/// Immutable snapshot of session state.
///
/// Published by the actor via [`arc_swap::ArcSwap`](https://docs.rs/arc-swap)
/// (wait-free reader loads, no lock, no poison). Readers
/// clone the `Arc` (O(1)) and get a consistent view without blocking
/// writers.
#[derive(Debug, Clone)]
pub struct Snapshot {
    /// Ordered list of known device IDs.
    pub ids: Arc<[DeviceId]>,

    /// Controller data by device ID.
    ///
    /// Wrapped in `Arc` so cloning is O(1) even for large descriptors.
    /// Descriptors are **immutable** — live LED colors live in
    /// [`colors`](Self::colors), so an UPDATELEDS echo never has to
    /// deep-copy a descriptor.
    ///
    /// A `BTreeMap`: iteration is in ascending [`DeviceId`]
    /// order regardless of insertion order, so snapshot scans, the
    /// search helpers and any consumer that walks `controllers` get a
    /// stable, reproducible result. On duplicate device names the
    /// name-based searches return the *lowest* `DeviceId`.
    pub controllers: BTreeMap<DeviceId, Arc<ControllerData>>,

    /// Current LED colors per device, in LED order.
    ///
    /// The authoritative color state, kept separate from the (immutable)
    /// descriptors so that a color-only update — the hot path at
    /// animation rates — swaps one `Arc` instead of deep-copying whole
    /// descriptors. A device with no entry has no known colors (fetch
    /// failed, or the server has not reported any).
    ///
    /// `BTreeMap`, mirroring [`controllers`](Self::controllers).
    pub colors: BTreeMap<DeviceId, Arc<[Color]>>,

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
            controllers: BTreeMap::new(),
            colors: BTreeMap::new(),
            freshness: HashMap::new(),
            server_flags: 0,
            generation: 0,
        }
    }

    /// Get controller data for a device, if present.
    pub fn controller(&self, id: DeviceId) -> Option<Arc<ControllerData>> {
        self.controllers.get(&id).cloned()
    }

    /// Get the current LED colors of a device, if known.
    ///
    /// `None` when the device has no colors entry (descriptor fetch
    /// failed, or the server never reported colors for it).
    pub fn colors(&self, id: DeviceId) -> Option<Arc<[Color]>> {
        self.colors.get(&id).cloned()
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
