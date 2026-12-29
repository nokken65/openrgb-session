//! Criterion benchmarks for the protocol layer (audit v3 §5.3).
//!
//! Covers the two hot paths called per frame:
//! - parsing a medium-size `ControllerData` (the refresh/resync path),
//! - serializing `UpdateLeds` for 500 LEDs (the `set_all_leds` path).
//!
//! Run with `cargo bench`; CI only *compiles* them (via `--all-targets`).
//! No feature gates needed — the sample controller is built by hand.

use criterion::{criterion_group, criterion_main, Criterion};
use openrgb_rs_helper::protocol::{ByteReader, ByteWriter};
use openrgb_rs_helper::{
    Color, ColorMode, ControllerData, LedData, ModeData, UpdateLeds, ZoneData, ZoneType,
};
use std::hint::black_box;

/// A hand-built "average" controller: one mode, one linear zone, 300 named
/// LEDs, 300 colors. Roughly the size of a real keyboard/DRAM stick.
fn sample_controller(led_count: usize) -> ControllerData {
    ControllerData {
        device_type: 5,
        name: "Bench Keyboard".into(),
        vendor: "Bench".into(),
        description: "Benchmark controller".into(),
        version: "1.0".into(),
        serial: String::new(),
        location: String::new(),
        active_mode: 0,
        modes: vec![ModeData {
            name: "Static".into(),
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
            name: "Zone".into(),
            zone_type: ZoneType::Linear,
            leds_min: led_count as u32,
            leds_max: led_count as u32,
            leds_count: led_count as u32,
            matrix: None,
            segments: vec![],
            flags: 0,
            active_mode: -1,
            modes: vec![],
            display_name: String::new(),
        }],
        leds: (0..led_count)
            .map(|i| LedData {
                name: format!("LED {i}"),
            })
            .collect(),
        colors: vec![Color::new(10, 20, 30); led_count],
        led_display_names: vec![],
        flags: 0,
        display_name: String::new(),
        configuration: String::new(),
    }
}

fn bench_parse_controller_data(c: &mut Criterion) {
    let data = sample_controller(300);
    let mut w = ByteWriter::new();
    data.serialize(&mut w).unwrap();
    let bytes = w.into_bytes();

    c.bench_function("parse/controller_data_300leds", |b| {
        b.iter(|| {
            let mut r = ByteReader::new(black_box(&bytes));
            let parsed = ControllerData::parse(&mut r).unwrap();
            black_box(parsed)
        })
    });
}

fn bench_serialize_update_leds(c: &mut Criterion) {
    let colors: Vec<Color> = (0..500u32).map(|i| Color::new(i as u8, 0, 0)).collect();

    c.bench_function("serialize/update_leds_500", |b| {
        b.iter(|| {
            let leds = UpdateLeds::new(black_box(colors.clone()));
            let mut w = ByteWriter::with_capacity(2048);
            leds.serialize(&mut w).unwrap();
            black_box(w.into_bytes())
        })
    });
}

criterion_group!(
    benches,
    bench_parse_controller_data,
    bench_serialize_update_leds
);
criterion_main!(benches);
