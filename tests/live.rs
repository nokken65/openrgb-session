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

use std::collections::HashSet;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use openrgb_rs_helper::consts::server_flag;
use openrgb_rs_helper::session::{Client, SessionConfig};
use openrgb_rs_helper::{Color, ControllerData, DeviceId, Event};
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
    Client::connect_with(SessionConfig {
        addr: addr().into(),
        ..Default::default()
    })
    .await
    .unwrap_or_else(|e| {
        panic!(
            "failed to connect to OpenRGB at {}: {e}\n\
             Is `openrgb --server` running?",
            addr()
        )
    })
}

/// Fetch all controllers and return cloned data for convenience.
///
/// T2: after the C6 fix (`refresh_device_ids` guarantees *usable* state —
/// ids **and** their descriptors), every id must have a cached descriptor;
/// a missing one means the guarantee regressed.
async fn synced_devices(client: &Client) -> Vec<(DeviceId, Arc<ControllerData>)> {
    client
        .refresh_device_ids()
        .await
        .expect("refresh_device_ids");
    let snap = client.snapshot().await;
    let devices: Vec<(DeviceId, Arc<ControllerData>)> = snap
        .ids
        .iter()
        .filter_map(|id| snap.controller(*id).map(|d| (*id, d)))
        .collect();
    assert_eq!(
        devices.len(),
        snap.ids.len(),
        "refresh must leave every device id with a descriptor"
    );
    devices
}

/// Restore a controller to its pre-test colors and active mode (best-effort).
async fn restore(client: &Client, id: DeviceId, data: &ControllerData) {
    // Colors: only if we know the exact array length.
    if data.colors.len() == data.leds.len() && !data.leds.is_empty() {
        let _ = client.set_leds(id, &data.colors).await;
    }
    // Active mode: only if index is valid.
    if data.active_mode >= 0 && (data.active_mode as usize) < data.modes.len() {
        let _ = client
            .set_mode(id, data.active_mode, &data.modes[data.active_mode as usize])
            .await;
    }
}

// ── Tests ───────────────────────────────────────────────────────────────

#[tokio::test]
#[ignore = "requires live OpenRGB server"]
async fn live_connect_and_device_ids_unique() {
    // Read-only: no lock needed.
    let client = connect().await;

    let ids = client.device_ids().await;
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

    let flags = client.server_flags().await;
    assert!(
        flags & server_flag::SUPPORTS_RGBCONTROLLER != 0,
        "server did not advertise SUPPORTS_RGBCONTROLLER (flags = {flags:#x})"
    );

    println!(
        "live: server_flags = {flags:#x}, local_client = {}",
        client.is_local_client().await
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
        client.device_ids().await.len(),
        "cache size does not match device_ids()"
    );

    if let Some((id, data)) = devices.first() {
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

    let Some((id, data)) = devices.into_iter().find(|(_, d)| !d.leds.is_empty()) else {
        println!("live: no controller with LEDs — skipped");
        return;
    };

    client.set_custom_mode(id).await.unwrap();
    let reds = vec![Color::RED; data.leds.len()];
    client.set_leds(id, &reds).await.unwrap();

    tokio::time::sleep(Duration::from_millis(100)).await;

    restore(&client, id, &data).await;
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
    if let Some((id, data)) = devices
        .iter()
        .find(|(_, d)| d.zones.iter().any(|z| z.leds_count > 0))
    {
        let zone_idx = data.zones.iter().position(|z| z.leds_count > 0).unwrap() as i32;
        let count = data.zones[zone_idx as usize].leds_count as usize;
        let colors = vec![Color::BLUE; count];

        client.set_custom_mode(*id).await.unwrap();
        client.set_zone_leds(*id, zone_idx, &colors).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        restore(&client, *id, data).await;
        println!("live: set_zone_leds on {id:?} zone {zone_idx} ({count} LEDs) OK");
    } else {
        println!("live: no controller with non-empty zone — set_zone_leds skipped");
    }

    // Single LED update
    if let Some((id, data)) = devices.into_iter().find(|(_, d)| !d.leds.is_empty()) {
        client.set_custom_mode(id).await.unwrap();
        client.set_led(id, 0, Color::CYAN).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        restore(&client, id, &data).await;
        println!("live: set_led(0) on {id:?} OK");
    }
}

#[tokio::test]
#[ignore = "requires live OpenRGB server"]
async fn live_mode_roundtrip() {
    let _g = live_lock().lock().await;
    let client = connect().await;
    let devices = synced_devices(&client).await;

    let Some((id, data)) = devices.into_iter().find(|(_, d)| d.modes.len() >= 2) else {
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

    if !client.is_local_client().await {
        println!("live: not a local client — profile test skipped");
        return;
    }
    if client.server_flags().await & server_flag::SUPPORTS_PROFILEMANAGER == 0 {
        println!("live: server doesn't support ProfileManager — skipped");
        return;
    }

    let name = format!(
        "openrgb_rs_helper_live_{}_{}",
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

    if client.server_flags().await & server_flag::SUPPORTS_LOGMANAGER == 0 {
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

    if client.server_flags().await & server_flag::SUPPORTS_PLUGINMANAGER == 0 {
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

    if client.server_flags().await & server_flag::SUPPORTS_DEVICE_INFO == 0 {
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

    let before = client.device_ids().await.to_vec();
    client.reconnect().await.unwrap();
    let after = client.device_ids().await.to_vec();

    assert_eq!(before, after, "device list changed across reconnect");

    println!("live: reconnect OK ({} device(s))", after.len());
}

#[tokio::test]
#[ignore = "requires live OpenRGB server"]
async fn live_resync_fingerprints_stable() {
    let _g = live_lock().lock().await;
    let client = connect().await;
    client.refresh_device_ids().await.unwrap();

    let before: Vec<(DeviceId, openrgb_rs_helper::fingerprint::DeviceFingerprint)> = {
        let snap = client.snapshot().await;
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

    // Trigger rescan and wait for completion.
    client.rescan_devices().await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let mut rx = client.subscribe();
    let mut complete = false;
    while tokio::time::Instant::now() < deadline && !complete {
        let ev = tokio::select! {
            ev = rx.recv() => ev,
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

    let after: Vec<(DeviceId, openrgb_rs_helper::fingerprint::DeviceFingerprint)> = {
        let snap = client.snapshot().await;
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

    if client.server_flags().await & server_flag::SUPPORTS_SETTINGSMANAGER == 0 {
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

    // Reading a section may return "null" if no override was saved — that's valid.
    let server_val = client.get_settings("Server").await.unwrap();
    println!(
        "live: Server schema={} bytes, Server value={} bytes ({:?})",
        server_schema.len(),
        server_val.len(),
        server_val.chars().take(40).collect::<String>()
    );

    if client.is_local_client().await {
        // Safe no-op merge + save.
        client.modify_settings("{}").await.unwrap();
        client.save_settings().await.unwrap();
        println!("live: modify_settings({{}}) + save_settings OK");
    } else {
        println!("live: not local client — modify/save skipped");
    }
}
