//! Live integration tests against a running OpenRGB v6 server.
//!
//! All tests are `#[ignore]` so `cargo test` stays green without a server.
//! Run explicitly:
//!
//! ```bash
//! cargo test --test live -- --ignored --nocapture
//! ```
//!
//! Address defaults to `127.0.0.1:6742`; override with `OPENRGB_ADDR`.
//!
//! Tests that mutate controller state are serialized via a global async
//! mutex because they share the same controllers — set_leds in one test
//! would otherwise race with another. Most mutating tests save/restore
//! controller state. Read-only tests open their own connections and run
//! in parallel; the OpenRGB server tolerates multiple clients.
//!
//! The `live_visual_*` tests are for human eyeball verification: protocol
//! asserts can't tell whether RED actually looked red on the hardware or
//! whether a gradient ran the right way. They print what should be visible
//! and for how long — run with `--nocapture`, watch the LEDs, report.
//! Leave other RGB software (e.g. an OpenRGB GUI with an active effect)
//! idle while they run.

use std::collections::HashSet;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use openrgb_session::consts::server_flag;
use openrgb_session::session::{Client, SessionConfig};
use openrgb_session::{Color, ControllerData, DeviceId, Event};
use tokio::sync::Mutex;

// ── Test harness helpers ────────────────────────────────────────────────

static LIVE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn live_lock() -> &'static Mutex<()> {
    LIVE_LOCK.get_or_init(|| Mutex::new(()))
}

fn addr() -> String {
    std::env::var("OPENRGB_ADDR").unwrap_or_else(|_| "127.0.0.1:6742".to_string())
}

async fn connect() -> Client {
    // Mode-switch acks can occasionally exceed the 5s library default on
    // real hardware (observed on a GPU "Off" mode); live tests get
    // headroom so a slow-but-working server doesn't fail the run.
    let cfg = SessionConfig::new(addr()).with_request_timeout(Duration::from_secs(15));
    Client::connect_with(cfg).await.unwrap_or_else(|e| {
        panic!(
            "failed to connect to OpenRGB at {}: {e}\n\
                 Is `openrgb --server` running?",
            addr()
        )
    })
}

/// Fetch all controllers and return cloned data for convenience.
///
/// On healthy hardware every listed device must come back with a
/// descriptor — `refresh_device_ids` reports per-device failures
/// instead of erroring, so the assert below is what turns a partial
/// backfill into a loud test failure.
///
/// The colors come from the same snapshot as the descriptors: they
/// are live state kept in a separate map, and the tests need the
/// *pre-test* colors to restore afterwards.
async fn synced_devices(client: &Client) -> Vec<(DeviceId, Arc<ControllerData>, Arc<[Color]>)> {
    let report = client
        .refresh_device_ids()
        .await
        .expect("refresh_device_ids");
    assert!(
        report.failed.is_empty(),
        "refresh must leave every device id with a descriptor, failed: {:?}",
        report.failed
    );
    let snap = client.snapshot();
    let devices: Vec<(DeviceId, Arc<ControllerData>, Arc<[Color]>)> = snap
        .ids
        .iter()
        .filter_map(|id| {
            snap.controller(*id)
                .map(|d| (*id, d, snap.colors(*id).unwrap_or_default()))
        })
        .collect();
    devices
}

/// Restore a controller to its pre-test colors and active mode (best-effort).
async fn restore(client: &Client, id: DeviceId, data: &ControllerData, colors: &[Color]) {
    // Colors: only if we know the exact array length.
    if colors.len() == data.leds.len() && !data.leds.is_empty() {
        let _ = client.set_leds(id, colors).await;
    }
    // Active mode: only if index is valid.
    if data.active_mode >= 0 && (data.active_mode as usize) < data.modes.len() {
        let _ = client
            .set_mode(id, data.active_mode, &data.modes[data.active_mode as usize])
            .await;
    }
}

