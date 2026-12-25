//! JSON round-trip tests for the `serde` feature.
//!
//! Only compiles when the feature is enabled:
//!   cargo test --features serde
//!   cargo test --all-features
#![cfg(feature = "serde")]

use openrgb_rs_helper::{
    signal_reason, AckStatus, Color, ColorMode, ControllerData, DeviceId, Event, LedData,
    MatrixMap, ModeData, ZoneData, ZoneSegment, ZoneType,
};

#[test]
fn color_json() {
    let c = Color::new(255, 128, 0);
    let j = serde_json::to_string(&c).unwrap();
    assert_eq!(j, r#"{"r":255,"g":128,"b":0}"#);
    let back: Color = serde_json::from_str(&j).unwrap();
    assert_eq!(back, c);
}

#[test]
fn device_id_is_transparent() {
    let d = DeviceId(42);
    assert_eq!(serde_json::to_string(&d).unwrap(), "42");
    let back: DeviceId = serde_json::from_str("42").unwrap();
    assert_eq!(back, d);
}

#[test]
fn color_mode_snake_case() {
    assert_eq!(
        serde_json::to_string(&ColorMode::PerLed).unwrap(),
        r#""per_led""#
    );
    assert_eq!(
        serde_json::to_string(&ColorMode::None).unwrap(),
        r#""none""#
    );
    assert_eq!(
        serde_json::to_string(&ColorMode::ModeSpecific).unwrap(),
        r#""mode_specific""#
    );
    assert_eq!(
        serde_json::to_string(&ColorMode::Random).unwrap(),
        r#""random""#
    );
    assert_eq!(
        serde_json::to_string(&ColorMode::Other(99)).unwrap(),
        r#"{"other":99}"#
    );
    // roundtrip
    let j = r#"{"other":7}"#;
    let back: ColorMode = serde_json::from_str(j).unwrap();
    assert_eq!(back, ColorMode::Other(7));
}

#[test]
fn zone_type_snake_case() {
    assert_eq!(
        serde_json::to_string(&ZoneType::Matrix).unwrap(),
        r#""matrix""#
    );
    assert_eq!(
        serde_json::to_string(&ZoneType::LinearLoop).unwrap(),
        r#""linear_loop""#
    );
    assert_eq!(
        serde_json::to_string(&ZoneType::Other(42)).unwrap(),
        r#"{"other":42}"#
    );
}

#[test]
fn ack_status_snake_case() {
    assert_eq!(serde_json::to_string(&AckStatus::Ok).unwrap(), r#""ok""#);
    assert_eq!(
        serde_json::to_string(&AckStatus::ErrorGeneric).unwrap(),
        r#""error_generic""#
    );
    assert_eq!(
        serde_json::to_string(&AckStatus::ErrorInvalidId).unwrap(),
        r#""error_invalid_id""#
    );
    assert_eq!(
        serde_json::to_string(&AckStatus::Unknown(42)).unwrap(),
        r#"{"unknown":42}"#
    );
}

#[test]
fn event_signal_update_json() {
    let ev = Event::SignalUpdate {
        device_id: DeviceId(3),
        reason: signal_reason::UPDATEMODE,
        payload: vec![1, 2, 3],
    };
    let j = serde_json::to_string(&ev).unwrap();
    assert!(j.contains(r#""signal_update""#), "got {j}");
    assert!(j.contains(r#""device_id":3"#), "got {j}");
    assert!(j.contains(r#""reason":1"#), "got {j}");
    assert!(j.contains(r#""payload":[1,2,3]"#), "got {j}");
    let back: Event = serde_json::from_str(&j).unwrap();
    assert_eq!(back, ev);
}

#[test]
fn event_ack_json() {
    let ev = Event::Ack {
        device_id: DeviceId(5),
        acked_packet_id: 1050,
        status: AckStatus::Ok,
    };
    let j = serde_json::to_string(&ev).unwrap();
    let back: Event = serde_json::from_str(&j).unwrap();
    assert_eq!(back, ev);
}

#[test]
fn signal_reason_names() {
    assert_eq!(
        signal_reason::name(signal_reason::UPDATELEDS),
        "update_leds"
    );
    assert_eq!(
        signal_reason::name(signal_reason::UPDATEMODE),
        "update_mode"
    );
    assert_eq!(signal_reason::name(signal_reason::HIDDEN), "hidden");
    assert_eq!(signal_reason::name(9999), "unknown");
}

#[test]
fn controller_data_roundtrip() {
    let data = ControllerData {
        device_type: 5,
        name: "Keyboard".into(),
        vendor: "Acme".into(),
        description: "Demo".into(),
        version: "1.0".into(),
        serial: "SN123".into(),
        location: "USB".into(),
        active_mode: 0,
        modes: vec![ModeData {
            name: "Static".into(),
            flags: 0,
            speed_min: 0,
            speed_max: 0,
            brightness_min: 0,
            brightness_max: 100,
            colors_min: 1,
            colors_max: 1,
            speed: 0,
            brightness: 100,
            direction: 0,
            color_mode: ColorMode::PerLed,
            colors: vec![Color::RED],
        }],
        zones: vec![ZoneData {
            name: "Keys".into(),
            zone_type: ZoneType::Matrix,
            leds_min: 4,
            leds_max: 4,
            leds_count: 4,
            matrix: Some(MatrixMap {
                height: 2,
                width: 2,
                positions: vec![0, 1, 2, 3],
            }),
            segments: vec![ZoneSegment {
                name: "Row 0".into(),
                segment_type: 0,
                start_idx: 0,
                leds_count: 2,
                matrix: None,
                flags: 0,
            }],
            flags: 0,
            active_mode: -1,
            modes: vec![],
            display_name: "".into(),
        }],
        leds: vec![LedData { name: "L1".into() }, LedData { name: "L2".into() }],
        colors: vec![Color::RED, Color::GREEN],
        led_display_names: vec![],
        flags: 0,
        display_name: "My Keyboard".into(),
        configuration: r#"{"a":1}"#.into(),
    };

    let j = serde_json::to_string_pretty(&data).unwrap();
    let back: ControllerData = serde_json::from_str(&j).unwrap();
    assert_eq!(back, data);
}
