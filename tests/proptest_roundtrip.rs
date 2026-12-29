//! Property-based round-trip tests for protocol types.
//!
//! Generate arbitrary valid values, serialize, parse back, verify equality.
//! Catches boundary cases that hand-written tests miss (empty strings,
//! max u16 counts, weird IDs, matrix shapes).

use openrgb_rs_helper::protocol::{ByteReader, ByteWriter};
use openrgb_rs_helper::{
    Color, ColorMode, ControllerData, LedData, MatrixMap, ModeData, ZoneData, ZoneSegment, ZoneType,
};
use proptest::prelude::*;

// ── Generators ──────────────────────────────────────────────────────────

fn arb_color() -> impl Strategy<Value = Color> {
    (any::<u8>(), any::<u8>(), any::<u8>()).prop_map(|(r, g, b)| Color::new(r, g, b))
}

fn arb_short_string() -> impl Strategy<Value = String> {
    // Keep short — u16 length prefix and protocol sanity.
    prop_oneof![Just(String::new()), "[a-zA-Z0-9 _-]{1,20}".prop_map(|s| s),]
}

fn arb_color_mode() -> impl Strategy<Value = ColorMode> {
    prop_oneof![
        Just(ColorMode::None),
        Just(ColorMode::PerLed),
        Just(ColorMode::ModeSpecific),
        Just(ColorMode::Random),
        (4u32..100).prop_map(ColorMode::Other),
    ]
}

fn arb_zone_type() -> impl Strategy<Value = ZoneType> {
    prop_oneof![
        Just(ZoneType::Single),
        Just(ZoneType::Linear),
        Just(ZoneType::Matrix),
        Just(ZoneType::LinearLoop),
        Just(ZoneType::MatrixLoopX),
        Just(ZoneType::MatrixLoopY),
        Just(ZoneType::Segmented),
        (7i32..100).prop_map(ZoneType::Other),
    ]
}

fn arb_matrix() -> impl Strategy<Value = MatrixMap> {
    (1u32..5, 1u32..5).prop_flat_map(|(h, w)| {
        let n = (h * w) as usize;
        prop::collection::vec(any::<u32>(), n).prop_map(move |positions| MatrixMap {
            height: h,
            width: w,
            positions,
        })
    })
}

fn arb_segment() -> impl Strategy<Value = ZoneSegment> {
    (
        arb_short_string(),
        -100i32..100,
        any::<u32>(),
        any::<u32>(),
        prop::option::of(arb_matrix()),
        any::<u32>(),
    )
        .prop_map(
            |(name, segment_type, start_idx, leds_count, matrix, flags)| ZoneSegment {
                name,
                segment_type,
                start_idx,
                leds_count,
                matrix,
                flags,
            },
        )
}

fn arb_mode() -> impl Strategy<Value = ModeData> {
    (
        (
            arb_short_string(),
            any::<u32>(),
            any::<bool>(),
            any::<u32>(),
            any::<bool>(),
            any::<u32>(),
            any::<u32>(),
        ),
        (
            any::<u32>(),
            any::<u32>(),
            any::<u32>(),
            any::<u32>(),
            arb_color_mode(),
            prop::collection::vec(arb_color(), 0..5),
        ),
    )
        .prop_map(
            |(
                (
                    name,
                    flags,
                    invert_speed,
                    speed_raw,
                    invert_brightness,
                    brightness_raw,
                    direction,
                ),
                (colors_min, colors_max, speed, brightness, color_mode, colors),
            )| {
                // Ranges may be advertised inverted (min > max) — a
                // convention some controllers use. The orientation is
                // picked at random, while the current value is kept
                // inside the *sorted* range: serialize()'s validation
                // then passes, and parse()'s clamp into the sorted
                // range is a no-op — so the round-trip equality must
                // hold for either orientation.
                let speed_a = speed_raw % 1000;
                let speed_b = speed_a.saturating_add(speed_raw % 1000);
                let (speed_lo, speed_hi) = (speed_a.min(speed_b), speed_a.max(speed_b));
                let (speed_min, speed_max) = if invert_speed {
                    (speed_hi, speed_lo)
                } else {
                    (speed_lo, speed_hi)
                };
                let speed = speed_lo + (speed % (speed_hi - speed_lo + 1));

                let bright_a = brightness_raw % 1000;
                let bright_b = bright_a.saturating_add(brightness_raw % 1000);
                let (bright_lo, bright_hi) = (bright_a.min(bright_b), bright_a.max(bright_b));
                let (brightness_min, brightness_max) = if invert_brightness {
                    (bright_hi, bright_lo)
                } else {
                    (bright_lo, bright_hi)
                };
                let brightness = bright_lo + (brightness % (bright_hi - bright_lo + 1));

                ModeData {
                    name,
                    flags,
                    speed_min,
                    speed_max,
                    brightness_min,
                    brightness_max,
                    colors_min,
                    colors_max,
                    speed,
                    brightness,
                    direction,
                    color_mode,
                    colors,
                }
            },
        )
}

