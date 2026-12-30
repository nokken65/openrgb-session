//! Unified validation for all write operations.
//!
//! # Key insight
//!
//! Validation happens ONCE, in the actor, before any bytes are serialized.
//! This closes the gap where `Command` batches could bypass validation that
//! single-method calls performed.
//!
//! # Design notes (already the current design)
//!
//! Duplicating snapshot-only validation on the handle side (fast-fail
//! *before* the command round trip), keeping the actor check as a race
//! backstop, was considered — it is exactly the shape the code already
//! has, e.g. [`set_leds`](crate::session::Client::set_leds):
//!
//! - **Handle side (advisory, cheap):** structural checks against the
//!   snapshot the handle already holds — LED count, color count — so an
//!   obviously wrong call fails without a command round trip.
//! - **Actor side (authoritative):** the same rules re-checked inside
//!   the actor against the cache *at command time*, because the snapshot
//!   the handle read may be superseded by the time the command arrives
//!   (a push, another client, a resync). A handle-side check alone could
//!   both false-reject (stale-but-will-be-valid) and false-accept
//!   (valid-then-invalidated), so it never replaces the actor check.
//!
//! The cost of the authoritative check is negligible (an mpsc round trip
//! is microseconds; the wire I/O that follows dominates), and keeping
//! the rules in one place prevents handle/actor drift.
//!
//! # Target enum
//!
//! Each write operation specifies a `Target` describing what it's modifying.
//! The validator checks geometry (LED count, zone indices, mode indices) against
//! the cached controller data.

use crate::consts::mode_flag;
use crate::protocol::{ControllerData, DeviceId};
use crate::session::errors::ValidationError;

/// What a write operation targets on a device.
///
/// Used by [`validate()`] to check a write against the cached geometry
/// before the frame reaches the wire.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum Target {
    /// Update all LEDs on a device.
    AllLeds,

    /// Update a single LED by index.
    SingleLed(u32),

    /// Update a zone's LEDs.
    Zone(i32),

    /// Set device mode.
    Mode(i32),

    /// Set zone mode (zone_idx, mode_idx).
    ZoneMode(i32, i32),

    /// Resize a zone (zone_idx, new_size). The wire field is a signed
    /// 32-bit int, so negatives are carried through to the validator
    /// and rejected with a `NegativeValue` diagnostic.
    ResizeZone(i32, i32),

    /// Configure a zone.
    ConfigureZone(i32),

    /// Device-specific zone configuration.
    DeviceSpecificZone(i32),

    /// Save mode to flash (mode_idx). The mode must advertise
    /// [`mode_flag::CAN_SAVE`] and must not auto-save
    /// ([`mode_flag::AUTO_SAVES`]) — the server never checks these flags,
    /// so the gate lives here.
    ///
    /// [`mode_flag::CAN_SAVE`]: crate::consts::mode_flag::CAN_SAVE
    /// [`mode_flag::AUTO_SAVES`]: crate::consts::mode_flag::AUTO_SAVES
    SaveMode(i32),

    /// Set custom mode.
    CustomMode,
}

