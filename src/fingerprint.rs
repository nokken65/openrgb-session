//! Stable device fingerprints that survive rescan / hotplug.
//!
//! `DeviceId` in protocol v6 is a unique 32-bit handle, but OpenRGB
//! reassigns IDs on `RescanDevices` — the "IDs stay the same" promise
//! from the SDK doc only holds for hotplug *without* rescan. To key a
//! device across rescans (e.g., in a bridge's state map, in a GUI's
//! layout, in user config), use [`ControllerData::fingerprint`].
//!
//! # Example
//!
//! ```no_run
//! # use openrgb_rs_helper::session::{Client, Error};
//! # async fn demo(client: &Client) -> Result<(), Error> {
//! // Descriptors are cached in the snapshot; fetch what you need:
//! let snap = client.snapshot().await;
//! for (id, data) in &snap.controllers {
//!     println!("{:?} = {}", id, data.fingerprint());
//! }
//!
//! // Later, after a rescan:
//! client.rescan_devices().await?;
//! // wait for DetectionComplete …
//! let changes = client.resync().await?;
//! for (fp, old_id, new_id) in &changes.id_changed {
//!     println!("{}: {:?} -> {:?}", fp, old_id, new_id);
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # Design notes (considered, rejected)
//!
//! Replacing string fingerprints with a deterministic hash
//! (SHA-256/SipHash) over all fields, plus a `bus_type` component, was
//! considered and rejected deliberately:
//!
//! - **Hashing loses the human-readable diff.** `resync()` returns
//!   `DeviceChanges` keyed by fingerprint — the readable form is what
//!   makes change reports, logs and user configs debuggable ("which
//!   device changed?" should not require a lookup table). Collision
//!   *risk* from concatenation is already handled explicitly, not
//!   silently: identical fingerprints surface as
//!   [`LookupError::Ambiguous`](crate::session::LookupError::Ambiguous),
//!   and `resync` keeps both ids and warns on ambiguity. A hash would
//!   make collisions *less* likely but equally impossible to detect or
//!   explain — trading a handled failure mode for an opaque one.
//! - **`bus_type` / MAC do not exist in protocol v6.**
//!   `ControllerData` carries `device_type`, `name`, `vendor`,
//!   `description`, `version`, `serial`, `location`, modes/zones/leds/
//!   colors, flags and configuration — no bus type, no MAC address.
//!   The `location` string is the server's own bus/port description and
//!   is already part of the fallback chain; adding a field the wire does
//!   not carry is impossible without inventing data.
//! - The port-instability concern (same device, different `location`
//!   after replug) is real but orthogonal: `serial` remains the first
//!   and most stable component, and the fallback order
//!   (serial → location → type) is deterministic and documented on
//!   [`ControllerData::fingerprint`](crate::ControllerData::fingerprint).

use crate::protocol::{ControllerData, DeviceId};

/// A stable key for a physical device that survives rescan and hotplug.
/// Built by [`ControllerData::fingerprint`]. Not meant to be parsed —
/// compare for equality or use as a map key.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct DeviceFingerprint(String);