fn arb_zone() -> impl Strategy<Value = ZoneData> {
    (
        arb_short_string(),
        arb_zone_type(),
        any::<u32>(),
        any::<u32>(),
        any::<u32>(),
        prop::option::of(arb_matrix()),
        prop::collection::vec(arb_segment(), 0..3),
        any::<u32>(),
        -1i32..10,
        prop::collection::vec(arb_mode(), 0..2),
        arb_short_string(),
    )
        .prop_map(
            |(
                name,
                zone_type,
                leds_min,
                leds_max,
                leds_count,
                matrix,
                segments,
                flags,
                active_mode,
                modes,
                display_name,
            )| ZoneData {
                name,
                zone_type,
                leds_min,
                leds_max,
                leds_count,
                matrix,
                segments,
                flags,
                active_mode,
                modes,
                display_name,
            },
        )
}

fn arb_led() -> impl Strategy<Value = LedData> {
    arb_short_string().prop_map(|name| LedData { name })
}

fn arb_controller() -> impl Strategy<Value = (ControllerData, Vec<Color>)> {
    (
        (
            -1i32..30,
            arb_short_string(),
            arb_short_string(),
            arb_short_string(),
            arb_short_string(),
        ),
        (
            arb_short_string(),
            arb_short_string(),
            -1i32..10,
            prop::collection::vec(arb_mode(), 0..3),
            prop::collection::vec(arb_zone(), 0..2),
            prop::collection::vec(arb_led(), 0..5),
        ),
        (
            prop::collection::vec(arb_color(), 0..5),
            prop::collection::vec(arb_short_string(), 0..3),
            any::<u32>(),
            arb_short_string(),
            arb_short_string(),
        ),
    )
        .prop_map(
            |(
                (device_type, name, vendor, description, version),
                (serial, location, active_mode, modes, zones, leds),
                (colors, led_display_names, flags, display_name, configuration),
            )| {
                (
                    ControllerData {
                        device_type,
                        name,
                        vendor,
                        description,
                        version,
                        serial,
                        location,
                        active_mode,
                        modes,
                        zones,
                        leds,
                        led_display_names,
                        flags,
                        display_name,
                        configuration,
                    },
                    colors,
                )
            },
        )
}

// ── Round-trip properties ───────────────────────────────────────────────