/// Validate a write operation against cached controller data.
///
/// Returns `Ok(())` if the operation is valid, or `Err(ValidationError)` if
/// the call is invalid for the current device state.
///
/// # Checks performed
///
/// - A descriptor is supplied — `None` fails with
///   [`ValidationError::NoSuchDevice`]; [`Target::CustomMode`] skips
///   every check below and always passes
/// - Geometry matches (LED count, zone indices, mode indices, zone
///   size bounds)
/// - Color count matches expected, when one is supplied
/// - Save-mode capability (`CAN_SAVE` set, not `AUTO_SAVES`)
///
/// Device-list membership and layout freshness are *not* checked here:
/// the session actor's write path gates those before calling this — a
/// `Stale` descriptor is refused with
/// [`ValidationError::LayoutUnavailable`] instead of being validated
/// against a possibly wrong geometry.
///
/// # Example
///
/// ```ignore
/// // (device_id, cached descriptor or None, target, color count)
/// validate(device_id, Some(&controller), Target::AllLeds, Some(10))?;
/// // Checks: descriptor present, layout matches, 10 colors fit the LED count
/// ```
pub fn validate(
    device_id: DeviceId,
    controller: Option<&ControllerData>,
    target: Target,
    color_count: Option<usize>,
) -> Result<(), ValidationError> {
    // CustomMode needs no geometry at all: switching a controller into
    // direct per-LED control is valid as long as the device exists — the
    // caller checks device-list membership.
    if matches!(target, Target::CustomMode) {
        return Ok(());
    }
    let c = controller.ok_or(ValidationError::NoSuchDevice(device_id))?;

    match target {
        Target::AllLeds => {
            let expected = c.leds.len();
            match color_count {
                Some(got) if got != expected => {
                    return Err(ValidationError::ColorCount { got, expected });
                }
                None => {}
                Some(_) => {}
            }
        }

        Target::SingleLed(idx) => {
            let count = c.leds.len() as u32;
            if idx >= count {
                return Err(ValidationError::LedIndex { idx, count });
            }
        }

        Target::Zone(zone_idx) => {
            let zone = get_zone(c, zone_idx)?;
            if let Some(expected) = color_count {
                let zone_led_count = zone.leds_count as usize;
                if expected != zone_led_count {
                    return Err(ValidationError::ColorCount {
                        got: expected,
                        expected: zone_led_count,
                    });
                }
            }
        }

        Target::Mode(mode_idx) => {
            // *No* `-1` sentinel here. The server casts `mode_idx`
            // to `size_t` before the bounds check, so `UpdateMode(-1)`
            // comes back as `ERROR_INVALID_DATA` — custom mode is a
            // separate packet (`SetCustomMode`, i.e.
            // [`Target::CustomMode`]). Unlike zones (where the server
            // explicitly handles `-1`), device-level mode indexes must
            // be real.
            check_mode_idx(mode_idx, c)?;
        }

        Target::ZoneMode(zone_idx, mode_idx) => {
            let zone = get_zone(c, zone_idx)?;
            // `mode_idx = -1` makes the zone defer to the device-level mode.
            if mode_idx >= 0 {
                check_zone_mode_idx(mode_idx, zone)?;
            }
        }

        Target::ResizeZone(zone_idx, new_size) => {
            let zone = get_zone(c, zone_idx)?;
            if new_size < 0 {
                return Err(ValidationError::NegativeValue {
                    field: "new_size",
                    value: i64::from(new_size),
                });
            }
            let size = new_size as u32; // safe: checked >= 0 above
            if size < zone.leds_min || size > zone.leds_max {
                return Err(ValidationError::ZoneSize {
                    got: size,
                    min: zone.leds_min,
                    max: zone.leds_max,
                });
            }
        }

        Target::ConfigureZone(zone_idx) => {
            let _ = get_zone(c, zone_idx)?;
        }

        Target::DeviceSpecificZone(zone_idx) => {
            let _ = get_zone(c, zone_idx)?;
        }

        Target::SaveMode(mode_idx) => {
            check_mode_idx(mode_idx, c)?;
            // The server saves blindly — it never looks at these flags —
            // so this gate is the only protection against impossible or
            // pointless flash writes. `check_mode_idx` verified the
            // bounds, so the index is safe.
            let mode = &c.modes[mode_idx as usize];
            if mode.flags & mode_flag::AUTO_SAVES != 0 {
                return Err(ValidationError::FeatureNotSupported(
                    device_id,
                    "mode saves automatically (MODE_FLAG_AUTO_SAVES) — no explicit save needed",
                ));
            }
            if mode.flags & mode_flag::CAN_SAVE == 0 {
                return Err(ValidationError::FeatureNotSupported(
                    device_id,
                    "mode cannot be saved (MODE_FLAG_CAN_SAVE not set)",
                ));
            }
        }

        Target::CustomMode => {
            // No geometry check needed
        }
    }

    Ok(())
}

/// Check a device-level mode index.
fn check_mode_idx(mode_idx: i32, c: &ControllerData) -> Result<(), ValidationError> {
    let count = c.modes.len();
    if mode_idx < 0 || mode_idx as usize >= count {
        return Err(ValidationError::ModeIndex {
            idx: mode_idx,
            count,
        });
    }
    Ok(())
}