/// Point every zone at the device-level mode (`UpdateZoneMode(-1)`).
///
/// A zone that has its own active mode selected silently wins over
/// device-wide modes and writes on some controllers, so visual tests reset
/// zones first — otherwise what the test sends may never reach the
/// hardware. The mode payload is ignored by servers for `mode_idx = -1`;
/// any valid descriptor will do. Returns the previous per-zone active
/// modes for [`restore_zone_modes`].
async fn zones_follow_device(client: &Client, id: DeviceId, data: &ControllerData) -> Vec<i32> {
    let mut snapshot = Vec::with_capacity(data.zones.len());
    for (z, zone) in data.zones.iter().enumerate() {
        snapshot.push(zone.active_mode);
        if let Some(m) = data.modes.first() {
            let _ = client.set_zone_mode(id, z as i32, -1, m).await;
        }
    }
    snapshot
}

/// Restore the per-zone active modes captured by [`zones_follow_device`]
/// (best-effort, like [`restore`]).
async fn restore_zone_modes(
    client: &Client,
    id: DeviceId,
    data: &ControllerData,
    snapshot: &[i32],
) {
    for (z, zone) in data.zones.iter().enumerate() {
        let Some(&mode_idx) = snapshot.get(z) else {
            continue;
        };
        if mode_idx >= 0 && (mode_idx as usize) < zone.modes.len() {
            let _ = client
                .set_zone_mode(id, z as i32, mode_idx, &zone.modes[mode_idx as usize])
                .await;
        }
    }
}