proptest! {
    #[test]
    fn controller_data_roundtrip((data, colors) in arb_controller()) {
        let mut w = ByteWriter::new();
        data.serialize(&colors, &mut w).unwrap();
        let bytes = w.into_bytes();

        let (parsed, parsed_colors) = ControllerData::parse(&bytes).unwrap();
        prop_assert_eq!(data, parsed);
        prop_assert_eq!(colors, parsed_colors);
    }

    #[test]
    fn mode_data_roundtrip(mode in arb_mode()) {
        let mut w = ByteWriter::new();
        mode.serialize(&mut w).unwrap();
        let bytes = w.into_bytes();

        let mut r = ByteReader::new(&bytes);
        let parsed = ModeData::parse(&mut r).unwrap();
        prop_assert!(r.is_empty());
        prop_assert_eq!(mode, parsed);
    }

    #[test]
    fn zone_with_hostile_matrix_no_panic(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
        // ZoneData::parse routes into MatrixMap::parse_body whenever the
        // matrix length field is non-zero, so hostile matrix geometry is
        // covered through the public parser.
        let mut r = ByteReader::new(&bytes);
        let _ = ZoneData::parse(&mut r);
    }

    #[test]
    fn zone_data_roundtrip(zone in arb_zone()) {
        let mut w = ByteWriter::new();
        zone.serialize(&mut w).unwrap();
        let bytes = w.into_bytes();

        let mut r = ByteReader::new(&bytes);
        let parsed = ZoneData::parse(&mut r).unwrap();
        prop_assert!(r.is_empty());
        prop_assert_eq!(zone, parsed);
    }

    #[test]
    fn color_u32_roundtrip(color in arb_color()) {
        prop_assert_eq!(Color::from_u32(color.to_u32()), color);
    }

    #[test]
    fn color_hsv_roundtrip(color in arb_color()) {
        let (h, s, v) = color.to_hsv();
        let back = Color::from_hsv(h, s, v);
        // Allow ±1 per channel due to float rounding
        prop_assert!((back.r as i32 - color.r as i32).abs() <= 1);
        prop_assert!((back.g as i32 - color.g as i32).abs() <= 1);
        prop_assert!((back.b as i32 - color.b as i32).abs() <= 1);
    }

    #[test]
    fn color_hex_roundtrip(color in arb_color()) {
        let hex = color.to_hex();
        prop_assert_eq!(Color::from_hex(&hex), Some(color));
    }
}