impl DeviceFingerprint {
    /// Build from the underlying string.
    ///
    /// Only needed to look fingerprints up in pre-built maps by their
    /// string form (e.g. [`Client::find_by_fingerprint`](crate::session::Client::find_by_fingerprint));
    /// fingerprints normally come from [`ControllerData::fingerprint`].
    pub fn from_raw(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    /// Underlying string. Format is stable enough to log, but don't
    /// parse it — treat it as an opaque key.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for DeviceFingerprint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl ControllerData {
    /// Fingerprint scheme version.
    ///
    /// Bumped whenever the composition below changes so that fingerprints
    /// persisted by an older version of this crate can be detected as
    /// stale (e.g. stored in a config file or database). All current
    /// fingerprints are prefixed `v<VERSION>:`.
    ///
    /// Changing this value invalidates every previously computed
    /// [`DeviceFingerprint`] — `resync_devices` will then report all
    /// devices as added + removed rather than matching them.
    pub const FINGERPRINT_VERSION: u32 = 1;

    /// A stable key for this controller across rescans.
    ///
    /// Format (all prefixed with `v<Self::FINGERPRINT_VERSION>:`):
    /// 1. `serial:<serial>` — if `serial` is non-empty (after trim).
    /// 2. `loc:<name>|<vendor>|<location>` — if `location` is non-empty.
    /// 3. `type:<name>|<vendor>|<device_type>` — last resort.
    ///
    /// `|` and `\` inside components are escaped (`\|`, `\\`) so component
    /// boundaries can't be forged: `name="A|B"` and `name="A", vendor="B"`
    /// produce different keys.
    ///
    /// The version prefix makes it possible to tell fingerprints of
    /// different scheme generations apart; see
    /// [`FINGERPRINT_VERSION`](Self::FINGERPRINT_VERSION).
    ///
    /// # Caveats
    ///
    /// - Two devices with the same non-empty `serial` will collide (bad
    ///   manufacturer firmware). Both stay in the client cache, but
    ///   `resync` will then see only one of them in the diff.
    /// - `display_name` (user-renamed via `configure_device`) is **not**
    ///   used — only the base `name`. Renaming doesn't change the
    ///   fingerprint.
    /// - Moving a `serial`-less device to another USB port changes its
    ///   `location`, hence its fingerprint. Devices with `serial` are
    ///   immune.
    pub fn fingerprint(&self) -> DeviceFingerprint {
        let v = Self::FINGERPRINT_VERSION;
        let serial = self.serial.trim();
        if !serial.is_empty() {
            return DeviceFingerprint(format!("v{v}:serial:{}", escape_fp(serial)));
        }
        let location = self.location.trim();
        if !location.is_empty() {
            return DeviceFingerprint(format!(
                "v{v}:loc:{}|{}|{}",
                escape_fp(&self.name),
                escape_fp(&self.vendor),
                escape_fp(location)
            ));
        }
        DeviceFingerprint(format!(
            "v{v}:type:{}|{}|{}",
            escape_fp(&self.name),
            escape_fp(&self.vendor),
            self.device_type
        ))
    }
}

/// Escape the fingerprint separator characters so component boundaries
/// can't be forged (`"A|B"` + `"C"` must not equal `"A"` + `"B|C"`).
fn escape_fp(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c == '|' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Result of [`crate::session::Client::resync`]: what changed
/// between the old and new device list, keyed by fingerprint.
#[non_exhaustive]
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DeviceChanges {
    /// Fingerprints of devices that appeared since the last resync.
    pub added: Vec<DeviceFingerprint>,

    /// Fingerprints of devices that disappeared.
    ///
    /// A fingerprint whose descriptor fetch failed in this resync is
    /// *not* reported here even when it is missing from the current
    /// cache: the device may still be present under a new ID. See
    /// [`failed`](Self::failed) for how such devices are reported.
    pub removed: Vec<DeviceFingerprint>,

    /// Fingerprints of devices whose `DeviceId` changed (same physical
    /// device, new handle — typical after `rescan_devices`). Only
    /// unambiguous cases are reported: a fingerprint shared by several
    /// devices (identical serials from bad firmware) makes per-device id
    /// changes ambiguous, so it stays in [`unchanged`](Self::unchanged)
    /// instead.
    pub id_changed: Vec<(DeviceFingerprint, DeviceId, DeviceId)>,

    /// Fingerprints that were present before and after the resync, minus
    /// those reported in [`id_changed`](Self::id_changed). For most
    /// devices this means "same `DeviceId`"; their `ControllerData` may
    /// still have changed — re-read from cache if you need the latest.
    /// A colliding fingerprint (several devices sharing it) whose id set
    /// changed also lands here: the device physically survived, but its
    /// identity mapping is ambiguous.
    pub unchanged: Vec<DeviceFingerprint>,

    /// Devices whose descriptor could not be fetched or parsed in this
    /// resync. Per-device problems do **not** fail the resync: a device
    /// that still had a cached descriptor keeps it (marked stale, so the
    /// next layout-dependent op re-fetches it) and shows up in the diff
    /// as usual; a device that was never cached successfully simply does
    /// not appear in the diff.
    ///
    /// A failed device's fingerprint is never reported in
    /// [`removed`](Self::removed) while the failure stands, even when
    /// the ID set changed and the cache had to be rebuilt: the session
    /// remembers the descriptor by fingerprint across ID changes, so
    /// the device reappears in a later resync — as
    /// [`id_changed`](Self::id_changed) or
    /// [`unchanged`](Self::unchanged) once its fetch succeeds, or in
    /// [`removed`](Self::removed) once a resync with no per-device
    /// failures confirms no device was fetched for it.
    ///
    /// A session-level problem (ID refresh failure, timeout, socket
    /// death) aborts the resync instead and lands in the `Err` of
    /// [`resync`](crate::session::Client::resync).
    pub failed: Vec<DeviceFailure>,
}

/// One device that failed its descriptor fetch during a resync —
/// the device half of [`DeviceChanges::failed`].
///
/// The error is carried as a plain display string: the internal error
/// taxonomy is rich and still evolving, and a resync report needs "what
/// went wrong" for logs/UI, not programmatic branching on it.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DeviceFailure {
    /// The device the fetch failed for.
    pub device: DeviceId,
    /// Human-readable cause (the error's `Display`).
    pub message: String,
}

impl DeviceChanges {
    /// True if nothing was added, removed, or reassigned, and no device
    /// failed its descriptor fetch.
    ///
    /// Note: `unchanged` is **not** considered — if all devices are the
    /// same, `is_empty()` returns `true`.
    pub fn is_empty(&self) -> bool {
        self.added.is_empty()
            && self.removed.is_empty()
            && self.id_changed.is_empty()
            && self.failed.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal_controller() -> ControllerData {
        ControllerData {
            device_type: 0,
            name: String::new(),
            vendor: String::new(),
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
    fn fingerprint_uses_serial_first() {
        let mut d = minimal_controller();
        d.serial = "ABC123".into();
        d.location = "I2C: bus 0".into();
        d.name = "Board".into();
        assert_eq!(d.fingerprint().as_str(), "v1:serial:ABC123");
    }

    #[test]
    fn fingerprint_falls_back_to_location() {
        let mut d = minimal_controller();
        d.location = "I2C: bus 0".into();
        d.name = "Board".into();
        d.vendor = "Acme".into();
        assert_eq!(d.fingerprint().as_str(), "v1:loc:Board|Acme|I2C: bus 0");
    }

    #[test]
    fn fingerprint_falls_back_to_type() {
        let mut d = minimal_controller();
        d.name = "Unknown".into();
        d.vendor = "V".into();
        d.device_type = 5;
        assert_eq!(d.fingerprint().as_str(), "v1:type:Unknown|V|5");
    }

    #[test]
    fn whitespace_serial_falls_through() {
        let mut d = minimal_controller();
        d.serial = "   ".into();
        d.location = "L".into();
        d.name = "N".into();
        d.vendor = "V".into();
        assert!(d.fingerprint().as_str().starts_with("v1:loc:"));
    }

    #[test]
    fn whitespace_location_falls_through() {
        let mut d = minimal_controller();
        d.serial = "".into();
        d.location = "   ".into();
        d.name = "N".into();
        d.vendor = "V".into();
        d.device_type = 2;
        assert!(d.fingerprint().as_str().starts_with("v1:type:"));
    }

    #[test]
    fn separator_in_components_cannot_be_forged() {
        // name="A|B", vendor="C" must NOT collide with name="A", vendor="B|C".
        let mut a = minimal_controller();
        a.location = "L1".into();
        a.name = "A|B".into();
        a.vendor = "C".into();
        let mut b = minimal_controller();
        b.location = "L1".into();
        b.name = "A".into();
        b.vendor = "B|C".into();
        assert_ne!(a.fingerprint(), b.fingerprint());
        // Backslashes are escaped too.
        let mut c = minimal_controller();
        c.location = "L1".into();
        c.name = "A\\B".into();
        c.vendor = "C".into();
        assert_ne!(a.fingerprint(), c.fingerprint());
    }

    #[test]
    fn display_name_does_not_affect_fingerprint() {
        let mut a = minimal_controller();
        a.serial = "S1".into();
        let mut b = minimal_controller();
        b.serial = "S1".into();
        b.display_name = "Renamed".into();
        assert_eq!(a.fingerprint(), b.fingerprint());
    }

    #[test]
    fn changes_is_empty() {
        let c = DeviceChanges::default();
        assert!(c.is_empty());

        let c = DeviceChanges {
            unchanged: vec![DeviceFingerprint("x".into())],
            ..Default::default()
        };
        assert!(c.is_empty());

        let c = DeviceChanges {
            added: vec![DeviceFingerprint("y".into())],
            ..Default::default()
        };
        assert!(!c.is_empty());

        let c = DeviceChanges {
            failed: vec![DeviceFailure {
                device: crate::protocol::DeviceId(7),
                message: "eof".into(),
            }],
            ..Default::default()
        };
        assert!(
            !c.is_empty(),
            "a failed device means something happened, even if no list changed"
        );
    }
}