/// HSV → RGB; `hue` in degrees `[0, 360)`. Keeps gradient/rainbow
/// generation dependency-free in the visual tests.
fn hsv(hue: f32, saturation: f32, value: f32) -> Color {
    let c = value * saturation;
    let hp = (hue % 360.0) / 60.0;
    let x = c * (1.0 - ((hp % 2.0) - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = value - c;
    Color::new(
        ((r + m) * 255.0).round() as u8,
        ((g + m) * 255.0).round() as u8,
        ((b + m) * 255.0).round() as u8,
    )
}

/// Outcome of waiting for the server's LED echo after a write.
enum Readback {
    /// Cache converged to the sent colors.
    Matched,
    /// An echo arrived but carries different colors — a payload/layout
    /// bug (or another client wrote in the meantime).
    Mismatched(Vec<Color>),
    /// Nothing arrived within the timeout — the device may not echo colors.
    NoEcho,
}

/// Polls the cached colors until they match `expected` or `timeout`
/// elapses. The server echoes LED writes via SignalUpdate(UPDATELEDS),
/// which the actor applies to the color map — so this verifies the
/// echo path end-to-end without extra wire traffic.
async fn readback(
    client: &Client,
    id: DeviceId,
    expected: &[Color],
    timeout: Duration,
) -> Readback {
    let before = client
        .snapshot()
        .colors(id)
        .map(|c| c.to_vec())
        .unwrap_or_default();
    let deadline = tokio::time::Instant::now() + timeout;
    let mut saw_change = false;
    loop {
        let colors = client
            .snapshot()
            .colors(id)
            .map(|c| c.to_vec())
            .unwrap_or_default();
        if colors == expected {
            return Readback::Matched;
        }
        if colors != before {
            saw_change = true;
        }
        if tokio::time::Instant::now() >= deadline {
            return if saw_change {
                Readback::Mismatched(colors)
            } else {
                Readback::NoEcho
            };
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

// ── Tests ───────────────────────────────────────────────────────────────

#[tokio::test]
#[ignore = "requires live OpenRGB server"]
async fn live_connect_and_device_ids_unique() {
    // Read-only: no lock needed.
    let client = connect().await;

    let ids = client.device_ids();
    let unique: HashSet<_> = ids.iter().copied().collect();
    assert_eq!(
        unique.len(),
        ids.len(),
        "server returned duplicate device IDs"
    );

    println!("live: connected, {} controller(s)", ids.len());
}

#[tokio::test]
#[ignore = "requires live OpenRGB server"]
async fn live_server_flags_and_local_status() {
    // Read-only: no lock needed.
    let client = connect().await;

    let flags = client.server_flags();
    assert!(
        flags & server_flag::SUPPORTS_RGBCONTROLLER != 0,
        "server did not advertise SUPPORTS_RGBCONTROLLER (flags = {flags:#x})"
    );

    println!(
        "live: server_flags = {flags:#x}, local_client = {}",
        client.is_local_client()
    );
}

#[tokio::test]
#[ignore = "requires live OpenRGB server"]
async fn live_sync_controllers_and_find() {
    // Read-only: no lock needed.
    let client = connect().await;
    let devices = synced_devices(&client).await;

    assert_eq!(
        devices.len(),
        client.device_ids().len(),
        "cache size does not match device_ids()"
    );

    if let Some((id, data, _colors)) = devices.first() {
        assert!(!data.name.is_empty(), "controller has empty name");

        let found = client.find_by_name(&data.name).await.unwrap();
        assert_eq!(found, Some(*id), "find_by_name({:?}) failed", data.name);

        if !data.serial.is_empty() {
            let found = client.find_by_serial(&data.serial).await.unwrap();
            assert_eq!(found, Some(*id), "find_by_serial({:?}) failed", data.serial);
        }

        let by_type = client.find_by_type(data.device_type).await.unwrap();
        assert!(
            by_type.contains(id),
            "find_by_type({}) missed {:?}",
            data.device_type,
            id
        );

        println!(
            "live: {id:?} {} ({} LEDs, {} modes, {} zones, type={})",
            data.name,
            data.leds.len(),
            data.modes.len(),
            data.zones.len(),
            data.device_type
        );
    } else {
        println!("live: no controllers on server — search checks skipped");
    }
}

#[tokio::test]
#[ignore = "requires live OpenRGB server"]
async fn live_set_leds_and_restore() {
    let _g = live_lock().lock().await;
    let client = connect().await;
    let devices = synced_devices(&client).await;

    let Some((id, data, colors)) = devices.into_iter().find(|(_, d, _)| !d.leds.is_empty()) else {
        println!("live: no controller with LEDs — skipped");
        return;
    };

    client.set_custom_mode(id).await.unwrap();
    let reds = vec![Color::RED; data.leds.len()];
    client.set_leds(id, &reds).await.unwrap();

    // Readback: the server echoes the write and the cache must converge
    // to the sent colors. A mismatch means colors landed differently than
    // sent — a payload/layout bug worth failing on.
    match readback(&client, id, &reds, Duration::from_secs(2)).await {
        Readback::Matched => {}
        Readback::Mismatched(got) => {
            let first = reds.iter().zip(got.iter()).position(|(a, b)| a != b);
            panic!(
                "readback mismatch on {id:?}: sent {} colors, cache has {} (first diff at index {:?})",
                reds.len(),
                got.len(),
                first
            );
        }
        Readback::NoEcho => println!("live: no LED echo within 2s — device may not echo colors"),
    }

    restore(&client, id, &data, &colors).await;
    println!(
        "live: set_leds on {id:?} ({} LEDs) + restore OK",
        data.leds.len()
    );
}

#[tokio::test]
#[ignore = "requires live OpenRGB server"]
async fn live_set_zone_leds_and_single_led() {
    let _g = live_lock().lock().await;
    let client = connect().await;
    let devices = synced_devices(&client).await;

    // Zone update
    if let Some((id, data, orig_colors)) = devices
        .iter()
        .find(|(_, d, _)| d.zones.iter().any(|z| z.leds_count > 0))
    {
        let zone_idx = data.zones.iter().position(|z| z.leds_count > 0).unwrap() as i32;
        let count = data.zones[zone_idx as usize].leds_count as usize;
        let colors = vec![Color::BLUE; count];

        client.set_custom_mode(*id).await.unwrap();
        client.set_zone_leds(*id, zone_idx, &colors).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        restore(&client, *id, data, orig_colors).await;
        println!("live: set_zone_leds on {id:?} zone {zone_idx} ({count} LEDs) OK");
    } else {
        println!("live: no controller with non-empty zone — set_zone_leds skipped");
    }

    // Single LED update
    if let Some((id, data, colors)) = devices.into_iter().find(|(_, d, _)| !d.leds.is_empty()) {
        client.set_custom_mode(id).await.unwrap();
        client.set_led(id, 0, Color::CYAN).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        restore(&client, id, &data, &colors).await;
        println!("live: set_led(0) on {id:?} OK");
    }
}

#[tokio::test]
#[ignore = "requires live OpenRGB server"]
async fn live_mode_roundtrip() {
    let _g = live_lock().lock().await;
    let client = connect().await;
    let devices = synced_devices(&client).await;

    let Some((id, data, _colors)) = devices.into_iter().find(|(_, d, _)| d.modes.len() >= 2) else {
        println!("live: no controller with 2+ modes — skipped");
        return;
    };

    let original = if data.active_mode >= 0 && (data.active_mode as usize) < data.modes.len() {
        data.active_mode as usize
    } else {
        0
    };
    let target = (original + 1) % data.modes.len();

    client
        .set_mode(id, target as i32, &data.modes[target])
        .await
        .unwrap();

    // Wait for server to report new active_mode.
    let mut changed = false;
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let fresh = client.controller_data(id).await.unwrap();
        if fresh.active_mode == target as i32 {
            changed = true;
            break;
        }
    }
    assert!(
        changed,
        "set_mode({}) did not update active_mode within 1s",
        target
    );

    client
        .set_mode(id, original as i32, &data.modes[original])
        .await
        .unwrap();
    println!("live: mode roundtrip on {id:?}: {original} -> {target} -> {original}");
}

#[tokio::test]
#[ignore = "requires live OpenRGB server"]
async fn live_profile_roundtrip() {
    let _g = live_lock().lock().await;
    let client = connect().await;

    if !client.is_local_client() {
        println!("live: not a local client — profile test skipped");
        return;
    }
    if client.server_flags() & server_flag::SUPPORTS_PROFILEMANAGER == 0 {
        println!("live: server doesn't support ProfileManager — skipped");
        return;
    }

    let name = format!(
        "openrgb_session_live_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );

    // Save
    client.save_profile(&name).await.unwrap();

    let mut saved = false;
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let list = client.profile_list().await.unwrap();
        if list.iter().any(|n| n == &name) {
            saved = true;
            break;
        }
    }
    assert!(saved, "profile {name:?} not in list after save");

    // Download
    let json = client.download_profile(&name).await.unwrap();
    assert!(!json.is_empty(), "downloaded profile JSON is empty");

    // Delete
    client.delete_profile(&name).await.unwrap();
    let mut removed = false;
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let list = client.profile_list().await.unwrap();
        if !list.iter().any(|n| n == &name) {
            removed = true;
            break;
        }
    }
    if !removed {
        let _ = client.delete_profile(&name).await;
        panic!("profile {name:?} still in list after delete");
    }

    println!("live: profile save/download/delete OK ({name})");
}

#[tokio::test]
#[ignore = "requires live OpenRGB server"]
async fn live_log_manager_roundtrip() {
    let _g = live_lock().lock().await;
    let client = connect().await;

    if client.server_flags() & server_flag::SUPPORTS_LOGMANAGER == 0 {
        println!("live: server doesn't support LogManager — skipped");
        return;
    }

    let level = client.get_log_level().await.unwrap();
    client.set_log_level(level).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let level2 = client.get_log_level().await.unwrap();
    assert_eq!(level, level2, "log level did not roundtrip");

    println!("live: log level roundtrip OK (level = {level})");
}

#[tokio::test]
#[ignore = "requires live OpenRGB server"]
async fn live_plugin_list() {
    // Read-only: no lock needed.
    let client = connect().await;

    if client.server_flags() & server_flag::SUPPORTS_PLUGINMANAGER == 0 {
        println!("live: server doesn't support PluginManager — skipped");
        return;
    }

    let plugins = client.plugin_list().await.unwrap();
    println!("live: {} plugin(s)", plugins.len());
    for p in &plugins {
        println!(
            "  - {} v{} (index {}, protocol {})",
            p.name, p.version, p.index, p.protocol_version
        );
    }
}

#[tokio::test]
#[ignore = "requires live OpenRGB server"]
async fn live_device_info_queries() {
    // Read-only: no lock needed.
    let client = connect().await;

    if client.server_flags() & server_flag::SUPPORTS_DEVICE_INFO == 0 {
        println!("live: server doesn't support device info queries — skipped");
        return;
    }

    let i2c = client.i2c_bus_info().await.unwrap();
    let i2c_count = i2c.count;
    let hid = client.hid_device_info().await.unwrap();
    let usb = client.usb_device_info().await.unwrap();
    let serial = client.serial_ports().await.unwrap();
    let usb_serial = client.usb_serial_ports().await.unwrap();

    println!(
        "live: i2c buses={i2c_count}, hid={}, usb={}, serial={}, usb-serial={}",
        hid.len(),
        usb.len(),
        serial.len(),
        usb_serial.len()
    );
}

#[tokio::test]
#[ignore = "requires live OpenRGB server"]
async fn live_reconnect_preserves_device_list() {
    let _g = live_lock().lock().await;
    let client = connect().await;

    let before = client.device_ids().to_vec();
    client.reconnect().await.unwrap();
    let after = client.device_ids().to_vec();

    assert_eq!(before, after, "device list changed across reconnect");

    println!("live: reconnect OK ({} device(s))", after.len());
}

#[tokio::test]
#[ignore = "requires live OpenRGB server"]
async fn live_resync_fingerprints_stable() {
    let _g = live_lock().lock().await;
    let client = connect().await;
    client.refresh_device_ids().await.unwrap();

    let before: Vec<(DeviceId, openrgb_session::fingerprint::DeviceFingerprint)> = {
        let snap = client.snapshot();
        snap.ids
            .iter()
            .filter_map(|id| snap.controller(*id).map(|d| (*id, d.fingerprint())))
            .collect()
    };

    if before.is_empty() {
        println!("live: no controllers — skipping");
        return;
    }

    println!(
        "live: {} device(s) before rescan: {:?}",
        before.len(),
        before.iter().map(|(_, fp)| fp.as_str()).collect::<Vec<_>>()
    );

    // Trigger rescan and wait for completion. Subscribe *before* the
    // rescan: the command is fire-and-forget, detection events can start
    // firing the instant it is processed, and the broadcast channel
    // doesn't replay.
    let mut stream = client.event_stream();
    client.rescan_devices().await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let mut complete = false;
    while tokio::time::Instant::now() < deadline && !complete {
        let ev = tokio::select! {
            ev = stream.next() => ev,
            _ = tokio::time::sleep(Duration::from_millis(500)) => continue,
        };
        match ev {
            Ok(Event::DetectionComplete) => complete = true,
            Ok(_) => {}
            Err(_) => {
                println!("live: event channel closed");
                break;
            }
        }
    }
    if !complete {
        println!("live: detection did not complete in 30s — skipping assertions");
        return;
    }

    // Resync and diff.
    let changes = client.resync().await.unwrap();

    let after: Vec<(DeviceId, openrgb_session::fingerprint::DeviceFingerprint)> = {
        let snap = client.snapshot();
        snap.ids
            .iter()
            .filter_map(|id| snap.controller(*id).map(|d| (*id, d.fingerprint())))
            .collect()
    };

    let before_fps: HashSet<_> = before.iter().map(|(_, fp)| fp.clone()).collect();
    let after_fps: HashSet<_> = after.iter().map(|(_, fp)| fp.clone()).collect();
    assert_eq!(
        before_fps, after_fps,
        "fingerprint set changed across rescan"
    );

    println!(
        "live: {} fingerprint(s) stable across rescan; changes: added={} removed={} id_changed={} unchanged={}",
        after.len(),
        changes.added.len(),
        changes.removed.len(),
        changes.id_changed.len(),
        changes.unchanged.len(),
    );
    for (fp, old, new) in &changes.id_changed {
        println!("  id_changed: {fp} {old:?} -> {new:?}");
    }

    // Also verify find_by_fingerprint works after the rescan.
    if let Some((_, fp)) = after.first() {
        let found = client.find_by_fingerprint(fp).await;
        assert!(
            found.is_ok(),
            "find_by_fingerprint({}) failed after resync: {found:?}",
            fp.as_str()
        );
    }
}

#[tokio::test]
#[ignore = "requires live OpenRGB server"]
async fn live_settings_manager_roundtrip() {
    let _g = live_lock().lock().await;
    let client = connect().await;

    if client.server_flags() & server_flag::SUPPORTS_SETTINGSMANAGER == 0 {
        println!("live: server doesn't support SettingsManager — skipped");
        return;
    }

    // Root schema with empty key should list sections.
    let root_schema = client.get_settings_schema("").await.unwrap();
    assert_ne!(root_schema, "null", "root settings schema is null");
    assert!(!root_schema.is_empty(), "root settings schema is empty");
    assert!(
        root_schema.contains("Server") || root_schema.contains("LogManager"),
        "root schema doesn't look like a section list: {:.200}",
        root_schema
    );

    // Section-level schema.
    let server_schema = client.get_settings_schema("Server").await.unwrap();
    assert_ne!(server_schema, "null", "Server section schema is null");
    assert!(!server_schema.is_empty());

    // The writable-sections helper reads the root schema; Server must
    // come back unwritable (it holds default_host/default_port and is
    // registered local-only — network writes to it are silently
    // dropped). If this ever flips, the library docs need updating.
    #[cfg(feature = "serde")]
    {
        let writable = client.network_writable_sections().await.unwrap();
        println!("live: network-writable sections: {writable:?}");
        assert!(!writable.is_empty(), "writable-sections map is empty");
        if let Some(server) = writable.get("Server") {
            assert!(!server, "Server section is reported writable");
        }
    }

    // Reading a section may return "null" if no override was saved — that's valid.
    let server_val = client.get_settings("Server").await.unwrap();
    println!(
        "live: Server schema={} bytes, Server value={} bytes ({:?})",
        server_schema.len(),
        server_val.len(),
        server_val.chars().take(40).collect::<String>()
    );

    if client.is_local_client() {
        // Safe no-op merge + save.
        client.modify_settings("{}").await.unwrap();
        client.save_settings().await.unwrap();
        println!("live: modify_settings({{}}) + save_settings OK");
    } else {
        println!("live: not local client — modify/save skipped");
    }
}

// ── Visual tests ────────────────────────────────────────────────────────
//
// These exist for human eyeball verification: protocol asserts can't tell
// whether RED actually looked red on the hardware, whether a gradient ran
// in the right direction, or whether zone colors landed on the right
// connector. Each test prints what should be visible and when; run with
// `--nocapture`, watch the LEDs, and report what you see.
//
//   cargo test --test live live_visual -- --ignored --nocapture --test-threads=1

#[tokio::test]
#[ignore = "requires live OpenRGB server"]
async fn live_visual_colors() {
    let _g = live_lock().lock().await;
    let client = connect().await;
    let devices = synced_devices(&client).await;

    let palette = [
        ("RED", Color::RED),
        ("GREEN", Color::GREEN),
        ("BLUE", Color::BLUE),
        ("WHITE", Color::WHITE),
        ("OFF", Color::BLACK),
    ];

    let mut any = false;
    for (id, data, colors) in &devices {
        if data.leds.is_empty() {
            continue;
        }
        any = true;
        let zone_snapshot = zones_follow_device(&client, *id, data).await;
        client.set_custom_mode(*id).await.unwrap();
        println!(
            "\n=== live_visual_colors: {} ({} LEDs) ===",
            data.name,
            data.leds.len()
        );
        for (name, color) in palette {
            client
                .set_leds(*id, &vec![color; data.leds.len()])
                .await
                .unwrap();
            println!("  {name} for 3s — every LED should be solid {name}");
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
        restore(&client, *id, data, colors).await;
        restore_zone_modes(&client, *id, data, &zone_snapshot).await;
    }
    if !any {
        println!("live: no controller with LEDs — skipped");
    } else {
        println!(
            "live_visual_colors: done — did each color look like its name (RGB channel order OK)?"
        );
    }
}

#[tokio::test]
#[ignore = "requires live OpenRGB server"]
async fn live_visual_gradient() {
    let _g = live_lock().lock().await;
    let client = connect().await;
    let devices = synced_devices(&client).await;

    for (id, data, colors) in &devices {
        let n = data.leds.len();
        if n < 8 {
            println!(
                "live_visual_gradient: {} has {n} LEDs (< 8) — skipped",
                data.name
            );
            continue;
        }
        let zone_snapshot = zones_follow_device(&client, *id, data).await;
        client.set_custom_mode(*id).await.unwrap();
        println!("\n=== live_visual_gradient: {} ({n} LEDs) ===", data.name);

        // Pass 1: LED index 0 = red, last index = magenta.
        let forward: Vec<Color> = (0..n)
            .map(|i| hsv(300.0 * i as f32 / (n - 1) as f32, 1.0, 1.0))
            .collect();
        client.set_leds(*id, &forward).await.unwrap();
        println!("  pass 1/2 (10s): rainbow red → magenta in LED index order.");
        println!("  which physical end shows RED? that end is LED index 0.");
        tokio::time::sleep(Duration::from_secs(10)).await;

        // Pass 2: mirrored — the spectrum must visibly run the other way.
        let backward: Vec<Color> = forward.iter().rev().copied().collect();
        client.set_leds(*id, &backward).await.unwrap();
        println!("  pass 2/2 (10s): mirrored — colors must run to the opposite end.");
        tokio::time::sleep(Duration::from_secs(10)).await;

        restore(&client, *id, data, colors).await;
        restore_zone_modes(&client, *id, data, &zone_snapshot).await;
    }
    println!("live_visual_gradient: done — did the gradient direction flip between passes?");
}

#[tokio::test]
#[ignore = "requires live OpenRGB server"]
async fn live_visual_zones() {
    let _g = live_lock().lock().await;
    let client = connect().await;
    let devices = synced_devices(&client).await;

    let palette = [
        ("RED", Color::RED),
        ("GREEN", Color::GREEN),
        ("BLUE", Color::BLUE),
        ("YELLOW", Color::YELLOW),
        ("MAGENTA", Color::MAGENTA),
        ("CYAN", Color::CYAN),
        ("ORANGE", Color::ORANGE),
        ("WHITE", Color::WHITE),
    ];

    let mut any = false;
    for (id, data, colors) in &devices {
        let zones: Vec<(usize, u32, &str)> = data
            .zones
            .iter()
            .enumerate()
            .filter(|(_, z)| z.leds_count > 0)
            .map(|(i, z)| (i, z.leds_count, z.name.as_str()))
            .collect();
        if zones.is_empty() {
            continue;
        }
        any = true;
        let zone_snapshot = zones_follow_device(&client, *id, data).await;
        client.set_custom_mode(*id).await.unwrap();
        println!("\n=== live_visual_zones: {} ===", data.name);
        for (k, (zidx, count, zname)) in zones.iter().enumerate() {
            let (name, color) = palette[k % palette.len()];
            client
                .set_zone_leds(*id, *zidx as i32, &vec![color; *count as usize])
                .await
                .unwrap();
            println!("  zone[{zidx}] {zname:?} ({count} LEDs) = {name}");
        }
        println!("  holding 10s — each zone one solid color, no bleed into neighbors");
        tokio::time::sleep(Duration::from_secs(10)).await;
        restore(&client, *id, data, colors).await;
        restore_zone_modes(&client, *id, data, &zone_snapshot).await;
    }
    if !any {
        println!("live: no controller with zones — skipped");
    } else {
        println!("live_visual_zones: done — did every zone land on the right connector?");
    }
}

#[tokio::test]
#[ignore = "requires live OpenRGB server"]
async fn live_visual_modes() {
    let _g = live_lock().lock().await;
    let client = connect().await;
    let devices = synced_devices(&client).await;

    for (id, data, colors) in &devices {
        if data.modes.len() < 2 {
            continue;
        }
        let zone_snapshot = zones_follow_device(&client, *id, data).await;
        println!(
            "\n=== live_visual_modes: {} ({} modes, 6s each) ===",
            data.name,
            data.modes.len()
        );
        for (i, mode) in data.modes.iter().enumerate() {
            client.set_mode(*id, i as i32, mode).await.unwrap();
            println!("  mode[{i}] {:?} — watch for 6s", mode.name);
            tokio::time::sleep(Duration::from_secs(6)).await;
        }
        restore(&client, *id, data, colors).await;
        restore_zone_modes(&client, *id, data, &zone_snapshot).await;
    }
    println!("live_visual_modes: done — did every mode actually run on the hardware?");
}

#[tokio::test]
#[ignore = "requires live OpenRGB server"]
async fn live_visual_fps_stress() {
    let _g = live_lock().lock().await;
    let client = connect().await;
    let devices = synced_devices(&client).await;

    let Some((id, data, colors)) = devices.iter().max_by_key(|(_, d, _)| d.leds.len()) else {
        println!("live: no devices — skipped");
        return;
    };
    let n = data.leds.len();
    if n == 0 {
        println!("live: no controller with LEDs — skipped");
        return;
    }

    let zone_snapshot = zones_follow_device(&client, *id, data).await;
    client.set_custom_mode(*id).await.unwrap();
    println!(
        "\n=== live_visual_fps_stress: {} ({n} LEDs, ~60 FPS for ~6s) ===",
        data.name
    );
    println!("  a rainbow should sweep continuously; note any stutter or freeze");

    const FRAMES: u32 = 360;
    let start = tokio::time::Instant::now();
    let mut last: Vec<Color> = Vec::with_capacity(n);
    for f in 0..FRAMES {
        last = (0..n)
            .map(|i| {
                hsv(
                    (360.0 * i as f32 / n as f32 + f as f32 * 4.0) % 360.0,
                    1.0,
                    1.0,
                )
            })
            .collect();
        client.set_leds(*id, &last).await.unwrap();
        tokio::time::sleep(Duration::from_millis(16)).await;
    }
    let elapsed = start.elapsed().as_secs_f32();
    let stats = client.stats();
    println!(
        "  sent {FRAMES} frames in {elapsed:.1}s (~{:.0} FPS), coalesced={}, bytes_tx={}",
        FRAMES as f32 / elapsed,
        stats.frames_coalesced,
        stats.bytes_tx
    );

    // The server echoes writes via SignalUpdate(UPDATELEDS); the cache must
    // converge to the final frame. Devices that never echo are tolerated.
    match readback(&client, *id, &last, Duration::from_secs(3)).await {
        Readback::Matched => println!("  readback OK — cache matches the final frame"),
        Readback::Mismatched(got) => {
            let first = last.iter().zip(got.iter()).position(|(a, b)| a != b);
            panic!(
                "readback mismatch after stress: {FRAMES} frames sent, cache differs from the final frame (first diff at index {:?}) — or another client wrote in the meantime",
                first
            );
        }
        Readback::NoEcho => {
            println!("  no LED echo within 3s — device may not echo colors; readback skipped")
        }
    }

    restore(&client, *id, data, colors).await;
    restore_zone_modes(&client, *id, data, &zone_snapshot).await;
    println!("live_visual_fps_stress: done — was the sweep smooth?");
}