// ── Hostile-input properties ─────────────────────────────────────────────
//
// "Zero panics on server data" — every parser must return Err (or Some)
// on arbitrary bytes, never panic, never loop forever. These run on every
// commit; a cargo-fuzz setup adds nothing a determined proptest can't
// already find at these input sizes.

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn header_parse_no_panic(bytes in any::<[u8; 16]>()) {
        let _ = openrgb_rs_helper::Header::parse(&bytes);
    }

    #[test]
    fn controller_data_parse_no_panic(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
        let mut r = ByteReader::new(&bytes);
        let _ = ControllerData::parse_body(&mut r);
    }

    #[test]
    fn controller_data_full_parse_no_panic(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
        // Exercises the data_size handling and the declared-boundary
        // trim on arbitrary input.
        let _ = ControllerData::parse(&bytes);
    }

    #[test]
    fn mode_data_parse_no_panic(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
        let mut r = ByteReader::new(&bytes);
        let _ = ModeData::parse(&mut r);
    }

    #[test]
    fn zone_data_parse_no_panic(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
        let mut r = ByteReader::new(&bytes);
        let _ = ZoneData::parse(&mut r);
    }

    #[test]
    fn segment_parse_no_panic(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
        let mut r = ByteReader::new(&bytes);
        let _ = ZoneSegment::parse(&mut r);
    }

    #[test]
    fn controller_list_parse_no_panic(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
        let _ = openrgb_rs_helper::ControllerList::parse(&bytes);
    }

    #[test]
    fn led_data_parse_no_panic(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
        let mut r = ByteReader::new(&bytes);
        let _ = LedData::parse(&mut r);
    }

    // ===== Extended generators =====
    // Property-based coverage for edge cases:
    // - Strings with internal NUL bytes (should fail at parse or serialize)
    // - Inverted min/max ranges with out-of-range current values
    // - MatrixMap at wire_size boundary 16381/16382

    #[test]
    fn matrix_map_wire_size_boundary(n in 16380u32..16385u32) {
        // wire_size() must return Ok(≤u16::MAX) for ≤16381 entries and Err for ≥16382.
        // 16381 entries: 8 + 4*16381 = 65532 ≤ 65535 (u16::MAX) → Ok
        // 16382 entries: 8 + 4*16382 = 65536 > u16::MAX → Err
        let height = 1;
        let width = n;
        let positions = vec![0u32; n as usize];
        let map = MatrixMap { height, width, positions };
        let result = map.wire_size();
        if n <= 16381 {
            prop_assert!(result.is_ok(), "n={n} should fit in u16");
        } else {
            prop_assert!(result.is_err(), "n={n} should overflow u16");
        }
    }

    #[test]
    fn string_with_internal_nul_rejected(s in "[a-z]{1,10}", pos in 0usize..10) {
        // The previous version wrote with write_string
        // (u16 length prefix) but read with read_string_u32 (u32 prefix)
        // and discarded the result — it verified nothing. Now the test
        // checks the real invariant: a string containing an
        // internal NUL must be *rejected* by both string writers, so the
        // parse/serialize asymmetry can never put an internal NUL on the
        // wire.
        let mut chars: Vec<char> = s.chars().collect();
        prop_assume!(!chars.is_empty());
        let insert_at = pos.min(chars.len());
        chars.insert(insert_at, '\0');
        let with_nul: String = chars.into_iter().collect();
        prop_assert!(with_nul.contains('\0'));

        // u16-prefix writer must reject internal NULs.
        let mut w = ByteWriter::new();
        prop_assert!(
            w.write_string(&with_nul).is_err(),
            "write_string must reject internal NUL"
        );

        // u32-prefix writer must reject internal NULs too.
        let mut w2 = ByteWriter::new();
        prop_assert!(
            w2.write_string_u32(&with_nul).is_err(),
            "write_string_u32 must reject internal NUL"
        );
    }

    #[test]
    fn inverted_range_value_membership(
        speed_min_raw in 1u32..100,
        speed_max_raw in 1u32..100,
        cur_speed in 1u32..200,
        brightness_min_raw in 1u32..100,
        brightness_max_raw in 1u32..100,
        cur_brightness in 1u32..200,
    ) {
        use openrgb_rs_helper::ProtocolError;
        // Ranges may be advertised inverted (min > max); values inside
        // either orientation are valid, mirroring the server's own
        // UpdateMode validation.
        let mode = ModeData {
            name: "test".into(),
            flags: 0,
            speed_min: speed_min_raw,
            speed_max: speed_max_raw,
            brightness_min: brightness_min_raw,
            brightness_max: brightness_max_raw,
            colors_min: 0,
            colors_max: 255,
            speed: cur_speed,
            brightness: cur_brightness,
            direction: 0,
            color_mode: ColorMode::None,
            colors: vec![],
        };

        let speed_in = if speed_min_raw <= speed_max_raw {
            speed_min_raw <= cur_speed && cur_speed <= speed_max_raw
        } else {
            speed_max_raw <= cur_speed && cur_speed <= speed_min_raw
        };
        let brightness_in = if brightness_min_raw <= brightness_max_raw {
            brightness_min_raw <= cur_brightness && cur_brightness <= brightness_max_raw
        } else {
            brightness_max_raw <= cur_brightness && cur_brightness <= brightness_min_raw
        };

        match mode.validate_ranges() {
            Ok(()) => {
                // Both values must be inside their (possibly inverted) ranges.
                prop_assert!(speed_in);
                prop_assert!(brightness_in);
            }
            Err(ProtocolError::OutOfRange { field, .. }) => {
                // The first failing check is reported.
                if speed_in {
                    prop_assert_eq!(field, "brightness");
                } else {
                    prop_assert_eq!(field, "speed");
                }
            }
            Err(_) => {} // Other errors acceptable
        }
    }
}