/// Check a zone-level mode index (indices are per-zone, not device-wide).
fn check_zone_mode_idx(
    mode_idx: i32,
    zone: &crate::protocol::ZoneData,
) -> Result<(), ValidationError> {
    let count = zone.modes.len();
    if mode_idx < 0 || mode_idx as usize >= count {
        return Err(ValidationError::ModeIndex {
            idx: mode_idx,
            count,
        });
    }
    Ok(())
}

/// Get a zone by index, returning error if out of range.
fn get_zone(
    c: &ControllerData,
    zone_idx: i32,
) -> Result<&crate::protocol::ZoneData, ValidationError> {
    if zone_idx < 0 {
        return Err(ValidationError::NegativeValue {
            field: "zone_idx",
            value: zone_idx as i64,
        });
    }
    let idx = zone_idx as usize;
    c.zones.get(idx).ok_or(ValidationError::ZoneIndex {
        idx: zone_idx,
        count: c.zones.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{ColorMode, LedData, ModeData, ZoneData, ZoneType};

    /// 10 LEDs, 1 mode ("Static"), 1 linear zone spanning all 10 LEDs.
    fn mock_controller() -> ControllerData {
        ControllerData {
            device_type: 5,
            name: "Test Device".to_string(),
            vendor: "Mock".to_string(),
            description: "Mock Controller".to_string(),
            version: "1.0".to_string(),
            serial: String::new(),
            location: String::new(),
            active_mode: 0,
            modes: vec![ModeData {
                name: "Static".to_string(),
                flags: 0,
                speed_min: 0,
                speed_max: 0,
                brightness_min: 0,
                brightness_max: 100,
                colors_min: 0,
                colors_max: 0,
                speed: 0,
                brightness: 100,
                direction: 0,
                color_mode: ColorMode::PerLed,
                colors: vec![],
            }],
            zones: vec![ZoneData {
                name: "Zone".to_string(),
                zone_type: ZoneType::Linear,
                leds_min: 10,
                leds_max: 10,
                leds_count: 10,
                matrix: None,
                segments: vec![],
                flags: 0,
                active_mode: -1,
                modes: vec![],
                display_name: String::new(),
            }],
            leds: (0..10u32)
                .map(|i| LedData {
                    name: format!("LED {i}"),
                })
                .collect(),
            led_display_names: vec![],
            flags: 0,
            display_name: String::new(),
            configuration: String::new(),
        }
    }

    /// [`mock_controller`] with its single mode's flags set to
    /// `mode_flags` (the mock's mode otherwise advertises nothing).
    fn mock_controller_with_mode_flags(mode_flags: u32) -> ControllerData {
        let mut c = mock_controller();
        c.modes[0].flags = mode_flags;
        c
    }

    #[test]
    fn validate_all_leds_ok() {
        let c = mock_controller();
        let result = validate(DeviceId(1), Some(&c), Target::AllLeds, Some(10));
        assert!(result.is_ok());
    }

    #[test]
    fn validate_all_leds_wrong_count() {
        let c = mock_controller();
        let result = validate(DeviceId(1), Some(&c), Target::AllLeds, Some(8));
        match result {
            Err(ValidationError::ColorCount { got, expected }) => {
                assert_eq!(got, 8);
                assert_eq!(expected, 10);
            }
            _ => panic!("Expected ColorCount error"),
        }
    }

    #[test]
    fn validate_single_led_ok() {
        let c = mock_controller();
        let result = validate(DeviceId(1), Some(&c), Target::SingleLed(5), None);
        assert!(result.is_ok());
    }

    #[test]
    fn validate_single_led_out_of_range() {
        let c = mock_controller();
        let result = validate(DeviceId(1), Some(&c), Target::SingleLed(100), None);
        match result {
            Err(ValidationError::LedIndex { idx, count }) => {
                assert_eq!(idx, 100);
                assert_eq!(count, 10);
            }
            _ => panic!("Expected LedIndex error"),
        }
    }

    #[test]
    fn validate_zone_ok() {
        let c = mock_controller();
        // The mock's single zone has leds_count = 10.
        let result = validate(DeviceId(1), Some(&c), Target::Zone(0), Some(10));
        assert!(result.is_ok());
    }

    #[test]
    fn validate_zone_out_of_range() {
        let c = mock_controller();
        let result = validate(DeviceId(1), Some(&c), Target::Zone(99), None);
        match result {
            Err(ValidationError::ZoneIndex { idx, count }) => {
                assert_eq!(idx, 99);
                assert_eq!(count, 1);
            }
            _ => panic!("Expected ZoneIndex error"),
        }
    }

    #[test]
    fn validate_negative_zone_idx() {
        let c = mock_controller();
        let result = validate(DeviceId(1), Some(&c), Target::Zone(-1), None);
        match result {
            Err(ValidationError::NegativeValue { field, value }) => {
                assert_eq!(field, "zone_idx");
                assert_eq!(value, -1);
            }
            _ => panic!("Expected NegativeValue error"),
        }
    }

    #[test]
    fn validate_mode_ok() {
        let c = mock_controller();
        let result = validate(DeviceId(1), Some(&c), Target::Mode(0), None);
        assert!(result.is_ok());
    }

    #[test]
    fn validate_mode_out_of_range() {
        let c = mock_controller();
        let result = validate(DeviceId(1), Some(&c), Target::Mode(99), None);
        match result {
            Err(ValidationError::ModeIndex { idx, count }) => {
                assert_eq!(idx, 99);
                assert_eq!(count, 1);
            }
            _ => panic!("Expected ModeIndex error"),
        }
    }

    #[test]
    fn validate_save_mode_out_of_range() {
        let c = mock_controller();
        let result = validate(DeviceId(1), Some(&c), Target::SaveMode(50), None);
        match result {
            Err(ValidationError::ModeIndex { idx, count }) => {
                assert_eq!(idx, 50);
                assert_eq!(count, 1);
            }
            _ => panic!("Expected ModeIndex error"),
        }
    }

    #[test]
    fn validate_no_device() {
        let result = validate(DeviceId(999), None, Target::AllLeds, None);
        match result {
            Err(ValidationError::NoSuchDevice(id)) => {
                assert_eq!(id, DeviceId(999));
            }
            _ => panic!("Expected NoSuchDevice error"),
        }
    }

    #[test]
    fn validate_zone_mode_defer_is_ok() {
        let c = mock_controller();
        // `mode_idx = -1` defers to the device-level mode; the mock zone
        // has no modes, so any other index must be rejected.
        let result = validate(DeviceId(1), Some(&c), Target::ZoneMode(0, -1), None);
        assert!(result.is_ok());
    }

    #[test]
    fn validate_zone_mode_bad_mode() {
        let c = mock_controller();
        // Zone mode indices are per-zone: the mock zone has 0 modes, so
        // even index 0 is out of range (count = 0, not 1).
        let result = validate(DeviceId(1), Some(&c), Target::ZoneMode(0, 0), None);
        match result {
            Err(ValidationError::ModeIndex { idx, count }) => {
                assert_eq!(idx, 0);
                assert_eq!(count, 0);
            }
            _ => panic!("Expected ModeIndex error"),
        }
    }

    #[test]
    fn validate_zone_mode_bad_zone() {
        let c = mock_controller();
        let result = validate(DeviceId(1), Some(&c), Target::ZoneMode(99, 0), None);
        match result {
            Err(ValidationError::ZoneIndex { idx, count }) => {
                assert_eq!(idx, 99);
                assert_eq!(count, 1);
            }
            _ => panic!("Expected ZoneIndex error"),
        }
    }

    #[test]
    fn validate_negative_zone_in_zone_target() {
        let c = mock_controller();
        let result = validate(DeviceId(1), Some(&c), Target::ConfigureZone(-5), None);
        match result {
            Err(ValidationError::NegativeValue { field, value }) => {
                assert_eq!(field, "zone_idx");
                assert_eq!(value, -5);
            }
            _ => panic!("Expected NegativeValue error"),
        }
    }

    /// Regression: `Mode(-1)` is *not* a custom-mode sentinel — the
    /// server casts the index to `size_t` and rejects `-1` with
    /// `ERROR_INVALID_DATA`. Custom mode is the separate `SetCustomMode`
    /// packet ([`Target::CustomMode`]).
    #[test]
    fn validate_mode_negative_index_rejected() {
        let c = mock_controller();
        let result = validate(DeviceId(1), Some(&c), Target::Mode(-1), None);
        match result {
            Err(ValidationError::ModeIndex { idx, count }) => {
                assert_eq!(idx, -1);
                assert_eq!(count, 1);
            }
            other => panic!("expected ModeIndex error for Mode(-1), got {other:?}"),
        }
    }

    /// Regression: CustomMode needs no geometry — a missing descriptor
    /// must not block switching a (known) controller into custom mode.
    #[test]
    fn validate_custom_mode_needs_no_cache() {
        assert!(validate(DeviceId(999), None, Target::CustomMode, None).is_ok());
    }

    #[test]
    fn validate_save_mode_requires_valid_index() {
        let c = mock_controller();
        // SaveMode(-1) must NOT be accepted as the custom sentinel:
        // writing to flash with a bogus index is the FLASH hazard.
        let result = validate(DeviceId(1), Some(&c), Target::SaveMode(-1), None);
        match result {
            Err(ValidationError::ModeIndex { idx, count }) => {
                assert_eq!(idx, -1);
                assert_eq!(count, 1);
            }
            _ => panic!("Expected ModeIndex error"),
        }
    }

    /// A mode without `CAN_SAVE` cannot be persisted — reject before the
    /// packet is built. (The server never checks this flag itself.)
    #[test]
    fn validate_save_mode_requires_can_save_flag() {
        let c = mock_controller(); // mock's mode flags = 0
        let result = validate(DeviceId(1), Some(&c), Target::SaveMode(0), None);
        match result {
            Err(ValidationError::FeatureNotSupported(id, msg)) => {
                assert_eq!(id, DeviceId(1));
                assert!(msg.contains("CAN_SAVE"), "unexpected message: {msg}");
            }
            other => panic!("expected FeatureNotSupported, got {other:?}"),
        }
    }

    /// A mode that saves automatically makes an explicit save pointless —
    /// reject with a distinct message. Checked before `CAN_SAVE` so the
    /// message names the real reason when both flags are involved.
    #[test]
    fn validate_save_mode_rejects_auto_save() {
        let c = mock_controller_with_mode_flags(mode_flag::AUTO_SAVES);
        let result = validate(DeviceId(1), Some(&c), Target::SaveMode(0), None);
        match result {
            Err(ValidationError::FeatureNotSupported(id, msg)) => {
                assert_eq!(id, DeviceId(1));
                assert!(msg.contains("AUTO_SAVES"), "unexpected message: {msg}");
            }
            other => panic!("expected FeatureNotSupported, got {other:?}"),
        }
    }

    /// Both flags set: auto-save wins — it is the more specific reason.
    #[test]
    fn validate_save_mode_auto_save_checked_before_can_save() {
        let c = mock_controller_with_mode_flags(mode_flag::CAN_SAVE | mode_flag::AUTO_SAVES);
        let result = validate(DeviceId(1), Some(&c), Target::SaveMode(0), None);
        match result {
            Err(ValidationError::FeatureNotSupported(_, msg)) => {
                assert!(msg.contains("AUTO_SAVES"), "unexpected message: {msg}");
            }
            other => panic!("expected FeatureNotSupported, got {other:?}"),
        }
    }

    /// The happy path: `CAN_SAVE` without `AUTO_SAVES` passes the gate.
    #[test]
    fn validate_save_mode_with_can_save_ok() {
        let c = mock_controller_with_mode_flags(mode_flag::CAN_SAVE);
        let result = validate(DeviceId(1), Some(&c), Target::SaveMode(0), None);
        assert!(result.is_ok(), "expected Ok, got {result:?}");
    }
}
