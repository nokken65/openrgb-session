This file is a merged representation of the entire codebase, combined into a single document by Repomix.

# File Summary

## Purpose
This file contains a packed representation of the entire repository's contents.
It is designed to be easily consumable by AI systems for analysis, code review,
or other automated processes.

## File Format
The content is organized as follows:
1. This summary section
2. Repository information
3. Directory structure
4. Repository files (if enabled)
5. Multiple file entries, each consisting of:
  a. A header with the file path (## File: path/to/file)
  b. The full contents of the file in a code block

## Usage Guidelines
- This file should be treated as read-only. Any changes should be made to the
  original repository files, not this packed version.
- When processing this file, use the file path to distinguish
  between different files in the repository.
- Be aware that this file may contain sensitive information. Handle it with
  the same level of security as you would the original repository.

## Notes
- Some files may have been excluded based on .gitignore rules and Repomix's configuration
- Binary files are not included in this packed representation. Please refer to the Repository Structure section for a complete list of file paths, including binary files
- Files matching patterns in .gitignore are excluded
- Files matching default ignore patterns are excluded
- Files are sorted by Git change count (files with more changes are at the bottom)

# Directory Structure
```````
examples/
  basic.rs
  configuration.rs
  device_info.rs
  events.rs
  fingerprint_resync.rs
  live.rs
  modes.rs
  profiles.rs
  rainbow.rs
  search_and_reconnect.rs
src/
  client/
    command.rs
    mod.rs
    openrgb_client.rs
    stream.rs
  protocol/
    packets/
      configure_zone.rs
      configure.rs
      controller_list.rs
      controller.rs
      device_info.rs
      led.rs
      mod.rs
      mode.rs
      plugin.rs
      profile.rs
      settings.rs
      update_leds.rs
      update_mode.rs
      zone.rs
    header.rs
    mod.rs
    packet_id.rs
    reader.rs
    writer.rs
  color.rs
  consts.rs
  error.rs
  events.rs
  fin_bkp_gerprint.rs
  fingerprint.rs
  lib.rs
  test_utils.rs
tests/
  live.rs
  proptest_roundtrip.rs
  serde_roundtrip.rs
.gitignore
Cargo.toml
LICENSE
README.md
```````

# Files

## File: examples/basic.rs
```````rust
//! Minimal example: connect, list devices, paint them red.
//!
//! Run:
//!   cargo run --example basic
//!   cargo run --example basic 192.168.1.5:6742

use std::env;

use openrgb_rs_helper::{Color, OpenRgbClient};

#[tokio::main]
async fn main() -> Result<(), openrgb_rs_helper::Error> {
    let addr = env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:6742".to_string());

    let mut client = OpenRgbClient::connect(&addr).await?;
    client.sync_controllers().await?;

    for (id, data) in client.cached_all() {
        println!(
            "{:?} - {} ({} LEDs, {} zones, {} modes)",
            id,
            data.name,
            data.leds.len(),
            data.zones.len(),
            data.modes.len()
        );
    }

    for id in client.device_ids().to_vec() {
        client.set_custom_mode(id).await?;
        client.set_all_leds(id, Color::RED).await?;
    }
    println!("Painted every device red.");

    Ok(())
}
```````

## File: examples/configuration.rs
```````rust
//! Device configuration and zone geometry demo.
//!
//! - set_hidden
//! - configure_device (rename, requires MANUALLY_CONFIGURABLE_NAME)
//! - set_device_specific_configuration / set_device_specific_zone_configuration
//! - resize_zone / clear_segments / add_segment / configure_zone
//!
//! Operations are capability-gated; the example checks the flags from the
//! cache and only sends when supported.
//!
//! Run:
//!   cargo run --example configuration

use openrgb_rs_helper::consts::{controller_flag, zone_flag};
use openrgb_rs_helper::{DeviceId, OpenRgbClient, ZoneSegment};

#[tokio::main]
async fn main() -> Result<(), openrgb_rs_helper::Error> {
    let addr = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:6742".to_string());

    let mut client = OpenRgbClient::connect(&addr).await?;
    client.sync_controllers().await?;

    let devices: Vec<(DeviceId, _)> = client
        .cached_all()
        .map(|(id, data)| (id, data.clone()))
        .collect();

    for (id, data) in &devices {
        println!("\n=== {:?}: {} ===", id, data.name);
        println!("  flags = {:#x}", data.flags);
        println!("  device_type = {}", data.device_type);
        println!("  zones = {}", data.zones.len());

        // ── Hide / unhide ────────────────────────────────────────────
        let was_hidden = data.flags & controller_flag::HIDDEN != 0;
        println!("  hidden = {was_hidden}");
        if !was_hidden {
            println!("  hiding (set_hidden true)...");
            client.set_hidden(*id, true).await?;
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            client.set_hidden(*id, false).await?;
            println!("  unhidden.");
        }

        // ── Rename ───────────────────────────────────────────────────
        if data.flags & controller_flag::MANUALLY_CONFIGURABLE_NAME != 0 {
            let new_name = format!("{} (renamed)", data.name);
            println!("  renaming to {new_name:?}...");
            client.configure_device(*id, data.flags, &new_name).await?;
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            client.configure_device(*id, data.flags, &data.name).await?;
            println!("  renamed back to {:?}", data.name);
        } else {
            println!("  MANUALLY_CONFIGURABLE_NAME not set — skip rename");
        }

        // ── Device-specific configuration ────────────────────────────
        if data.flags & controller_flag::MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC != 0 {
            println!(
                "  current device-specific configuration: {}",
                data.configuration
            );
            client
                .set_device_specific_configuration(*id, &data.configuration)
                .await?;
            println!("  set_device_specific_configuration OK (no-op roundtrip)");
        } else {
            println!("  MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC not set — skip");
        }

        // ── Zone geometry ────────────────────────────────────────────
        for (zi, zone) in data.zones.iter().enumerate() {
            let zidx = zi as u32;
            println!(
                "  zone[{zi}] {:?}: type={:?} leds={}/{}..{} flags={:#x}",
                zone.name,
                zone.zone_type,
                zone.leds_count,
                zone.leds_min,
                zone.leds_max,
                zone.flags
            );

            let configurable_size = zone.flags
                & (zone_flag::MANUALLY_CONFIGURABLE_SIZE
                    | zone_flag::MANUALLY_CONFIGURABLE_SIZE_EFFECTS_ONLY)
                != 0;
            if configurable_size && zone.leds_count > zone.leds_min {
                let new_size = zone.leds_count - 1;
                println!(
                    "    resize_zone {zidx}: {} -> {}",
                    zone.leds_count, new_size
                );
                client.resize_zone(*id, zidx, new_size).await?;
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                client.resize_zone(*id, zidx, zone.leds_count).await?;
                println!("    resized back to {}", zone.leds_count);
            } else {
                println!("    zone not resizable (or already at min) — skip resize");
            }

            if zone.flags & zone_flag::MANUALLY_CONFIGURABLE_SEGMENTS != 0 {
                println!("    clear_segments...");
                client.clear_segments(*id, zidx).await?;
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;

                let seg = ZoneSegment {
                    name: "Demo Segment".into(),
                    segment_type: zone.zone_type.as_raw(),
                    start_idx: 0,
                    leds_count: zone.leds_count,
                    matrix: None,
                    flags: 0,
                };
                println!("    add_segment (whole zone)...");
                client.add_segment(*id, zidx, &seg).await?;
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;

                println!("    configure_zone (restore original)...");
                client.configure_zone(*id, zidx, zone).await?;
                println!("    segments restored.");
            } else {
                println!("    MANUALLY_CONFIGURABLE_SEGMENTS not set — skip segment ops");
            }
        }
    }

    println!("\nDone. Some controllers were temporarily modified and restored.");
    Ok(())
}
```````

## File: examples/device_info.rs
```````rust
//! Administrative queries: rescan, device info, plugins, log manager, settings.
//!
//! Notes:
//! - `rescan_devices()` is asynchronous: we wait for `DetectionComplete`
//!   before refreshing the device list (IDs may change after rescan).
//! - SettingsManager (v6): `get_settings_schema("")` returns the root schema
//!   whose top-level keys are section names (`Detectors`, `LogManager`,
//!   `ProfileManager`, `Server`). Query values/schemas per section.
//!   Keys are not prefixed with `OpenRGB/`.
//! - `modify_settings` merges JSON into the settings tree; `set_settings`
//!   replaces the whole tree — only use it with a full backup.
//!
//! Run:
//!   cargo run --example device_info

use std::time::Duration;

use openrgb_rs_helper::consts::server_flag;
use openrgb_rs_helper::{Event, OpenRgbClient};

#[tokio::main]
async fn main() -> Result<(), openrgb_rs_helper::Error> {
    let addr = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:6742".to_string());

    let mut client = OpenRgbClient::connect(&addr).await?;

    let flags = client.server_flags();
    println!("server_flags = {flags:#x}");
    println!("local_client = {}", client.is_local_client());

    // ── Rescan + wait for DetectionComplete ───────────────────────────
    println!("\n[rescan] requesting device rescan...");
    let ids_before = client.device_ids().to_vec();
    client.rescan_devices().await?;

    let mut saw_complete = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while tokio::time::Instant::now() < deadline {
        match client.next_event_timeout(Duration::from_millis(500)).await {
            Ok(Some(Event::DetectionStarted)) => println!("  detection started"),
            Ok(Some(Event::DetectionProgress { percent, message })) => {
                // Suppress empty progress lines to keep output readable.
                if !message.is_empty() {
                    println!("  detection {percent}%: {message}");
                }
            }
            Ok(Some(Event::DetectionComplete)) => {
                println!("  detection complete");
                saw_complete = true;
                break;
            }
            Ok(Some(Event::DeviceListUpdated)) => {
                println!("  device list updated (intermediate)");
            }
            Ok(Some(_other)) => {}
            Ok(None) => {}
            Err(e) => {
                println!("  event wait error: {e}");
                break;
            }
        }
    }
    if !saw_complete {
        println!("  warning: detection did not signal completion within 15s");
    }

    client.refresh_device_ids().await?;
    let ids_after = client.device_ids().to_vec();
    if ids_before != ids_after {
        println!("  device IDs changed: {:?} -> {:?}", ids_before, ids_after);
    }
    client.sync_controllers().await?;
    println!("  synced {} controller(s)", client.cached_all().count());

    // ── Device info queries ──────────────────────────────────────────
    if flags & server_flag::SUPPORTS_DEVICE_INFO != 0 {
        println!("\n[device info]");

        let (i2c_count, raw) = client.i2c_bus_info().await?;
        println!("  I2C buses: {i2c_count} (raw {} bytes)", raw.len());

        let hid = client.hid_device_info().await?;
        println!("  HID devices: {}", hid.len());
        for d in hid.iter().take(10) {
            println!(
                "    vid={:#06x} pid={:#06x} iface={} usage={:#x}/{:#x} path={:?}",
                d.vendor_id, d.product_id, d.interface_number, d.usage_page, d.usage, d.path
            );
        }

        let usb = client.usb_device_info().await?;
        println!("  USB devices: {}", usb.len());
        for d in usb.iter().take(10) {
            println!(
                "    vid={:#06x} pid={:#06x} product={:?} manufacturer={:?}",
                d.vendor_id, d.product_id, d.product, d.manufacturer
            );
        }

        let serial = client.serial_ports().await?;
        println!("  serial ports: {:?}", serial);

        let usb_serial = client.usb_serial_ports().await?;
        println!("  USB serial ports: {}", usb_serial.len());
        for d in &usb_serial {
            println!(
                "    vid={:#06x} pid={:#06x} port={:?} usb={:?}",
                d.vendor_id, d.product_id, d.port_path, d.usb_path
            );
        }
    } else {
        println!("\n[device info] server does not advertise SUPPORTS_DEVICE_INFO — skipped");
    }

    // ── PluginManager ────────────────────────────────────────────────
    if flags & server_flag::SUPPORTS_PLUGINMANAGER != 0 {
        println!("\n[plugins]");
        let plugins = client.plugin_list().await?;
        println!("  {} plugin(s)", plugins.len());
        for p in &plugins {
            println!(
                "    index={} name={:?} version={:?} protocol={} desc={:?}",
                p.index, p.name, p.version, p.protocol_version, p.description
            );
        }
    } else {
        println!("\n[plugins] server does not advertise SUPPORTS_PLUGINMANAGER — skipped");
    }

    // ── LogManager ───────────────────────────────────────────────────
    if flags & server_flag::SUPPORTS_LOGMANAGER != 0 {
        println!("\n[log manager]");
        let level = client.get_log_level().await?;
        println!("  current log level: {level}");

        client.set_log_level(level).await?;
        println!("  set_log_level({level}) OK");

        println!("  get_log_buffer (entries arrive as Event::LoggedEntry)...");
        client.get_log_buffer().await?;

        let mut entries = 0;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        while tokio::time::Instant::now() < deadline {
            match client.next_event_timeout(Duration::from_millis(200)).await {
                Ok(Some(Event::LoggedEntry {
                    log_level,
                    line,
                    timestamp,
                    filename,
                    text,
                })) => {
                    println!("    [{log_level}] {filename}:{line} ({timestamp}): {text}");
                    entries += 1;
                }
                Ok(Some(_other)) => {}
                Ok(None) => {}
                Err(e) => {
                    println!("    error: {e}");
                    break;
                }
            }
        }
        if entries == 0 {
            println!("    no log entries received (log buffer is empty)");
        }
    } else {
        println!("\n[log manager] server does not advertise SUPPORTS_LOGMANAGER — skipped");
    }

    // ── SettingsManager ──────────────────────────────────────────────
    if flags & server_flag::SUPPORTS_SETTINGSMANAGER != 0 {
        println!("\n[settings]");

        // Root schema for key "" lists sections as top-level keys.
        match client.get_settings_schema("").await {
            Ok(schema) if schema != "null" && !schema.is_empty() => {
                println!(
                    "  root schema: {} bytes (starts with {:.80}...)",
                    schema.len(),
                    &schema[..schema.len().min(80)]
                );
            }
            Ok(_) => println!("  root schema: (not available)"),
            Err(e) => println!("  root schema -> error: {e}"),
        }

        // Sections shown by the schema on OpenRGB 1.1.
        let sections = ["Detectors", "LogManager", "ProfileManager", "Server"];
        let mut first_section_value: Option<String> = None;

        for section in sections {
            match client.get_settings(section).await {
                Ok(val) if val == "null" || val.is_empty() => {
                    println!("  get_settings({section:?}) -> (no saved override / null)");
                }
                Ok(val) => {
                    println!("  get_settings({section:?}) = {val}");
                    if first_section_value.is_none() {
                        first_section_value = Some(val);
                    }
                }
                Err(e) => println!("  get_settings({section:?}) -> error: {e}"),
            }

            match client.get_settings_schema(section).await {
                Ok(schema) if schema == "null" || schema.is_empty() => {
                    println!("  get_settings_schema({section:?}) -> (not found)");
                }
                Ok(schema) => {
                    println!(
                        "  get_settings_schema({section:?}) = {} bytes",
                        schema.len()
                    );
                }
                Err(e) => println!("  get_settings_schema({section:?}) -> error: {e}"),
            }
        }

        if client.is_local_client() {
            // Safe no-op merge: empty JSON object changes nothing.
            println!("  modify_settings(\"{{}}\") (no-op merge)...");
            match client.modify_settings("{}").await {
                Ok(()) => {
                    println!("  save_settings...");
                    client.save_settings().await?;
                    println!("  save_settings OK");
                }
                Err(e) => println!("  modify_settings -> error: {e}"),
            }

            // set_settings replaces the entire settings tree — don't call it
            // without a full backup. Uncomment only if intentional:
            // if let Some(val) = &first_section_value {
            //     client.set_settings(val).await?;
            // }
        } else {
            println!("  not a local client — modify/save settings skipped");
        }
    } else {
        println!("\n[settings] server does not advertise SUPPORTS_SETTINGSMANAGER — skipped");
    }

    println!("\nDone.");
    Ok(())
}
```````

## File: examples/events.rs
```````rust
//! React to server-initiated events: profile changes, hotplug, signal updates.
//!
//! Demonstrates the polling pattern (`poll_events`) in a tight loop, plus
//! occasional `next_event_timeout` to catch events when idle.
//!
//! ```bash
//! cargo run --example events
//! ```
//!
//! In another terminal, try:
//!   - `openrgb --profile "SomeProfile"` — triggers `ActiveProfileChanged`
//!   - plug/unplug a USB device — triggers `DeviceListUpdated`
//!   - change a mode in the OpenRGB GUI — triggers `SignalUpdate`

use std::env;
use std::time::Duration;

use openrgb_rs_helper::{signal_reason, Event, OpenRgbClient};

#[tokio::main]
async fn main() -> Result<(), openrgb_rs_helper::Error> {
    let addr = env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:6742".to_string());

    let mut client = OpenRgbClient::connect(&addr).await?;
    client.sync_controllers().await?;

    println!(
        "Connected. Watching events on {} device(s). Ctrl+C to stop.",
        client.device_ids().len()
    );

    loop {
        // Wait up to 1s for an event. `Ok(None)` = timeout, no event.
        match client.next_event_timeout(Duration::from_secs(1)).await? {
            None => {
                // Idle tick — nothing happened. Good place to poll for
                // buffered events if you were doing other work in parallel.
                for event in client.poll_events() {
                    handle(&mut client, event).await?;
                }
            }
            Some(event) => handle(&mut client, event).await?,
        }
    }
}

async fn handle(client: &mut OpenRgbClient, event: Event) -> Result<(), openrgb_rs_helper::Error> {
    match event {
        Event::DeviceListUpdated => {
            println!("[event] device list updated — resyncing");
            client.refresh_device_ids().await?;
            client.sync_controllers().await?;
        }
        Event::SignalUpdate {
            device_id, reason, ..
        } => {
            match reason {
                signal_reason::UPDATELEDS => {
                    println!("[event] {device_id:?}: LEDs changed externally")
                }
                signal_reason::UPDATEMODE => {
                    println!("[event] {device_id:?}: mode changed externally")
                }
                signal_reason::HIDDEN | signal_reason::UNHIDDEN => {
                    println!("[event] {device_id:?}: visibility changed")
                }
                other => println!("[event] {device_id:?}: signal_update reason={other}"),
            }
            // Optionally refresh cached data for this device.
            if client.cached(device_id).is_some() {
                let _ = client.get_controller_data(device_id).await;
            }
        }
        Event::ActiveProfileChanged(name) => {
            println!("[event] active profile: {name:?}");
        }
        Event::ProfileListUpdated(names) => {
            println!("[event] profile list updated: {names:?}");
        }
        Event::ProfileLoaded(json) => {
            println!("[event] profile loaded ({} bytes JSON)", json.len());
        }
        Event::ProfileAboutToLoad => {
            println!("[event] profile about to load (ACK sent automatically)");
        }
        Event::ServerName(name) => println!("[event] server name: {name:?}"),
        Event::ServerFlags(flags) => println!("[event] server flags: {flags:#x}"),
        Event::Ack {
            device_id,
            acked_packet_id,
            status,
        } => {
            println!(
                "[event] ACK from {device_id:?}: packet_id={acked_packet_id} status={status:?}"
            );
        }
        Event::DetectionStarted => println!("[event] detection started"),
        Event::DetectionProgress { percent, message } => {
            println!("[event] detection {percent}%: {message}");
        }
        Event::DetectionComplete => println!("[event] detection complete"),
        _ => println!("[event] {:?}", event),
    }
    Ok(())
}
```````

## File: examples/fingerprint_resync.rs
```````rust
//! Demonstrate stable device fingerprints across rescans.
//!
//! Loops: rescans the server every 5 seconds, waits for DetectionComplete,
//! calls `resync_devices()`, and prints a diff keyed by `DeviceFingerprint`.
//!
//! Device IDs (DeviceId(u32)) change on every rescan — the server reassigns
//! them. Fingerprints (from serial / location / name+vendor+type) stay
//! stable. This is the pattern a bridge uses to key its state map.
//!
//! Run:
//!   cargo run --example fingerprint_resync
//!   cargo run --example fingerprint_resync 192.168.1.5:6742
//!
//! Ctrl+C to stop.

use std::time::Duration;

use openrgb_rs_helper::{DeviceChanges, DeviceFingerprint, Event, OpenRgbClient};

#[tokio::main]
async fn main() -> Result<(), openrgb_rs_helper::Error> {
    let addr = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:6742".to_string());

    let mut client = OpenRgbClient::connect(&addr).await?;
    client.sync_controllers().await?;

    println!("initial fingerprint map:");
    for (id, data) in client.cached_all() {
        println!(
            "  {:?} -> {}  [{} by {}]",
            id,
            data.fingerprint(),
            data.name,
            data.vendor
        );
    }
    println!();

    let mut round: u64 = 0;

    loop {
        round += 1;
        println!("──────── round {round}: rescan ────────");

        client.rescan_devices().await?;

        // Wait for DetectionComplete. Intermediate DeviceListUpdated events
        // arrive before completion — keep waiting.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let mut complete = false;
        while tokio::time::Instant::now() < deadline {
            match client.next_event_timeout(Duration::from_millis(500)).await {
                Ok(Some(Event::DetectionStarted)) => println!("  detection started"),
                Ok(Some(Event::DetectionProgress { percent, message })) => {
                    if !message.is_empty() {
                        println!("  {percent}%: {message}");
                    }
                }
                Ok(Some(Event::DetectionComplete)) => {
                    println!("  detection complete");
                    complete = true;
                    break;
                }
                Ok(Some(Event::DeviceListUpdated)) => {
                    println!("  device list updated (intermediate)");
                }
                Ok(Some(_)) | Ok(None) => {}
                Err(e) => {
                    println!("  event error: {e}");
                    break;
                }
            }
        }
        if !complete {
            println!("  warning: detection did not complete within 30s");
        }

        // Diff by fingerprint.
        let changes: DeviceChanges = client.resync_devices().await?;
        print_changes(&changes);

        println!("\ncurrent fingerprint map:");
        for (id, data) in client.cached_all() {
            println!("  {:?} -> {}", id, data.fingerprint());
        }

        // Look up each fingerprint through the new API — should round-trip.
        for (_, fp) in client
            .cached_all()
            .map(|(id, d)| (id, d.fingerprint()))
            .collect::<Vec<_>>()
        {
            match client.find_by_fingerprint(fp.as_str()) {
                Some(id) => println!("  find_by_fingerprint({fp}) -> Some({id:?})"),
                None => println!("  find_by_fingerprint({fp}) -> None  ← BUG?"),
            }
        }

        println!();
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

fn print_changes(changes: &DeviceChanges) {
    if changes.is_empty() && changes.unchanged.is_empty() {
        println!("  diff: no devices");
        return;
    }
    if changes.is_empty() {
        println!(
            "  diff: no adds/removes, {} unchanged",
            changes.unchanged.len()
        );
        return;
    }
    if !changes.added.is_empty() {
        println!("  + added ({}):", changes.added.len());
        for fp in &changes.added {
            println!("    {fp}");
        }
    }
    if !changes.removed.is_empty() {
        println!("  - removed ({}):", changes.removed.len());
        for fp in &changes.removed {
            println!("    {fp}");
        }
    }
    if !changes.id_changed.is_empty() {
        println!("  ~ id changed ({}):", changes.id_changed.len());
        for (fp, old_id, new_id) in &changes.id_changed {
            println!("    {fp}: {old_id:?} -> {new_id:?}");
        }
    }
    if !changes.unchanged.is_empty() {
        println!("  = unchanged ({}):", changes.unchanged.len());
        for fp in &changes.unchanged {
            println!("    {fp}");
        }
    }
}

#[allow(dead_code)]
fn _unused(_: DeviceFingerprint) {}
```````

## File: examples/live.rs
```````rust
//! Diagnostic live test against a running OpenRGB server.
//!
//! Usage:
//!   cargo run --example live
//!   cargo run --example live 192.168.1.5:6742
//!
//! Cycles red → green → blue → off on each controller (1.5 s per color)
//! so you can visually verify LED control works.

use std::env;
use std::time::Duration;

use openrgb_rs_helper::{Color, OpenRgbClient};

#[tokio::main]
async fn main() -> Result<(), openrgb_rs_helper::Error> {
    let addr = env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:6742".to_string());

    println!("Connecting to {addr}...");
    let mut client = OpenRgbClient::connect(&addr).await?;

    let ids = client.device_ids().to_vec();
    println!("Found {} controller(s): {:?}", ids.len(), ids);

    if ids.is_empty() {
        println!("No controllers detected — nothing to test.");
        return Ok(());
    }

    let mut controllers = Vec::new();
    for &id in &ids {
        println!("\nReading controller data for {:?}...", id);
        let data = client.get_controller_data(id).await?;
        println!("  name:        {:?}", data.name);
        println!("  vendor:      {:?}", data.vendor);
        println!("  description: {:?}", data.description);
        println!("  version:     {:?}", data.version);
        println!("  serial:      {:?}", data.serial);
        println!("  location:    {:?}", data.location);
        println!(
            "  modes:       {} (active: {})",
            data.modes.len(),
            data.active_mode
        );
        println!("  zones:       {}", data.zones.len());
        println!("  leds:        {}", data.leds.len());
        println!("  colors:      {}", data.colors.len());
        controllers.push((id, data.leds.len()));
    }

    let phases = [
        ("RED", Color::new(255, 0, 0)),
        ("GREEN", Color::new(0, 255, 0)),
        ("BLUE", Color::new(0, 0, 255)),
        ("OFF", Color::new(0, 0, 0)),
    ];

    for &(id, led_count) in &controllers {
        println!("\nTesting {:?} ({} LEDs)...", id, led_count);
        client.set_custom_mode(id).await?;

        for (name, color) in phases {
            println!("  -> {name}");
            client.set_leds(id, &vec![color; led_count]).await?;
            tokio::time::sleep(Duration::from_millis(1500)).await;
        }
    }

    println!("\nDone.");
    Ok(())
}
```````

## File: examples/modes.rs
```````rust
//! Mode control, partial LED updates, and Color helpers.
//!
//! - set_custom_mode, set_mode, save_mode, set_zone_mode
//! - set_zone_leds, set_led, set_leds
//! - ControllerData::find_mode / find_mode_ci / total_leds
//! - Color: from_hsv, to_hsv, lerp, gradient, scale, to_hex, from_hex, to_u32
//!
//! Run:
//!   cargo run --example modes

use openrgb_rs_helper::consts::mode_flag;
use openrgb_rs_helper::{Color, ColorMode, DeviceId, OpenRgbClient};

#[tokio::main]
async fn main() -> Result<(), openrgb_rs_helper::Error> {
    let addr = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:6742".to_string());

    let mut client = OpenRgbClient::connect(&addr).await?;
    client.sync_controllers().await?;

    let devices: Vec<(DeviceId, _)> = client
        .cached_all()
        .map(|(id, data)| (id, data.clone()))
        .collect();

    for (id, data) in &devices {
        println!("\n=== {:?}: {} ===", id, data.name);
        println!("  total_leds() = {}", data.total_leds());
        println!("  modes ({}):", data.modes.len());
        for (mi, m) in data.modes.iter().enumerate() {
            println!(
                "    [{mi}] {} (flags={:#x}, speed={}/{}..{}, brightness={}/{}..{})",
                m.name,
                m.flags,
                m.speed,
                m.speed_min,
                m.speed_max,
                m.brightness,
                m.brightness_min,
                m.brightness_max
            );
        }

        if let Some((idx, mode)) = data.find_mode("Static") {
            println!("  find_mode(\"Static\") -> index {idx} ({})", mode.name);
        } else if let Some((idx, mode)) = data.find_mode_ci("static") {
            println!("  find_mode_ci(\"static\") -> index {idx} ({})", mode.name);
        }

        let per_led = data
            .modes
            .iter()
            .enumerate()
            .find(|(_, m)| m.color_mode == ColorMode::PerLed);

        client.set_custom_mode(*id).await?;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;

        if !data.leds.is_empty() {
            println!("  set_led(0, red)...");
            client.set_led(*id, 0, Color::RED).await?;
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }

        if let Some((zi, zone)) = data
            .zones
            .iter()
            .enumerate()
            .find(|(_, z)| z.leds_count > 0)
        {
            println!(
                "  set_zone_leds(zone {zi}, {} LEDs -> gradient red->blue)...",
                zone.leds_count
            );
            let colors = Color::gradient(Color::RED, Color::BLUE, zone.leds_count as usize);
            client.set_zone_leds(*id, zi as u32, &colors).await?;
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }

        if !data.leds.is_empty() && data.colors.len() == data.leds.len() {
            println!("  set_leds(original colors)...");
            client.set_leds(*id, &data.colors).await?;
        }

        if let Some((idx, mode)) = per_led {
            let mut m = mode.clone();
            if m.flags & mode_flag::HAS_BRIGHTNESS != 0 {
                m.brightness = (m.brightness_min + m.brightness_max) / 2;
            }
            if m.flags & mode_flag::HAS_SPEED != 0 {
                m.speed = (m.speed_min + m.speed_max) / 2;
            }
            println!(
                "  set_mode(index {idx}, {} with tweaked speed/brightness)...",
                m.name
            );
            client.set_mode(*id, idx as i32, &m).await?;
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;

            if let Some((zi, zone)) = data
                .zones
                .iter()
                .enumerate()
                .find(|(_, z)| !z.modes.is_empty())
            {
                let zmode = &zone.modes[0];
                println!("  set_zone_mode(zone {zi}, mode 0 = {})", zmode.name);
                client.set_zone_mode(*id, zi as i32, 0, zmode).await?;
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }

            // save_mode writes to flash — uncomment if you want to test it.
            // client.save_mode(*id, idx as i32, &m).await?;
        } else {
            println!("  no per-LED mode found — skip mode switching");
        }
    }

    println!("\nColor helpers:");
    let c = Color::from_hsv(120.0, 1.0, 1.0);
    println!("  from_hsv(120, 1, 1) = {c:?} hex={}", c.to_hex());
    println!("  to_hsv = {:?}", c.to_hsv());
    println!(
        "  lerp(red, blue, 0.5) = {:?}",
        Color::RED.lerp(Color::BLUE, 0.5)
    );
    println!("  scale(0.5) = {:?}", c.scale(0.5));
    println!("  from_hex(\"#FF8040\") = {:?}", Color::from_hex("#FF8040"));
    println!("  RED.to_u32() = {:#x}", Color::RED.to_u32());

    Ok(())
}
```````

## File: examples/profiles.rs
```````rust
//! ProfileManager demo: list, save, load, delete, download, active profile.
//!
//! Requires local client status for save/delete/upload. The client requests
//! it automatically in `connect()` via SetClientFlags.
//!
//! Run:
//!   cargo run --example profiles

use std::time::Duration;

use openrgb_rs_helper::consts::server_flag;
use openrgb_rs_helper::OpenRgbClient;

#[tokio::main]
async fn main() -> Result<(), openrgb_rs_helper::Error> {
    let addr = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:6742".to_string());

    let mut client = OpenRgbClient::connect(&addr).await?;

    println!("server_flags = {:#x}", client.server_flags());
    println!("local_client = {}", client.is_local_client());

    if client.server_flags() & server_flag::SUPPORTS_PROFILEMANAGER == 0 {
        println!("server does not support ProfileManager — aborting");
        return Ok(());
    }

    let active = client.get_active_profile().await?;
    println!("active profile: {active:?}");

    let profiles = client.profile_list().await?;
    println!("profiles ({}):", profiles.len());
    for p in &profiles {
        println!("  - {p}");
    }

    if !client.is_local_client() {
        println!("not a local client — save/delete/upload skipped");
        return Ok(());
    }

    let temp_name = format!("openrgb_rs_helper_demo_{}", std::process::id());
    println!("saving profile {temp_name:?}...");
    client.save_profile(&temp_name).await?;
    tokio::time::sleep(Duration::from_millis(200)).await;

    let list = client.profile_list().await?;
    if !list.iter().any(|n| n == &temp_name) {
        println!("profile did not appear in list");
        return Ok(());
    }

    let json = client.download_profile(&temp_name).await?;
    println!("downloaded profile JSON: {} bytes", json.len());

    // upload_profile sends the JSON blob; name is inside the JSON itself.
    // Uncomment to test uploading the downloaded profile back:
    // client.upload_profile(&json).await?;

    println!("loading profile {temp_name:?}...");
    client.load_profile(&temp_name).await?;
    tokio::time::sleep(Duration::from_millis(200)).await;

    println!("deleting profile {temp_name:?}...");
    client.delete_profile(&temp_name).await?;
    tokio::time::sleep(Duration::from_millis(200)).await;

    client.clear_active_profile().await?;

    println!("done.");
    Ok(())
}
```````

## File: examples/rainbow.rs
```````rust
//! High-FPS rainbow effect using `Command` batches.
//!
//! All devices are painted every frame with a single TCP write via
//! `Command::execute`. This is the pattern to use for smooth animations
//! spanning multiple controllers.
//!
//! ```bash
//! cargo run --example rainbow
//! ```

use std::env;
use std::time::{Duration, Instant};

use openrgb_rs_helper::{Color, Command, DeviceId, OpenRgbClient};

const FPS: u64 = 60;

#[tokio::main]
async fn main() -> Result<(), openrgb_rs_helper::Error> {
    let addr = env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:6742".to_string());

    let mut client = OpenRgbClient::connect(&addr).await?;
    client.sync_controllers().await?;

    // Collect (id, led_count) pairs up front — cache is read-only during
    // the loop.
    let devices: Vec<(DeviceId, usize)> = client
        .cached_all()
        .map(|(id, data)| (id, data.leds.len()))
        .collect();

    if devices.is_empty() {
        println!("No devices.");
        return Ok(());
    }

    println!(
        "Animating {} device(s) at {FPS} FPS. Ctrl+C to stop.",
        devices.len()
    );

    let frame_time = Duration::from_millis(1000 / FPS);
    let start = Instant::now();
    let mut frame: u64 = 0;

    loop {
        let phase = Instant::now().duration_since(start).as_secs_f32() * 360.0;

        let mut cmd = Command::new();
        for &(id, led_count) in &devices {
            // Per-LED hue offset for a rainbow sweep across the strip.
            let colors: Vec<Color> = (0..led_count)
                .map(|i| {
                    let h = (phase + (i as f32 / led_count as f32) * 360.0) % 360.0;
                    Color::from_hsv(h, 1.0, 1.0)
                })
                .collect();

            cmd = cmd.set_leds(id, &colors);
        }

        client.execute(cmd).await?;
        frame += 1;

        if frame % FPS == 0 {
            println!("frame {frame}");
        }
        tokio::time::sleep(frame_time).await;
    }
}
```````

## File: examples/search_and_reconnect.rs
```````rust
//! Search helpers, cache usage, reconnect loop.
//!
//! - find_by_name / find_by_name_contains / find_by_serial / find_by_type
//! - cached_all / cached
//! - reconnect (cache is cleared; example resyncs manually)
//! - IO error retry after reconnect
//!
//! Run:
//!   cargo run --example search_and_reconnect

use std::time::Duration;

use openrgb_rs_helper::consts::device_type;
use openrgb_rs_helper::{Color, Error, OpenRgbClient};

#[tokio::main]
async fn main() -> Result<(), openrgb_rs_helper::Error> {
    let addr = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:6742".to_string());

    let mut client = OpenRgbClient::connect(&addr).await?;
    client.sync_controllers().await?;

    println!("cached controllers ({}):", client.cached_all().count());
    for (id, data) in client.cached_all() {
        println!("  {:?} {} ({})", id, data.name, data.vendor);
    }

    // ── Search by name / substring / serial / type ────────────────────
    let first = client.cached_all().next().map(|(id, d)| (id, d.clone()));
    if let Some((_, first)) = &first {
        let by_name = client.find_by_name(&first.name).await?;
        println!("find_by_name({:?}) -> {by_name:?}", first.name);

        if let Some(word) = first.name.split_whitespace().next() {
            let by_sub = client.find_by_name_contains(word).await?;
            println!("find_by_name_contains({word:?}) -> {by_sub:?}");
        }

        if !first.serial.is_empty() {
            let by_serial = client.find_by_serial(&first.serial).await?;
            println!("find_by_serial({:?}) -> {by_serial:?}", first.serial);
        }
    }

    for (label, ty) in [
        ("Motherboard", device_type::MOTHERBOARD),
        ("GPU", device_type::GPU),
        ("Keyboard", device_type::KEYBOARD),
        ("Mouse", device_type::MOUSE),
        ("LED strip", device_type::LED_STRIP),
    ] {
        let found = client.find_by_type(ty).await?;
        println!("find_by_type({label} = {ty}) -> {found:?}");
    }

    // ── Reconnect ─────────────────────────────────────────────────────
    println!("\nreconnecting...");
    let ids_before = client.device_ids().to_vec();
    client.reconnect().await?;
    let ids_after = client.device_ids().to_vec();
    println!(
        "reconnected: {} device(s) (IDs before={:?}, after={:?})",
        ids_after.len(),
        ids_before,
        ids_after
    );

    // reconnect() clears the cache — resync before using cached()/set_all_leds.
    client.sync_controllers().await?;
    println!(
        "resynced: {} cached controller(s)",
        client.cached_all().count()
    );

    // ── LED write after reconnect, with one retry on IO error ─────────
    let first = client.cached_all().next().map(|(id, d)| (id, d.clone()));
    if let Some((id, data)) = first {
        if !data.leds.is_empty() {
            let cyan = vec![Color::CYAN; data.leds.len()];
            match client.set_leds(id, &cyan).await {
                Ok(()) => println!("set_leds after reconnect OK ({} LEDs)", data.leds.len()),
                Err(Error::Io(e)) => {
                    println!("IO error after reconnect ({e}) — reconnecting once more");
                    client.reconnect().await?;
                    client.sync_controllers().await?;
                    client.set_leds(id, &cyan).await?;
                    println!("retry OK");
                }
                Err(e) => return Err(e),
            }

            // Restore original colors.
            if data.colors.len() == data.leds.len() {
                client.set_leds(id, &data.colors).await?;
                println!("restored original colors");
            }
        } else {
            println!("controller {:?} has no LEDs — set_leds skipped", id);
        }
    } else {
        println!("no controllers — LED check skipped");
    }

    tokio::time::sleep(Duration::from_millis(100)).await;
    println!("\nDone.");
    Ok(())
}
```````

## File: src/client/command.rs
```````rust
//! ```no_run
//! # async fn example() -> Result<(), openrgb_rs_helper::Error> {
//! use openrgb_rs_helper::{Color, Command, DeviceId, OpenRgbClient};
//!
//! let mut client = OpenRgbClient::connect("127.0.0.1:6742").await?;
//! let ids = client.device_ids().to_vec();
//! let colors = vec![Color::new(255, 0, 0); 10];
//!
//! client
//!     .execute(
//!         Command::new()
//!             .set_custom_mode(ids[0])
//!             .set_leds(ids[0], &colors)
//!             .set_custom_mode(ids[1])
//!             .set_leds(ids[1], &colors),
//!     )
//!     .await?;
//! # Ok(())
//! # }
//! ``````

use crate::protocol::{
    packets::{UpdateSingleLed, UpdateZoneLeds},
    ByteWriter, Color, DeviceId, Header, PacketId,
};

/// A batch of fire-and-forget commands for one or more devices.
///
/// Every op in the batch is serialized into the output buffer in order and
/// sent without waiting for any reply. Do **not** put `request`-style
/// operations here — for those, call [`AsyncOpenRgbClient::get_controller_data`]
/// (or the sync equivalent) directly.
///
/// [`AsyncOpenRgbClient::get_controller_data`]: crate::AsyncOpenRgbClient::get_controller_data
#[derive(Debug, Default)]
pub struct Command {
    ops: Vec<CommandOp>,
}

#[derive(Debug)]
enum CommandOp {
    CustomMode(DeviceId),
    Leds {
        device: DeviceId,
        colors: Vec<Color>,
    },
    ZoneLeds {
        device: DeviceId,
        zone_idx: u32,
        colors: Vec<Color>,
    },
    SingleLed {
        device: DeviceId,
        led_idx: u32,
        color: Color,
    },
}

impl Command {
    /// Construct an empty command batch.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` if no operations have been added.
    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    /// Number of operations in the batch.
    pub fn len(&self) -> usize {
        self.ops.len()
    }

    /// Append a `CustomMode` for `device`.
    ///
    /// Most controllers ignore `UpdateLeds` until they've been switched to
    /// custom mode, so this is typically the first op for each device.
    pub fn set_custom_mode(mut self, device: DeviceId) -> Self {
        self.ops.push(CommandOp::CustomMode(device));
        self
    }

    /// Append an `UpdateLeds` for `device` — replaces **all** LED colors.
    ///
    /// `colors` must have exactly as many entries as the controller has LEDs;
    /// the server does not validate the count. If you call this twice for the
    /// same device in one batch, **both packets are sent** — the second
    /// overwrites the first on the server. Future optimizations may coalesce
    /// duplicate writes, but for now the last value wins on the server while
    /// all packets still traverse the wire.
    pub fn set_leds(mut self, device: DeviceId, colors: &[Color]) -> Self {
        self.ops.push(CommandOp::Leds {
            device,
            colors: colors.to_vec(),
        });
        self
    }

    /// Serialize the whole batch into `buf`.
    ///
    /// Cannot fail: all field writes go to a `Vec<u8>` with no length limits
    /// that could be exceeded (color count is bounded by `colors.len()` which
    /// is a `usize` — already fits the `u32` wire field for any realistic
    /// controller).
    pub(crate) fn write_into(&self, buf: &mut Vec<u8>) {
        // Rough estimate: 12 bytes header per op + 4 bytes count + 4 bytes
        // per color. Avoids repeated reallocs for typical batches.
        let capacity_hint = self
            .ops
            .iter()
            .map(|op| match op {
                CommandOp::CustomMode(_) => 16,
                CommandOp::Leds { colors, .. } => 16 + 6 + colors.len() * 4,
                CommandOp::ZoneLeds { colors, .. } => 16 + 10 + colors.len() * 4,
                CommandOp::SingleLed { .. } => 16 + 8,
            })
            .sum::<usize>();
        buf.reserve(capacity_hint);

        for op in &self.ops {
            match op {
                CommandOp::CustomMode(device) => {
                    let header = Header::new(PacketId::SetCustomMode, *device, 0);
                    buf.extend_from_slice(&header.serialize());
                }
                CommandOp::Leds { device, colors } => {
                    let mut w = ByteWriter::new();
                    crate::protocol::UpdateLeds::serialize_colors(colors, &mut w).unwrap();
                    let payload = w.into_bytes();
                    let header = Header::new(PacketId::UpdateLeds, *device, payload.len() as u32);
                    buf.extend_from_slice(&header.serialize());
                    buf.extend_from_slice(&payload);
                }
                CommandOp::ZoneLeds {
                    device,
                    zone_idx,
                    colors,
                } => {
                    let mut w = ByteWriter::new();
                    UpdateZoneLeds::serialize(*zone_idx, colors, &mut w).unwrap();
                    let payload = w.into_bytes();
                    let header =
                        Header::new(PacketId::UpdateZoneLeds, *device, payload.len() as u32);
                    buf.extend_from_slice(&header.serialize());
                    buf.extend_from_slice(&payload);
                }
                CommandOp::SingleLed {
                    device,
                    led_idx,
                    color,
                } => {
                    let mut w = ByteWriter::new();
                    UpdateSingleLed::serialize(*led_idx, *color, &mut w);
                    let payload = w.into_bytes();
                    let header =
                        Header::new(PacketId::UpdateSingleLed, *device, payload.len() as u32);
                    buf.extend_from_slice(&header.serialize());
                    buf.extend_from_slice(&payload);
                }
            }
        }
    }

    /// Append an `UpdateZoneLeds` — updates only one zone.
    pub fn set_zone_leds(mut self, device: DeviceId, zone_idx: u32, colors: &[Color]) -> Self {
        self.ops.push(CommandOp::ZoneLeds {
            device,
            zone_idx,
            colors: colors.to_vec(),
        });
        self
    }

    /// Append an `UpdateSingleLed` — updates one LED.
    pub fn set_led(mut self, device: DeviceId, led_idx: u32, color: Color) -> Self {
        self.ops.push(CommandOp::SingleLed {
            device,
            led_idx,
            color,
        });
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_command_produces_no_bytes() {
        let mut buf = Vec::new();
        Command::new().write_into(&mut buf);
        assert!(buf.is_empty());
        assert!(Command::new().is_empty());
    }

    #[test]
    fn single_set_custom_mode() {
        let mut buf = Vec::new();
        Command::new()
            .set_custom_mode(DeviceId(7))
            .write_into(&mut buf);
        assert_eq!(buf.len(), 16);

        let h = Header::parse(&buf).unwrap();
        assert_eq!(h.packet_id, PacketId::SetCustomMode);
        assert_eq!(h.device_id, DeviceId(7));
        assert_eq!(h.packet_size, 0);
    }

    #[test]
    fn set_custom_mode_then_set_leds_concatenated() {
        let colors = [Color::new(255, 0, 0), Color::new(0, 255, 0)];
        let mut buf = Vec::new();
        Command::new()
            .set_custom_mode(DeviceId(1))
            .set_leds(DeviceId(1), &colors)
            .write_into(&mut buf);

        // CustomMode: 16
        // UpdateLeds:    16 (hdr) + 14 (payload: 4 + 2 + 8) = 30
        // Total:         46
        assert_eq!(buf.len(), 46);

        let h1 = Header::parse(&buf[..16]).unwrap();
        assert_eq!(h1.packet_id, PacketId::SetCustomMode);
        assert_eq!(h1.device_id, DeviceId(1));
        assert_eq!(h1.packet_size, 0);

        let h2 = Header::parse(&buf[16..32]).unwrap();
        assert_eq!(h2.packet_id, PacketId::UpdateLeds);
        assert_eq!(h2.device_id, DeviceId(1));
        assert_eq!(h2.packet_size, 14); // data_size(4) + count(2) + 2 colors(8)
    }

    #[test]
    fn batch_for_multiple_devices() {
        let colors = [Color::new(0, 0, 255)];
        let mut buf = Vec::new();
        Command::new()
            .set_custom_mode(DeviceId(1))
            .set_leds(DeviceId(1), &colors)
            .set_custom_mode(DeviceId(2))
            .set_leds(DeviceId(2), &colors)
            .write_into(&mut buf);

        // Per device: 16 (custom mode) + 16 (hdr) + 10 (payload: 4 + 2 + 4) = 42
        // 2 devices = 84
        assert_eq!(buf.len(), 84);
    }

    #[test]
    fn len_and_is_empty_track_ops() {
        let cmd = Command::new();
        assert!(cmd.is_empty());
        assert_eq!(cmd.len(), 0);

        let cmd = cmd.set_custom_mode(DeviceId(1));
        assert!(!cmd.is_empty());
        assert_eq!(cmd.len(), 1);

        let cmd = cmd.set_leds(DeviceId(1), &[]);
        assert_eq!(cmd.len(), 2);
    }

    #[test]
    fn single_set_zone_leds() {
        let colors = [Color::new(255, 0, 0)];
        let mut buf = Vec::new();
        Command::new()
            .set_zone_leds(DeviceId(1), 2, &colors)
            .write_into(&mut buf);

        // hdr(16) + data_size(4) + zone_idx(4) + count(2) + 1*4 = 30
        assert_eq!(buf.len(), 30);

        let h = Header::parse(&buf[..16]).unwrap();
        assert_eq!(h.packet_id, PacketId::UpdateZoneLeds);
        assert_eq!(h.device_id, DeviceId(1));
        assert_eq!(h.packet_size, 14); // 4+4+2+4
    }

    #[test]
    fn single_set_led() {
        let mut buf = Vec::new();
        Command::new()
            .set_led(DeviceId(1), 7, Color::new(255, 0, 0))
            .write_into(&mut buf);

        // hdr(16) + led_idx(4) + color(4) = 24
        assert_eq!(buf.len(), 24);

        let h = Header::parse(&buf[..16]).unwrap();
        assert_eq!(h.packet_id, PacketId::UpdateSingleLed);
        assert_eq!(h.device_id, DeviceId(1));
        assert_eq!(h.packet_size, 8);
    }
}
```````

## File: src/client/mod.rs
```````rust
//! Clients for the OpenRGB v6 protocol.
//!
//! The library is **async only** — `OpenRgbClient` and `ProtocolStream` both
//! require a Tokio runtime.

pub mod command;
pub mod openrgb_client;
pub mod stream;

pub use command::Command;
pub use openrgb_client::OpenRgbClient;
pub use stream::ProtocolStream;
```````

## File: src/client/openrgb_client.rs
```````rust
//! Async `OpenRgbClient` — the sole client type in this crate.
//!
//! # Usage
//!
//! ```no_run
//! # async fn example() -> Result<(), openrgb_rs_helper::Error> {
//! use openrgb_rs_helper::{OpenRgbClient, Color};
//!
//! let mut client = OpenRgbClient::connect("127.0.0.1:6742").await?;
//! let ids = client.device_ids().to_vec();
//! for id in ids {
//!     let data = client.get_controller_data(id).await?;
//!     println!("{}: {} LEDs", data.name, data.leds.len());
//!     client.set_custom_mode(id).await?;
//!     client.set_leds(id, &vec![Color::new(255, 0, 0); data.leds.len()]).await?;
//! }
//! # Ok(())
//! # }
//! ```

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::time::Duration;

use tokio::net::ToSocketAddrs;

use crate::consts::{client_flag, controller_flag, server_flag, zone_flag};
use crate::error::{Error, ProtocolError};
use crate::events::{parse_event, Event};
use crate::fingerprint::{DeviceChanges, DeviceFingerprint};
use crate::protocol::packets::{
    configure, configure_zone, device_info, parse_null_terminated, parse_profile_list, plugin,
    serialize_json, serialize_profile_name, settings, ControllerData, ControllerList,
    HidDeviceInfo, PluginInfo, SaveMode, UpdateMode, UpdateSingleLed, UpdateZoneLeds,
    UpdateZoneMode, UsbDeviceInfo, UsbSerialPort, ZoneData, ZoneSegment,
};
use crate::protocol::{ByteReader, ByteWriter, Color, DeviceId, Header, ModeData, PacketId};

use super::command::Command;
use super::stream::ProtocolStream;

/// Async OpenRGB v6 client.
///
/// Owns one TCP connection and a cache of `ControllerData` populated by
/// [`get_controller_data`](Self::get_controller_data) /
/// [`sync_controllers`](Self::sync_controllers).
///
/// Server-initiated packets (`DeviceListUpdated`, `SignalUpdate`, `Ack`, …)
/// are buffered internally; drain them with [`poll_events`](Self::poll_events)
/// or wait with [`next_event`](Self::next_event).
#[derive(Debug)]
pub struct OpenRgbClient {
    stream: ProtocolStream,
    addr: SocketAddr,
    client_name: String,
    device_ids: Vec<DeviceId>,
    event_buffer: VecDeque<Event>,
    cache: HashMap<DeviceId, ControllerData>,
    server_flags: u32,
}

impl OpenRgbClient {
    /// Connect with the default client name (`"openrgb-v6"`).
    pub async fn connect(addr: impl ToSocketAddrs) -> Result<Self, Error> {
        Self::connect_with_name(addr, "openrgb-v6").await
    }

    /// Connect and register a client name (shown in the OpenRGB UI).
    ///
    /// Performs protocol negotiation, `SetClientName`, and an initial
    /// `RequestControllerCount`. Fails with
    /// [`ProtocolError::UnsupportedProtocolVersion`] if the server does
    /// not support v6+.
    pub async fn connect_with_name(addr: impl ToSocketAddrs, name: &str) -> Result<Self, Error> {
        let mut stream = ProtocolStream::connect(addr).await?;
        let addr = stream.peer_addr()?;

        let server_version = negotiate_protocol(&mut stream).await?;
        if server_version < 6 {
            return Err(Error::Protocol(ProtocolError::UnsupportedProtocolVersion(
                server_version,
            )));
        }

        let mut payload = Vec::with_capacity(name.len() + 1);
        payload.extend_from_slice(name.as_bytes());
        payload.push(0);
        let header = Header::new(PacketId::SetClientName, DeviceId(0), payload.len() as u32);
        stream.send(&header, &payload).await?;

        let mut client = Self {
            stream,
            addr,
            client_name: name.to_string(),
            device_ids: Vec::new(),
            event_buffer: VecDeque::new(),
            cache: HashMap::new(),
            server_flags: 0,
        };
        client.send_client_flags().await?;
        client.refresh_device_ids().await?;
        Ok(client)
    }

    // ── Device list ─────────────────────────────────────────────────────

    /// Currently cached list of device IDs (populated on connect and by
    /// [`refresh_device_ids`](Self::refresh_device_ids)).
    pub fn device_ids(&self) -> &[DeviceId] {
        &self.device_ids
    }

    /// Re-fetch the device list from the server.
    ///
    /// Also drops cached `ControllerData` for devices that are no longer
    /// present.
    pub async fn refresh_device_ids(&mut self) -> Result<(), Error> {
        let payload = self
            .request(PacketId::RequestControllerCount, DeviceId(0), &[])
            .await?;
        let list = ControllerList::parse(&payload)?;
        self.device_ids = list.device_ids;
        self.cache.retain(|id, _| self.device_ids.contains(id));
        Ok(())
    }

    // ── Controller data ─────────────────────────────────────────────────

    /// Fetch the full descriptor for one controller and cache it.
    pub async fn get_controller_data(&mut self, id: DeviceId) -> Result<ControllerData, Error> {
        let mut w = ByteWriter::new();
        w.write_u32(6); // highest protocol version we support
        let payload = w.into_bytes();
        let resp = self
            .request(PacketId::RequestControllerData, id, &payload)
            .await?;
        let mut r = ByteReader::new(&resp);
        let data = ControllerData::parse(&mut r)?;
        if !r.is_empty() {
            eprintln!(
                "warning: {} trailing bytes in ControllerData",
                r.remaining()
            );
        }
        self.cache.insert(id, data.clone());
        Ok(data)
    }

    /// Fetch and cache data for every device in `device_ids()`.
    ///
    /// After this returns, [`cached`](Self::cached) and
    /// [`cached_all`](Self::cached_all) are fully populated. Recommended
    /// one-time call after `connect()`.
    pub async fn sync_controllers(&mut self) -> Result<(), Error> {
        let ids: Vec<DeviceId> = self.device_ids.clone();
        for id in ids {
            self.get_controller_data(id).await?;
        }
        Ok(())
    }

    /// Borrow a cached `ControllerData` (populated by
    /// [`get_controller_data`](Self::get_controller_data) or
    /// [`sync_controllers`](Self::sync_controllers)).
    pub fn cached(&self, id: DeviceId) -> Option<&ControllerData> {
        self.cache.get(&id)
    }

    /// Iterate over all cached controllers.
    pub fn cached_all(&self) -> impl Iterator<Item = (DeviceId, &ControllerData)> + '_ {
        self.cache.iter().map(|(id, data)| (*id, data))
    }

    /// Find a controller by exact name (case-insensitive).
    ///
    /// Populates the cache on demand if the target isn't already there.
    pub async fn find_by_name(&mut self, name: &str) -> Result<Option<DeviceId>, Error> {
        if let Some(id) = self.search_cache_by_name(name) {
            return Ok(Some(id));
        }
        if self.cache.len() < self.device_ids.len() {
            self.sync_controllers().await?;
        }
        Ok(self.search_cache_by_name(name))
    }

    /// Find a controller whose name contains the given substring
    /// (case-insensitive).
    pub async fn find_by_name_contains(
        &mut self,
        substring: &str,
    ) -> Result<Option<DeviceId>, Error> {
        let lower = substring.to_ascii_lowercase();
        if let Some(id) = self
            .cache
            .iter()
            .find(|(_, d)| d.name.to_ascii_lowercase().contains(&lower))
            .map(|(id, _)| *id)
        {
            return Ok(Some(id));
        }
        if self.cache.len() < self.device_ids.len() {
            self.sync_controllers().await?;
        }
        Ok(self
            .cache
            .iter()
            .find(|(_, d)| d.name.to_ascii_lowercase().contains(&lower))
            .map(|(id, _)| *id))
    }

    /// Find a controller by exact serial number.
    pub async fn find_by_serial(&mut self, serial: &str) -> Result<Option<DeviceId>, Error> {
        if let Some(id) = self
            .cache
            .iter()
            .find(|(_, d)| d.serial == serial)
            .map(|(id, _)| *id)
        {
            return Ok(Some(id));
        }
        if self.cache.len() < self.device_ids.len() {
            self.sync_controllers().await?;
        }
        Ok(self
            .cache
            .iter()
            .find(|(_, d)| d.serial == serial)
            .map(|(id, _)| *id))
    }

    /// Find all controllers of the given device type.
    ///
    /// Device types per RGBController API: `0=Motherboard`, `1=DRAM`,
    /// `2=GPU`, `3=Cooler`, `4=LED Strip`, `5=Keyboard`, `6=Mouse`,
    /// `7=Mousemat`, `8=Headset`, `9=Headset Stand`, `10=Gamepad`,
    /// `11=Light`, `12=Speaker`, `13=Virtual`, `14=Storage`, `15=Case`,
    /// `16=Microphone`, `17=Accessory`, `18=Keypad`, `19=Laptop`,
    /// `20=Monitor`, `21=Unknown`.
    pub async fn find_by_type(&mut self, device_type: i32) -> Result<Vec<DeviceId>, Error> {
        if self.cache.len() < self.device_ids.len() {
            self.sync_controllers().await?;
        }
        Ok(self
            .cache
            .iter()
            .filter(|(_, d)| d.device_type == device_type)
            .map(|(id, _)| *id)
            .collect())
    }

    fn search_cache_by_name(&self, name: &str) -> Option<DeviceId> {
        self.cache
            .iter()
            .find(|(_, d)| d.name.eq_ignore_ascii_case(name))
            .map(|(id, _)| *id)
    }

    // ── LED updates ─────────────────────────────────────────────────────

    /// Update all LED colors on one controller (fire-and-forget).
    ///
    /// **Fire-and-forget**: does not wait for a server response. This is
    /// intentional — the typical use case is a high-FPS color loop, and
    /// waiting for ACKs would add a full round-trip per frame.
    pub async fn set_leds(&mut self, id: DeviceId, colors: &[Color]) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        crate::protocol::UpdateLeds::serialize_colors(colors, &mut w)?;
        let payload = w.into_bytes();
        let header = Header::new(PacketId::UpdateLeds, id, payload.len() as u32);
        self.stream.send(&header, &payload).await
    }

    /// Update only LEDs in one zone. Colors are relative to the zone.
    ///
    /// Saves traffic vs [`set_leds`](Self::set_leds) when a controller has
    /// many zones and you're only touching a few.
    pub async fn set_zone_leds(
        &mut self,
        id: DeviceId,
        zone_idx: u32,
        colors: &[Color],
    ) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        UpdateZoneLeds::serialize(zone_idx, colors, &mut w)?;
        let payload = w.into_bytes();
        let header = Header::new(PacketId::UpdateZoneLeds, id, payload.len() as u32);
        self.stream.send(&header, &payload).await
    }

    /// Update a single LED by its index in the controller's LED array.
    ///
    /// Smallest LED packet (16-byte header + 8-byte payload), but the
    /// server processes it one at a time — for many LEDs, prefer
    /// [`set_leds`](Self::set_leds).
    pub async fn set_led(&mut self, id: DeviceId, led_idx: u32, color: Color) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        UpdateSingleLed::serialize(led_idx, color, &mut w);
        let payload = w.into_bytes();
        let header = Header::new(PacketId::UpdateSingleLed, id, payload.len() as u32);
        self.stream.send(&header, &payload).await
    }

    /// Set every LED on a controller to the same color.
    ///
    /// Uses the cache to determine the LED count; fetches if not cached.
    pub async fn set_all_leds(&mut self, id: DeviceId, color: Color) -> Result<(), Error> {
        if !self.cache.contains_key(&id) {
            self.get_controller_data(id).await?;
        }
        let count = self.cache[&id].leds.len();
        self.set_leds(id, &vec![color; count]).await
    }

    // ── Mode control ────────────────────────────────────────────────────

    /// Change the active mode of a controller.
    ///
    /// `mode_idx` is the index into [`ControllerData::modes`]; `mode` is
    /// the **complete** mode data (server replaces its copy with yours).
    /// If you only want to tweak speed/brightness, take the current mode
    /// from `ControllerData`, modify it, then send.
    pub async fn set_mode(
        &mut self,
        id: DeviceId,
        mode_idx: i32,
        mode: &ModeData,
    ) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        UpdateMode::serialize(mode_idx, mode, &mut w)?;
        let payload = w.into_bytes();
        let header = Header::new(PacketId::UpdateMode, id, payload.len() as u32);
        self.stream.send(&header, &payload).await
    }

    /// Save the current mode to the controller's non-volatile memory.
    ///
    /// Same wire format as [`set_mode`](Self::set_mode). Many controllers
    /// write to flash — don't call this in a hot loop.
    pub async fn save_mode(
        &mut self,
        id: DeviceId,
        mode_idx: i32,
        mode: &ModeData,
    ) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        SaveMode::serialize(mode_idx, mode, &mut w)?;
        let payload = w.into_bytes();
        let header = Header::new(PacketId::SaveMode, id, payload.len() as u32);
        self.stream.send(&header, &payload).await
    }

    /// Change the active mode of a specific zone.
    ///
    /// Set `mode_idx = -1` to make the zone defer to the device-level mode.
    pub async fn set_zone_mode(
        &mut self,
        id: DeviceId,
        zone_idx: i32,
        mode_idx: i32,
        mode: &ModeData,
    ) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        UpdateZoneMode::serialize(zone_idx, mode_idx, mode, &mut w)?;
        let payload = w.into_bytes();
        let header = Header::new(PacketId::UpdateZoneMode, id, payload.len() as u32);
        self.stream.send(&header, &payload).await
    }

    /// Switch a controller into "custom mode" — the direct per-LED control
    /// mode. Most controllers ignore `set_leds` until this has been sent.
    pub async fn set_custom_mode(&mut self, id: DeviceId) -> Result<(), Error> {
        let header = Header::new(PacketId::SetCustomMode, id, 0);
        self.stream.send(&header, &[]).await
    }

    // ── Command batch ───────────────────────────────────────────────────

    /// Execute a batch of fire-and-forget commands as a single TCP write.
    ///
    /// See [`Command`] for the builder API. Nothing in the batch expects
    /// a reply, so this never blocks on the server's response.
    pub async fn execute(&mut self, command: Command) -> Result<(), Error> {
        let mut buf = Vec::new();
        command.write_into(&mut buf);
        self.stream.write_raw(&buf).await
    }

    // ── Events ──────────────────────────────────────────────────────────

    /// Return all events buffered since the last poll.
    ///
    /// Events accumulate when the server sends unsolicited packets while
    /// we're in the middle of a `request` — that's the only time we read
    /// from the socket. This drains them.
    pub fn poll_events(&mut self) -> Vec<Event> {
        self.event_buffer.drain(..).collect()
    }

    /// Wait for the next event.
    ///
    /// Returns buffered events first, then blocks on the socket until the
    /// server sends a new one.
    ///
    /// ⚠️ **Not cancel-safe**: if dropped mid-`select!`, partial socket
    /// reads are lost. For select-with-other-futures patterns, wrap client
    /// in `Arc<tokio::sync::Mutex<...>>` and accept that a cancelled
    /// `next_event` may leave the stream in an unknown state.
    ///
    /// ⚠️ Do not call while a request is in flight — the client is not
    /// multiplexed.
    pub async fn next_event(&mut self) -> Result<Event, Error> {
        if let Some(e) = self.event_buffer.pop_front() {
            return Ok(e);
        }
        let (resp_header, resp_payload) = self.stream.read().await?;

        // Авто-ACK на ProfileAboutToLoad — ДО буферизации события.
        if resp_header.packet_id == PacketId::ProfileAboutToLoad {
            // ACK payload: u32 acked_packet_id + u32 status_code
            let mut w = ByteWriter::new();
            w.write_u32(PacketId::ProfileAboutToLoad.as_raw()); // = 159
            w.write_u32(0); // NET_PACKET_STATUS_OK
            let payload = w.into_bytes();
            let header = Header::new(PacketId::Ack, DeviceId(0), payload.len() as u32);
            // Ошибку отправки игнорируем — если ACK не дошёл, сервер сам разберётся
            let _ = self.stream.send(&header, &payload).await;
        }
        if let Some(result) =
            parse_event(resp_header.packet_id, resp_header.device_id, &resp_payload)
        {
            return result.map_err(Error::Protocol);
        }
        Err(Error::Protocol(ProtocolError::NotAnEvent {
            got: resp_header.packet_id.as_raw(),
        }))
    }

    /// Wait for the next event, or return `Ok(None)` after `timeout`.
    ///
    /// Buffered events are returned immediately (without waiting).
    /// Otherwise blocks on the socket for up to `timeout`, then returns
    /// `Ok(None)` if no packet arrived.
    ///
    /// ⚠️ If the timeout fires mid-read (header or payload partially read),
    /// the stream may be left in an unknown state. The caller should
    /// reconnect. In practice this is rare — OpenRGB sends whole packets.
    ///
    /// ⚠️ **Not cancel-safe** for the same reason as
    /// [`next_event`](Self::next_event).
    pub async fn next_event_timeout(&mut self, timeout: Duration) -> Result<Option<Event>, Error> {
        if let Some(e) = self.event_buffer.pop_front() {
            return Ok(Some(e));
        }

        let prev = self.stream.timeout();
        self.stream.set_timeout(timeout);
        let result = self.stream.read().await;
        self.stream.set_timeout(prev);

        match result {
            Ok((resp_header, resp_payload)) => {
                if resp_header.packet_id == PacketId::ProfileAboutToLoad {
                    let mut w = ByteWriter::new();
                    w.write_u32(PacketId::ProfileAboutToLoad.as_raw());
                    w.write_u32(0);
                    let payload = w.into_bytes();
                    let header = Header::new(PacketId::Ack, DeviceId(0), payload.len() as u32);
                    let _ = self.stream.send(&header, &payload).await;
                }
                if let Some(result) =
                    parse_event(resp_header.packet_id, resp_header.device_id, &resp_payload)
                {
                    return Ok(Some(result?));
                }
                Err(Error::Protocol(ProtocolError::NotAnEvent {
                    got: resp_header.packet_id.as_raw(),
                }))
            }
            Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::TimedOut => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn buffer_event(&mut self, event: Event) {
        const MAX: usize = 1024;
        if self.event_buffer.len() >= MAX {
            self.event_buffer.pop_front();
        }
        self.event_buffer.push_back(event);
    }

    // ── Reconnect ───────────────────────────────────────────────────────

    /// Reconnect using the same address and client name.
    ///
    /// Drops the current connection, negotiates a fresh v6 session,
    /// re-registers the client name, and re-fetches the device list.
    /// **Cache is cleared** — `cached_*` calls return `None` until you
    /// call `get_controller_data` / `sync_controllers` again.
    ///
    /// Useful after a `ConnectionReset` / timeout. Fire-and-forget writes
    /// (`set_leds`, etc.) between failure and reconnect are lost.
    pub async fn reconnect(&mut self) -> Result<(), Error> {
        let _ = self.stream.shutdown().await;

        let mut stream = ProtocolStream::connect(self.addr).await?;

        let server_version = negotiate_protocol(&mut stream).await?;
        if server_version < 6 {
            return Err(Error::Protocol(ProtocolError::UnsupportedProtocolVersion(
                server_version,
            )));
        }

        let mut payload = Vec::with_capacity(self.client_name.len() + 1);
        payload.extend_from_slice(self.client_name.as_bytes());
        payload.push(0);
        let header = Header::new(PacketId::SetClientName, DeviceId(0), payload.len() as u32);
        stream.send(&header, &payload).await?;

        self.stream = stream;
        self.cache.clear();
        self.event_buffer.clear();
        self.server_flags = 0;
        self.send_client_flags().await?;
        self.refresh_device_ids().await?;
        Ok(())
    }

    // ── Device configuration ────────────────────────────────────────────

    /// Hide or unhide a controller.
    ///
    /// Hidden controllers stay addressable by `DeviceId` but are filtered
    /// out of OpenRGB GUI. Sets/clears [`controller_flag::HIDDEN`].
    ///
    /// Optimistically updates the cache; the server also sends a
    /// `SignalUpdate` with reason [`HIDDEN`](crate::signal_reason::HIDDEN)
    /// or [`UNHIDDEN`](crate::signal_reason::UNHIDDEN).
    pub async fn set_hidden(&mut self, id: DeviceId, hidden: bool) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        configure::serialize_set_hidden(hidden, &mut w);
        let payload = w.into_bytes();
        let header = Header::new(PacketId::SetHidden, id, payload.len() as u32);
        self.stream.send(&header, &payload).await?;

        if let Some(cached) = self.cache.get_mut(&id) {
            if hidden {
                cached.flags |= controller_flag::HIDDEN;
            } else {
                cached.flags &= !controller_flag::HIDDEN;
            }
        }
        Ok(())
    }

    /// Configure a controller's display name and flags.
    ///
    /// Requires [`controller_flag::MANUALLY_CONFIGURABLE_NAME`] to be set on
    /// the controller. If the controller isn't in the cache, it's fetched
    /// automatically.
    ///
    /// `new_flags` is the **complete** new flags word — to change only the
    /// name, pass `client.cached(id).unwrap().flags`. After this call, the
    /// server sets [`controller_flag::MANUALLY_CONFIGURED_NAME`] and uses
    /// `display_name` instead of `name` in GUI output.
    pub async fn configure_device(
        &mut self,
        id: DeviceId,
        new_flags: u32,
        display_name: &str,
    ) -> Result<(), Error> {
        if !self.cache.contains_key(&id) {
            self.get_controller_data(id).await?;
        }
        let flags = self.cache[&id].flags;
        if flags & controller_flag::MANUALLY_CONFIGURABLE_NAME == 0 {
            return Err(Error::Protocol(ProtocolError::FeatureNotSupported(
                "controller_flag::MANUALLY_CONFIGURABLE_NAME",
            )));
        }

        let mut w = ByteWriter::new();
        configure::serialize_configure_device(new_flags, display_name, &mut w)?;
        let payload = w.into_bytes();
        let header = Header::new(PacketId::ConfigureDevice, id, payload.len() as u32);
        self.stream.send(&header, &payload).await?;

        if let Some(cached) = self.cache.get_mut(&id) {
            cached.flags = new_flags | controller_flag::MANUALLY_CONFIGURED_NAME;
            cached.display_name = display_name.to_string();
        }
        Ok(())
    }

    /// Send a device-specific configuration JSON to the server.
    ///
    /// Requires [`controller_flag::MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC`] —
    /// checked against the cache (fetches if not cached).
    ///
    /// The JSON schema is device-specific and provided by the server in
    /// [`ControllerData::configuration`](crate::ControllerData::configuration).
    pub async fn set_device_specific_configuration(
        &mut self,
        id: DeviceId,
        json: &str,
    ) -> Result<(), Error> {
        if !self.cache.contains_key(&id) {
            self.get_controller_data(id).await?;
        }
        let flags = self.cache[&id].flags;
        if flags & controller_flag::MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC == 0 {
            return Err(Error::Protocol(ProtocolError::FeatureNotSupported(
                "controller_flag::MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC",
            )));
        }

        let mut w = ByteWriter::new();
        configure::serialize_device_specific_configuration(json, &mut w);
        let payload = w.into_bytes();
        let header = Header::new(
            PacketId::SetDeviceSpecificConfiguration,
            id,
            payload.len() as u32,
        );
        self.stream.send(&header, &payload).await?;

        if let Some(cached) = self.cache.get_mut(&id) {
            cached.flags |= controller_flag::MANUALLY_CONFIGURED_DEVICE_SPECIFIC;
            cached.configuration = json.to_string();
        }
        Ok(())
    }

    /// Send a device-specific configuration JSON for one zone.
    ///
    /// Requires [`controller_flag::MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC`] on
    /// the controller. `zone_idx` is the index into
    /// [`ControllerData::zones`](crate::ControllerData::zones).
    pub async fn set_device_specific_zone_configuration(
        &mut self,
        id: DeviceId,
        zone_idx: i32,
        json: &str,
    ) -> Result<(), Error> {
        if !self.cache.contains_key(&id) {
            self.get_controller_data(id).await?;
        }
        let flags = self.cache[&id].flags;
        if flags & controller_flag::MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC == 0 {
            return Err(Error::Protocol(ProtocolError::FeatureNotSupported(
                "controller_flag::MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC",
            )));
        }

        let mut w = ByteWriter::new();
        configure::serialize_device_specific_zone_configuration(zone_idx, json, &mut w)?;
        let payload = w.into_bytes();
        let header = Header::new(
            PacketId::SetDeviceSpecificZoneConfiguration,
            id,
            payload.len() as u32,
        );
        self.stream.send(&header, &payload).await?;
        Ok(())
    }

    // ── Internals ───────────────────────────────────────────────────────

    /// Send a request and wait for the matching response.
    ///
    /// Unsolicited packets that arrive while we wait are parsed and
    /// buffered via [`buffer_event`](Self::buffer_event).
    async fn request(
        &mut self,
        packet_id: PacketId,
        device_id: DeviceId,
        payload: &[u8],
    ) -> Result<Vec<u8>, Error> {
        let header = Header::new(packet_id, device_id, payload.len() as u32);
        self.stream.send(&header, payload).await?;

        loop {
            let (resp_header, resp_payload) = self.stream.read().await?;

            // Совпадение ID — это наш ответ, возвращаем.
            if resp_header.packet_id == packet_id {
                return Ok(resp_payload);
            }

            // Авто-ACK на ProfileAboutToLoad — ДО буферизации события.
            if resp_header.packet_id == PacketId::ProfileAboutToLoad {
                let mut w = ByteWriter::new();
                w.write_u32(PacketId::ProfileAboutToLoad.as_raw());
                w.write_u32(0);
                let payload = w.into_bytes();
                let header = Header::new(PacketId::Ack, DeviceId(0), payload.len() as u32);
                let _ = self.stream.send(&header, &payload).await;
            }
            if let Some(result) =
                parse_event(resp_header.packet_id, resp_header.device_id, &resp_payload)
            {
                self.buffer_event(result?);
                continue;
            }
            return Err(Error::Protocol(ProtocolError::UnexpectedPacketId {
                expected: packet_id.as_raw(),
                got: resp_header.packet_id.as_raw(),
            }));
        }
    }

    /// Whether the server granted us local client status.
    pub fn is_local_client(&self) -> bool {
        self.server_flags & server_flag::LOCAL_CLIENT != 0
    }

    /// Raw server capability flags from the last `SetServerFlags`.
    pub fn server_flags(&self) -> u32 {
        self.server_flags
    }

    async fn send_client_flags(&mut self) -> Result<(), Error> {
        let flags = client_flag::SUPPORTS_RGBCONTROLLER
            | client_flag::SUPPORTS_LOGMANAGER
            | client_flag::SUPPORTS_PROFILEMANAGER
            | client_flag::SUPPORTS_PLUGINMANAGER
            | client_flag::SUPPORTS_SETTINGSMANAGER
            | client_flag::REQUEST_LOCAL_CLIENT;
        let mut w = ByteWriter::new();
        w.write_u32(flags);
        let payload = w.into_bytes();
        let header = Header::new(PacketId::SetClientFlags, DeviceId(0), payload.len() as u32);
        self.stream.send(&header, &payload).await?;

        loop {
            let (h, p) = self.stream.read().await?;
            if h.packet_id == PacketId::SetServerFlags {
                let mut r = ByteReader::new(&p);
                self.server_flags = r.read_u32()?;
                return Ok(());
            }
            if let Some(result) = parse_event(h.packet_id, h.device_id, &p) {
                self.buffer_event(result?);
                continue;
            }
            return Err(Error::Protocol(ProtocolError::UnexpectedPacketId {
                expected: PacketId::SetServerFlags.as_raw(),
                got: h.packet_id.as_raw(),
            }));
        }
    }

    // ── Profile manager ──────────────────────────────────────────────────

    /// Fetch the list of profiles on the server.
    pub async fn profile_list(&mut self) -> Result<Vec<String>, Error> {
        let payload = self
            .request(PacketId::RequestProfileList, DeviceId(0), &[])
            .await?;
        Ok(parse_profile_list(&payload)?)
    }

    /// Save the current configuration as a new profile.
    ///
    /// Requires local client status — call `request_local_client().await?`
    /// first if you haven't already.
    pub async fn save_profile(&mut self, name: &str) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        serialize_profile_name(name, &mut w);
        let payload = w.into_bytes();
        let header = Header::new(
            PacketId::RequestSaveProfile,
            DeviceId(0),
            payload.len() as u32,
        );
        self.stream.send(&header, &payload).await
    }

    /// Load a profile by name.
    ///
    /// After loading, the server's controller states change. You should
    /// re-fetch all controllers (`sync_controllers`) and call `set_custom_mode`
    /// on each to apply the new state. This method does **not** do that
    /// automatically — callers decide when to refresh.
    pub async fn load_profile(&mut self, name: &str) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        serialize_profile_name(name, &mut w);
        let payload = w.into_bytes();
        let header = Header::new(
            PacketId::RequestLoadProfile,
            DeviceId(0),
            payload.len() as u32,
        );
        self.stream.send(&header, &payload).await
    }

    /// Delete a profile by name.
    ///
    /// Requires local client status.
    pub async fn delete_profile(&mut self, name: &str) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        serialize_profile_name(name, &mut w);
        let payload = w.into_bytes();
        let header = Header::new(
            PacketId::RequestDeleteProfile,
            DeviceId(0),
            payload.len() as u32,
        );
        self.stream.send(&header, &payload).await
    }

    /// Upload a JSON-formatted profile to the server.
    ///
    /// Requires local client status.
    pub async fn upload_profile(&mut self, json: &str) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        serialize_json(json, &mut w);
        let payload = w.into_bytes();
        let header = Header::new(PacketId::UploadProfile, DeviceId(0), payload.len() as u32);
        self.stream.send(&header, &payload).await
    }

    /// Download a profile as JSON from the server.
    pub async fn download_profile(&mut self, name: &str) -> Result<String, Error> {
        let mut w = ByteWriter::new();
        serialize_profile_name(name, &mut w);
        let payload = w.into_bytes();
        let resp = self
            .request(PacketId::DownloadProfile, DeviceId(0), &payload)
            .await?;
        Ok(parse_null_terminated(&resp)?)
    }

    /// Get the name of the active profile (empty string if none).
    pub async fn get_active_profile(&mut self) -> Result<String, Error> {
        let payload = self
            .request(PacketId::GetActiveProfile, DeviceId(0), &[])
            .await?;
        Ok(parse_null_terminated(&payload)?)
    }

    /// Clear the active profile.
    pub async fn clear_active_profile(&mut self) -> Result<(), Error> {
        let header = Header::new(PacketId::ClearActiveProfile, DeviceId(0), 0);
        self.stream.send(&header, &[]).await
    }

    // ── Zone geometry ───────────────────────────────────────────────────

    /// Resize a zone's LED count.
    ///
    /// Requires `zone_flag::MANUALLY_CONFIGURABLE_SIZE` (or
    /// `MANUALLY_CONFIGURABLE_SIZE_EFFECTS_ONLY`) on the zone. The controller
    /// is fetched into cache on demand if not present.
    pub async fn resize_zone(
        &mut self,
        id: DeviceId,
        zone_idx: u32,
        new_size: u32,
    ) -> Result<(), Error> {
        if !self.cache.contains_key(&id) {
            self.get_controller_data(id).await?;
        }
        let flags = self.zone_flags(id, zone_idx)?;
        let configurable = zone_flag::MANUALLY_CONFIGURABLE_SIZE
            | zone_flag::MANUALLY_CONFIGURABLE_SIZE_EFFECTS_ONLY;
        if flags & configurable == 0 {
            return Err(Error::Protocol(ProtocolError::FeatureNotSupported(
                "zone_flag::MANUALLY_CONFIGURABLE_SIZE",
            )));
        }

        let mut w = ByteWriter::new();
        configure_zone::serialize_resize_zone(zone_idx, new_size, &mut w);
        let payload = w.into_bytes();
        let header = Header::new(PacketId::ResizeZone, id, payload.len() as u32);
        self.stream.send(&header, &payload).await?;

        if let Some(cached) = self.cache.get_mut(&id) {
            if let Some(zone) = cached.zones.get_mut(zone_idx as usize) {
                zone.leds_count = new_size;
                zone.flags |= zone_flag::MANUALLY_CONFIGURED_SIZE;
            }
        }
        Ok(())
    }

    /// Clear all segments from a zone.
    ///
    /// Requires `zone_flag::MANUALLY_CONFIGURABLE_SEGMENTS` on the zone.
    pub async fn clear_segments(&mut self, id: DeviceId, zone_idx: u32) -> Result<(), Error> {
        if !self.cache.contains_key(&id) {
            self.get_controller_data(id).await?;
        }
        let flags = self.zone_flags(id, zone_idx)?;
        if flags & zone_flag::MANUALLY_CONFIGURABLE_SEGMENTS == 0 {
            return Err(Error::Protocol(ProtocolError::FeatureNotSupported(
                "zone_flag::MANUALLY_CONFIGURABLE_SEGMENTS",
            )));
        }

        let mut w = ByteWriter::new();
        configure_zone::serialize_clear_segments(zone_idx, &mut w);
        let payload = w.into_bytes();
        let header = Header::new(PacketId::ClearSegments, id, payload.len() as u32);
        self.stream.send(&header, &payload).await?;

        if let Some(cached) = self.cache.get_mut(&id) {
            if let Some(zone) = cached.zones.get_mut(zone_idx as usize) {
                zone.segments.clear();
                zone.flags &= !zone_flag::MANUALLY_CONFIGURED_SEGMENTS;
            }
        }
        Ok(())
    }

    /// Append a segment to a zone.
    ///
    /// Requires `zone_flag::MANUALLY_CONFIGURABLE_SEGMENTS` on the zone.
    pub async fn add_segment(
        &mut self,
        id: DeviceId,
        zone_idx: u32,
        segment: &ZoneSegment,
    ) -> Result<(), Error> {
        if !self.cache.contains_key(&id) {
            self.get_controller_data(id).await?;
        }
        let flags = self.zone_flags(id, zone_idx)?;
        if flags & zone_flag::MANUALLY_CONFIGURABLE_SEGMENTS == 0 {
            return Err(Error::Protocol(ProtocolError::FeatureNotSupported(
                "zone_flag::MANUALLY_CONFIGURABLE_SEGMENTS",
            )));
        }

        let mut w = ByteWriter::new();
        configure_zone::serialize_add_segment(zone_idx, segment, &mut w)?;
        let payload = w.into_bytes();
        let header = Header::new(PacketId::AddSegment, id, payload.len() as u32);
        self.stream.send(&header, &payload).await?;

        if let Some(cached) = self.cache.get_mut(&id) {
            if let Some(zone) = cached.zones.get_mut(zone_idx as usize) {
                zone.segments.push(segment.clone());
                zone.flags |= zone_flag::MANUALLY_CONFIGURED_SEGMENTS;
            }
        }
        Ok(())
    }

    /// Replace a zone's configuration.
    ///
    /// `zone` is the complete new zone descriptor. The server decides which
    /// properties to update based on the `MANUALLY_CONFIGURED_*` flags in
    /// `zone.flags` — set those flags to mark what you're changing.
    ///
    /// Requires at least one `MANUALLY_CONFIGURABLE_*` flag on the current
    /// zone; returns `FeatureNotSupported` if none is set.
    pub async fn configure_zone(
        &mut self,
        id: DeviceId,
        zone_idx: u32,
        zone: &ZoneData,
    ) -> Result<(), Error> {
        if !self.cache.contains_key(&id) {
            self.get_controller_data(id).await?;
        }
        let flags = self.zone_flags(id, zone_idx)?;
        let any_configurable = zone_flag::MANUALLY_CONFIGURABLE_SIZE
            | zone_flag::MANUALLY_CONFIGURABLE_SIZE_EFFECTS_ONLY
            | zone_flag::MANUALLY_CONFIGURABLE_NAME
            | zone_flag::MANUALLY_CONFIGURABLE_TYPE
            | zone_flag::MANUALLY_CONFIGURABLE_MATRIX_MAP
            | zone_flag::MANUALLY_CONFIGURABLE_SEGMENTS
            | zone_flag::MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC;
        if flags & any_configurable == 0 {
            return Err(Error::Protocol(ProtocolError::FeatureNotSupported(
                "no MANUALLY_CONFIGURABLE_* flags on zone",
            )));
        }

        let mut w = ByteWriter::new();
        configure_zone::serialize_configure_zone(zone_idx, zone, &mut w)?;
        let payload = w.into_bytes();
        let header = Header::new(PacketId::ConfigureZone, id, payload.len() as u32);
        self.stream.send(&header, &payload).await?;

        if let Some(cached) = self.cache.get_mut(&id) {
            if let Some(cached_zone) = cached.zones.get_mut(zone_idx as usize) {
                *cached_zone = zone.clone();
            }
        }
        Ok(())
    }

    /// Look up a zone's flags from the cache.
    fn zone_flags(&self, id: DeviceId, zone_idx: u32) -> Result<u32, Error> {
        let data = self.cache.get(&id).ok_or({
            Error::Protocol(ProtocolError::FeatureNotSupported(
                "controller not in cache — call get_controller_data first",
            ))
        })?;
        let idx = zone_idx as usize;
        let zone = data.zones.get(idx).ok_or({
            Error::Protocol(ProtocolError::ZoneIndexOutOfRange {
                idx,
                count: data.zones.len(),
            })
        })?;
        Ok(zone.flags)
    }

    // ── SettingsManager ────────────────────────────────────────────────

    /// Read a settings value by key (returns JSON string).
    pub async fn get_settings(&mut self, key: &str) -> Result<String, Error> {
        let mut w = ByteWriter::new();
        settings::serialize_settings_key(key, &mut w);
        let payload = w.into_bytes();
        let resp = self
            .request(PacketId::GetSettings, DeviceId(0), &payload)
            .await?;
        Ok(parse_null_terminated(&resp)?)
    }

    /// Read the JSON schema for a settings key.
    pub async fn get_settings_schema(&mut self, key: &str) -> Result<String, Error> {
        let mut w = ByteWriter::new();
        settings::serialize_settings_key(key, &mut w);
        let payload = w.into_bytes();
        let resp = self
            .request(PacketId::GetSettingsSchema, DeviceId(0), &payload)
            .await?;
        Ok(parse_null_terminated(&resp)?)
    }

    /// Replace settings (JSON string). Requires local client status.
    pub async fn set_settings(&mut self, json: &str) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        settings::serialize_settings_json(json, &mut w);
        let payload = w.into_bytes();
        let header = Header::new(PacketId::SetSettings, DeviceId(0), payload.len() as u32);
        self.stream.send(&header, &payload).await
    }

    /// Merge-patch settings (JSON string). Requires local client status.
    pub async fn modify_settings(&mut self, json: &str) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        settings::serialize_settings_json(json, &mut w);
        let payload = w.into_bytes();
        let header = Header::new(PacketId::ModifySettings, DeviceId(0), payload.len() as u32);
        self.stream.send(&header, &payload).await
    }

    /// Persist settings to disk. Requires local client status.
    pub async fn save_settings(&mut self) -> Result<(), Error> {
        let header = Header::new(PacketId::SaveSettings, DeviceId(0), 0);
        self.stream.send(&header, &[]).await
    }

    // ── Fingerprints & resync ──────────────────────────────────────────

    /// Look up a controller by its stable fingerprint.
    ///
    /// Only searches the cache — does not fetch. Populate the cache
    /// first with `sync_controllers()` / `get_controller_data()`.
    pub fn find_by_fingerprint(&self, fp: &str) -> Option<DeviceId> {
        self.cache
            .iter()
            .find(|(_, data)| data.fingerprint().as_str() == fp)
            .map(|(id, _)| *id)
    }

    /// Re-fetch the device list and all controller data, returning a diff
    /// keyed by stable [`DeviceFingerprint`] (not `DeviceId`).
    ///
    /// **Atomic on error:** if any request fails, the cache is left
    /// untouched (the old snapshot stays usable).
    ///
    /// **Does not wait for a rescan to finish.** If you triggered
    /// `rescan_devices()`, wait for `Event::DetectionComplete` (or
    /// `DeviceListUpdated` after it settles) before calling this —
    /// otherwise you'll diff against a half-populated list.
    ///
    /// # Example
    ///
    /// ```no_run
    /// # use openrgb_rs_helper::*;
    /// # async fn demo(client: &mut OpenRgbClient) -> Result<(), Error> {
    /// let changes = client.resync_devices().await?;
    /// for (fp, old, new) in &changes.id_changed {
    ///     println!("{fp}: {old:?} -> {new:?}");
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub async fn resync_devices(&mut self) -> Result<DeviceChanges, Error> {
        // Snapshot before — keyed by fingerprint.
        let before: HashMap<DeviceFingerprint, DeviceId> = self
            .cache
            .iter()
            .map(|(id, data)| (data.fingerprint(), *id))
            .collect();

        // Fetch fresh list.
        let list_payload = self
            .request(PacketId::RequestControllerCount, DeviceId(0), &[])
            .await?;
        let list = ControllerList::parse(&list_payload)?;

        // Fetch all controller data into a fresh map (no mutation of
        // `self.cache` until all fetches succeed).
        let mut new_cache: HashMap<DeviceId, ControllerData> =
            HashMap::with_capacity(list.device_ids.len());
        for &id in &list.device_ids {
            let mut w = ByteWriter::new();
            w.write_u32(6);
            let payload = w.into_bytes();
            let resp = self
                .request(PacketId::RequestControllerData, id, &payload)
                .await?;
            let mut r = ByteReader::new(&resp);
            let data = ControllerData::parse(&mut r)?;
            new_cache.insert(id, data);
        }

        // Commit both atomically.
        self.device_ids = list.device_ids;
        self.cache = new_cache;

        // Diff.
        let after: HashMap<DeviceFingerprint, DeviceId> = self
            .cache
            .iter()
            .map(|(id, data)| (data.fingerprint(), *id))
            .collect();

        let mut changes = DeviceChanges::default();
        for (fp, new_id) in &after {
            match before.get(fp) {
                Some(old_id) if old_id == new_id => changes.unchanged.push(fp.clone()),
                Some(old_id) => changes.id_changed.push((fp.clone(), *old_id, *new_id)),
                None => changes.added.push(fp.clone()),
            }
        }
        for fp in before.keys() {
            if !after.contains_key(fp) {
                changes.removed.push(fp.clone());
            }
        }
        Ok(changes)
    }

    // ── PluginManager ──────────────────────────────────────────────────

    /// List installed plugins.
    pub async fn plugin_list(&mut self) -> Result<Vec<PluginInfo>, Error> {
        let payload = self
            .request(PacketId::GetPluginList, DeviceId(0), &[])
            .await?;
        Ok(plugin::parse_plugin_list(&payload)?)
    }

    /// Send a plugin-specific message; waits for the reply.
    ///
    /// `plugin_index` comes from [`PluginInfo::index`]; `packet_type` is
    /// defined by the plugin (see its SDK docs, e.g. Effects plugin).
    /// If the plugin doesn't reply, the stream timeout fires.
    pub async fn plugin_specific(
        &mut self,
        plugin_index: u32,
        packet_type: u32,
        data: &[u8],
    ) -> Result<Vec<u8>, Error> {
        let mut w = ByteWriter::new();
        w.write_u32(packet_type);
        w.write_bytes(data);
        let payload = w.into_bytes();
        self.request(PacketId::PluginSpecific, DeviceId(plugin_index), &payload)
            .await
    }

    // ── LogManager ─────────────────────────────────────────────────────

    /// Clear the server's log buffer.
    pub async fn clear_log_buffer(&mut self) -> Result<(), Error> {
        let header = Header::new(PacketId::ClearLogBuffer, DeviceId(0), 0);
        self.stream.send(&header, &[]).await
    }

    /// Ask server to start sending `LoggedEntry` events.
    pub async fn get_log_buffer(&mut self) -> Result<(), Error> {
        let header = Header::new(PacketId::GetLogBuffer, DeviceId(0), 0);
        self.stream.send(&header, &[]).await
    }

    /// Get the current log level.
    pub async fn get_log_level(&mut self) -> Result<u32, Error> {
        let payload = self
            .request(PacketId::GetLogLevel, DeviceId(0), &[])
            .await?;
        let mut r = ByteReader::new(&payload);
        Ok(r.read_u32()?)
    }

    /// Set the log level on the server.
    pub async fn set_log_level(&mut self, level: u32) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        w.write_u32(level);
        let payload = w.into_bytes();
        let header = Header::new(PacketId::SetLogLevel, DeviceId(0), payload.len() as u32);
        self.stream.send(&header, &payload).await
    }

    // ── Device info queries & rescan ───────────────────────────────────

    /// Ask the server to rescan devices.
    pub async fn rescan_devices(&mut self) -> Result<(), Error> {
        let header = Header::new(PacketId::RequestRescanDevices, DeviceId(0), 0);
        self.stream.send(&header, &[]).await
    }

    /// Query I2C bus info. Returns `(count, raw_bytes)` — format of each
    /// entry is undocumented in the SDK.
    pub async fn i2c_bus_info(&mut self) -> Result<(u16, Vec<u8>), Error> {
        let payload = self
            .request(PacketId::GetI2cBusInfo, DeviceId(0), &[])
            .await?;
        Ok(device_info::parse_i2c_bus_info(&payload)?)
    }

    /// Query attached HID devices.
    pub async fn hid_device_info(&mut self) -> Result<Vec<HidDeviceInfo>, Error> {
        let payload = self
            .request(PacketId::GetHidDeviceInfo, DeviceId(0), &[])
            .await?;
        Ok(device_info::parse_hid_device_info(&payload)?)
    }

    /// Query attached USB devices.
    pub async fn usb_device_info(&mut self) -> Result<Vec<UsbDeviceInfo>, Error> {
        let payload = self
            .request(PacketId::GetUsbDeviceInfo, DeviceId(0), &[])
            .await?;
        Ok(device_info::parse_usb_device_info(&payload)?)
    }

    /// Query available serial ports.
    pub async fn serial_ports(&mut self) -> Result<Vec<String>, Error> {
        let payload = self
            .request(PacketId::GetSerialPorts, DeviceId(0), &[])
            .await?;
        Ok(device_info::parse_serial_ports(&payload)?)
    }

    /// Query USB serial port info.
    pub async fn usb_serial_ports(&mut self) -> Result<Vec<UsbSerialPort>, Error> {
        let payload = self
            .request(PacketId::GetUsbSerialPorts, DeviceId(0), &[])
            .await?;
        Ok(device_info::parse_usb_serial_ports(&payload)?)
    }
}

/// Send `RequestProtocolVersion(6)` and parse the server's reply.
///
/// Assumes the stream is fresh (no packets in flight).
async fn negotiate_protocol(stream: &mut ProtocolStream) -> Result<u32, Error> {
    let mut w = ByteWriter::new();
    w.write_u32(6);
    let payload = w.into_bytes();
    let header = Header::new(
        PacketId::RequestProtocolVersion,
        DeviceId(0),
        payload.len() as u32,
    );
    stream.send(&header, &payload).await?;

    loop {
        let (resp_header, resp_payload) = stream.read().await?;
        if resp_header.packet_id == PacketId::RequestProtocolVersion {
            if resp_payload.len() != 4 {
                return Err(Error::Protocol(ProtocolError::UnexpectedEof {
                    needed: 4,
                    got: resp_payload.len(),
                }));
            }
            let mut r = ByteReader::new(&resp_payload);
            return Ok(r.read_u32()?);
        }
        // Unsolicited packets during negotiation — ignore.
        if parse_event(resp_header.packet_id, resp_header.device_id, &resp_payload).is_some() {
            continue;
        }
        return Err(Error::Protocol(ProtocolError::UnexpectedPacketId {
            expected: PacketId::RequestProtocolVersion.as_raw(),
            got: resp_header.packet_id.as_raw(),
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::packets::{ColorMode, LedData, ModeData, ZoneData, ZoneType};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// Helper: mock server handshake (RequestProtocolVersion + SetClientName).
    /// Returns the socket ready to handle subsequent packets.
    async fn mock_handshake(sock: &mut tokio::net::TcpStream) {
        let mut buf = [0u8; 16];
        // RequestProtocolVersion
        sock.read_exact(&mut buf).await.unwrap();
        let h = Header::parse(&buf).unwrap();
        assert_eq!(h.packet_id, PacketId::RequestProtocolVersion);
        let mut vbuf = [0u8; 4];
        sock.read_exact(&mut vbuf).await.unwrap();
        let mut w = ByteWriter::new();
        w.write_u32(6);
        let payload = w.into_bytes();
        let resp = Header::new(PacketId::RequestProtocolVersion, DeviceId(0), 4);
        sock.write_all(&resp.serialize()).await.unwrap();
        sock.write_all(&payload).await.unwrap();

        // SetClientName
        sock.read_exact(&mut buf).await.unwrap();
        let h = Header::parse(&buf).unwrap();
        assert_eq!(h.packet_id, PacketId::SetClientName);
        let mut p = vec![0u8; h.packet_size as usize];
        sock.read_exact(&mut p).await.unwrap();

        // SetClientFlags (client → server)
        sock.read_exact(&mut buf).await.unwrap();
        let h = Header::parse(&buf).unwrap();
        assert_eq!(h.packet_id, PacketId::SetClientFlags);
        let mut fbuf = vec![0u8; h.packet_size as usize];
        sock.read_exact(&mut fbuf).await.unwrap();

        // Server responds with SetServerFlags (local client, no capability)
        let mut w = ByteWriter::new();
        w.write_u32(crate::consts::server_flag::LOCAL_CLIENT);
        let payload = w.into_bytes();
        let resp = Header::new(PacketId::SetServerFlags, DeviceId(0), payload.len() as u32);
        sock.write_all(&resp.serialize()).await.unwrap();
        sock.write_all(&payload).await.unwrap();
    }

    fn mock_controller(id: u32) -> ControllerData {
        ControllerData {
            device_type: 5,
            name: format!("Mock {id}"),
            vendor: "Test".into(),
            description: "".into(),
            version: "0".into(),
            serial: "".into(),
            location: "".into(),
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
                colors: vec![],
            }],
            zones: vec![ZoneData {
                name: "Zone".into(),
                zone_type: ZoneType::Linear,
                leds_min: 1,
                leds_max: 3,
                leds_count: 3,
                matrix: None,
                segments: vec![],
                flags: 0,
                active_mode: -1,
                modes: vec![],
                display_name: "".into(),
            }],
            leds: vec![
                LedData { name: "L1".into() },
                LedData { name: "L2".into() },
                LedData { name: "L3".into() },
            ],
            colors: vec![],
            led_display_names: vec![],
            flags: 0,
            display_name: "".into(),
            configuration: "".into(),
        }
    }

    async fn mock_controller_count(sock: &mut tokio::net::TcpStream, ids: Vec<DeviceId>) {
        let mut buf = [0u8; 16];
        sock.read_exact(&mut buf).await.unwrap();
        let h = Header::parse(&buf).unwrap();
        assert_eq!(h.packet_id, PacketId::RequestControllerCount);
        assert_eq!(h.packet_size, 0);

        let mut w = ByteWriter::new();
        ControllerList { device_ids: ids }
            .serialize(&mut w)
            .unwrap();
        let payload = w.into_bytes();
        let resp = Header::new(
            PacketId::RequestControllerCount,
            DeviceId(0),
            payload.len() as u32,
        );
        sock.write_all(&resp.serialize()).await.unwrap();
        sock.write_all(&payload).await.unwrap();
    }

    #[tokio::test]
    async fn connect_and_list_controllers() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            mock_handshake(&mut sock).await;
            mock_controller_count(&mut sock, vec![DeviceId(1), DeviceId(2), DeviceId(42)]).await;
        });

        let client = OpenRgbClient::connect(addr).await.unwrap();
        assert_eq!(
            client.device_ids(),
            &[DeviceId(1), DeviceId(2), DeviceId(42)]
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn get_data_and_set_leds() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            mock_handshake(&mut sock).await;
            mock_controller_count(&mut sock, vec![DeviceId(7)]).await;

            let mut buf = [0u8; 16];

            // RequestControllerData(7)
            sock.read_exact(&mut buf).await.unwrap();
            let h = Header::parse(&buf).unwrap();
            assert_eq!(h.packet_id, PacketId::RequestControllerData);
            assert_eq!(h.device_id, DeviceId(7));
            assert_eq!(h.packet_size, 4);
            let mut vbuf = [0u8; 4];
            sock.read_exact(&mut vbuf).await.unwrap();

            let data = mock_controller(7);
            let mut w = ByteWriter::new();
            data.serialize(&mut w).unwrap();
            let payload = w.into_bytes();
            let resp = Header::new(
                PacketId::RequestControllerData,
                DeviceId(7),
                payload.len() as u32,
            );
            sock.write_all(&resp.serialize()).await.unwrap();
            sock.write_all(&payload).await.unwrap();

            // SetCustomMode(7)
            sock.read_exact(&mut buf).await.unwrap();
            let h = Header::parse(&buf).unwrap();
            assert_eq!(h.packet_id, PacketId::SetCustomMode);
            assert_eq!(h.device_id, DeviceId(7));

            // UpdateLeds(7): 18 bytes payload
            sock.read_exact(&mut buf).await.unwrap();
            let h = Header::parse(&buf).unwrap();
            assert_eq!(h.packet_id, PacketId::UpdateLeds);
            assert_eq!(h.device_id, DeviceId(7));
            let mut payload = vec![0u8; h.packet_size as usize];
            sock.read_exact(&mut payload).await.unwrap();
            assert_eq!(payload.len(), 18);
        });

        let mut client = OpenRgbClient::connect(addr).await.unwrap();
        assert_eq!(client.device_ids(), &[DeviceId(7)]);
        let data = client.get_controller_data(DeviceId(7)).await.unwrap();
        assert_eq!(data.name, "Mock 7");
        assert_eq!(data.leds.len(), 3);
        client.set_custom_mode(DeviceId(7)).await.unwrap();
        client
            .set_leds(DeviceId(7), &[Color::new(255, 0, 0); 3])
            .await
            .unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn execute_sends_batch_in_one_write() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            mock_handshake(&mut sock).await;
            mock_controller_count(&mut sock, vec![DeviceId(1), DeviceId(2)]).await;

            // 2 devices × [SetCustomMode(16) + UpdateLeds(16+14=30)] = 92
            let mut expected = [0u8; 92];
            sock.read_exact(&mut expected).await.unwrap();

            let h = Header::parse(&expected[0..16]).unwrap();
            assert_eq!(h.packet_id, PacketId::SetCustomMode);
            assert_eq!(h.device_id, DeviceId(1));

            let h = Header::parse(&expected[16..32]).unwrap();
            assert_eq!(h.packet_id, PacketId::UpdateLeds);
            assert_eq!(h.device_id, DeviceId(1));
            assert_eq!(h.packet_size, 14);

            let h = Header::parse(&expected[46..62]).unwrap();
            assert_eq!(h.packet_id, PacketId::SetCustomMode);
            assert_eq!(h.device_id, DeviceId(2));

            let h = Header::parse(&expected[62..78]).unwrap();
            assert_eq!(h.packet_id, PacketId::UpdateLeds);
            assert_eq!(h.device_id, DeviceId(2));
            assert_eq!(h.packet_size, 14);
        });

        let mut client = OpenRgbClient::connect(addr).await.unwrap();
        let colors = [Color::new(255, 0, 0), Color::new(0, 255, 0)];
        client
            .execute(
                Command::new()
                    .set_custom_mode(DeviceId(1))
                    .set_leds(DeviceId(1), &colors)
                    .set_custom_mode(DeviceId(2))
                    .set_leds(DeviceId(2), &colors),
            )
            .await
            .unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn sync_controllers_caches_all() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            mock_handshake(&mut sock).await;
            mock_controller_count(&mut sock, vec![DeviceId(1), DeviceId(2)]).await;

            for id in [DeviceId(1), DeviceId(2)] {
                let mut buf = [0u8; 16];
                sock.read_exact(&mut buf).await.unwrap();
                let h = Header::parse(&buf).unwrap();
                assert_eq!(h.packet_id, PacketId::RequestControllerData);
                assert_eq!(h.device_id, id);
                let mut vbuf = [0u8; 4];
                sock.read_exact(&mut vbuf).await.unwrap();

                let data = mock_controller(id.raw());
                let mut w = ByteWriter::new();
                data.serialize(&mut w).unwrap();
                let payload = w.into_bytes();
                let resp = Header::new(PacketId::RequestControllerData, id, payload.len() as u32);
                sock.write_all(&resp.serialize()).await.unwrap();
                sock.write_all(&payload).await.unwrap();
            }
        });

        let mut client = OpenRgbClient::connect(addr).await.unwrap();
        client.sync_controllers().await.unwrap();

        let cached: Vec<DeviceId> = client.cached_all().map(|(id, _)| id).collect();
        assert_eq!(cached.len(), 2);
        assert!(client.cached(DeviceId(1)).is_some());
        assert!(client.cached(DeviceId(2)).is_some());

        server.await.unwrap();
    }

    #[tokio::test]
    async fn set_hidden_sends_and_updates_cache() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            mock_handshake(&mut sock).await;
            mock_controller_count(&mut sock, vec![DeviceId(7)]).await;

            // RequestControllerData(7) — triggered by set_hidden via cache miss? No,
            // set_hidden does NOT auto-fetch. We cache-update only if present.
            // So no get_controller_data here.
            let mut buf = [0u8; 16];
            sock.read_exact(&mut buf).await.unwrap();
            let h = Header::parse(&buf).unwrap();
            assert_eq!(h.packet_id, PacketId::SetHidden);
            assert_eq!(h.device_id, DeviceId(7));
            assert_eq!(h.packet_size, 1);
            let mut payload = [0u8; 1];
            sock.read_exact(&mut payload).await.unwrap();
            assert_eq!(payload[0], 1);
        });

        let mut client = OpenRgbClient::connect(addr).await.unwrap();
        client.set_hidden(DeviceId(7), true).await.unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn configure_device_requires_flag() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            mock_handshake(&mut sock).await;
            mock_controller_count(&mut sock, vec![DeviceId(7)]).await;

            // configure_device auto-fetches on cache miss → RequestControllerData
            let mut buf = [0u8; 16];
            sock.read_exact(&mut buf).await.unwrap();
            let h = Header::parse(&buf).unwrap();
            assert_eq!(h.packet_id, PacketId::RequestControllerData);
            let mut vbuf = [0u8; 4];
            sock.read_exact(&mut vbuf).await.unwrap();

            // mock_controller(7) has flags = 0 → no MANUALLY_CONFIGURABLE_NAME
            let data = mock_controller(7);
            let mut w = ByteWriter::new();
            data.serialize(&mut w).unwrap();
            let payload = w.into_bytes();
            let resp = Header::new(
                PacketId::RequestControllerData,
                DeviceId(7),
                payload.len() as u32,
            );
            sock.write_all(&resp.serialize()).await.unwrap();
            sock.write_all(&payload).await.unwrap();
        });

        let mut client = OpenRgbClient::connect(addr).await.unwrap();
        let err = client
            .configure_device(DeviceId(7), 0, "New Name")
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            Error::Protocol(ProtocolError::FeatureNotSupported(_))
        ));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn resize_zone_sends_packet() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            mock_handshake(&mut sock).await;
            mock_controller_count(&mut sock, vec![DeviceId(7)]).await;

            // resize_zone auto-fetches on cache miss
            let mut buf = [0u8; 16];
            sock.read_exact(&mut buf).await.unwrap();
            let h = Header::parse(&buf).unwrap();
            assert_eq!(h.packet_id, PacketId::RequestControllerData);
            let mut vbuf = [0u8; 4];
            sock.read_exact(&mut vbuf).await.unwrap();

            let mut data = mock_controller(7);
            data.zones[0].flags = crate::consts::zone_flag::MANUALLY_CONFIGURABLE_SIZE;
            let mut w = ByteWriter::new();
            data.serialize(&mut w).unwrap();
            let payload = w.into_bytes();
            let resp = Header::new(
                PacketId::RequestControllerData,
                DeviceId(7),
                payload.len() as u32,
            );
            sock.write_all(&resp.serialize()).await.unwrap();
            sock.write_all(&payload).await.unwrap();

            // ResizeZone
            sock.read_exact(&mut buf).await.unwrap();
            let h = Header::parse(&buf).unwrap();
            assert_eq!(h.packet_id, PacketId::ResizeZone);
            assert_eq!(h.device_id, DeviceId(7));
            assert_eq!(h.packet_size, 8);
            let mut payload = [0u8; 8];
            sock.read_exact(&mut payload).await.unwrap();
            assert_eq!(i32::from_le_bytes(payload[0..4].try_into().unwrap()), 0);
            assert_eq!(i32::from_le_bytes(payload[4..8].try_into().unwrap()), 47);
        });

        let mut client = OpenRgbClient::connect(addr).await.unwrap();
        client.resize_zone(DeviceId(7), 0, 47).await.unwrap();
        assert_eq!(client.cached(DeviceId(7)).unwrap().zones[0].leds_count, 47);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn resize_zone_rejects_zone_without_flag() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            mock_handshake(&mut sock).await;
            mock_controller_count(&mut sock, vec![DeviceId(7)]).await;

            // Fetch happens
            let mut buf = [0u8; 16];
            sock.read_exact(&mut buf).await.unwrap();
            let h = Header::parse(&buf).unwrap();
            assert_eq!(h.packet_id, PacketId::RequestControllerData);
            let mut vbuf = [0u8; 4];
            sock.read_exact(&mut vbuf).await.unwrap();

            // mock_controller has zone flags = 0 → no configurable size
            let data = mock_controller(7);
            let mut w = ByteWriter::new();
            data.serialize(&mut w).unwrap();
            let payload = w.into_bytes();
            let resp = Header::new(
                PacketId::RequestControllerData,
                DeviceId(7),
                payload.len() as u32,
            );
            sock.write_all(&resp.serialize()).await.unwrap();
            sock.write_all(&payload).await.unwrap();
            // No further packets — client should error before sending
        });

        let mut client = OpenRgbClient::connect(addr).await.unwrap();
        let err = client.resize_zone(DeviceId(7), 0, 47).await.unwrap_err();
        assert!(matches!(
            err,
            Error::Protocol(ProtocolError::FeatureNotSupported(_))
        ));
        server.await.unwrap();
    }
}
```````

## File: src/client/stream.rs
```````rust
//! Async OpenRGB packet stream over TCP.
//!
//! Named `ProtocolStream` (not `AsyncProtocolStream`) since the sync
//! variant was removed — the `Async` prefix would be redundant.

use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, ToSocketAddrs};

use crate::error::Error;
use crate::protocol::{Header, HEADER_SIZE};

/// Default read timeout per packet.
///
/// If a `request` doesn't get a response in this window, we surface an
/// `io::ErrorKind::TimedOut` instead of hanging forever.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

/// Async OpenRGB packet stream over TCP.
#[derive(Debug)]
pub struct ProtocolStream {
    stream: TcpStream,
    timeout: Duration,
}

impl ProtocolStream {
    /// Open a TCP connection and configure the socket for low-latency
    /// packet exchange.
    ///
    /// Sets `TCP_NODELAY` (kills Nagle's algorithm — critical for high-FPS
    /// LED updates, since our packets are tiny) and applies
    /// [`DEFAULT_TIMEOUT`] to each `read`.
    pub async fn connect(addr: impl ToSocketAddrs) -> Result<Self, Error> {
        let stream = TcpStream::connect(addr).await?;
        stream.set_nodelay(true)?;
        Ok(Self {
            stream,
            timeout: DEFAULT_TIMEOUT,
        })
    }

    /// Override the timeout applied to each `read` call.
    pub fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    /// The remote address this stream is connected to.
    pub fn peer_addr(&self) -> io::Result<SocketAddr> {
        self.stream.peer_addr()
    }

    /// Send one full packet (header + payload).
    pub async fn send(&mut self, header: &Header, payload: &[u8]) -> Result<(), Error> {
        debug_assert_eq!(
            header.packet_size as usize,
            payload.len(),
            "header.packet_size must equal payload length"
        );
        self.stream.write_all(&header.serialize()).await?;
        if !payload.is_empty() {
            self.stream.write_all(payload).await?;
        }
        Ok(())
    }

    /// Read one full packet from the server, with a per-read timeout.
    ///
    /// The timeout applies to the header read and the payload read
    /// separately — a slow-drip server could stretch total time to
    /// `2 * timeout`, but cannot hang forever.
    pub async fn read(&mut self) -> Result<(Header, Vec<u8>), Error> {
        let mut header_buf = [0u8; HEADER_SIZE];
        tokio::time::timeout(self.timeout, self.stream.read_exact(&mut header_buf))
            .await
            .map_err(|_| {
                Error::Io(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "timed out reading packet header",
                ))
            })??;
        let header = Header::parse(&header_buf)?;

        let size = header.packet_size as usize;
        let mut payload = vec![0u8; size];
        if size > 0 {
            tokio::time::timeout(self.timeout, self.stream.read_exact(&mut payload))
                .await
                .map_err(|_| {
                    Error::Io(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "timed out reading packet payload",
                    ))
                })??;
        }
        Ok((header, payload))
    }

    /// Write raw bytes to the socket (one `write_all` for the whole slice).
    ///
    /// Used by the `Command` batch API to send multiple concatenated
    /// packets in a single TCP write.
    pub async fn write_raw(&mut self, bytes: &[u8]) -> Result<(), Error> {
        if !bytes.is_empty() {
            self.stream.write_all(bytes).await?;
        }
        Ok(())
    }

    /// Current per-read timeout.
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Shutdown the write half of the socket, sending FIN to the peer.
    ///
    /// Used by `reconnect` to free the server's accept slot before
    /// opening a new connection. Errors are usually harmless here (the
    /// peer may have already closed), so callers often ignore them.
    pub async fn shutdown(&mut self) -> Result<(), Error> {
        self.stream.shutdown().await?;
        Ok(())
    }
}
```````

## File: src/protocol/packets/configure_zone.rs
```````rust
//! Zone configuration payloads: ResizeZone, ClearSegments, AddSegment,
//! ConfigureZone.
//!
//! Wire formats per SDK docs:
//!
//! - `ResizeZone`     — `i32 zone_idx`, `i32 new_size`.
//! - `ClearSegments`  — `i32 zone_idx`.
//! - `AddSegment`     — `u32 data_size`, `u32 zone_idx`, `Segment Data`.
//! - `ConfigureZone`  — `u32 data_size`, `u32 zone_idx`, `Zone Data`.

use crate::error::ProtocolError;
use crate::protocol::packets::{ZoneData, ZoneSegment};
use crate::protocol::ByteWriter;

/// Payload of `NET_PACKET_ID_RGBCONTROLLER_RESIZEZONE` (1000).
///
/// No `data_size` field — payload is exactly 8 bytes.
pub fn serialize_resize_zone(zone_idx: u32, new_size: u32, w: &mut ByteWriter) {
    w.write_i32(zone_idx as i32);
    w.write_i32(new_size as i32);
}

/// Payload of `NET_PACKET_ID_RGBCONTROLLER_CLEARSEGMENTS` (1001).
///
/// No `data_size` field — payload is exactly 4 bytes.
pub fn serialize_clear_segments(zone_idx: u32, w: &mut ByteWriter) {
    w.write_i32(zone_idx as i32);
}

/// Payload of `NET_PACKET_ID_RGBCONTROLLER_ADDSEGMENT` (1002).
pub fn serialize_add_segment(
    zone_idx: u32,
    segment: &ZoneSegment,
    w: &mut ByteWriter,
) -> Result<(), ProtocolError> {
    let mut seg_w = ByteWriter::new();
    segment.serialize(&mut seg_w)?;
    let seg_bytes = seg_w.into_bytes();

    let data_size = 4 + 4 + seg_bytes.len() as u32;
    w.write_u32(data_size);
    w.write_u32(zone_idx);
    w.write_bytes(&seg_bytes);
    Ok(())
}

/// Payload of `NET_PACKET_ID_RGBCONTROLLER_CONFIGUREZONE` (1003).
///
/// The `zone`'s `flags` field controls which properties are updated on the
/// server — set `MANUALLY_CONFIGURED_*` flags to mark the properties you
/// want to change.
pub fn serialize_configure_zone(
    zone_idx: u32,
    zone: &ZoneData,
    w: &mut ByteWriter,
) -> Result<(), ProtocolError> {
    let mut zone_w = ByteWriter::new();
    zone.serialize(&mut zone_w)?;
    let zone_bytes = zone_w.into_bytes();

    let data_size = 4 + 4 + zone_bytes.len() as u32;
    w.write_u32(data_size);
    w.write_u32(zone_idx);
    w.write_bytes(&zone_bytes);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::packets::{MatrixMap, ZoneType};
    use crate::protocol::ByteReader;

    #[test]
    fn resize_zone_layout() {
        let mut w = ByteWriter::new();
        serialize_resize_zone(2, 30, &mut w);
        let bytes = w.into_bytes();
        assert_eq!(bytes.len(), 8);
        assert_eq!(i32::from_le_bytes(bytes[0..4].try_into().unwrap()), 2);
        assert_eq!(i32::from_le_bytes(bytes[4..8].try_into().unwrap()), 30);
    }

    #[test]
    fn clear_segments_layout() {
        let mut w = ByteWriter::new();
        serialize_clear_segments(5, &mut w);
        let bytes = w.into_bytes();
        assert_eq!(bytes.len(), 4);
        assert_eq!(i32::from_le_bytes(bytes[0..4].try_into().unwrap()), 5);
    }

    #[test]
    fn add_segment_layout() {
        let seg = ZoneSegment {
            name: "Top".into(),
            segment_type: 1,
            start_idx: 0,
            leds_count: 3,
            matrix: None,
            flags: 0,
        };
        let mut w = ByteWriter::new();
        serialize_add_segment(2, &seg, &mut w).unwrap();
        let bytes = w.into_bytes();

        let data_size = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
        assert_eq!(data_size, bytes.len());
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 2);

        // Roundtrip the segment part
        let mut r = ByteReader::new(&bytes[8..]);
        let parsed = ZoneSegment::parse(&mut r).unwrap();
        assert!(r.is_empty());
        assert_eq!(parsed, seg);
    }

    #[test]
    fn configure_zone_layout() {
        let zone = ZoneData {
            name: "Zone".into(),
            zone_type: ZoneType::Linear,
            leds_min: 1,
            leds_max: 60,
            leds_count: 30,
            matrix: Some(MatrixMap {
                height: 2,
                width: 15,
                positions: (0..30).collect(),
            }),
            segments: vec![],
            flags: 0,
            active_mode: -1,
            modes: vec![],
            display_name: "".into(),
        };
        let mut w = ByteWriter::new();
        serialize_configure_zone(1, &zone, &mut w).unwrap();
        let bytes = w.into_bytes();

        let data_size = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
        assert_eq!(data_size, bytes.len());
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 1);

        let mut r = ByteReader::new(&bytes[8..]);
        let parsed = ZoneData::parse(&mut r).unwrap();
        assert!(r.is_empty());
        assert_eq!(parsed, zone);
    }
}
```````

## File: src/protocol/packets/configure.rs
```````rust
//! Configuration payloads: SetHidden, ConfigureDevice,
//! SetDeviceSpecificConfiguration, SetDeviceSpecificZoneConfiguration.
//!
//! Wire formats per SDK docs:
//!
//! - `SetHidden` — 1-byte bool.
//! - `ConfigureDevice` — `data_size(u32) + flags(u32) + name_len(u16) + name+null`.
//! - `SetDeviceSpecificConfiguration` — bare null-terminated JSON string.
//! - `SetDeviceSpecificZoneConfiguration` — `zone_idx(i32) + size(u32) + json+null`.

use crate::error::ProtocolError;
use crate::protocol::ByteWriter;

/// Payload of `NET_PACKET_ID_RGBCONTROLLER_SETHIDDEN` (1005).
pub fn serialize_set_hidden(hidden: bool, w: &mut ByteWriter) {
    w.write_bool(hidden);
}

/// Payload of `NET_PACKET_ID_RGBCONTROLLER_CONFIGUREDEVICE` (1004).
///
/// `name` is the new **display name** (null-terminated). `flags` is the
/// complete new controller flags word — the server replaces its copy.
pub fn serialize_configure_device(
    flags: u32,
    name: &str,
    w: &mut ByteWriter,
) -> Result<(), ProtocolError> {
    let name_len = name.len() + 1; // include null terminator
    let name_len_u16 =
        u16::try_from(name_len).map_err(|_| ProtocolError::StringTooLong(name.len()))?;
    let data_size = 4 + 4 + 2 + name_len;
    w.write_u32(data_size as u32);
    w.write_u32(flags);
    w.write_u16(name_len_u16);
    w.write_bytes(name.as_bytes());
    w.write_u8(0);
    Ok(())
}

/// Payload of `NET_PACKET_ID_RGBCONTROLLER_SETDEVICESPECIFICCONFIGURATION` (1130).
///
/// Bare null-terminated JSON string — payload length goes in the header's
/// `packet_size` field.
pub fn serialize_device_specific_configuration(json: &str, w: &mut ByteWriter) {
    w.write_bytes(json.as_bytes());
    w.write_u8(0);
}

/// Payload of `NET_PACKET_ID_RGBCONTROLLER_SETDEVICESPECIFICZONECONFIGURATION` (1131).
pub fn serialize_device_specific_zone_configuration(
    zone_idx: i32,
    json: &str,
    w: &mut ByteWriter,
) -> Result<(), ProtocolError> {
    let size = json.len() + 1; // include null terminator
    let size_u32 = u32::try_from(size).map_err(|_| ProtocolError::StringTooLong(json.len()))?;
    w.write_i32(zone_idx);
    w.write_u32(size_u32);
    w.write_bytes(json.as_bytes());
    w.write_u8(0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_hidden_true() {
        let mut w = ByteWriter::new();
        serialize_set_hidden(true, &mut w);
        assert_eq!(w.into_bytes(), [1]);
    }

    #[test]
    fn set_hidden_false() {
        let mut w = ByteWriter::new();
        serialize_set_hidden(false, &mut w);
        assert_eq!(w.into_bytes(), [0]);
    }

    #[test]
    fn configure_device_layout() {
        let mut w = ByteWriter::new();
        serialize_configure_device(0x1234_5678, "My Keyboard", &mut w).unwrap();
        let bytes = w.into_bytes();

        let data_size = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
        assert_eq!(data_size, bytes.len());

        assert_eq!(
            u32::from_le_bytes(bytes[4..8].try_into().unwrap()),
            0x1234_5678
        );

        // "My Keyboard".len() = 11, +1 null = 12
        let name_len = u16::from_le_bytes(bytes[8..10].try_into().unwrap());
        assert_eq!(name_len, 12);

        assert_eq!(&bytes[10..21], b"My Keyboard");
        assert_eq!(bytes[21], 0);
    }

    #[test]
    fn configure_device_empty_name() {
        let mut w = ByteWriter::new();
        serialize_configure_device(0, "", &mut w).unwrap();
        let bytes = w.into_bytes();
        // data_size = 4+4+2+1 = 11
        assert_eq!(bytes.len(), 11);
        assert_eq!(u32::from_le_bytes(bytes[0..4].try_into().unwrap()), 11);
        assert_eq!(u16::from_le_bytes(bytes[8..10].try_into().unwrap()), 1);
        assert_eq!(bytes[10], 0);
    }

    #[test]
    fn device_specific_config_layout() {
        let mut w = ByteWriter::new();
        serialize_device_specific_configuration("{\"a\":1}", &mut w);
        let bytes = w.into_bytes();
        assert_eq!(bytes, b"{\"a\":1}\0");
    }

    #[test]
    fn device_specific_zone_config_layout() {
        let mut w = ByteWriter::new();
        serialize_device_specific_zone_configuration(2, "{\"a\":1}", &mut w).unwrap();
        let bytes = w.into_bytes();
        assert_eq!(i32::from_le_bytes(bytes[0..4].try_into().unwrap()), 2);
        // "{\"a\":1}".len() = 7, +1 = 8
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 8);
        assert_eq!(&bytes[8..15], b"{\"a\":1}");
        assert_eq!(bytes[15], 0);
    }
}
```````

## File: src/protocol/packets/controller_list.rs
```````rust
//! `RequestControllerCount` payload — the list of connected device IDs.

use crate::error::ProtocolError;
use crate::protocol::{ByteReader, ByteWriter, DeviceId};

/// Response to `NET_PACKET_ID_REQUEST_CONTROLLER_COUNT` (0).
///
/// In v6 the server returns **both** the count and the list of device IDs
/// (v4/v5 returned only the count). The count is redundant — it equals
/// `device_ids.len()` — but stays on the wire for the server's convenience.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ControllerList {
    pub device_ids: Vec<DeviceId>,
}

impl ControllerList {
    pub fn parse(bytes: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = ByteReader::new(bytes);
        let count = r.read_u32()? as usize;
        let mut device_ids = Vec::with_capacity(count);
        for _ in 0..count {
            device_ids.push(DeviceId::new(r.read_u32()?));
        }
        Ok(Self { device_ids })
    }

    pub fn serialize(&self, w: &mut ByteWriter) -> Result<(), ProtocolError> {
        w.write_u32(self.device_ids.len() as u32);
        for id in &self.device_ids {
            w.write_u32(id.raw());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let list = ControllerList {
            device_ids: vec![DeviceId(1), DeviceId(42), DeviceId(0xDEAD_BEEF)],
        };
        let mut w = ByteWriter::new();
        list.serialize(&mut w).unwrap();
        let bytes = w.into_bytes();
        let parsed = ControllerList::parse(&bytes).unwrap();
        assert_eq!(list, parsed);
    }

    #[test]
    fn empty() {
        let bytes = [0u8; 4];
        let parsed = ControllerList::parse(&bytes).unwrap();
        assert!(parsed.device_ids.is_empty());
    }
}
```````

## File: src/protocol/packets/controller.rs
```````rust
//! Full controller descriptor — the payload of `RequestControllerData`.

use crate::error::ProtocolError;
use crate::protocol::{ByteReader, ByteWriter, Color};

use super::led::LedData;
use super::mode::ModeData;
use super::zone::ZoneData;

/// Everything a controller advertises about itself.
///
/// Field order and types follow the "Device Data" table in the SDK docs.
/// `data_size` is handled inside `parse`/`serialize` and is **not** stored
/// as a field — it's auto-computed on serialize.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ControllerData {
    pub device_type: i32,
    pub name: String,
    pub vendor: String,
    pub description: String,
    pub version: String,
    pub serial: String,
    pub location: String,
    pub active_mode: i32,
    pub modes: Vec<ModeData>,
    pub zones: Vec<ZoneData>,
    pub leds: Vec<LedData>,
    pub colors: Vec<Color>,
    pub led_display_names: Vec<String>,
    pub flags: u32,
    pub display_name: String,
    pub configuration: String,
}

impl ControllerData {
    /// Parse a `RequestControllerData` payload (includes leading `data_size`).
    pub fn parse(r: &mut ByteReader<'_>) -> Result<Self, ProtocolError> {
        let data_size = r.read_u32()?;
        if data_size < 4 {
            return Err(ProtocolError::InvalidDataSize(data_size));
        }
        let expected_remaining = (data_size - 4) as usize;
        if r.remaining() != expected_remaining {
            return Err(ProtocolError::DataSizeMismatch {
                declared: data_size,
                actual: (r.remaining() + 4) as u32,
            });
        }
        Self::parse_body(r)
    }

    /// Parse a bare Device Data body (no leading `data_size`).
    ///
    /// Used for `SignalUpdate` payloads, where the wire format is
    /// `data_size + reason + device_data` and the device_data starts after
    /// reason.
    pub fn parse_body(r: &mut ByteReader<'_>) -> Result<Self, ProtocolError> {
        let device_type = r.read_i32()?;
        let name = r.read_string()?;
        let vendor = r.read_string()?;
        let description = r.read_string()?;
        let version = r.read_string()?;
        let serial = r.read_string()?;
        let location = r.read_string()?;

        let num_modes = r.read_u16()? as usize;
        let active_mode = r.read_i32()?;
        let mut modes = Vec::with_capacity(num_modes);
        for _ in 0..num_modes {
            modes.push(ModeData::parse(r)?);
        }

        let num_zones = r.read_u16()? as usize;
        let mut zones = Vec::with_capacity(num_zones);
        for _ in 0..num_zones {
            zones.push(ZoneData::parse(r)?);
        }

        let num_leds = r.read_u16()? as usize;
        let mut leds = Vec::with_capacity(num_leds);
        for _ in 0..num_leds {
            leds.push(LedData::parse(r)?);
        }

        let num_colors = r.read_u16()? as usize;
        let colors = r.read_colors(num_colors)?;

        let num_led_display_names = r.read_u16()? as usize;
        let mut led_display_names = Vec::with_capacity(num_led_display_names);
        for _ in 0..num_led_display_names {
            led_display_names.push(r.read_string()?);
        }
        let flags = r.read_u32()?;

        let display_name = r.read_string()?;
        let configuration = r.read_string_u32()?;

        Ok(Self {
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
            colors,
            led_display_names,
            flags,
            display_name,
            configuration,
        })
    }

    // serialize() остаётся без изменений

    pub fn serialize(&self, w: &mut ByteWriter) -> Result<(), ProtocolError> {
        // Build device_data separately so we can prepend its size.
        let mut dw = ByteWriter::new();
        dw.write_i32(self.device_type);
        dw.write_string(&self.name)?;
        dw.write_string(&self.vendor)?;
        dw.write_string(&self.description)?;
        dw.write_string(&self.version)?;
        dw.write_string(&self.serial)?;
        dw.write_string(&self.location)?;

        dw.write_u16(self.modes.len() as u16);
        dw.write_i32(self.active_mode);
        for m in &self.modes {
            m.serialize(&mut dw)?;
        }

        dw.write_u16(self.zones.len() as u16);
        for z in &self.zones {
            z.serialize(&mut dw)?;
        }

        dw.write_u16(self.leds.len() as u16);
        for l in &self.leds {
            l.serialize(&mut dw)?;
        }

        dw.write_u16(self.colors.len() as u16);
        dw.write_colors(&self.colors);

        dw.write_u16(self.led_display_names.len() as u16);
        for n in &self.led_display_names {
            dw.write_string(n)?;
        }
        dw.write_u32(self.flags);

        dw.write_string(&self.display_name)?;
        dw.write_string_u32(&self.configuration)?;

        let device_bytes = dw.into_bytes();

        // Full payload: [data_size] + [device_data]. data_size includes itself.
        let data_size = 4 + device_bytes.len() as u32;
        w.write_u32(data_size);
        w.write_bytes(&device_bytes);
        Ok(())
    }
    /// Find a mode by exact name.
    pub fn find_mode(&self, name: &str) -> Option<(usize, &ModeData)> {
        self.modes.iter().enumerate().find(|(_, m)| m.name == name)
    }

    /// Find a mode by name, case-insensitive.
    pub fn find_mode_ci(&self, name: &str) -> Option<(usize, &ModeData)> {
        self.modes
            .iter()
            .enumerate()
            .find(|(_, m)| m.name.eq_ignore_ascii_case(name))
    }

    /// Total LED count across all zones (should equal `leds.len()`).
    pub fn total_leds(&self) -> usize {
        self.zones.iter().map(|z| z.leds_count as usize).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::packets::mode::ColorMode;
    use crate::protocol::packets::zone::{MatrixMap, ZoneSegment, ZoneType};

    fn empty_mode() -> ModeData {
        ModeData {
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
            colors: vec![Color::new(255, 0, 0)],
        }
    }

    #[test]
    fn roundtrip_minimal() {
        let data = ControllerData {
            device_type: 0,
            name: "Test".into(),
            vendor: "Acme".into(),
            description: "Test Controller".into(),
            version: "1.0".into(),
            serial: "ABC123".into(),
            location: "USB".into(),
            active_mode: 0,
            modes: vec![empty_mode()],
            zones: vec![ZoneData {
                name: "Zone".into(),
                zone_type: ZoneType::Single,
                leds_min: 1,
                leds_max: 1,
                leds_count: 1,
                matrix: None,
                segments: vec![],
                flags: 0,
                active_mode: -1,
                modes: vec![],
                display_name: "".into(),
            }],
            leds: vec![LedData {
                name: "LED1".into(),
            }],
            colors: vec![Color::new(255, 0, 0)],
            led_display_names: vec![],
            flags: 0,
            display_name: "".into(),
            configuration: "".into(),
        };

        let mut w = ByteWriter::new();
        data.serialize(&mut w).unwrap();
        let bytes = w.into_bytes();

        let mut r = ByteReader::new(&bytes);
        let parsed = ControllerData::parse(&mut r).unwrap();
        assert!(r.is_empty(), "trailing {} bytes", r.remaining());
        assert_eq!(data, parsed);
    }

    #[test]
    fn roundtrip_with_matrix_and_segments() {
        let data = ControllerData {
            device_type: 5, // Keyboard
            name: "Rich".into(),
            vendor: "V".into(),
            description: "D".into(),
            version: "2".into(),
            serial: "".into(),
            location: "L".into(),
            active_mode: 0,
            modes: vec![],
            zones: vec![ZoneData {
                name: "M".into(),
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
                    name: "Top".into(),
                    segment_type: 1,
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
            leds: vec![],
            colors: vec![],
            led_display_names: vec!["LED_A".into()],
            flags: 0x01,
            display_name: "My Keyboard".into(),
            configuration: "{}".into(),
        };

        let mut w = ByteWriter::new();
        data.serialize(&mut w).unwrap();
        let bytes = w.into_bytes();

        let mut r = ByteReader::new(&bytes);
        let parsed = ControllerData::parse(&mut r).unwrap();
        assert!(r.is_empty());
        assert_eq!(data, parsed);
    }
}
```````

## File: src/protocol/packets/device_info.rs
```````rust
//! Device info query payloads (IDs 120-124).

use crate::error::ProtocolError;
use crate::protocol::ByteReader;

/// I2C bus info. Format of each entry isn't documented — returns raw bytes
/// after the count. `count` entries in the raw blob.
pub fn parse_i2c_bus_info(payload: &[u8]) -> Result<(u16, Vec<u8>), ProtocolError> {
    let mut r = ByteReader::new(payload);
    let _data_size = r.read_u32()?;
    let count = r.read_u16()?;
    Ok((count, payload[6..].to_vec()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct HidDeviceInfo {
    pub vendor_id: u16,
    pub product_id: u16,
    pub release_number: u16,
    pub usage_page: u16,
    pub usage: u16,
    pub interface_number: i32,
    pub serial_number: String,
    pub manufacturer: String,
    pub product: String,
    pub path: String,
}

pub fn parse_hid_device_info(payload: &[u8]) -> Result<Vec<HidDeviceInfo>, ProtocolError> {
    let mut r = ByteReader::new(payload);
    let _data_size = r.read_u32()?;
    let count = r.read_u16()? as usize;
    let mut devices = Vec::with_capacity(count);
    for _ in 0..count {
        devices.push(HidDeviceInfo {
            vendor_id: r.read_u16()?,
            product_id: r.read_u16()?,
            release_number: r.read_u16()?,
            usage_page: r.read_u16()?,
            usage: r.read_u16()?,
            interface_number: r.read_i32()?,
            serial_number: r.read_string()?,
            manufacturer: r.read_string()?,
            product: r.read_string()?,
            path: r.read_string()?,
        });
    }
    Ok(devices)
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct UsbDeviceInfo {
    pub vendor_id: u16,
    pub product_id: u16,
    pub serial_number: String,
    pub manufacturer: String,
    pub product: String,
}

pub fn parse_usb_device_info(payload: &[u8]) -> Result<Vec<UsbDeviceInfo>, ProtocolError> {
    let mut r = ByteReader::new(payload);
    let _data_size = r.read_u32()?;
    let count = r.read_u16()? as usize;
    let mut devices = Vec::with_capacity(count);
    for _ in 0..count {
        devices.push(UsbDeviceInfo {
            vendor_id: r.read_u16()?,
            product_id: r.read_u16()?,
            serial_number: r.read_string()?,
            manufacturer: r.read_string()?,
            product: r.read_string()?,
        });
    }
    Ok(devices)
}

pub fn parse_serial_ports(payload: &[u8]) -> Result<Vec<String>, ProtocolError> {
    let mut r = ByteReader::new(payload);
    let _data_size = r.read_u32()?;
    let count = r.read_u16()? as usize;
    let mut ports = Vec::with_capacity(count);
    for _ in 0..count {
        ports.push(r.read_string()?);
    }
    Ok(ports)
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct UsbSerialPort {
    pub vendor_id: u16,
    pub product_id: u16,
    pub port_path: String,
    pub usb_path: String,
}

pub fn parse_usb_serial_ports(payload: &[u8]) -> Result<Vec<UsbSerialPort>, ProtocolError> {
    let mut r = ByteReader::new(payload);
    let _data_size = r.read_u32()?;
    let count = r.read_u16()? as usize;
    let mut ports = Vec::with_capacity(count);
    for _ in 0..count {
        ports.push(UsbSerialPort {
            vendor_id: r.read_u16()?,
            product_id: r.read_u16()?,
            port_path: r.read_string()?,
            usb_path: r.read_string()?,
        });
    }
    Ok(ports)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ByteWriter;

    #[test]
    fn hid_device_roundtrip() {
        let mut w = ByteWriter::new();
        w.write_u32(0); // data_size placeholder
        w.write_u16(1);
        w.write_u16(0x1234);
        w.write_u16(0x5678);
        w.write_u16(1);
        w.write_u16(0xFF00);
        w.write_u16(0x01);
        w.write_i32(2);
        w.write_string("SN").unwrap();
        w.write_string("Mfg").unwrap();
        w.write_string("Prod").unwrap();
        w.write_string("/dev/hidraw0").unwrap();
        let mut bytes = w.into_bytes();
        let total = bytes.len() as u32;
        bytes[0..4].copy_from_slice(&total.to_le_bytes());

        let parsed = parse_hid_device_info(&bytes).unwrap();
        assert_eq!(parsed.len(), 1);
        let d = &parsed[0];
        assert_eq!(d.vendor_id, 0x1234);
        assert_eq!(d.product_id, 0x5678);
        assert_eq!(d.interface_number, 2);
        assert_eq!(d.serial_number, "SN");
        assert_eq!(d.path, "/dev/hidraw0");
    }

    #[test]
    fn serial_ports_roundtrip() {
        let mut w = ByteWriter::new();
        w.write_u32(0);
        w.write_u16(2);
        w.write_string("/dev/ttyS0").unwrap();
        w.write_string("/dev/ttyUSB0").unwrap();
        let mut bytes = w.into_bytes();
        let total = bytes.len() as u32;
        bytes[0..4].copy_from_slice(&total.to_le_bytes());

        let parsed = parse_serial_ports(&bytes).unwrap();
        assert_eq!(parsed, vec!["/dev/ttyS0", "/dev/ttyUSB0"]);
    }
}
```````

## File: src/protocol/packets/led.rs
```````rust
//! LED descriptor.

use crate::error::ProtocolError;
use crate::protocol::{ByteReader, ByteWriter};

/// One addressable LED.
///
/// In v6 the `led_value` field is gone — only the name remains.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct LedData {
    pub name: String,
}

impl LedData {
    pub fn parse(r: &mut ByteReader<'_>) -> Result<Self, ProtocolError> {
        Ok(Self {
            name: r.read_string()?,
        })
    }

    pub fn serialize(&self, w: &mut ByteWriter) -> Result<(), ProtocolError> {
        w.write_string(&self.name)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let led = LedData {
            name: "LED 1".into(),
        };
        let mut w = ByteWriter::new();
        led.serialize(&mut w).unwrap();
        let bytes = w.into_bytes();
        let mut r = ByteReader::new(&bytes);
        let parsed = LedData::parse(&mut r).unwrap();
        assert!(r.is_empty());
        assert_eq!(led, parsed);
    }
}
```````

## File: src/protocol/packets/mod.rs
```````rust
pub mod configure;
pub mod configure_zone;
pub mod controller;
pub mod controller_list;
pub mod device_info;
pub mod led;
pub mod mode;
pub mod plugin;
pub mod profile;
pub mod settings;
pub mod update_leds;
pub mod update_mode;
pub mod zone;

pub use controller::ControllerData;
pub use controller_list::ControllerList;
pub use device_info::{HidDeviceInfo, UsbDeviceInfo, UsbSerialPort};
pub use led::LedData;
pub use mode::{ColorMode, ModeData};
pub use plugin::PluginInfo;
pub use profile::{
    parse_null_terminated, parse_profile_list, serialize_json, serialize_profile_list,
    serialize_profile_name,
};
pub use update_leds::{UpdateLeds, UpdateSingleLed, UpdateZoneLeds};
pub use update_mode::{SaveMode, UpdateMode, UpdateZoneMode};
pub use zone::{MatrixMap, ZoneData, ZoneSegment, ZoneType};
```````

## File: src/protocol/packets/mode.rs
```````rust
//! Lighting mode descriptor.

use crate::error::ProtocolError;
use crate::protocol::{ByteReader, ByteWriter, Color};

/// How a mode interprets its color list.
///
/// Values per RGBController API doc.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum ColorMode {
    /// Mode has no configurable colors.
    None,
    /// Per-LED colors, one per LED.
    PerLed,
    /// A fixed list of colors defined by the mode itself.
    ModeSpecific,
    /// Random/cycling color palette.
    Random,
    /// Forward-compatibility.
    Other(u32),
}

impl ColorMode {
    pub const fn from_raw(v: u32) -> Self {
        match v {
            0 => Self::None,
            1 => Self::PerLed,
            2 => Self::ModeSpecific,
            3 => Self::Random,
            other => Self::Other(other),
        }
    }

    pub const fn as_raw(self) -> u32 {
        match self {
            Self::None => 0,
            Self::PerLed => 1,
            Self::ModeSpecific => 2,
            Self::Random => 3,
            Self::Other(v) => v,
        }
    }
}

/// One lighting mode supported by a controller.
///
/// Field order per Mode Data table in SDK docs (v6 — `mode_value` removed).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ModeData {
    pub name: String,
    pub flags: u32,
    pub speed_min: u32,
    pub speed_max: u32,
    pub brightness_min: u32,
    pub brightness_max: u32,
    pub colors_min: u32,
    pub colors_max: u32,
    pub speed: u32,
    pub brightness: u32,
    pub direction: u32,
    pub color_mode: ColorMode,
    pub colors: Vec<Color>,
}

impl ModeData {
    pub fn parse(r: &mut ByteReader<'_>) -> Result<Self, ProtocolError> {
        let name = r.read_string()?;
        let flags = r.read_u32()?;
        let speed_min = r.read_u32()?;
        let speed_max = r.read_u32()?;
        let brightness_min = r.read_u32()?;
        let brightness_max = r.read_u32()?;
        let colors_min = r.read_u32()?;
        let colors_max = r.read_u32()?;
        let speed = r.read_u32()?;
        let brightness = r.read_u32()?;
        let direction = r.read_u32()?;
        let color_mode = ColorMode::from_raw(r.read_u32()?);
        let num_colors = r.read_u16()? as usize;
        let mut colors = Vec::with_capacity(num_colors);
        for _ in 0..num_colors {
            colors.push(r.read_u32_color()?);
        }

        Ok(Self {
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
        })
    }

    pub fn serialize(&self, w: &mut ByteWriter) -> Result<(), ProtocolError> {
        w.write_string(&self.name)?;
        w.write_u32(self.flags);
        w.write_u32(self.speed_min);
        w.write_u32(self.speed_max);
        w.write_u32(self.brightness_min);
        w.write_u32(self.brightness_max);
        w.write_u32(self.colors_min);
        w.write_u32(self.colors_max);
        w.write_u32(self.speed);
        w.write_u32(self.brightness);
        w.write_u32(self.direction);
        w.write_u32(self.color_mode.as_raw());
        w.write_u16(self.colors.len() as u16);
        for c in &self.colors {
            w.write_u32_color(*c);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let mode = ModeData {
            name: "Static".into(),
            flags: 0b1010,
            speed_min: 0,
            speed_max: 100,
            brightness_min: 0,
            brightness_max: 100,
            colors_min: 1,
            colors_max: 1,
            speed: 50,
            brightness: 75,
            direction: 0,
            color_mode: ColorMode::PerLed,
            colors: vec![Color::new(255, 0, 0), Color::new(0, 255, 0)],
        };
        let mut w = ByteWriter::new();
        mode.serialize(&mut w).unwrap();
        let bytes = w.into_bytes();
        let mut r = ByteReader::new(&bytes);
        let parsed = ModeData::parse(&mut r).unwrap();
        assert!(r.is_empty());
        assert_eq!(mode, parsed);
    }

    #[test]
    fn color_mode_roundtrip() {
        for (raw, expected) in [
            (0u32, ColorMode::None),
            (1, ColorMode::PerLed),
            (2, ColorMode::ModeSpecific),
            (3, ColorMode::Random),
            (42, ColorMode::Other(42)),
        ] {
            assert_eq!(ColorMode::from_raw(raw), expected);
            assert_eq!(expected.as_raw(), raw);
        }
    }
}
```````

## File: src/protocol/packets/plugin.rs
```````rust
//! PluginManager payloads (IDs 200-201).

use crate::error::ProtocolError;
use crate::protocol::ByteReader;

/// One entry in `GetPluginList` response.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PluginInfo {
    pub name: String,
    pub description: String,
    pub version: String,
    /// Plugin index — use as `DeviceId(plugin_index)` in `PluginSpecific`.
    pub index: u32,
    pub protocol_version: u32,
}

pub fn parse_plugin_list(payload: &[u8]) -> Result<Vec<PluginInfo>, ProtocolError> {
    let mut r = ByteReader::new(payload);
    let _data_size = r.read_u32()?;
    let count = r.read_u16()? as usize;
    let mut plugins = Vec::with_capacity(count);
    for _ in 0..count {
        let name = r.read_string()?;
        let description = r.read_string()?;
        let version = r.read_string()?;
        let index = r.read_u32()?;
        let protocol_version = r.read_u32()?;
        plugins.push(PluginInfo {
            name,
            description,
            version,
            index,
            protocol_version,
        });
    }
    Ok(plugins)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ByteWriter;

    #[test]
    fn plugin_list_roundtrip() {
        let mut w = ByteWriter::new();
        let mut inner = ByteWriter::new();
        inner.write_u16(1);
        inner.write_string("Effects").unwrap();
        inner.write_string("OpenRGB Effects Plugin").unwrap();
        inner.write_string("0.9").unwrap();
        inner.write_u32(1);
        inner.write_u32(4);
        let inner_bytes = inner.into_bytes();
        w.write_u32(4 + inner_bytes.len() as u32);
        w.write_bytes(&inner_bytes);
        let bytes = w.into_bytes();

        let parsed = parse_plugin_list(&bytes).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name, "Effects");
        assert_eq!(parsed[0].description, "OpenRGB Effects Plugin");
        assert_eq!(parsed[0].version, "0.9");
        assert_eq!(parsed[0].index, 1);
        assert_eq!(parsed[0].protocol_version, 4);
    }

    #[test]
    fn empty_plugin_list() {
        let mut w = ByteWriter::new();
        w.write_u32(6);
        w.write_u16(0);
        assert_eq!(parse_plugin_list(&w.into_bytes()).unwrap(), vec![]);
    }
}
```````

## File: src/protocol/packets/profile.rs
```````rust
//! Profile manager payloads: list, save, load, delete, upload, download.

use crate::error::ProtocolError;
use crate::protocol::{ByteReader, ByteWriter};

/// Parse a `ProfileManager` profile list payload.
///
/// Format: `u32 data_size`, `u16 num_profiles`, then each entry is
/// `u16 name_len` + null-terminated string.
///
/// Used by both `RequestProfileList` (response) and
/// `ProfileListUpdated` (event).
pub fn parse_profile_list(payload: &[u8]) -> Result<Vec<String>, ProtocolError> {
    let mut r = ByteReader::new(payload);
    let _data_size = r.read_u32()?;
    let count = r.read_u16()? as usize;
    let mut names = Vec::with_capacity(count);
    for _ in 0..count {
        names.push(r.read_string()?);
    }
    Ok(names)
}

/// Serialize a profile list (mostly for tests/mocks).
pub fn serialize_profile_list(names: &[String], w: &mut ByteWriter) -> Result<(), ProtocolError> {
    let mut inner = ByteWriter::new();
    inner.write_u16(names.len() as u16);
    for name in names {
        inner.write_string(name)?;
    }
    let inner_bytes = inner.into_bytes();
    w.write_u32(4 + inner_bytes.len() as u32);
    w.write_bytes(&inner_bytes);
    Ok(())
}

/// Serialize a profile name for `SaveProfile`, `LoadProfile`, `DeleteProfile`,
/// `DownloadProfile` — a bare null-terminated string (no length prefix).
pub fn serialize_profile_name(name: &str, w: &mut ByteWriter) {
    w.write_bytes(name.as_bytes());
    w.write_u8(0);
}

/// Parse a bare null-terminated string (server response for `DownloadProfile`,
/// `GetActiveProfile`).
pub fn parse_null_terminated(payload: &[u8]) -> Result<String, ProtocolError> {
    let end = payload
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(payload.len());
    let s = std::str::from_utf8(&payload[..end])?;
    Ok(s.to_owned())
}

/// Serialize JSON payload for `UploadProfile` — null-terminated.
pub fn serialize_json(json: &str, w: &mut ByteWriter) {
    serialize_profile_name(json, w);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_list_roundtrip() {
        let names = vec!["Default".to_string(), "Gaming".to_string(), "Office".into()];
        let mut w = ByteWriter::new();
        serialize_profile_list(&names, &mut w).unwrap();
        let bytes = w.into_bytes();
        let parsed = parse_profile_list(&bytes).unwrap();
        assert_eq!(names, parsed);
    }

    #[test]
    fn empty_profile_list() {
        let mut w = ByteWriter::new();
        serialize_profile_list(&[], &mut w).unwrap();
        let bytes = w.into_bytes();
        assert_eq!(parse_profile_list(&bytes).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn profile_name_roundtrip() {
        let mut w = ByteWriter::new();
        serialize_profile_name("My Profile", &mut w);
        let bytes = w.into_bytes();
        assert_eq!(parse_null_terminated(&bytes).unwrap(), "My Profile");
    }
}
```````

## File: src/protocol/packets/settings.rs
```````rust
//! SettingsManager payloads (IDs 250-254).

use crate::protocol::ByteWriter;

/// Serialize a key for `GetSettings` / `GetSettingsSchema` (null-terminated).
pub fn serialize_settings_key(key: &str, w: &mut ByteWriter) {
    w.write_bytes(key.as_bytes());
    w.write_u8(0);
}

/// Serialize a JSON value for `SetSettings` / `ModifySettings` (null-terminated).
///
/// The exact JSON structure is server-defined — see OpenRGB's
/// `SettingsManager` for the expected key/value layout.
pub fn serialize_settings_json(json: &str, w: &mut ByteWriter) {
    w.write_bytes(json.as_bytes());
    w.write_u8(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_key_terminated() {
        let mut w = ByteWriter::new();
        serialize_settings_key("OpenRGB/LogManager/log_level", &mut w);
        let b = w.into_bytes();
        assert!(b.ends_with(&[0]));
        assert_eq!(&b[..b.len() - 1], b"OpenRGB/LogManager/log_level");
    }

    #[test]
    fn settings_json_terminated() {
        let mut w = ByteWriter::new();
        serialize_settings_json("{\"a\":1}", &mut w);
        assert_eq!(w.into_bytes(), b"{\"a\":1}\0");
    }
}
```````

## File: src/protocol/packets/update_leds.rs
```````rust
//! `UpdateLeds` payload — client → server, replaces all LED colors.

use crate::error::ProtocolError;
use crate::protocol::{ByteWriter, Color};

/// Payload of `NET_PACKET_ID_RGBCONTROLLER_UPDATELEDS` (1050).
///
/// Wire format:
///   `u32 data_size` — total payload size (including this field itself)
///   `u16 num_colors`
///   `[r, g, b, 0] * num_colors`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateLeds {
    pub colors: Vec<Color>,
}

impl UpdateLeds {
    pub fn new(colors: Vec<Color>) -> Self {
        Self { colors }
    }

    pub fn serialize(&self, w: &mut ByteWriter) -> Result<(), ProtocolError> {
        Self::serialize_colors(&self.colors, w)
    }

    /// Serialize without requiring a `Vec<Color>` allocation.
    pub fn serialize_colors(colors: &[Color], w: &mut ByteWriter) -> Result<(), ProtocolError> {
        let n = colors.len();
        // data_size = payload total = 4 (self) + 2 (num_colors) + 4*n
        let data_size = 4 + 2 + 4 * n;
        w.write_u32(data_size as u32);
        w.write_u16(n as u16);
        w.write_colors(colors);
        Ok(())
    }
}

/// Payload of `NET_PACKET_ID_RGBCONTROLLER_UPDATEZONELEDS` (1051).
///
/// Updates LEDs in **one zone only**. Colors are relative to the zone,
/// not the controller's LED array.
///
/// Wire format:
///   `u32 data_size`  — total payload size
///   `u32 zone_idx`
///   `u16 num_colors`
///   `[r, g, b, 0] * num_colors`
pub struct UpdateZoneLeds;

impl UpdateZoneLeds {
    pub fn serialize(
        zone_idx: u32,
        colors: &[Color],
        w: &mut ByteWriter,
    ) -> Result<(), ProtocolError> {
        let n = colors.len();
        let data_size = 4 + 4 + 2 + 4 * n;
        w.write_u32(data_size as u32);
        w.write_u32(zone_idx);
        w.write_u16(n as u16);
        w.write_colors(colors);
        Ok(())
    }
}

/// Payload of `NET_PACKET_ID_RGBCONTROLLER_UPDATESINGLELED` (1052).
///
/// Smallest LED update — 8 bytes total. Note: **no `data_size` field**;
/// the payload is just `led_idx + RGBColor`.
///
/// Wire format:
///   `u32 led_idx`
///   `u32 RGBColor`
pub struct UpdateSingleLed;

impl UpdateSingleLed {
    pub fn serialize(led_idx: u32, color: Color, w: &mut ByteWriter) {
        w.write_u32(led_idx);
        w.write_u32_color(color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_layout() {
        let u = UpdateLeds::new(vec![Color::new(255, 0, 0), Color::new(0, 255, 0)]);
        let mut w = ByteWriter::new();
        u.serialize(&mut w).unwrap();
        let bytes = w.into_bytes();
        // data_size = 4 + 2 + 8 = 14 (LE) = [0x0E, 0, 0, 0]
        // num_colors = 2 (LE u16) = [0x02, 0x00]
        // colors = [R, G, B, 0] * 2
        assert_eq!(
            bytes,
            [
                0x0E, 0x00, 0x00, 0x00, // data_size = 14
                0x02, 0x00, // num_colors = 2
                0xFF, 0x00, 0x00, 0x00, // red
                0x00, 0xFF, 0x00, 0x00, // green
            ]
        );
    }

    #[test]
    fn empty_payload() {
        let u = UpdateLeds::new(vec![]);
        let mut w = ByteWriter::new();
        u.serialize(&mut w).unwrap();
        assert_eq!(w.into_bytes(), [0x06, 0x00, 0x00, 0x00, 0x00, 0x00]);
    }

    #[test]
    fn update_zone_leds_wire_layout() {
        let colors = [Color::new(255, 0, 0), Color::new(0, 255, 0)];
        let mut w = ByteWriter::new();
        UpdateZoneLeds::serialize(2, &colors, &mut w).unwrap();
        let bytes = w.into_bytes();
        // data_size = 4 + 4 + 2 + 8 = 18
        assert_eq!(bytes.len(), 18);
        assert_eq!(u32::from_le_bytes(bytes[0..4].try_into().unwrap()), 18);
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 2);
        assert_eq!(u16::from_le_bytes(bytes[8..10].try_into().unwrap()), 2);
        assert_eq!(&bytes[10..14], &[255, 0, 0, 0]);
        assert_eq!(&bytes[14..18], &[0, 255, 0, 0]);
    }

    #[test]
    fn update_single_led_wire_layout() {
        let mut w = ByteWriter::new();
        UpdateSingleLed::serialize(7, Color::new(255, 0, 0), &mut w);
        let bytes = w.into_bytes();
        assert_eq!(bytes.len(), 8);
        assert_eq!(u32::from_le_bytes(bytes[0..4].try_into().unwrap()), 7);
        // RGBColor = 0x00BBGGRR, so red = 0x000000FF
        assert_eq!(&bytes[4..8], &[0xFF, 0x00, 0x00, 0x00]);
    }
}
```````

## File: src/protocol/packets/update_mode.rs
```````rust
//! Mode update payloads for `UpdateMode`, `SaveMode`, `UpdateZoneMode`.

use crate::error::ProtocolError;
use crate::protocol::packets::ModeData;
use crate::protocol::ByteWriter;

/// Payload of `NET_PACKET_ID_RGBCONTROLLER_UPDATEMODE` (1101).
///
/// Wire format:
///   `u32 data_size`  — total payload size
///   `i32 mode_idx`
///   `ModeData` block
///
/// The `mode` must be a **complete** `ModeData` — the server replaces its
/// internal copy with whatever you send. If you only want to change speed,
/// take the current mode from `ControllerData`, tweak `speed`, then send it.
pub struct UpdateMode;

impl UpdateMode {
    pub fn serialize(
        mode_idx: i32,
        mode: &ModeData,
        w: &mut ByteWriter,
    ) -> Result<(), ProtocolError> {
        let mut mw = ByteWriter::new();
        mode.serialize(&mut mw)?;
        let mode_bytes = mw.into_bytes();

        let data_size = 4 + 4 + mode_bytes.len() as u32;
        w.write_u32(data_size);
        w.write_i32(mode_idx);
        w.write_bytes(&mode_bytes);
        Ok(())
    }
}

/// Payload of `NET_PACKET_ID_RGBCONTROLLER_SAVEMODE` (1102).
///
/// Identical wire format to [`UpdateMode`] — just a different packet ID.
/// Saves the current mode to the controller's non-volatile memory.
pub struct SaveMode;

impl SaveMode {
    pub fn serialize(
        mode_idx: i32,
        mode: &ModeData,
        w: &mut ByteWriter,
    ) -> Result<(), ProtocolError> {
        UpdateMode::serialize(mode_idx, mode, w)
    }
}

/// Payload of `NET_PACKET_ID_RGBCONTROLLER_UPDATEZONEMODE` (1103).
///
/// Wire format:
///   `u32 data_size`
///   `i32 zone_idx`
///   `i32 mode_idx`
///   `ModeData` block
///
/// Set `mode_idx = -1` to make the zone defer to the device-level mode.
pub struct UpdateZoneMode;

impl UpdateZoneMode {
    pub fn serialize(
        zone_idx: i32,
        mode_idx: i32,
        mode: &ModeData,
        w: &mut ByteWriter,
    ) -> Result<(), ProtocolError> {
        let mut mw = ByteWriter::new();
        mode.serialize(&mut mw)?;
        let mode_bytes = mw.into_bytes();

        let data_size = 4 + 4 + 4 + mode_bytes.len() as u32;
        w.write_u32(data_size);
        w.write_i32(zone_idx);
        w.write_i32(mode_idx);
        w.write_bytes(&mode_bytes);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Color, ColorMode};

    fn sample_mode() -> ModeData {
        ModeData {
            name: "Static".into(),
            flags: 0,
            speed_min: 0,
            speed_max: 100,
            brightness_min: 0,
            brightness_max: 100,
            colors_min: 1,
            colors_max: 1,
            speed: 50,
            brightness: 100,
            direction: 0,
            color_mode: ColorMode::PerLed,
            colors: vec![Color::new(255, 0, 0)],
        }
    }

    #[test]
    fn update_mode_wire_layout() {
        let mode = sample_mode();
        let mut w = ByteWriter::new();
        UpdateMode::serialize(5, &mode, &mut w).unwrap();
        let bytes = w.into_bytes();

        // data_size at [0..4]
        let data_size = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
        assert_eq!(data_size, bytes.len());
        // mode_idx at [4..8]
        let mode_idx = i32::from_le_bytes(bytes[4..8].try_into().unwrap());
        assert_eq!(mode_idx, 5);

        // Remaining bytes must roundtrip as ModeData
        let mut r = crate::protocol::ByteReader::new(&bytes[8..]);
        let parsed = ModeData::parse(&mut r).unwrap();
        assert!(r.is_empty());
        assert_eq!(mode, parsed);
    }

    #[test]
    fn update_zone_mode_wire_layout() {
        let mode = sample_mode();
        let mut w = ByteWriter::new();
        UpdateZoneMode::serialize(2, 3, &mode, &mut w).unwrap();
        let bytes = w.into_bytes();

        let data_size = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
        assert_eq!(data_size, bytes.len());
        let zone_idx = i32::from_le_bytes(bytes[4..8].try_into().unwrap());
        assert_eq!(zone_idx, 2);
        let mode_idx = i32::from_le_bytes(bytes[8..12].try_into().unwrap());
        assert_eq!(mode_idx, 3);

        let mut r = crate::protocol::ByteReader::new(&bytes[12..]);
        let parsed = ModeData::parse(&mut r).unwrap();
        assert!(r.is_empty());
        assert_eq!(mode, parsed);
    }
}
```````

## File: src/protocol/packets/zone.rs
```````rust
//! Zone descriptor and nested types.

use crate::error::ProtocolError;
use crate::protocol::{ByteReader, ByteWriter};

use super::mode::ModeData;

/// Physical layout of a zone.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum ZoneType {
    Single,
    Linear,
    Matrix,
    LinearLoop,
    MatrixLoopX,
    MatrixLoopY,
    Segmented,
    Other(i32),
}

impl ZoneType {
    pub const fn from_raw(v: i32) -> Self {
        match v {
            0 => Self::Single,
            1 => Self::Linear,
            2 => Self::Matrix,
            3 => Self::LinearLoop,
            4 => Self::MatrixLoopX,
            5 => Self::MatrixLoopY,
            6 => Self::Segmented,
            other => Self::Other(other),
        }
    }

    pub const fn as_raw(self) -> i32 {
        match self {
            Self::Single => 0,
            Self::Linear => 1,
            Self::Matrix => 2,
            Self::LinearLoop => 3,
            Self::MatrixLoopX => 4,
            Self::MatrixLoopY => 5,
            Self::Segmented => 6,
            Self::Other(v) => v,
        }
    }
}

/// 2D matrix map — `height * width` LED indices into the zone.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct MatrixMap {
    pub height: u32,
    pub width: u32,
    pub positions: Vec<u32>,
}

impl MatrixMap {
    /// Wire size in bytes: 8 (height+width) + 4 * H * W.
    pub fn wire_size(&self) -> u16 {
        (8 + 4 * self.positions.len()) as u16
    }

    /// Read matrix map from `r` — assumes `matrix_len` was already read and
    /// was `> 0`.
    fn parse_body(r: &mut ByteReader<'_>, matrix_len: u16) -> Result<Self, ProtocolError> {
        let height = r.read_u32()?;
        let width = r.read_u32()?;
        let expected_entries = matrix_len.saturating_sub(8) as usize / 4;
        let mut positions = Vec::with_capacity(expected_entries);
        for _ in 0..expected_entries {
            positions.push(r.read_u32()?);
        }
        Ok(Self {
            height,
            width,
            positions,
        })
    }

    fn serialize_body(&self, w: &mut ByteWriter) {
        w.write_u32(self.height);
        w.write_u32(self.width);
        for p in &self.positions {
            w.write_u32(*p);
        }
    }
}

/// A named segment inside a zone (v4+).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ZoneSegment {
    pub name: String,
    pub segment_type: i32,
    pub start_idx: u32,
    pub leds_count: u32,
    pub matrix: Option<MatrixMap>,
    pub flags: u32,
}

impl ZoneSegment {
    pub fn parse(r: &mut ByteReader<'_>) -> Result<Self, ProtocolError> {
        let name = r.read_string()?;
        let segment_type = r.read_i32()?;
        let start_idx = r.read_u32()?;
        let leds_count = r.read_u32()?;
        let matrix_len = r.read_u16()?;
        let matrix = if matrix_len > 0 {
            Some(MatrixMap::parse_body(r, matrix_len)?)
        } else {
            None
        };
        let flags = r.read_u32()?;
        Ok(Self {
            name,
            segment_type,
            start_idx,
            leds_count,
            matrix,
            flags,
        })
    }

    pub fn serialize(&self, w: &mut ByteWriter) -> Result<(), ProtocolError> {
        w.write_string(&self.name)?;
        w.write_i32(self.segment_type);
        w.write_u32(self.start_idx);
        w.write_u32(self.leds_count);
        match &self.matrix {
            Some(m) => {
                w.write_u16(m.wire_size());
                m.serialize_body(w);
            }
            None => w.write_u16(0),
        }
        w.write_u32(self.flags);
        Ok(())
    }
}

/// One zone of a controller.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ZoneData {
    pub name: String,
    pub zone_type: ZoneType,
    pub leds_min: u32,
    pub leds_max: u32,
    pub leds_count: u32,
    pub matrix: Option<MatrixMap>,
    pub segments: Vec<ZoneSegment>,
    pub flags: u32,
    pub active_mode: i32,
    pub modes: Vec<ModeData>,
    pub display_name: String,
}

impl ZoneData {
    pub fn parse(r: &mut ByteReader<'_>) -> Result<Self, ProtocolError> {
        let name = r.read_string()?;
        let zone_type = ZoneType::from_raw(r.read_i32()?);
        let leds_min = r.read_u32()?;
        let leds_max = r.read_u32()?;
        let leds_count = r.read_u32()?;

        let matrix_len = r.read_u16()?;
        let matrix = if matrix_len > 0 {
            Some(MatrixMap::parse_body(r, matrix_len)?)
        } else {
            None
        };

        let num_segments = r.read_u16()? as usize;
        let mut segments = Vec::with_capacity(num_segments);
        for _ in 0..num_segments {
            segments.push(ZoneSegment::parse(r)?);
        }

        let flags = r.read_u32()?;
        let active_mode = r.read_i32()?;

        let num_modes = r.read_u16()? as usize;
        let mut modes = Vec::with_capacity(num_modes);
        for _ in 0..num_modes {
            modes.push(ModeData::parse(r)?);
        }

        let display_name = r.read_string()?;

        Ok(Self {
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
        })
    }

    pub fn serialize(&self, w: &mut ByteWriter) -> Result<(), ProtocolError> {
        w.write_string(&self.name)?;
        w.write_i32(self.zone_type.as_raw());
        w.write_u32(self.leds_min);
        w.write_u32(self.leds_max);
        w.write_u32(self.leds_count);

        match &self.matrix {
            Some(m) => {
                w.write_u16(m.wire_size());
                m.serialize_body(w);
            }
            None => w.write_u16(0),
        }

        w.write_u16(self.segments.len() as u16);
        for s in &self.segments {
            s.serialize(w)?;
        }

        w.write_u32(self.flags);
        w.write_i32(self.active_mode);
        w.write_u16(self.modes.len() as u16);
        for m in &self.modes {
            m.serialize(w)?;
        }
        w.write_string(&self.display_name)?;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::Color;

    fn empty_mode() -> ModeData {
        ModeData {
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
            color_mode: crate::protocol::ColorMode::None,
            colors: vec![],
        }
    }

    #[test]
    fn roundtrip_linear_zone() {
        let zone = ZoneData {
            name: "Strip".into(),
            zone_type: ZoneType::Linear,
            leds_min: 1,
            leds_max: 60,
            leds_count: 30,
            matrix: None,
            segments: vec![],
            flags: 0,
            active_mode: 0,
            modes: vec![empty_mode()],
            display_name: "".into(),
        };
        let mut w = ByteWriter::new();
        zone.serialize(&mut w).unwrap();
        let bytes = w.into_bytes();
        let mut r = ByteReader::new(&bytes);
        let parsed = ZoneData::parse(&mut r).unwrap();
        assert!(r.is_empty());
        assert_eq!(zone, parsed);
    }

    #[test]
    fn roundtrip_matrix_and_segments() {
        let zone = ZoneData {
            name: "Matrix".into(),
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
                name: "Row 1".into(),
                segment_type: 0,
                start_idx: 0,
                leds_count: 2,
                matrix: None,
                flags: 1,
            }],
            flags: 0,
            active_mode: -1,
            modes: vec![],
            display_name: "Matrix Display".into(),
        };
        let mut w = ByteWriter::new();
        zone.serialize(&mut w).unwrap();
        let bytes = w.into_bytes();
        let mut r = ByteReader::new(&bytes);
        let parsed = ZoneData::parse(&mut r).unwrap();
        assert!(r.is_empty());
        assert_eq!(zone, parsed);
    }

    #[test]
    fn zone_type_roundtrip() {
        for (raw, expected) in [
            (0i32, ZoneType::Single),
            (1, ZoneType::Linear),
            (2, ZoneType::Matrix),
            (3, ZoneType::LinearLoop),
            (4, ZoneType::MatrixLoopX),
            (5, ZoneType::MatrixLoopY),
            (6, ZoneType::Segmented),
            (99, ZoneType::Other(99)),
        ] {
            assert_eq!(ZoneType::from_raw(raw), expected);
            assert_eq!(expected.as_raw(), raw);
        }
        // Reference unused Color import
        let _ = Color::new(0, 0, 0);
    }
}
```````

## File: src/protocol/header.rs
```````rust
// OpenRGB packet header — 16 bytes, always starts with magic `ORGB`.

use super::packet_id::PacketId;
use super::DeviceId;
use crate::error::ProtocolError;

// Size of the packet header in bytes.
pub const HEADER_SIZE: usize = 16;

// Magic bytes at the start of every OpenRGB packet.
pub const MAGIC: [u8; 4] = *b"ORGB";

// Maximum payload size we'll accept.
pub const MAX_PACKET_SIZE: u32 = 4 * 1024 * 1024;

// A parsed OpenRGB packet header.
//
// # Wire format
//
// ```text
// offset  size  field
// ──────  ────  ────────────────────────────────────────────
// 0       4     magic         — always "ORGB"
// 4       4     device_id     — v6: stable device ID
// 8       4     packet_id     — packet type
// 12      4     packet_size   — payload length, excl. header
// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub packet_size: u32,
    pub device_id: DeviceId,
    pub packet_id: PacketId,
}

impl Header {
    pub const fn new(packet_id: PacketId, device_id: DeviceId, packet_size: u32) -> Self {
        Self {
            packet_size,
            device_id,
            packet_id,
        }
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, ProtocolError> {
        if bytes.len() < HEADER_SIZE {
            return Err(ProtocolError::UnexpectedEof {
                needed: HEADER_SIZE,
                got: bytes.len(),
            });
        }

// Magic check — this is what was missing before.
        if bytes[0..4] != MAGIC {
            return Err(ProtocolError::InvalidMagic {
                got: bytes[0..4].try_into().unwrap(),
            });
        }

        let device_id_raw = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        let packet_id_raw = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
        let packet_size = u32::from_le_bytes(bytes[12..16].try_into().unwrap());

        let packet_id = PacketId::from_raw(packet_id_raw)
            .ok_or(ProtocolError::InvalidPacketId(packet_id_raw))?;

        if packet_size > MAX_PACKET_SIZE {
            return Err(ProtocolError::PacketTooLarge {
                size: packet_size,
                max: MAX_PACKET_SIZE,
            });
        }

        Ok(Self {
            packet_size,
            device_id: DeviceId(device_id_raw),
            packet_id,
        })
    }

    pub fn serialize(&self) -> [u8; HEADER_SIZE] {
        let mut out = [0u8; HEADER_SIZE];
        out[0..4].copy_from_slice(&MAGIC);
        out[4..8].copy_from_slice(&self.device_id.raw().to_le_bytes());
        out[8..12].copy_from_slice(&self.packet_id.as_raw().to_le_bytes());
        out[12..16].copy_from_slice(&self.packet_size.to_le_bytes());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let h = Header::new(PacketId::RequestControllerCount, DeviceId(42), 0);
        let bytes = h.serialize();
        let parsed = Header::parse(&bytes).unwrap();
        assert_eq!(h, parsed);
    }

    #[test]
    fn wire_layout_has_magic_first() {
        let h = Header::new(PacketId::UpdateLeds, DeviceId(0x0A0B0C0D), 0x01020304);
        let bytes = h.serialize();
        assert_eq!(&bytes[0..4], b"ORGB");
        assert_eq!(&bytes[4..8], &[0x0D, 0x0C, 0x0B, 0x0A]);
        assert_eq!(&bytes[8..12], &[0x1A, 0x04, 0x00, 0x00]);
        assert_eq!(&bytes[12..16], &[0x04, 0x03, 0x02, 0x01]);
    }

    #[test]
    fn bad_magic_fails() {
        let mut bytes = [0u8; HEADER_SIZE];
        bytes[0..4].copy_from_slice(b"XXXX");
        let err = Header::parse(&bytes).unwrap_err();
        assert!(matches!(err, ProtocolError::InvalidMagic { .. }));
    }

    #[test]
    fn short_buffer_fails() {
        let err = Header::parse(&[0u8; 15]).unwrap_err();
        assert!(matches!(
            err,
            ProtocolError::UnexpectedEof {
                needed: 16,
                got: 15
            }
        ));
    }

    #[test]
    fn unknown_packet_id_fails() {
        let mut bytes = [0u8; HEADER_SIZE];
        bytes[0..4].copy_from_slice(b"ORGB");
        bytes[8..12].copy_from_slice(&9999u32.to_le_bytes());
        let err = Header::parse(&bytes).unwrap_err();
        assert!(matches!(err, ProtocolError::InvalidPacketId(9999)));
    }

    #[test]
    fn oversized_packet_fails() {
        let mut bytes = [0u8; HEADER_SIZE];
        bytes[0..4].copy_from_slice(b"ORGB");
        bytes[12..16].copy_from_slice(&(MAX_PACKET_SIZE + 1).to_le_bytes());
        let err = Header::parse(&bytes).unwrap_err();
        assert!(matches!(err, ProtocolError::PacketTooLarge { .. }));
    }
}
```````

## File: src/protocol/mod.rs
```````rust
// Wire-level protocol types for OpenRGB v6.

pub mod header;
pub mod packet_id;
pub mod packets;
pub mod reader;
pub mod writer;

pub use header::{Header, HEADER_SIZE, MAX_PACKET_SIZE};
pub use packet_id::PacketId;
pub use packets::{
    ColorMode, ControllerData, ControllerList, LedData, MatrixMap, ModeData, SaveMode, UpdateLeds,
    UpdateMode, UpdateSingleLed, UpdateZoneLeds, UpdateZoneMode, ZoneData, ZoneSegment, ZoneType,
};
pub use reader::ByteReader;
pub use writer::ByteWriter;

// An RGB color.
//
// On the wire, colors are 4 bytes: `[r, g, b, 0]`. The trailing zero is
// padding OpenRGB includes for historical reasons (aligned to u32).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Color {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }
}

// Unique device identifier in protocol v6.
//
// In v4/v5, devices were addressed by array index (0, 1, 2…). In v6 they
// have a stable 32-bit ID that survives device list reordering (e.g. when
// a USB device is plugged in or unplugged). Using a newtype makes it
// impossible to accidentally mix up an index and an ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct DeviceId(pub u32);

impl DeviceId {
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> u32 {
        self.0
    }
}
```````

## File: src/protocol/packet_id.rs
```````rust
// OpenRGB v6 packet IDs.

#[non_exhaustive]
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PacketId {
    RequestControllerCount = 0,
    RequestControllerData = 1,
    Ack = 10,
    RequestProtocolVersion = 40,
    SetClientName = 50,
    SetServerName = 51,
    SetClientFlags = 52,
    SetServerFlags = 53,

    DeviceListUpdated = 100,
    DetectionStarted = 101,
    DetectionProgressChanged = 102,
    DetectionComplete = 103,
    GetI2cBusInfo = 120,
    GetHidDeviceInfo = 121,
    GetUsbDeviceInfo = 122,
    GetSerialPorts = 123,
    GetUsbSerialPorts = 124,
    RequestRescanDevices = 140,

    RequestProfileList = 150,
    RequestSaveProfile = 151,
    RequestLoadProfile = 152,
    RequestDeleteProfile = 153,
    UploadProfile = 154,
    DownloadProfile = 155,
    GetActiveProfile = 156,
    ActiveProfileChanged = 157,
    ProfileLoaded = 158,
    ProfileAboutToLoad = 159,
    ProfileListUpdated = 160,
    ClearActiveProfile = 161,

    GetPluginList = 200,
    PluginSpecific = 201,
    GetSettings = 250,
    GetSettingsSchema = 251,
    ModifySettings = 252,
    SetSettings = 253,
    SaveSettings = 254,
    ClearLogBuffer = 300,
    GetLogBuffer = 301,
    GetLogLevel = 302,
    SetLogLevel = 303,
    LoggedEntry = 304,

    // LED / mode control
    ResizeZone = 1000,
    ClearSegments = 1001,
    AddSegment = 1002,
    ConfigureZone = 1003,
    ConfigureDevice = 1004,
    SetHidden = 1005,
    UpdateLeds = 1050,
    UpdateZoneLeds = 1051,
    UpdateSingleLed = 1052,
    SetCustomMode = 1100,
    UpdateMode = 1101,
    SaveMode = 1102,
    UpdateZoneMode = 1103,
    SetDeviceSpecificConfiguration = 1130,
    SetDeviceSpecificZoneConfiguration = 1131,
    SignalUpdate = 1150,
}

impl PacketId {
    pub fn from_raw(v: u32) -> Option<Self> {
        Some(match v {
            0 => Self::RequestControllerCount,
            1 => Self::RequestControllerData,
            10 => Self::Ack,
            40 => Self::RequestProtocolVersion,
            50 => Self::SetClientName,
            51 => Self::SetServerName,
            52 => Self::SetClientFlags,
            53 => Self::SetServerFlags,
            100 => Self::DeviceListUpdated,
            101 => Self::DetectionStarted,
            102 => Self::DetectionProgressChanged,
            103 => Self::DetectionComplete,
            120 => Self::GetI2cBusInfo,
            121 => Self::GetHidDeviceInfo,
            122 => Self::GetUsbDeviceInfo,
            123 => Self::GetSerialPorts,
            124 => Self::GetUsbSerialPorts,
            140 => Self::RequestRescanDevices,
            150 => Self::RequestProfileList,
            151 => Self::RequestSaveProfile,
            152 => Self::RequestLoadProfile,
            153 => Self::RequestDeleteProfile,
            154 => Self::UploadProfile,
            155 => Self::DownloadProfile,
            156 => Self::GetActiveProfile,
            157 => Self::ActiveProfileChanged,
            158 => Self::ProfileLoaded,
            159 => Self::ProfileAboutToLoad,
            160 => Self::ProfileListUpdated,
            161 => Self::ClearActiveProfile,
            200 => Self::GetPluginList,
            201 => Self::PluginSpecific,
            250 => Self::GetSettings,
            251 => Self::GetSettingsSchema,
            252 => Self::ModifySettings,
            253 => Self::SetSettings,
            254 => Self::SaveSettings,
            300 => Self::ClearLogBuffer,
            301 => Self::GetLogBuffer,
            302 => Self::GetLogLevel,
            303 => Self::SetLogLevel,
            304 => Self::LoggedEntry,
            1000 => Self::ResizeZone,
            1001 => Self::ClearSegments,
            1002 => Self::AddSegment,
            1003 => Self::ConfigureZone,
            1004 => Self::ConfigureDevice,
            1005 => Self::SetHidden,
            1050 => Self::UpdateLeds,
            1051 => Self::UpdateZoneLeds,
            1052 => Self::UpdateSingleLed,
            1100 => Self::SetCustomMode,
            1101 => Self::UpdateMode,
            1102 => Self::SaveMode,
            1103 => Self::UpdateZoneMode,
            1130 => Self::SetDeviceSpecificConfiguration,
            1131 => Self::SetDeviceSpecificZoneConfiguration,
            1150 => Self::SignalUpdate,
            _ => return None,
        })
    }

    pub const fn as_raw(self) -> u32 {
        self as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_ids_roundtrip() {
        let ids = [
            PacketId::RequestProfileList,
            PacketId::RequestSaveProfile,
            PacketId::RequestLoadProfile,
            PacketId::RequestDeleteProfile,
            PacketId::UploadProfile,
            PacketId::DownloadProfile,
            PacketId::GetActiveProfile,
            PacketId::ActiveProfileChanged,
            PacketId::ProfileLoaded,
            PacketId::ProfileAboutToLoad,
            PacketId::ProfileListUpdated,
            PacketId::ClearActiveProfile,
        ];
        for id in ids {
            assert_eq!(PacketId::from_raw(id.as_raw()), Some(id));
        }
    }

    #[test]
    fn client_flags_id() {
        assert_eq!(PacketId::from_raw(52), Some(PacketId::SetClientFlags));
    }

    #[test]
    fn device_config_ids_roundtrip() {
        for id in [
            PacketId::ConfigureDevice,
            PacketId::SetHidden,
            PacketId::SetDeviceSpecificConfiguration,
            PacketId::SetDeviceSpecificZoneConfiguration,
        ] {
            assert_eq!(PacketId::from_raw(id.as_raw()), Some(id));
        }
    }

    #[test]
    fn zone_config_ids_roundtrip() {
        for id in [
            PacketId::ClearSegments,
            PacketId::AddSegment,
            PacketId::ConfigureZone,
        ] {
            assert_eq!(PacketId::from_raw(id.as_raw()), Some(id));
        }
    }
}
```````

## File: src/protocol/reader.rs
```````rust
// Byte-level reader for protocol payloads.
// All integers are little-endian, matching the OpenRGB wire format.

use super::Color;
use crate::error::ProtocolError;

/// A cursor over a byte slice that yields protocol primitives.
///
/// Slices returned by [`take`](Self::take) have the lifetime of the underlying
/// buffer, not of `&mut self`, so the reader can keep advancing while callers
/// hold onto parsed data.
pub struct ByteReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> ByteReader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    pub fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    pub fn is_empty(&self) -> bool {
        self.remaining() == 0
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], ProtocolError> {
        let remaining = self.remaining();
        if remaining < n {
            return Err(ProtocolError::UnexpectedEof {
                needed: n,
                got: remaining,
            });
        }
        let slice = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(slice)
    }

    pub fn read_u8(&mut self) -> Result<u8, ProtocolError> {
        Ok(self.take(1)?[0])
    }

    pub fn read_u16(&mut self) -> Result<u16, ProtocolError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    pub fn read_u32(&mut self) -> Result<u32, ProtocolError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn read_bool(&mut self) -> Result<bool, ProtocolError> {
        match self.read_u8()? {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(ProtocolError::InvalidBool(other)),
        }
    }

    // Read a `u16`-length-prefixed UTF-8 string.
    pub fn read_string(&mut self) -> Result<String, ProtocolError> {
        let len = self.read_u16()? as usize;
        let bytes = self.take(len)?;
        // Protocol strings are u16-length-prefixed AND null-terminated;
        // the length includes the terminator. Strip it before UTF-8 check.
        let bytes = match bytes.last() {
            Some(0) => &bytes[..bytes.len() - 1],
            _ => bytes,
        };
        let s = std::str::from_utf8(bytes)?;
        Ok(s.to_owned())
    }

    /// Read `count` 4-byte `RGBColor` entries (`[r, g, b, 0]`).
    pub fn read_colors(&mut self, count: usize) -> Result<Vec<Color>, ProtocolError> {
        let mut colors = Vec::with_capacity(count);
        for _ in 0..count {
            let r = self.read_u8()?;
            let g = self.read_u8()?;
            let b = self.read_u8()?;
            let _padding = self.read_u8()?;
            colors.push(Color { r, g, b });
        }
        Ok(colors)
    }

    pub fn read_i32(&mut self) -> Result<i32, ProtocolError> {
        let b = self.take(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Read a single RGBColor packed as `u32 = 0x00BBGGRR` (little-endian on wire).
    ///
    /// OpenRGB's `RGBColor` type is `0x00BBGGRR` — red in the lowest byte.
    /// When serialized little-endian, wire bytes are `[r, g, b, 0]`, which
    /// matches `read_colors`.
    pub fn read_u32_color(&mut self) -> Result<Color, ProtocolError> {
        let v = self.read_u32()?;
        Ok(Color {
            r: (v & 0xFF) as u8,
            g: ((v >> 8) & 0xFF) as u8,
            b: ((v >> 16) & 0xFF) as u8,
        })
    }

    /// Read a `u32`-length-prefixed UTF-8 string (null-terminated, length includes null).
    pub fn read_string_u32(&mut self) -> Result<String, ProtocolError> {
        let len = self.read_u32()? as usize;
        let bytes = self.take(len)?;
        let bytes = match bytes.last() {
            Some(0) => &bytes[..bytes.len() - 1],
            _ => bytes,
        };
        let s = std::str::from_utf8(bytes)?;
        Ok(s.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_primitives() {
        let data = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07];
        let mut r = ByteReader::new(&data);
        assert_eq!(r.read_u8().unwrap(), 0x01);
        assert_eq!(r.read_u16().unwrap(), 0x0302);
        assert_eq!(r.read_u32().unwrap(), 0x07060504);
        assert!(r.is_empty());
    }

    #[test]
    fn eof_returns_error() {
        let mut r = ByteReader::new(&[0x01, 0x02]);
        let err = r.read_u32().unwrap_err();
        assert!(matches!(
            err,
            ProtocolError::UnexpectedEof { needed: 4, got: 2 }
        ));
    }

    #[test]
    fn read_string_ok() {
        let mut data = vec![0x06, 0x00]; // length = 6 (includes null)
        data.extend_from_slice(b"hello");
        data.push(0);
        let mut r = ByteReader::new(&data);
        assert_eq!(r.read_string().unwrap(), "hello");
    }

    #[test]
    fn read_string_invalid_utf8() {
        let mut data = vec![0x03, 0x00]; // length = 3 (2 bytes + null)
        data.extend_from_slice(&[0xFF, 0xFE]);
        data.push(0);
        let mut r = ByteReader::new(&data);
        assert!(matches!(
            r.read_string().unwrap_err(),
            ProtocolError::InvalidUtf8(_)
        ));
    }

    #[test]
    fn read_colors_skips_padding() {
        let data = [255, 0, 0, 0, 0, 255, 0, 0];
        let mut r = ByteReader::new(&data);
        let colors = r.read_colors(2).unwrap();
        assert_eq!(colors[0], Color::new(255, 0, 0));
        assert_eq!(colors[1], Color::new(0, 255, 0));
    }

    #[test]
    fn bool_rejects_non_binary() {
        let mut r = ByteReader::new(&[2]);
        assert!(matches!(
            r.read_bool().unwrap_err(),
            ProtocolError::InvalidBool(2)
        ));
    }

    #[test]
    fn read_i32_roundtrip() {
        let bytes = (-42i32).to_le_bytes();
        let mut r = ByteReader::new(&bytes);
        assert_eq!(r.read_i32().unwrap(), -42);
    }

    #[test]
    fn read_u32_color_packed() {
        // 0x00FF8040 means B=0xFF, G=0x80, R=0x40 (0x00BBGGRR format)
        let bytes = 0x00FF8040u32.to_le_bytes();
        let mut r = ByteReader::new(&bytes);
        assert_eq!(r.read_u32_color().unwrap(), Color::new(0x40, 0x80, 0xFF));
    }
}
```````

## File: src/protocol/writer.rs
```````rust
// Byte-level writer for protocol payloads.

use super::Color;
use crate::error::ProtocolError;

/// A growable buffer that appends protocol primitives.
#[derive(Default)]
pub struct ByteWriter {
    buf: Vec<u8>,
}

impl ByteWriter {
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    pub fn with_capacity(cap: usize) -> Self {
        Self {
            buf: Vec::with_capacity(cap),
        }
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub fn write_u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    pub fn write_u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn write_u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn write_bool(&mut self, v: bool) {
        self.write_u8(v as u8);
    }

    // Write a `u16`-length-prefixed UTF-8 string.
    ///
    // Returns [`ProtocolError::StringTooLong`] if `s.len() > u16::MAX`.
    pub fn write_string(&mut self, s: &str) -> Result<(), ProtocolError> {
        let len = s.len();
        let total = len + 1; // include null terminator
        let total_u16 = u16::try_from(total).map_err(|_| ProtocolError::StringTooLong(len))?;
        self.write_u16(total_u16);
        self.buf.extend_from_slice(s.as_bytes());
        self.buf.push(0);
        Ok(())
    }

    // Write `colors` as 4-byte `RGBColor` entries (`[r, g, b, 0]`).
    pub fn write_colors(&mut self, colors: &[Color]) {
        self.buf.reserve(colors.len() * 4);
        for c in colors {
            self.write_u8(c.r);
            self.write_u8(c.g);
            self.write_u8(c.b);
            self.write_u8(0); // padding
        }
    }

    pub fn write_i32(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    // Write a single color packed as `u32 = 0x00BBGGRR` (OpenRGB RGBColor format).
    pub fn write_u32_color(&mut self, c: Color) {
        let v = (c.r as u32) | ((c.g as u32) << 8) | ((c.b as u32) << 16);
        self.write_u32(v);
    }

    /// Append raw bytes to the buffer.
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Write a `u32`-length-prefixed UTF-8 string (null-terminated, length includes null).
    pub fn write_string_u32(&mut self, s: &str) -> Result<(), ProtocolError> {
        let total = s.len() + 1;
        let total_u32 = u32::try_from(total).map_err(|_| ProtocolError::StringTooLong(s.len()))?;
        self.write_u32(total_u32);
        self.buf.extend_from_slice(s.as_bytes());
        self.buf.push(0);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_primitives_layout() {
        let mut w = ByteWriter::new();
        w.write_u8(0x01);
        w.write_u16(0x0302);
        w.write_u32(0x07060504);
        assert_eq!(w.into_bytes(), [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07]);
    }

    #[test]
    fn write_string_ok() {
        let mut w = ByteWriter::new();
        w.write_string("hello").unwrap();
        assert_eq!(w.into_bytes(), b"\x06\x00hello\0");
    }

    #[test]
    fn write_string_too_long_fails() {
        let mut w = ByteWriter::new();
        let huge = "a".repeat(u16::MAX as usize + 1);
        assert!(matches!(
            w.write_string(&huge).unwrap_err(),
            ProtocolError::StringTooLong(_)
        ));
    }

    #[test]
    fn colors_are_padded_to_four_bytes() {
        let mut w = ByteWriter::new();
        w.write_colors(&[Color::new(255, 0, 0), Color::new(0, 255, 0)]);
        assert_eq!(w.into_bytes(), [255, 0, 0, 0, 0, 255, 0, 0]);
    }

    #[test]
    fn write_i32_roundtrip() {
        let mut w = ByteWriter::new();
        w.write_i32(-42);
        assert_eq!(w.into_bytes(), (-42i32).to_le_bytes());
    }

    #[test]
    fn write_u32_color_packed() {
        let mut w = ByteWriter::new();
        w.write_u32_color(Color::new(0x40, 0x80, 0xFF));
        assert_eq!(w.into_bytes(), 0x00FF8040u32.to_le_bytes());
    }
}
```````

## File: src/color.rs
```````rust
//! Color utilities: HSV conversion, interpolation, hex format, named constants.
//!
//! `Color` itself is defined in [`crate::protocol`]; this module adds
//! convenience methods on top.

use crate::protocol::Color;

impl Color {
    // ── Named constants ────────────────────────────────────────────────

    pub const BLACK: Color = Color::new(0, 0, 0);
    pub const WHITE: Color = Color::new(255, 255, 255);
    pub const RED: Color = Color::new(255, 0, 0);
    pub const GREEN: Color = Color::new(0, 255, 0);
    pub const BLUE: Color = Color::new(0, 0, 255);
    pub const YELLOW: Color = Color::new(255, 255, 0);
    pub const CYAN: Color = Color::new(0, 255, 255);
    pub const MAGENTA: Color = Color::new(255, 0, 255);
    pub const ORANGE: Color = Color::new(255, 128, 0);

    // ── HSV ────────────────────────────────────────────────────────────

    /// Convert from HSV.
    ///
    /// - `h` — hue in degrees `[0, 360)` (wraps on overflow)
    /// - `s` — saturation in `[0, 1]`
    /// - `v` — value (brightness) in `[0, 1]`
    pub fn from_hsv(h: f32, s: f32, v: f32) -> Self {
        let h = h.rem_euclid(360.0);
        let s = s.clamp(0.0, 1.0);
        let v = v.clamp(0.0, 1.0);

        let c = v * s;
        let hp = h / 60.0;
        let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
        let (r1, g1, b1) = match hp as u32 {
            0 => (c, x, 0.0),
            1 => (x, c, 0.0),
            2 => (0.0, c, x),
            3 => (0.0, x, c),
            4 => (x, 0.0, c),
            _ => (c, 0.0, x),
        };
        let m = v - c;
        let to_u8 = |f: f32| -> u8 { (f * 255.0).round().clamp(0.0, 255.0) as u8 };
        Color::new(to_u8(r1 + m), to_u8(g1 + m), to_u8(b1 + m))
    }

    /// Convert to HSV.
    ///
    /// Returns `(hue_degrees, saturation, value)` with
    /// `h ∈ [0, 360)`, `s ∈ [0, 1]`, `v ∈ [0, 1]`.
    pub fn to_hsv(self) -> (f32, f32, f32) {
        let r = self.r as f32 / 255.0;
        let g = self.g as f32 / 255.0;
        let b = self.b as f32 / 255.0;

        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let delta = max - min;

        let h = if delta == 0.0 {
            0.0
        } else if max == r {
            60.0 * (((g - b) / delta) % 6.0)
        } else if max == g {
            60.0 * ((b - r) / delta + 2.0)
        } else {
            60.0 * ((r - g) / delta + 4.0)
        };
        let h = if h < 0.0 { h + 360.0 } else { h };

        let s = if max == 0.0 { 0.0 } else { delta / max };
        (h, s, max)
    }

    // ── Interpolation ──────────────────────────────────────────────────

    /// Linear interpolation: `self` at `t = 0`, `other` at `t = 1`.
    ///
    /// `t` is clamped to `[0, 1]`.
    pub fn lerp(self, other: Color, t: f32) -> Color {
        let t = t.clamp(0.0, 1.0);
        let l = |a: u8, b: u8| -> u8 {
            (a as f32 + (b as f32 - a as f32) * t)
                .round()
                .clamp(0.0, 255.0) as u8
        };
        Color::new(l(self.r, other.r), l(self.g, other.g), l(self.b, other.b))
    }

    /// Generate `count` colors evenly spaced from `start` to `end`
    /// (inclusive of both endpoints).
    ///
    /// - `count == 0` → empty
    /// - `count == 1` → `[start]`
    /// - `count >= 2` → `start` at index 0, `end` at index `count - 1`
    pub fn gradient(start: Color, end: Color, count: usize) -> Vec<Color> {
        if count == 0 {
            return Vec::new();
        }
        if count == 1 {
            return vec![start];
        }
        (0..count)
            .map(|i| {
                let t = i as f32 / (count - 1) as f32;
                start.lerp(end, t)
            })
            .collect()
    }

    /// Scale brightness by `factor` (0.0 = black, 1.0 = unchanged).
    pub fn scale(self, factor: f32) -> Color {
        let f = factor.clamp(0.0, 1.0);
        let s = |v: u8| -> u8 { (v as f32 * f).round().clamp(0.0, 255.0) as u8 };
        Color::new(s(self.r), s(self.g), s(self.b))
    }

    // ── OpenRGB wire format (`u32 = 0x00BBGGRR`) ───────────────────────

    /// Pack into `RGBColor` (`u32 = 0x00BBGGRR`).
    pub const fn to_u32(self) -> u32 {
        (self.r as u32) | ((self.g as u32) << 8) | ((self.b as u32) << 16)
    }

    /// Unpack from `RGBColor` (`u32 = 0x00BBGGRR`).
    pub const fn from_u32(v: u32) -> Self {
        Color {
            r: (v & 0xFF) as u8,
            g: ((v >> 8) & 0xFF) as u8,
            b: ((v >> 16) & 0xFF) as u8,
        }
    }

    // ── Hex ────────────────────────────────────────────────────────────

    /// Format as `#RRGGBB` (uppercase).
    pub fn to_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    /// Parse `#RRGGBB` or `RRGGBB` (case-insensitive).
    ///
    /// Returns `None` if the input isn't 6 hex digits.
    pub fn from_hex(hex: &str) -> Option<Self> {
        let h = hex.trim_start_matches('#');
        if h.len() != 6 || !h.is_ascii() {
            return None;
        }
        let r = u8::from_str_radix(&h[0..2], 16).ok()?;
        let g = u8::from_str_radix(&h[2..4], 16).ok()?;
        let b = u8::from_str_radix(&h[4..6], 16).ok()?;
        Some(Color::new(r, g, b))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_constants() {
        assert_eq!(Color::RED, Color::new(255, 0, 0));
        assert_eq!(Color::BLACK, Color::new(0, 0, 0));
        assert_eq!(Color::WHITE, Color::new(255, 255, 255));
    }

    #[test]
    fn hsv_primary_colors() {
        assert_eq!(Color::from_hsv(0.0, 1.0, 1.0), Color::RED);
        assert_eq!(Color::from_hsv(120.0, 1.0, 1.0), Color::GREEN);
        assert_eq!(Color::from_hsv(240.0, 1.0, 1.0), Color::BLUE);
        assert_eq!(Color::from_hsv(0.0, 0.0, 0.0), Color::BLACK);
        assert_eq!(Color::from_hsv(0.0, 0.0, 1.0), Color::WHITE);
    }

    #[test]
    fn hsv_hue_wraps() {
        assert_eq!(Color::from_hsv(360.0, 1.0, 1.0), Color::RED);
        assert_eq!(Color::from_hsv(480.0, 1.0, 1.0), Color::GREEN);
        assert_eq!(Color::from_hsv(-120.0, 1.0, 1.0), Color::BLUE);
    }

    #[test]
    fn hsv_roundtrip() {
        for &c in &[
            Color::RED,
            Color::GREEN,
            Color::BLUE,
            Color::WHITE,
            Color::BLACK,
        ] {
            let (h, s, v) = c.to_hsv();
            assert_eq!(Color::from_hsv(h, s, v), c, "roundtrip failed for {c:?}");
        }
    }

    #[test]
    fn lerp_endpoints() {
        let a = Color::new(0, 0, 0);
        let b = Color::new(255, 255, 255);
        assert_eq!(a.lerp(b, 0.0), a);
        assert_eq!(a.lerp(b, 1.0), b);
        assert_eq!(a.lerp(b, 0.5), Color::new(128, 128, 128));
    }

    #[test]
    fn lerp_clamps_t() {
        let a = Color::new(100, 0, 0);
        let b = Color::new(200, 0, 0);
        assert_eq!(a.lerp(b, -1.0), a);
        assert_eq!(a.lerp(b, 2.0), b);
    }

    #[test]
    fn gradient_basic() {
        let g = Color::gradient(Color::BLACK, Color::WHITE, 3);
        assert_eq!(g.len(), 3);
        assert_eq!(g[0], Color::BLACK);
        assert_eq!(g[1], Color::new(128, 128, 128));
        assert_eq!(g[2], Color::WHITE);
    }

    #[test]
    fn gradient_edge_cases() {
        assert!(Color::gradient(Color::RED, Color::BLUE, 0).is_empty());
        assert_eq!(
            Color::gradient(Color::RED, Color::BLUE, 1),
            vec![Color::RED]
        );
    }

    #[test]
    fn scale_brightness() {
        assert_eq!(Color::new(200, 100, 50).scale(0.5), Color::new(100, 50, 25));
        assert_eq!(Color::new(200, 100, 50).scale(0.0), Color::BLACK);
        assert_eq!(
            Color::new(200, 100, 50).scale(1.0),
            Color::new(200, 100, 50)
        );
    }

    #[test]
    fn u32_roundtrip() {
        for &c in &[
            Color::RED,
            Color::GREEN,
            Color::BLUE,
            Color::new(0x12, 0x34, 0x56),
        ] {
            assert_eq!(Color::from_u32(c.to_u32()), c);
        }
        // Verify wire format: RED = 0x000000FF
        assert_eq!(Color::RED.to_u32(), 0x0000_00FF);
    }

    #[test]
    fn hex_roundtrip() {
        let c = Color::new(0xAB, 0xCD, 0xEF);
        assert_eq!(c.to_hex(), "#ABCDEF");
        assert_eq!(Color::from_hex("#ABCDEF"), Some(c));
        assert_eq!(Color::from_hex("abcdef"), Some(c)); // lowercase, no #
        assert_eq!(Color::from_hex("#abc"), None); // too short
        assert_eq!(Color::from_hex("zzzzzz"), None); // not hex
    }
}
```````

## File: src/consts.rs
```````rust
//! Protocol constants from the RGBController API and SDK docs.
//!
//! Organized by field: `device_type::KEYBOARD`, `mode_flag::HAS_SPEED`,
//! `controller_flag::HIDDEN`, etc.
//!
//! See SDK doc for full descriptions.

/// RGBController `type` field values (device types).
pub mod device_type {
    pub const MOTHERBOARD: i32 = 0;
    pub const DRAM: i32 = 1;
    pub const GPU: i32 = 2;
    pub const COOLER: i32 = 3;
    pub const LED_STRIP: i32 = 4;
    pub const KEYBOARD: i32 = 5;
    pub const MOUSE: i32 = 6;
    pub const MOUSEMAT: i32 = 7;
    pub const HEADSET: i32 = 8;
    pub const HEADSET_STAND: i32 = 9;
    pub const GAMEPAD: i32 = 10;
    pub const LIGHT: i32 = 11;
    pub const SPEAKER: i32 = 12;
    pub const VIRTUAL: i32 = 13;
    pub const STORAGE: i32 = 14;
    pub const CASE: i32 = 15;
    pub const MICROPHONE: i32 = 16;
    pub const ACCESSORY: i32 = 17;
    pub const KEYPAD: i32 = 18;
    pub const LAPTOP: i32 = 19;
    pub const MONITOR: i32 = 20;
    pub const UNKNOWN: i32 = 21;
}

/// Mode capability flags (bitfield in `ModeData.flags`).
pub mod mode_flag {
    pub const HAS_SPEED: u32 = 1 << 0;
    pub const HAS_DIRECTION_LR: u32 = 1 << 1;
    pub const HAS_DIRECTION_UD: u32 = 1 << 2;
    pub const HAS_DIRECTION_HV: u32 = 1 << 3;
    pub const HAS_BRIGHTNESS: u32 = 1 << 4;
    pub const HAS_PER_LED_COLORS: u32 = 1 << 5;
    pub const HAS_MODE_SPECIFIC_COLORS: u32 = 1 << 6;
    pub const HAS_RANDOM_COLOR: u32 = 1 << 7;
    pub const CAN_SAVE: u32 = 1 << 8;
    pub const AUTO_SAVES: u32 = 1 << 9;
    pub const REQUIRES_ENTIRE_DEVICE: u32 = 1 << 10;
}

/// Controller flags (bitfield in `ControllerData.flags`).
pub mod controller_flag {
    pub const LOCAL: u32 = 1 << 0;
    pub const REMOTE: u32 = 1 << 1;
    pub const VIRTUAL: u32 = 1 << 2;
    pub const HIDDEN: u32 = 1 << 3;
    pub const RESET_BEFORE_UPDATE: u32 = 1 << 8;
    pub const MANUALLY_CONFIGURABLE_NAME: u32 = 1 << 16;
    pub const MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC: u32 = 1 << 17;
    pub const MANUALLY_CONFIGURED_NAME: u32 = 1 << 24;
    pub const MANUALLY_CONFIGURED_DEVICE_SPECIFIC: u32 = 1 << 25;
}

/// Zone flags (bitfield in `ZoneData.flags`).
pub mod zone_flag {
    pub const MANUALLY_CONFIGURABLE_SIZE_EFFECTS_ONLY: u32 = 1 << 0;
    pub const MANUALLY_CONFIGURABLE_SIZE: u32 = 1 << 1;
    pub const MANUALLY_CONFIGURABLE_NAME: u32 = 1 << 2;
    pub const MANUALLY_CONFIGURABLE_TYPE: u32 = 1 << 3;
    pub const MANUALLY_CONFIGURABLE_MATRIX_MAP: u32 = 1 << 4;
    pub const MANUALLY_CONFIGURABLE_SEGMENTS: u32 = 1 << 5;
    pub const MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC: u32 = 1 << 6;
    pub const MANUALLY_CONFIGURED_SIZE: u32 = 1 << 12;
    pub const MANUALLY_CONFIGURED_NAME: u32 = 1 << 13;
    pub const MANUALLY_CONFIGURED_TYPE: u32 = 1 << 14;
    pub const MANUALLY_CONFIGURED_MATRIX_MAP: u32 = 1 << 15;
    pub const MANUALLY_CONFIGURED_SEGMENTS: u32 = 1 << 16;
    pub const MANUALLY_CONFIGURED_DEVICE_SPECIFIC: u32 = 1 << 17;
    pub const GEOMETRY_MAY_CHANGE: u32 = 1 << 24;
}

/// Segment flags (bitfield in `ZoneSegment.flags`).
pub mod segment_flag {
    pub const GROUP_START: u32 = 1 << 0;
    pub const GROUP_MEMBER: u32 = 1 << 1;
}

/// Client flags (bitfield in `SetClientFlags` packet, ID 52).
pub mod client_flag {
    pub const SUPPORTS_RGBCONTROLLER: u32 = 1 << 0;
    pub const SUPPORTS_LOGMANAGER: u32 = 1 << 1;
    pub const SUPPORTS_PROFILEMANAGER: u32 = 1 << 2;
    pub const SUPPORTS_PLUGINMANAGER: u32 = 1 << 3;
    pub const SUPPORTS_SETTINGSMANAGER: u32 = 1 << 4;
    pub const REQUEST_LOCAL_CLIENT: u32 = 1 << 16;
}

/// Server flags (bitfield in `SetServerFlags` packet, ID 53).
pub mod server_flag {
    pub const SUPPORTS_RGBCONTROLLER: u32 = 1 << 0;
    pub const SUPPORTS_LOGMANAGER: u32 = 1 << 1;
    pub const SUPPORTS_PROFILEMANAGER: u32 = 1 << 2;
    pub const SUPPORTS_PLUGINMANAGER: u32 = 1 << 3;
    pub const SUPPORTS_SETTINGSMANAGER: u32 = 1 << 4;
    pub const SUPPORTS_DETECTION: u32 = 1 << 5;
    pub const SUPPORTS_DEVICE_INFO: u32 = 1 << 6;
    pub const LOCAL_CLIENT: u32 = 1 << 16;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_duplicate_bit_positions_in_flags() {
        // Sanity check: within each flag module, all bits should be distinct.
        // (We can't check cross-module because they're separate namespaces.)
        fn distinct(bits: &[u32]) {
            let mut seen = std::collections::HashSet::new();
            for &b in bits {
                assert!(seen.insert(b), "duplicate bit value: {b:#x}");
            }
        }

        distinct(&[
            mode_flag::HAS_SPEED,
            mode_flag::HAS_DIRECTION_LR,
            mode_flag::HAS_DIRECTION_UD,
            mode_flag::HAS_DIRECTION_HV,
            mode_flag::HAS_BRIGHTNESS,
            mode_flag::HAS_PER_LED_COLORS,
            mode_flag::HAS_MODE_SPECIFIC_COLORS,
            mode_flag::HAS_RANDOM_COLOR,
            mode_flag::CAN_SAVE,
            mode_flag::AUTO_SAVES,
            mode_flag::REQUIRES_ENTIRE_DEVICE,
        ]);

        distinct(&[
            controller_flag::LOCAL,
            controller_flag::REMOTE,
            controller_flag::VIRTUAL,
            controller_flag::HIDDEN,
            controller_flag::RESET_BEFORE_UPDATE,
            controller_flag::MANUALLY_CONFIGURABLE_NAME,
            controller_flag::MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC,
            controller_flag::MANUALLY_CONFIGURED_NAME,
            controller_flag::MANUALLY_CONFIGURED_DEVICE_SPECIFIC,
        ]);

        distinct(&[
            zone_flag::MANUALLY_CONFIGURABLE_SIZE_EFFECTS_ONLY,
            zone_flag::MANUALLY_CONFIGURABLE_SIZE,
            zone_flag::MANUALLY_CONFIGURABLE_NAME,
            zone_flag::MANUALLY_CONFIGURABLE_TYPE,
            zone_flag::MANUALLY_CONFIGURABLE_MATRIX_MAP,
            zone_flag::MANUALLY_CONFIGURABLE_SEGMENTS,
            zone_flag::MANUALLY_CONFIGURABLE_DEVICE_SPECIFIC,
            zone_flag::MANUALLY_CONFIGURED_SIZE,
            zone_flag::MANUALLY_CONFIGURED_NAME,
            zone_flag::MANUALLY_CONFIGURED_TYPE,
            zone_flag::MANUALLY_CONFIGURED_MATRIX_MAP,
            zone_flag::MANUALLY_CONFIGURED_SEGMENTS,
            zone_flag::MANUALLY_CONFIGURED_DEVICE_SPECIFIC,
            zone_flag::GEOMETRY_MAY_CHANGE,
        ]);
    }
}
```````

## File: src/error.rs
```````rust
//! Error hierarchy for the crate.

use thiserror::Error;

/// Top-level error type used throughout the crate.
#[derive(Debug, Error)]
pub enum Error {
    /// Underlying I/O failure (socket closed, connection reset, etc.).
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// Malformed or invalid protocol message.
    #[error("protocol error: {0}")]
    Protocol(#[from] ProtocolError),
}

/// Errors that occur while parsing or serializing wire-level messages.
#[derive(Debug, Error)]
pub enum ProtocolError {
    /// Buffer ended before we could read the requested number of bytes.
    #[error("unexpected end of buffer: needed {needed} bytes, got {got}")]
    UnexpectedEof { needed: usize, got: usize },

    /// Packet ID does not correspond to any known v6 packet type.
    #[error("unknown packet id: {0}")]
    InvalidPacketId(u32),

    /// Claimed packet size exceeds our safety limit.
    ///
    /// Protects against malicious or corrupt headers causing `vec![0; huge]`
    /// OOM allocations.
    #[error("packet too large: {size} bytes (max {max})")]
    PacketTooLarge { size: u32, max: u32 },

    /// String payload was not valid UTF-8.
    #[error("invalid UTF-8 in string")]
    InvalidUtf8(#[from] std::str::Utf8Error),

    /// Boolean field had a value other than 0 or 1.
    #[error("invalid boolean value {0}, expected 0 or 1")]
    InvalidBool(u8),

    /// String is too long for the u16 length prefix.
    #[error("string too long for u16 length prefix: {0} bytes")]
    StringTooLong(usize),

    /// Server replied with a packet ID we weren't expecting for this request.
    #[error("unexpected packet id: expected {expected:#x}, got {got:#x}")]
    UnexpectedPacketId { expected: u32, got: u32 },

    /// Header magic was not `"ORGB"`.
    #[error("invalid header magic: {got:?}, expected b\"ORGB\"")]
    InvalidMagic { got: [u8; 4] },

    /// Server does not support protocol v6.
    #[error("server protocol version {0} is not supported (need 6+)")]
    UnsupportedProtocolVersion(u32),

    /// `data_size` field does not match actual payload size.
    #[error("data_size mismatch: declared {declared}, but {actual} bytes follow the field")]
    DataSizeMismatch { declared: u32, actual: u32 },

    /// `data_size` is smaller than the size field itself.
    #[error("invalid data_size: {0} (must be >= 4)")]
    InvalidDataSize(u32),

    /// Received a packet while waiting for an event, but it wasn't an event.
    #[error("received packet id {got} while waiting for an event")]
    NotAnEvent { got: u32 },

    /// Required controller capability flag isn't set.
    #[error("feature not supported by this controller: {0}")]
    FeatureNotSupported(&'static str),

    /// A zone index is out of range for the controller.
    #[error("zone index {idx} out of range (controller has {count} zones)")]
    ZoneIndexOutOfRange { idx: usize, count: usize },
}
```````

## File: src/events.rs
```````rust
//! ```no_run
//! # use openrgb_rs_helper::*;
//! # async fn example(client: &mut OpenRgbClient) -> Result<(), Error> {
//! loop {
//!     // React to everything the server told us since the last poll.
//!     for event in client.poll_events() {
//!         match event {
//!             Event::DeviceListUpdated => client.refresh_device_ids().await?,
//!             Event::SignalUpdate { device_id, .. } => {
//!                 let _ = client.get_controller_data(device_id).await?;
//!             }
//!             _ => {}
//!         }
//!     }
//!     // ... do normal work (set_leds, mode changes, etc.)
//! #   break;
//! }
//! # Ok(())
//! # }
//! ```

use crate::error::ProtocolError;
use crate::protocol::packets::{parse_null_terminated, parse_profile_list};
use crate::protocol::{ByteReader, Color, DeviceId, PacketId};
use crate::ControllerData;

/// Reason codes for [`Event::SignalUpdate`], per RGBController API doc.
pub mod signal_reason {
    pub const UPDATELEDS: u32 = 0;
    pub const UPDATEMODE: u32 = 1;
    pub const SAVEMODE: u32 = 2;
    pub const CONFIGUREZONE: u32 = 3;
    pub const CLEARSEGMENTS: u32 = 4;
    pub const ADDSEGMENT: u32 = 5;
    pub const HIDDEN: u32 = 6;
    pub const UNHIDDEN: u32 = 7;
    pub const SETDEVICESPECIFICCONFIGURATION: u32 = 8;
    pub const SETDEVICESPECIFICZONECONFIGURATION: u32 = 9;
    pub const CONFIGUREDEVICE: u32 = 10;

    /// Human-readable name of a signal update reason code.
    ///
    /// Useful for JSON APIs: instead of returning a bare number, return
    /// both `reason: 1` and `reason_name: "update_mode"`.
    pub fn name(reason: u32) -> &'static str {
        match reason {
            UPDATELEDS => "update_leds",
            UPDATEMODE => "update_mode",
            SAVEMODE => "save_mode",
            CONFIGUREZONE => "configure_zone",
            CLEARSEGMENTS => "clear_segments",
            ADDSEGMENT => "add_segment",
            HIDDEN => "hidden",
            UNHIDDEN => "unhidden",
            SETDEVICESPECIFICCONFIGURATION => "set_device_specific_configuration",
            SETDEVICESPECIFICZONECONFIGURATION => "set_device_specific_zone_configuration",
            CONFIGUREDEVICE => "configure_device",
            _ => "unknown",
        }
    }
}

/// Server-initiated packet.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum Event {
    /// Server's null-terminated name (sent once on connect).
    ServerName(String),

    /// Server's capability flags (sent once on connect).
    ServerFlags(u32),

    /// Device list changed — call [`refresh_device_ids`] to sync.
    ///
    /// [`refresh_device_ids`]: crate::OpenRgbClient::refresh_device_ids
    DeviceListUpdated,

    /// A controller's state changed (mode, color, config, etc.).
    ///
    /// `payload` is the raw `description_data` bytes from the wire. Format
    /// depends on `reason` — see [`signal_reason`]. Use
    /// [`signal_update_colors`] as a shortcut for `UPDATELEDS`.
    SignalUpdate {
        device_id: DeviceId,
        reason: u32,
        payload: Vec<u8>,
    },

    /// Server acknowledged a packet we sent.
    ///
    /// Useful for confirming that `set_leds` etc. actually arrived — see
    /// [`AckStatus`]. `acked_packet_id` is the raw u32; compare against
    /// `PacketId::UpdateLeds.as_raw()` or use
    /// [`PacketId::from_raw`](crate::PacketId::from_raw).
    Ack {
        device_id: DeviceId,
        acked_packet_id: u32,
        status: AckStatus,
    },

    /// Server started detecting devices.
    DetectionStarted,

    /// Detection progress update.
    DetectionProgress { percent: u32, message: String },

    /// Detection finished.
    DetectionComplete,

    /// Active profile changed (server notification).
    ActiveProfileChanged(String),

    /// A profile was loaded by the local client; payload is the full profile JSON.
    ProfileLoaded(String),

    /// A profile is about to load — server waits for ACK.
    ///
    /// The client sends an ACK automatically when this event is parsed.
    ProfileAboutToLoad,

    /// Profile list changed; payload is the new list.
    ProfileListUpdated(Vec<String>),

    /// A log entry from the server (LogManager).
    LoggedEntry {
        log_level: u32,
        line: u32,
        timestamp: u32,
        filename: String,
        text: String,
    },
}

impl Event {
    /// If this is a `SignalUpdate` for `UPDATELEDS`, return the new colors.
    ///
    /// For other reasons, returns `None` — the payload is a serialized
    /// `ControllerData` fragment and needs full parsing.
    pub fn signal_update_colors(&self) -> Option<Vec<Color>> {
        let Self::SignalUpdate {
            reason, payload, ..
        } = self
        else {
            return None;
        };
        if *reason != signal_reason::UPDATELEDS {
            return None;
        }
        let mut r = ByteReader::new(payload);
        let count = r.read_u16().ok()? as usize;
        let mut colors = Vec::with_capacity(count);
        for _ in 0..count {
            colors.push(r.read_u32_color().ok()?);
        }
        Some(colors)
    }

    /// If this is a `SignalUpdate` with reason != `UPDATELEDS`, parse the
    /// payload as a full [`ControllerData`].
    ///
    /// Returns `None` if this is not a `SignalUpdate`, or if the payload is
    /// color data (`UPDATELEDS` reason — use
    /// [`signal_update_colors`](Self::signal_update_colors) for that).
    ///
    /// Per SDK doc, `UPDATELEDS` uses Color Description format; all other
    /// reasons use Device Data format (bare `ControllerData`, without the
    /// leading `data_size` field).
    pub fn signal_update_data(&self) -> Option<Result<ControllerData, ProtocolError>> {
        let Self::SignalUpdate {
            reason, payload, ..
        } = self
        else {
            return None;
        };
        if *reason == signal_reason::UPDATELEDS {
            return None;
        }
        let mut r = ByteReader::new(payload);
        Some(ControllerData::parse_body(&mut r))
    }
}

/// Status code from an [`Event::Ack`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum AckStatus {
    Ok,
    ErrorGeneric,
    ErrorUnsupported,
    ErrorNotAllowed,
    ErrorInvalidId,
    ErrorInvalidData,
    Unknown(u32),
}

impl AckStatus {
    pub fn from_raw(v: u32) -> Self {
        match v {
            0 => Self::Ok,
            1 => Self::ErrorGeneric,
            2 => Self::ErrorUnsupported,
            3 => Self::ErrorNotAllowed,
            4 => Self::ErrorInvalidId,
            5 => Self::ErrorInvalidData,
            other => Self::Unknown(other),
        }
    }
}

/// Try to interpret a received packet as an [`Event`].
///
/// Returns `None` for packets that are *not* events — i.e. responses to
/// requests we're still awaiting. The client's `request` method uses this
/// classification to route each incoming packet correctly.
pub(crate) fn parse_event(
    packet_id: PacketId,
    device_id: DeviceId,
    payload: &[u8],
) -> Option<Result<Event, ProtocolError>> {
    match packet_id {
        PacketId::SetServerName => Some(parse_server_name(payload)),
        PacketId::SetServerFlags => Some(parse_server_flags(payload)),
        PacketId::DeviceListUpdated => Some(Ok(Event::DeviceListUpdated)),
        PacketId::SignalUpdate => Some(parse_signal_update(device_id, payload)),
        PacketId::Ack => Some(parse_ack(device_id, payload)),
        PacketId::DetectionStarted => Some(Ok(Event::DetectionStarted)),
        PacketId::DetectionProgressChanged => Some(parse_detection_progress(payload)),
        PacketId::DetectionComplete => Some(Ok(Event::DetectionComplete)),
        PacketId::ActiveProfileChanged => {
            Some(parse_null_terminated(payload).map(Event::ActiveProfileChanged))
        }
        PacketId::ProfileLoaded => Some(parse_null_terminated(payload).map(Event::ProfileLoaded)),
        PacketId::ProfileAboutToLoad => Some(Ok(Event::ProfileAboutToLoad)),
        PacketId::ProfileListUpdated => {
            Some(parse_profile_list(payload).map(Event::ProfileListUpdated))
        }
        PacketId::LoggedEntry => Some(parse_logged_entry(payload)),
        _ => None,
    }
}

fn parse_server_name(payload: &[u8]) -> Result<Event, ProtocolError> {
    // Null-terminated string, no length prefix.
    let end = payload
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(payload.len());
    let s = std::str::from_utf8(&payload[..end])?;
    Ok(Event::ServerName(s.to_owned()))
}

fn parse_server_flags(payload: &[u8]) -> Result<Event, ProtocolError> {
    let mut r = ByteReader::new(payload);
    Ok(Event::ServerFlags(r.read_u32()?))
}

fn parse_signal_update(device_id: DeviceId, payload: &[u8]) -> Result<Event, ProtocolError> {
    if payload.len() < 8 {
        return Err(ProtocolError::UnexpectedEof {
            needed: 8,
            got: payload.len(),
        });
    }
    let mut r = ByteReader::new(payload);
    let _data_size = r.read_u32()?;
    let reason = r.read_u32()?;
    let data = payload[8..].to_vec();
    Ok(Event::SignalUpdate {
        device_id,
        reason,
        payload: data,
    })
}

fn parse_ack(device_id: DeviceId, payload: &[u8]) -> Result<Event, ProtocolError> {
    // Format: u32 acked_packet_id, u32 status
    let mut r = ByteReader::new(payload);
    let acked_packet_id = r.read_u32()?;
    let status_raw = r.read_u32()?;
    Ok(Event::Ack {
        device_id,
        acked_packet_id,
        status: AckStatus::from_raw(status_raw),
    })
}

fn parse_detection_progress(payload: &[u8]) -> Result<Event, ProtocolError> {
    // Format: u32 data_size, u32 percent, u16 len, char[len] (null-terminated)
    let mut r = ByteReader::new(payload);
    let _data_size = r.read_u32()?;
    let percent = r.read_u32()?;
    let message = r.read_string()?;
    Ok(Event::DetectionProgress { percent, message })
}

fn parse_logged_entry(payload: &[u8]) -> Result<Event, ProtocolError> {
    let mut r = ByteReader::new(payload);
    let _data_size = r.read_u32()?;
    let log_level = r.read_u32()?;
    let line = r.read_u32()?;
    let timestamp = r.read_u32()?;
    let filename = r.read_string()?;
    let text = r.read_string()?;
    Ok(Event::LoggedEntry {
        log_level,
        line,
        timestamp,
        filename,
        text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ByteWriter;

    #[test]
    fn parse_ack_ok() {
        let mut w = ByteWriter::new();
        w.write_u32(1050);
        w.write_u32(0);
        let event = parse_event(PacketId::Ack, DeviceId(1), &w.into_bytes())
            .unwrap()
            .unwrap();
        assert_eq!(
            event,
            Event::Ack {
                device_id: DeviceId(1),
                acked_packet_id: 1050,
                status: AckStatus::Ok,
            }
        );
    }

    #[test]
    fn parse_signal_update_with_colors() {
        // UPDATELEDS signal: data_size, reason=0, u16 count, 2 colors
        let mut w = ByteWriter::new();
        w.write_u32(16); // data_size (4 + 4 + 2 + 8 = 18, but arbitrary here)
        w.write_u32(0); // UPDATELEDS
        w.write_u16(2);
        w.write_colors(&[Color::new(255, 0, 0), Color::new(0, 255, 0)]);
        let event = parse_event(PacketId::SignalUpdate, DeviceId(3), &w.into_bytes())
            .unwrap()
            .unwrap();
        let colors = event.signal_update_colors().unwrap();
        assert_eq!(colors, vec![Color::new(255, 0, 0), Color::new(0, 255, 0)]);
    }

    #[test]
    fn parse_server_name_null_terminated() {
        let payload = b"my-server\0";
        let event = parse_event(PacketId::SetServerName, DeviceId(0), payload)
            .unwrap()
            .unwrap();
        assert_eq!(event, Event::ServerName("my-server".into()));
    }

    #[test]
    fn non_event_returns_none() {
        assert!(parse_event(PacketId::RequestControllerCount, DeviceId(0), &[]).is_none());
    }

    #[test]
    fn parse_signal_update_short_payload_fails() {
        // Less than 8 bytes — should error, not silently produce empty event.
        let err = parse_event(PacketId::SignalUpdate, DeviceId(1), &[0u8; 5])
            .unwrap()
            .unwrap_err();
        assert!(matches!(err, ProtocolError::UnexpectedEof { .. }));
    }

    #[test]
    fn parse_signal_update_mode_change_parses_as_data() {
        // Build a full ControllerData, then wrap in SignalUpdate format:
        // data_size(u32) + reason(u32 = UPDATEMODE) + device_data
        use crate::protocol::packets::{
            ColorMode, ControllerData, LedData, ModeData, ZoneData, ZoneType,
        };
        use crate::protocol::Color;

        let data = ControllerData {
            device_type: 5,
            name: "Test".into(),
            vendor: "V".into(),
            description: "".into(),
            version: "0".into(),
            serial: "".into(),
            location: "".into(),
            active_mode: 1,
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
                colors: vec![Color::new(255, 0, 0)],
            }],
            zones: vec![ZoneData {
                name: "Z".into(),
                zone_type: ZoneType::Linear,
                leds_min: 1,
                leds_max: 1,
                leds_count: 1,
                matrix: None,
                segments: vec![],
                flags: 0,
                active_mode: -1,
                modes: vec![],
                display_name: "".into(),
            }],
            leds: vec![LedData { name: "L1".into() }],
            colors: vec![Color::new(255, 0, 0)],
            led_display_names: vec![],
            flags: 0,
            display_name: "".into(),
            configuration: "".into(),
        };

        // Serialize body only (parse_body expects no data_size prefix)
        let mut body_writer = ByteWriter::new();
        // Use a trick: build via a temporary ControllerData::serialize and
        // strip the first 4 bytes
        let mut full_writer = ByteWriter::new();
        data.serialize(&mut full_writer).unwrap();
        let full_bytes = full_writer.into_bytes();
        body_writer.write_bytes(&full_bytes[4..]); // skip data_size
        let body_bytes = body_writer.into_bytes();

        // Wrap in SignalUpdate format
        let mut signal_writer = ByteWriter::new();
        let data_size = (8 + body_bytes.len()) as u32;
        signal_writer.write_u32(data_size);
        signal_writer.write_u32(signal_reason::UPDATEMODE);
        signal_writer.write_bytes(&body_bytes);

        let event = parse_event(
            PacketId::SignalUpdate,
            DeviceId(42),
            &signal_writer.into_bytes(),
        )
        .unwrap()
        .unwrap();

        let parsed = event.signal_update_data().unwrap().unwrap();
        assert_eq!(parsed, data);
    }

    #[test]
    fn signal_update_colors_returns_none_for_data_reason() {
        // UPDATEMODE reason — signal_update_colors should return None
        let mut w = ByteWriter::new();
        w.write_u32(8);
        w.write_u32(signal_reason::UPDATEMODE);
        let event = parse_event(PacketId::SignalUpdate, DeviceId(1), &w.into_bytes())
            .unwrap()
            .unwrap();
        assert!(event.signal_update_colors().is_none());
    }
}
```````

## File: src/fin_bkp_gerprint.rs
```````rust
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
//! # use openrgb_rs_helper::*;
//! # async fn demo(client: &mut OpenRgbClient) -> Result<(), Error> {
//! client.sync_controllers().await?;
//! for (id, data) in client.cached_all() {
//!     println!("{:?} = {}", data.fingerprint(), data.name);
//! }
//!
//! // Later, after a rescan:
//! client.rescan_devices().await?;
//! // wait for DetectionComplete …
//! let changes = client.resync_devices().await?;
//! for (fp, old_id, new_id) in &changes.id_changed {
//!     println!("{}: {:?} -> {:?}", fp, old_id, new_id);
//! }
//! # Ok(())
//! # }
//! ```

use crate::protocol::{ControllerData, DeviceId};

/// A stable key for a physical device that survives rescan and hotplug.
///
/// Built by [`ControllerData::fingerprint`]. Not meant to be parsed —
/// compare for equality or use as a map key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct DeviceFingerprint(String);

impl DeviceFingerprint {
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
    /// A stable key for this controller across rescans.
    ///
    /// Format:
    /// 1. `serial:<serial>` — if `serial` is non-empty (after trim).
    /// 2. `loc:<name>|<vendor>|<location>` — if `location` is non-empty.
    /// 3. `type:<name>|<vendor>|<device_type>` — last resort.
    ///
    /// # Caveats
    ///
    /// - Two devices with the same non-empty `serial` will collide (bad
    ///   manufacturer firmware). `resync_devices` will then see only one
    ///   of them in the diff.
    /// - `display_name` (user-renamed via `configure_device`) is **not**
    ///   used — only the base `name`. Renaming doesn't change the
    ///   fingerprint.
    /// - Moving a `serial`-less device to another USB port changes its
    ///   `location`, hence its fingerprint. Devices with `serial` are
    ///   immune.
    pub fn fingerprint(&self) -> DeviceFingerprint {
        let serial = self.serial.trim();
        if !serial.is_empty() {
            return DeviceFingerprint(format!("serial:{serial}"));
        }
        let location = self.location.trim();
        if !location.is_empty() {
            return DeviceFingerprint(format!("loc:{}|{}|{}", self.name, self.vendor, location));
        }
        DeviceFingerprint(format!(
            "type:{}|{}|{}",
            self.name, self.vendor, self.device_type
        ))
    }
}

/// Result of [`crate::OpenRgbClient::resync_devices`]: what changed
/// between the old and new device list, keyed by fingerprint.
#[non_exhaustive]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DeviceChanges {
    /// Fingerprints of devices that appeared since the last resync.
    pub added: Vec<DeviceFingerprint>,

    /// Fingerprints of devices that disappeared.
    pub removed: Vec<DeviceFingerprint>,

    /// Fingerprints of devices whose `DeviceId` changed (same physical
    /// device, new handle — typical after `rescan_devices`).
    pub id_changed: Vec<(DeviceFingerprint, DeviceId, DeviceId)>,

    /// Fingerprints of devices that were present before and after with
    /// the same `DeviceId`. Their `ControllerData` may still have
    /// changed — re-read from cache if you need the latest.
    pub unchanged: Vec<DeviceFingerprint>,
}

impl DeviceChanges {
    /// True if nothing was added, removed, or reassigned.
    ///
    /// Note: `unchanged` is **not** considered — if all devices are the
    /// same, `is_empty()` returns `true`.
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.id_changed.is_empty()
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
            colors: vec![],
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
        assert_eq!(d.fingerprint().as_str(), "serial:ABC123");
    }

    #[test]
    fn fingerprint_falls_back_to_location() {
        let mut d = minimal_controller();
        d.location = "I2C: bus 0".into();
        d.name = "Board".into();
        d.vendor = "Acme".into();
        assert_eq!(d.fingerprint().as_str(), "loc:Board|Acme|I2C: bus 0");
    }

    #[test]
    fn fingerprint_falls_back_to_type() {
        let mut d = minimal_controller();
        d.name = "Unknown".into();
        d.vendor = "V".into();
        d.device_type = 5;
        assert_eq!(d.fingerprint().as_str(), "type:Unknown|V|5");
    }

    #[test]
    fn whitespace_serial_falls_through() {
        let mut d = minimal_controller();
        d.serial = "   ".into();
        d.location = "L".into();
        d.name = "N".into();
        d.vendor = "V".into();
        assert!(d.fingerprint().as_str().starts_with("loc:"));
    }

    #[test]
    fn whitespace_location_falls_through() {
        let mut d = minimal_controller();
        d.serial = "".into();
        d.location = "   ".into();
        d.name = "N".into();
        d.vendor = "V".into();
        d.device_type = 2;
        assert!(d.fingerprint().as_str().starts_with("type:"));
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
    }
}
```````

## File: src/fingerprint.rs
```````rust
//! Stable device fingerprints that survive rescan / hotplug.
//!
//! `DeviceId` in protocol v6 is a unique 32-bit handle, but OpenRGB
//! reassigns IDs on `RescanDevices` — the "IDs stay the same" promise.
//! from the SDK doc only holds for hotplug *without* rescan. To key a
//! device across rescans (e.g., in a bridge's state map, in a GUI's
//! layout, in user config), use [`ControllerData::fingerprint`].
//!
//! # Example
//!
//! ```no_run
//! # use openrgb_rs_helper::*;
//! # async fn demo(client: &mut OpenRgbClient) -> Result<(), Error> {
//! client.sync_controllers().await?;
//! for (id, data) in client.cached_all() {
//!     println!("{:?} = {}", data.fingerprint(), data.name);
//! }
//!
//! // Later, after a rescan:
//! client.rescan_devices().await?;
//! // wait for DetectionComplete …
//! let changes = client.resync_devices().await?;
//! for (fp, old_id, new_id) in &changes.id_changed {
//!     println!("{}: {:?} -> {:?}", fp, old_id, new_id);
//! }
//! # Ok(())
//! # }
//! ```

use crate::protocol::{ControllerData, DeviceId};

/// A stable key for a physical device that survives rescan and hotplug.
/// Built by [`ControllerData::fingerprint`]. Not meant to be parsed —
/// compare for equality or use as a map key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct DeviceFingerprint(String);

impl DeviceFingerprint {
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
    /// A stable key for this controller across rescans.
    ///
    /// Format:
    /// 1. `serial:<serial>` — if `serial` is non-empty (after trim).
    /// 2. `loc:<name>|<vendor>|<location>` — if `location` is non-empty.
    /// 3. `type:<name>|<vendor>|<device_type>` — last resort.
    ///
    /// # Caveats
    ///
    /// - Two devices with the same non-empty `serial` will collide (bad
    ///   manufacturer firmware). `resync_devices` will then see only one
    ///   of them in the diff.
    /// - `display_name` (user-renamed via `configure_device`) is **not**
    ///   used — only the base `name`. Renaming doesn't change the
    ///   fingerprint.
    /// - Moving a `serial`-less device to another USB port changes its
    ///   `location`, hence its fingerprint. Devices with `serial` are
    ///   immune.
    pub fn fingerprint(&self) -> DeviceFingerprint {
        let serial = self.serial.trim();
        if !serial.is_empty() {
            return DeviceFingerprint(format!("serial:{serial}"));
        }
        let location = self.location.trim();
        if !location.is_empty() {
            return DeviceFingerprint(format!("loc:{}|{}|{}", self.name, self.vendor, location));
        }
        DeviceFingerprint(format!(
            "type:{}|{}|{}",
            self.name, self.vendor, self.device_type
        ))
    }
}

/// Result of [`crate::OpenRgbClient::resync_devices`]: what changed
/// between the old and new device list, keyed by fingerprint.
#[non_exhaustive]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct DeviceChanges {
    /// Fingerprints of devices that appeared since the last resync.
    pub added: Vec<DeviceFingerprint>,

    /// Fingerprints of devices that disappeared.
    pub removed: Vec<DeviceFingerprint>,

    /// Fingerprints of devices whose `DeviceId` changed (same physical
    /// device, new handle — typical after `rescan_devices`).
    pub id_changed: Vec<(DeviceFingerprint, DeviceId, DeviceId)>,

    /// Fingerprints of devices that were present before and after with
    /// the same `DeviceId`. Their `ControllerData` may still have
    /// changed — re-read from cache if you need the latest.
    pub unchanged: Vec<DeviceFingerprint>,
}

impl DeviceChanges {
    /// True if nothing was added, removed, or reassigned.
    ///
    /// Note: `unchanged` is **not** considered — if all devices are the
    /// same, `is_empty()` returns `true`.
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.id_changed.is_empty()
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
            colors: vec![],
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
        assert_eq!(d.fingerprint().as_str(), "serial:ABC123");
    }

    #[test]
    fn fingerprint_falls_back_to_location() {
        let mut d = minimal_controller();
        d.location = "I2C: bus 0".into();
        d.name = "Board".into();
        d.vendor = "Acme".into();
        assert_eq!(d.fingerprint().as_str(), "loc:Board|Acme|I2C: bus 0");
    }

    #[test]
    fn fingerprint_falls_back_to_type() {
        let mut d = minimal_controller();
        d.name = "Unknown".into();
        d.vendor = "V".into();
        d.device_type = 5;
        assert_eq!(d.fingerprint().as_str(), "type:Unknown|V|5");
    }

    #[test]
    fn whitespace_serial_falls_through() {
        let mut d = minimal_controller();
        d.serial = "   ".into();
        d.location = "L".into();
        d.name = "N".into();
        d.vendor = "V".into();
        assert!(d.fingerprint().as_str().starts_with("loc:"));
    }

    #[test]
    fn whitespace_location_falls_through() {
        let mut d = minimal_controller();
        d.serial = "".into();
        d.location = "   ".into();
        d.name = "N".into();
        d.vendor = "V".into();
        d.device_type = 2;
        assert!(d.fingerprint().as_str().starts_with("type:"));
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
    }
}
```````

## File: src/lib.rs
```````rust
//! # openrgb-v6
//!
//! From-scratch Rust client for the OpenRGB SDK, targeting **protocol v6 only**.
//!
//! ## Design notes
//!
//! - **v6 only.** No v4/v5 index-based addressing. Devices have a stable
//!   [`DeviceId`], not an array index.
//! - **Sync protocol, async client.** Parsing/serialization are sync; `tokio`
//!   lives only in the client layer (added later).
//! - **`Result` everywhere.** No panics on malformed server data.
//! - **`#[non_exhaustive]`** on public enums, so we can add variants without
//!   breaking downstream code.

pub mod client;
pub mod error;
pub mod events;
pub mod protocol;

pub mod color;
pub mod consts;

pub mod fingerprint;

pub use client::{Command, OpenRgbClient, ProtocolStream};
pub use error::{Error, ProtocolError};
pub use events::{signal_reason, AckStatus, Event};
pub use fingerprint::{DeviceChanges, DeviceFingerprint};
pub use protocol::{
    Color, ColorMode, ControllerData, ControllerList, DeviceId, Header, LedData, MatrixMap,
    ModeData, PacketId, UpdateLeds, UpdateSingleLed, UpdateZoneLeds, ZoneData, ZoneSegment,
    ZoneType,
};

#[cfg(feature = "test-utils")]
pub mod test_utils;
```````

## File: src/test_utils.rs
```````rust
//! Test utilities: mock OpenRGB server for unit/integration tests.
//!
//! Gated behind the `test-utils` feature — not compiled in normal builds.
//!
//! # Usage
//!
//! ```ignore
//! use openrgb_rs_helper::{DeviceId, OpenRgbClient, ControllerData};
//! use openrgb_rs_helper::test_utils::MockServer;
//!
//! let server = MockServer::start().await?;
//! server.state().add_device(DeviceId(1), ControllerData::mock_simple("Keyboard", 10)).await;
//!
//! let mut client = OpenRgbClient::connect(server.addr()).await?;
//! assert_eq!(client.device_ids(), &[DeviceId(1)]);
//!
//! // Inject an event, verify client sees it:
//! server.emit_device_list_updated().await?;
//! let ev = client.next_event().await?;
//!
//! server.shutdown().await;
//! ```

use std::net::SocketAddr;
use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

use crate::consts::server_flag;
use crate::error::Error;
use crate::events::signal_reason;
use crate::protocol::packets::{ControllerData, ControllerList};
use crate::protocol::{
    ByteWriter, Color, ColorMode, DeviceId, Header, LedData, ModeData, PacketId, ZoneData,
    ZoneType, HEADER_SIZE,
};

/// Running mock OpenRGB server for tests.
///
/// Listens on a random local port. Handles one connection at a time
/// (serial accept loop) — supports reconnect tests. State is exposed via
/// [`state()`](Self::state). Events are pushed via [`emit_event`](Self::emit_event).
pub struct MockServer {
    addr: SocketAddr,
    state: Arc<MockState>,
    current_write: Arc<Mutex<Option<OwnedWriteHalf>>>,
    handle: JoinHandle<()>,
}

impl MockServer {
    /// Start a mock server on a random local port.
    pub async fn start() -> Result<Self, std::io::Error> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let state = Arc::new(MockState::new());
        let current_write = Arc::new(Mutex::new(None));

        let state_clone = state.clone();
        let current_write_clone = current_write.clone();
        let handle = tokio::spawn(async move {
            server_loop(listener, state_clone, current_write_clone).await;
        });

        Ok(Self {
            addr,
            state,
            current_write,
            handle,
        })
    }

    /// The address clients should connect to.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Shared mutable state: devices, received packet log, flags.
    pub fn state(&self) -> &Arc<MockState> {
        &self.state
    }

    /// Push a raw packet to the currently active connection.
    ///
    /// Returns [`Error::Io`] with `NotConnected` if no client is connected.
    pub async fn emit_event(
        &self,
        packet_id: PacketId,
        device_id: DeviceId,
        payload: &[u8],
    ) -> Result<(), Error> {
        let mut w = self.current_write.lock().await;
        let Some(w) = w.as_mut() else {
            return Err(Error::Io(std::io::Error::new(
                std::io::ErrorKind::NotConnected,
                "no active connection",
            )));
        };
        let header = Header::new(packet_id, device_id, payload.len() as u32);
        w.write_all(&header.serialize()).await?;
        if !payload.is_empty() {
            w.write_all(payload).await?;
        }
        Ok(())
    }

    /// Emit `DeviceListUpdated` (no payload).
    pub async fn emit_device_list_updated(&self) -> Result<(), Error> {
        self.emit_event(PacketId::DeviceListUpdated, DeviceId(0), &[])
            .await
    }

    /// Emit `SignalUpdate` with `UPDATELEDS` reason and given colors.
    pub async fn emit_signal_update_colors(
        &self,
        device_id: DeviceId,
        colors: &[Color],
    ) -> Result<(), Error> {
        let mut inner = ByteWriter::new();
        inner.write_u16(colors.len() as u16);
        inner.write_colors(colors);
        let inner_bytes = inner.into_bytes();

        let mut w = ByteWriter::new();
        w.write_u32((8 + inner_bytes.len()) as u32);
        w.write_u32(signal_reason::UPDATELEDS);
        w.write_bytes(&inner_bytes);

        self.emit_event(PacketId::SignalUpdate, device_id, &w.into_bytes())
            .await
    }

    /// Emit `SignalUpdate` with an arbitrary reason and empty data.
    pub async fn emit_signal_update(&self, device_id: DeviceId, reason: u32) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        w.write_u32(8);
        w.write_u32(reason);
        self.emit_event(PacketId::SignalUpdate, device_id, &w.into_bytes())
            .await
    }

    /// Emit `Ack` for a specific packet ID with status code.
    pub async fn emit_ack(
        &self,
        device_id: DeviceId,
        acked_packet_id: u32,
        status: u32,
    ) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        w.write_u32(acked_packet_id);
        w.write_u32(status);
        self.emit_event(PacketId::Ack, device_id, &w.into_bytes())
            .await
    }

    /// Wait until a client is connected (up to `timeout`).
    pub async fn wait_for_connection(&self, timeout: std::time::Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        while tokio::time::Instant::now() < deadline {
            if self.current_write.lock().await.is_some() {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        false
    }

    /// Close the current connection; next client `connect()` will open a new one.
    pub async fn disconnect(&self) {
        *self.current_write.lock().await = None;
    }

    /// Stop the accept loop. Does not gracefully close the current connection.
    pub async fn shutdown(self) {
        self.handle.abort();
        let _ = self.handle.await;
    }
}

/// Mutable mock state shared between the server task and the test.
pub struct MockState {
    inner: Mutex<MockStateInner>,
}

struct MockStateInner {
    devices: Vec<(DeviceId, ControllerData)>,
    protocol_version: u32,
    server_flags: u32,
    received: Vec<(PacketId, DeviceId)>,
}

impl MockState {
    fn new() -> Self {
        Self {
            inner: Mutex::new(MockStateInner {
                devices: Vec::new(),
                protocol_version: 6,
                server_flags: server_flag::SUPPORTS_RGBCONTROLLER
                    | server_flag::SUPPORTS_PROFILEMANAGER
                    | server_flag::SUPPORTS_LOGMANAGER
                    | server_flag::SUPPORTS_PLUGINMANAGER
                    | server_flag::SUPPORTS_SETTINGSMANAGER
                    | server_flag::SUPPORTS_DEVICE_INFO
                    | server_flag::LOCAL_CLIENT,
                received: Vec::new(),
            }),
        }
    }

    /// Add a device to the mock server's list.
    pub async fn add_device(&self, id: DeviceId, data: ControllerData) {
        self.inner.lock().await.devices.push((id, data));
    }

    /// Replace the entire device list.
    pub async fn set_devices(&self, devices: Vec<(DeviceId, ControllerData)>) {
        self.inner.lock().await.devices = devices;
    }

    /// Remove a device by ID.
    pub async fn remove_device(&self, id: DeviceId) {
        self.inner.lock().await.devices.retain(|(i, _)| *i != id);
    }

    /// Number of devices currently registered.
    pub async fn device_count(&self) -> usize {
        self.inner.lock().await.devices.len()
    }

    /// Log of packets received from the client since last clear.
    pub async fn received(&self) -> Vec<(PacketId, DeviceId)> {
        self.inner.lock().await.received.clone()
    }

    /// Clear the received packet log.
    pub async fn clear_received(&self) {
        self.inner.lock().await.received.clear();
    }

    /// Set the protocol version reported in `RequestProtocolVersion` response.
    pub async fn set_protocol_version(&self, version: u32) {
        self.inner.lock().await.protocol_version = version;
    }

    /// Set the flags reported in `SetServerFlags` response.
    pub async fn set_server_flags(&self, flags: u32) {
        self.inner.lock().await.server_flags = flags;
    }
}

async fn server_loop(
    listener: TcpListener,
    state: Arc<MockState>,
    current_write: Arc<Mutex<Option<OwnedWriteHalf>>>,
) {
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            break;
        };
        handle_connection(stream, state.clone(), current_write.clone()).await;
        *current_write.lock().await = None;
    }
}

async fn handle_connection(
    stream: TcpStream,
    state: Arc<MockState>,
    current_write: Arc<Mutex<Option<OwnedWriteHalf>>>,
) {
    let (mut read, write) = stream.into_split();
    *current_write.lock().await = Some(write);

    while let Ok((header, payload)) = read_packet(&mut read).await {
        state
            .inner
            .lock()
            .await
            .received
            .push((header.packet_id, header.device_id));

        if let Some((resp_id, resp_dev, resp_payload)) =
            handle_packet(&state, &header, &payload).await
        {
            let mut w = current_write.lock().await;
            let Some(w) = w.as_mut() else { break };
            let h = Header::new(resp_id, resp_dev, resp_payload.len() as u32);
            if w.write_all(&h.serialize()).await.is_err() {
                break;
            }
            if !resp_payload.is_empty() && w.write_all(&resp_payload).await.is_err() {
                break;
            }
        }
    }
}

async fn read_packet(read: &mut OwnedReadHalf) -> Result<(Header, Vec<u8>), Error> {
    let mut header_buf = [0u8; HEADER_SIZE];
    read.read_exact(&mut header_buf).await?;
    let header = Header::parse(&header_buf)?;
    let size = header.packet_size as usize;
    let mut payload = vec![0u8; size];
    if size > 0 {
        read.read_exact(&mut payload).await?;
    }
    Ok((header, payload))
}

async fn handle_packet(
    state: &Arc<MockState>,
    header: &Header,
    _payload: &[u8],
) -> Option<(PacketId, DeviceId, Vec<u8>)> {
    let inner = state.inner.lock().await;
    match header.packet_id {
        PacketId::RequestProtocolVersion => {
            let mut w = ByteWriter::new();
            w.write_u32(inner.protocol_version);
            Some((
                PacketId::RequestProtocolVersion,
                DeviceId(0),
                w.into_bytes(),
            ))
        }
        PacketId::SetClientFlags => {
            let mut w = ByteWriter::new();
            w.write_u32(inner.server_flags);
            Some((PacketId::SetServerFlags, DeviceId(0), w.into_bytes()))
        }
        PacketId::RequestControllerCount => {
            let list = ControllerList {
                device_ids: inner.devices.iter().map(|(id, _)| *id).collect(),
            };
            let mut w = ByteWriter::new();
            list.serialize(&mut w).ok()?;
            Some((
                PacketId::RequestControllerCount,
                DeviceId(0),
                w.into_bytes(),
            ))
        }
        PacketId::RequestControllerData => {
            let data = inner
                .devices
                .iter()
                .find(|(id, _)| *id == header.device_id)?
                .1
                .clone();
            let mut w = ByteWriter::new();
            data.serialize(&mut w).ok()?;
            Some((
                PacketId::RequestControllerData,
                header.device_id,
                w.into_bytes(),
            ))
        }
        // Fire-and-forget writes: just logged, no response.
        _ => None,
    }
}

// ── Builders for test data ─────────────────────────────────────────────

impl ControllerData {
    /// Build a minimal test `ControllerData`.
    ///
    /// - `device_type = 5` (Keyboard)
    /// - `vendor = "Mock"`, `description = "Mock Controller"`, `version = "1.0"`
    /// - `serial` and `location` empty → fingerprint falls back to
    ///   `type:<name>|Mock|5`
    /// - one `Static` mode (per-LED, brightness 100/0..100)
    /// - one linear zone (if `led_count > 0`) with `led_count` LEDs
    /// - `colors` initialized to black
    pub fn mock_simple(name: &str, led_count: usize) -> Self {
        Self {
            device_type: 5,
            name: name.to_string(),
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
            zones: if led_count > 0 {
                vec![ZoneData {
                    name: "Zone".to_string(),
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
                }]
            } else {
                vec![]
            },
            leds: (0..led_count)
                .map(|i| LedData {
                    name: format!("LED {i}"),
                })
                .collect(),
            colors: vec![Color::new(0, 0, 0); led_count],
            led_display_names: vec![],
            flags: 0,
            display_name: String::new(),
            configuration: String::new(),
        }
    }

    /// Like [`mock_simple`](Self::mock_simple) but with a serial set
    /// (fingerprint becomes `serial:<serial>`).
    pub fn mock_with_serial(name: &str, led_count: usize, serial: &str) -> Self {
        let mut data = Self::mock_simple(name, led_count);
        data.serial = serial.to_string();
        data
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Event, OpenRgbClient};
    use std::time::Duration;

    #[tokio::test]
    async fn mock_server_basic_flow() {
        let server = MockServer::start().await.unwrap();
        server
            .state()
            .add_device(DeviceId(1), ControllerData::mock_simple("Keyboard", 5))
            .await;
        server
            .state()
            .add_device(DeviceId(2), ControllerData::mock_simple("Mouse", 2))
            .await;

        let mut client = OpenRgbClient::connect(server.addr()).await.unwrap();
        assert_eq!(client.device_ids(), &[DeviceId(1), DeviceId(2)]);

        let kb = client.get_controller_data(DeviceId(1)).await.unwrap();
        assert_eq!(kb.name, "Keyboard");
        assert_eq!(kb.leds.len(), 5);

        // fire-and-forget write shows up in received log
        client
            .set_leds(DeviceId(1), &[Color::RED; 5])
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;

        let received = server.state().received().await;
        assert!(received
            .iter()
            .any(|(id, dev)| *id == PacketId::UpdateLeds && *dev == DeviceId(1)));

        server.shutdown().await;
    }

    #[tokio::test]
    async fn emit_device_list_updated_event() {
        let server = MockServer::start().await.unwrap();
        server
            .state()
            .add_device(DeviceId(1), ControllerData::mock_simple("KB", 1))
            .await;

        let mut client = OpenRgbClient::connect(server.addr()).await.unwrap();
        let _ = client.poll_events(); // drain any connect-time events

        server.emit_device_list_updated().await.unwrap();

        let ev = client.next_event().await.unwrap();
        assert!(matches!(ev, Event::DeviceListUpdated));

        server.shutdown().await;
    }

    #[tokio::test]
    async fn emit_signal_update_colors_event() {
        let server = MockServer::start().await.unwrap();
        server
            .state()
            .add_device(DeviceId(1), ControllerData::mock_simple("KB", 2))
            .await;

        let mut client = OpenRgbClient::connect(server.addr()).await.unwrap();
        let _ = client.poll_events();

        let colors = [Color::new(255, 0, 0), Color::new(0, 255, 0)];
        server
            .emit_signal_update_colors(DeviceId(1), &colors)
            .await
            .unwrap();

        let ev = client.next_event().await.unwrap();
        let parsed = ev.signal_update_colors().unwrap();
        assert_eq!(parsed, colors);

        server.shutdown().await;
    }

    #[tokio::test]
    async fn reconnect_accepts_new_connection() {
        let server = MockServer::start().await.unwrap();
        server
            .state()
            .add_device(DeviceId(1), ControllerData::mock_simple("KB", 3))
            .await;

        let mut client = OpenRgbClient::connect(server.addr()).await.unwrap();
        assert_eq!(client.device_ids(), &[DeviceId(1)]);

        server.disconnect().await;
        tokio::time::sleep(Duration::from_millis(50)).await;

        client.reconnect().await.unwrap();
        assert_eq!(client.device_ids(), &[DeviceId(1)]);

        server.shutdown().await;
    }

    #[tokio::test]
    async fn resync_detects_id_change() {
        let server = MockServer::start().await.unwrap();
        server
            .state()
            .add_device(
                DeviceId(1),
                ControllerData::mock_with_serial("KB", 3, "SN-1"),
            )
            .await;

        let mut client = OpenRgbClient::connect(server.addr()).await.unwrap();
        client.sync_controllers().await.unwrap();

        // Server reassigns the device ID (like after a rescan).
        server
            .state()
            .set_devices(vec![(
                DeviceId(42),
                ControllerData::mock_with_serial("KB", 3, "SN-1"),
            )])
            .await;

        let changes = client.resync_devices().await.unwrap();
        assert_eq!(changes.added.len(), 0);
        assert_eq!(changes.removed.len(), 0);
        assert_eq!(changes.id_changed.len(), 1);
        let (fp, old_id, new_id) = &changes.id_changed[0];
        assert_eq!(fp.as_str(), "serial:SN-1");
        assert_eq!(*old_id, DeviceId(1));
        assert_eq!(*new_id, DeviceId(42));

        server.shutdown().await;
    }

    #[tokio::test]
    async fn protocol_version_rejection() {
        let server = MockServer::start().await.unwrap();
        server.state().set_protocol_version(5).await;

        let err = OpenRgbClient::connect(server.addr()).await.unwrap_err();
        assert!(matches!(
            err,
            Error::Protocol(crate::ProtocolError::UnsupportedProtocolVersion(5))
        ));

        server.shutdown().await;
    }
}
```````

## File: tests/live.rs
```````rust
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
//! Tests are serialized via a global async mutex because they share the
//! same controllers — set_leds in one test would otherwise race with
//! another. Most tests save/restore controller state.

use std::collections::HashSet;
use std::sync::OnceLock;
use std::time::Duration;

use openrgb_rs_helper::consts::server_flag;
use openrgb_rs_helper::{Color, Command, ControllerData, DeviceId, Event, OpenRgbClient};
use tokio::sync::Mutex;

// ── Test harness helpers ────────────────────────────────────────────────

static LIVE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn live_lock() -> &'static Mutex<()> {
    LIVE_LOCK.get_or_init(|| Mutex::new(()))
}

fn addr() -> String {
    std::env::var("OPENRGB_ADDR").unwrap_or_else(|_| "127.0.0.1:6742".to_string())
}

async fn connect() -> OpenRgbClient {
    OpenRgbClient::connect(addr()).await.unwrap_or_else(|e| {
        panic!(
            "failed to connect to OpenRGB at {}: {e}\n\
             Is `openrgb --server` running?",
            addr()
        )
    })
}

/// Fetch all controllers and return cloned data for convenience.
async fn synced_devices(client: &mut OpenRgbClient) -> Vec<(DeviceId, ControllerData)> {
    client.sync_controllers().await.expect("sync_controllers");
    client
        .cached_all()
        .map(|(id, data)| (id, data.clone()))
        .collect()
}

/// Restore a controller to its pre-test colors and active mode (best-effort).
async fn restore(client: &mut OpenRgbClient, id: DeviceId, data: &ControllerData) {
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
    let _g = live_lock().lock().await;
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
    let _g = live_lock().lock().await;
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
    let _g = live_lock().lock().await;
    let mut client = connect().await;
    let devices = synced_devices(&mut client).await;

    assert_eq!(
        devices.len(),
        client.device_ids().len(),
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
            "live: {:?} {} ({} LEDs, {} modes, {} zones, type={})",
            id,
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
    let mut client = connect().await;
    let devices = synced_devices(&mut client).await;

    let Some((id, data)) = devices.into_iter().find(|(_, d)| !d.leds.is_empty()) else {
        println!("live: no controller with LEDs — skipped");
        return;
    };

    client.set_custom_mode(id).await.unwrap();
    let reds = vec![Color::RED; data.leds.len()];
    client.set_leds(id, &reds).await.unwrap();

    tokio::time::sleep(Duration::from_millis(100)).await;

    restore(&mut client, id, &data).await;
    println!(
        "live: set_leds on {:?} ({} LEDs) + restore OK",
        id,
        data.leds.len()
    );
}

#[tokio::test]
#[ignore = "requires live OpenRGB server"]
async fn live_command_batch_and_restore() {
    let _g = live_lock().lock().await;
    let mut client = connect().await;
    let devices = synced_devices(&mut client).await;

    let Some((id, data)) = devices.into_iter().find(|(_, d)| !d.leds.is_empty()) else {
        println!("live: no controller with LEDs — skipped");
        return;
    };

    let greens = vec![Color::GREEN; data.leds.len()];
    let cmd = Command::new().set_custom_mode(id).set_leds(id, &greens);
    client.execute(cmd).await.unwrap();

    tokio::time::sleep(Duration::from_millis(100)).await;

    restore(&mut client, id, &data).await;
    println!("live: Command batch on {:?} OK", id);
}

#[tokio::test]
#[ignore = "requires live OpenRGB server"]
async fn live_set_zone_leds_and_single_led() {
    let _g = live_lock().lock().await;
    let mut client = connect().await;
    let devices = synced_devices(&mut client).await;

    // Zone update
    if let Some((id, data)) = devices
        .iter()
        .find(|(_, d)| d.zones.iter().any(|z| z.leds_count > 0))
    {
        let zone_idx = data.zones.iter().position(|z| z.leds_count > 0).unwrap() as u32;
        let count = data.zones[zone_idx as usize].leds_count as usize;
        let colors = vec![Color::BLUE; count];

        client.set_custom_mode(*id).await.unwrap();
        client.set_zone_leds(*id, zone_idx, &colors).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        restore(&mut client, *id, data).await;
        println!(
            "live: set_zone_leds on {:?} zone {} ({} LEDs) OK",
            id, zone_idx, count
        );
    } else {
        println!("live: no controller with non-empty zone — set_zone_leds skipped");
    }

    // Single LED update
    if let Some((id, data)) = devices.into_iter().find(|(_, d)| !d.leds.is_empty()) {
        client.set_custom_mode(id).await.unwrap();
        client.set_led(id, 0, Color::CYAN).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        restore(&mut client, id, &data).await;
        println!("live: set_led(0) on {:?} OK", id);
    }
}

#[tokio::test]
#[ignore = "requires live OpenRGB server"]
async fn live_mode_roundtrip() {
    let _g = live_lock().lock().await;
    let mut client = connect().await;
    let devices = synced_devices(&mut client).await;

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
        let fresh = client.get_controller_data(id).await.unwrap();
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
    println!(
        "live: mode roundtrip on {:?}: {} -> {} -> {}",
        id, original, target, original
    );
}

#[tokio::test]
#[ignore = "requires live OpenRGB server"]
async fn live_profile_roundtrip() {
    let _g = live_lock().lock().await;
    let mut client = connect().await;

    if !client.is_local_client() {
        println!("live: not a local client — profile test skipped");
        return;
    }
    if client.server_flags() & server_flag::SUPPORTS_PROFILEMANAGER == 0 {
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
    let mut client = connect().await;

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
    let _g = live_lock().lock().await;
    let mut client = connect().await;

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
    let _g = live_lock().lock().await;
    let mut client = connect().await;

    if client.server_flags() & server_flag::SUPPORTS_DEVICE_INFO == 0 {
        println!("live: server doesn't support device info queries — skipped");
        return;
    }

    let (i2c_count, _raw) = client.i2c_bus_info().await.unwrap();
    let hid = client.hid_device_info().await.unwrap();
    let usb = client.usb_device_info().await.unwrap();
    let serial = client.serial_ports().await.unwrap();
    let usb_serial = client.usb_serial_ports().await.unwrap();

    println!(
        "live: i2c buses={}, hid={}, usb={}, serial={}, usb-serial={}",
        i2c_count,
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
    let mut client = connect().await;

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
    let mut client = connect().await;
    client.sync_controllers().await.unwrap();

    let before: Vec<(DeviceId, _)> = client
        .cached_all()
        .map(|(id, data)| (id, data.fingerprint()))
        .collect();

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
    let mut complete = false;
    while tokio::time::Instant::now() < deadline {
        match client.next_event_timeout(Duration::from_millis(500)).await {
            Ok(Some(Event::DetectionComplete)) => {
                complete = true;
                break;
            }
            Ok(Some(_)) | Ok(None) => {}
            Err(e) => {
                println!("live: event wait error: {e}");
                break;
            }
        }
    }
    if !complete {
        println!("live: detection did not complete in 30s — skipping assertions");
        return;
    }

    // Resync and diff.
    let changes = client.resync_devices().await.unwrap();

    let after: Vec<(DeviceId, _)> = client
        .cached_all()
        .map(|(id, data)| (id, data.fingerprint()))
        .collect();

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
        println!("  id_changed: {} {:?} -> {:?}", fp, old, new);
    }

    // Also verify find_by_fingerprint works after the rescan.
    if let Some((_, fp)) = after.first() {
        let found = client.find_by_fingerprint(fp.as_str());
        assert!(
            found.is_some(),
            "find_by_fingerprint({}) returned None after resync",
            fp.as_str()
        );
    }
}

#[tokio::test]
#[ignore = "requires live OpenRGB server"]
async fn live_events_buffer_has_server_name() {
    let _g = live_lock().lock().await;
    let mut client = connect().await;

    // The server sends SetServerName during the connect handshake; our
    // `send_client_flags` loop buffers it as Event::ServerName.
    let events = client.poll_events();
    println!("live: {} event(s) buffered during connect", events.len());

    let has_name = events.iter().any(|e| matches!(e, Event::ServerName(_)));
    assert!(
        has_name,
        "expected Event::ServerName buffered during connect, got: {events:?}"
    );
}

#[tokio::test]
#[ignore = "requires live OpenRGB server"]
async fn live_settings_manager_roundtrip() {
    let _g = live_lock().lock().await;
    let mut client = connect().await;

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
```````

## File: tests/proptest_roundtrip.rs
```````rust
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
            any::<u32>(),
            any::<u32>(),
            any::<u32>(),
            any::<u32>(),
        ),
        (
            any::<u32>(),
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
                (name, flags, speed_min, speed_max, brightness_min, brightness_max),
                (colors_min, colors_max, speed, brightness, direction, color_mode, colors),
            )| ModeData {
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

fn arb_controller() -> impl Strategy<Value = ControllerData> {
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
            )| ControllerData {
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
                colors,
                led_display_names,
                flags,
                display_name,
                configuration,
            },
        )
}

// ── Round-trip properties ───────────────────────────────────────────────

proptest! {
    #[test]
    fn controller_data_roundtrip(data in arb_controller()) {
        let mut w = ByteWriter::new();
        data.serialize(&mut w).unwrap();
        let bytes = w.into_bytes();

        let mut r = ByteReader::new(&bytes);
        let parsed = ControllerData::parse(&mut r).unwrap();
        prop_assert!(r.is_empty(), "trailing bytes after parse");
        prop_assert_eq!(data, parsed);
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
```````

## File: tests/serde_roundtrip.rs
```````rust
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
```````

## File: .gitignore
```````
/target
```````

## File: Cargo.toml
```````toml
[package]
name = "openrgb-rs-helper"
version = "0.1.0"
edition = "2021"
rust-version = "1.75"
description = "Async Rust client for the OpenRGB SDK, protocol v6 only"
license = "MIT OR Apache-2.0"
repository = "https://github.com/nokken65/openrgb-rs-helper"
documentation = "https://docs.rs/openrgb-rs-helper"
readme = "README.md"
keywords = ["openrgb", "rgb", "lighting", "sdk", "async"]
categories = ["api-bindings", "hardware-support"]

[dependencies]
thiserror = "2"
tokio = { version = "1", features = ["net", "io-util", "sync", "time"] }
serde = { version = "1", features = ["derive"], optional = true }

[dev-dependencies]
tokio = { version = "1", features = ["rt", "rt-multi-thread", "macros"] }
proptest = "1"
serde_json = "1"

[features]
default = []
serde = ["dep:serde"]
test-utils = []
```````

## File: LICENSE
```````
Apache License
                           Version 2.0, January 2004
                        http://www.apache.org/licenses/

   TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION

   1. Definitions.

      "License" shall mean the terms and conditions for use, reproduction,
      and distribution as defined by Sections 1 through 9 of this document.

      "Licensor" shall mean the copyright owner or entity authorized by
      the copyright owner that is granting the License.

      "Legal Entity" shall mean the union of the acting entity and all
      other entities that control, are controlled by, or are under common
      control with that entity. For the purposes of this definition,
      "control" means (i) the power, direct or indirect, to cause the
      direction or management of such entity, whether by contract or
      otherwise, or (ii) ownership of fifty percent (50%) or more of the
      outstanding shares, or (iii) beneficial ownership of such entity.

      "You" (or "Your") shall mean an individual or Legal Entity
      exercising permissions granted by this License.

      "Source" form shall mean the preferred form for making modifications,
      including but not limited to software source code, documentation
      source, and configuration files.

      "Object" form shall mean any form resulting from mechanical
      transformation or translation of a Source form, including but
      not limited to compiled object code, generated documentation,
      and conversions to other media types.

      "Work" shall mean the work of authorship, whether in Source or
      Object form, made available under the License, as indicated by a
      copyright notice that is included in or attached to the work
      (an example is provided in the Appendix below).

      "Derivative Works" shall mean any work, whether in Source or Object
      form, that is based on (or derived from) the Work and for which the
      editorial revisions, annotations, elaborations, or other modifications
      represent, as a whole, an original work of authorship. For the purposes
      of this License, Derivative Works shall not include works that remain
      separable from, or merely link (or bind by name) to the interfaces of,
      the Work and Derivative Works thereof.

      "Contribution" shall mean any work of authorship, including
      the original version of the Work and any modifications or additions
      to that Work or Derivative Works thereof, that is intentionally
      submitted to Licensor for inclusion in the Work by the copyright owner
      or by an individual or Legal Entity authorized to submit on behalf of
      the copyright owner. For the purposes of this definition, "submitted"
      means any form of electronic, verbal, or written communication sent
      to the Licensor or its representatives, including but not limited to
      communication on electronic mailing lists, source code control systems,
      and issue tracking systems that are managed by, or on behalf of, the
      Licensor for the purpose of discussing and improving the Work, but
      excluding communication that is conspicuously marked or otherwise
      designated in writing by the copyright owner as "Not a Contribution."

      "Contributor" shall mean Licensor and any individual or Legal Entity
      on behalf of whom a Contribution has been received by Licensor and
      subsequently incorporated within the Work.

   2. Grant of Copyright License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      copyright license to reproduce, prepare Derivative Works of,
      publicly display, publicly perform, sublicense, and distribute the
      Work and such Derivative Works in Source or Object form.

   3. Grant of Patent License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      (except as stated in this section) patent license to make, have made,
      use, offer to sell, sell, import, and otherwise transfer the Work,
      where such license applies only to those patent claims licensable
      by such Contributor that are necessarily infringed by their
      Contribution(s) alone or by combination of their Contribution(s)
      with the Work to which such Contribution(s) was submitted. If You
      institute patent litigation against any entity (including a
      cross-claim or counterclaim in a lawsuit) alleging that the Work
      or a Contribution incorporated within the Work constitutes direct
      or contributory patent infringement, then any patent licenses
      granted to You under this License for that Work shall terminate
      as of the date such litigation is filed.

   4. Redistribution. You may reproduce and distribute copies of the
      Work or Derivative Works thereof in any medium, with or without
      modifications, and in Source or Object form, provided that You
      meet the following conditions:

      (a) You must give any other recipients of the Work or
          Derivative Works a copy of this License; and

      (b) You must cause any modified files to carry prominent notices
          stating that You changed the files; and

      (c) You must retain, in the Source form of any Derivative Works
          that You distribute, all copyright, patent, trademark, and
          attribution notices from the Source form of the Work,
          excluding those notices that do not pertain to any part of
          the Derivative Works; and

      (d) If the Work includes a "NOTICE" text file as part of its
          distribution, then any Derivative Works that You distribute must
          include a readable copy of the attribution notices contained
          within such NOTICE file, excluding those notices that do not
          pertain to any part of the Derivative Works, in at least one
          of the following places: within a NOTICE text file distributed
          as part of the Derivative Works; within the Source form or
          documentation, if provided along with the Derivative Works; or,
          within a display generated by the Derivative Works, if and
          wherever such third-party notices normally appear. The contents
          of the NOTICE file are for informational purposes only and
          do not modify the License. You may add Your own attribution
          notices within Derivative Works that You distribute, alongside
          or as an addendum to the NOTICE text from the Work, provided
          that such additional attribution notices cannot be construed
          as modifying the License.

      You may add Your own copyright statement to Your modifications and
      may provide additional or different license terms and conditions
      for use, reproduction, or distribution of Your modifications, or
      for any such Derivative Works as a whole, provided Your use,
      reproduction, and distribution of the Work otherwise complies with
      the conditions stated in this License.

   5. Submission of Contributions. Unless You explicitly state otherwise,
      any Contribution intentionally submitted for inclusion in the Work
      by You to the Licensor shall be under the terms and conditions of
      this License, without any additional terms or conditions.
      Notwithstanding the above, nothing herein shall supersede or modify
      the terms of any separate license agreement you may have executed
      with Licensor regarding such Contributions.

   6. Trademarks. This License does not grant permission to use the trade
      names, trademarks, service marks, or product names of the Licensor,
      except as required for reasonable and customary use in describing the
      origin of the Work and reproducing the content of the NOTICE file.

   7. Disclaimer of Warranty. Unless required by applicable law or
      agreed to in writing, Licensor provides the Work (and each
      Contributor provides its Contributions) on an "AS IS" BASIS,
      WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or
      implied, including, without limitation, any warranties or conditions
      of TITLE, NON-INFRINGEMENT, MERCHANTABILITY, or FITNESS FOR A
      PARTICULAR PURPOSE. You are solely responsible for determining the
      appropriateness of using or redistributing the Work and assume any
      risks associated with Your exercise of permissions under this License.

   8. Limitation of Liability. In no event and under no legal theory,
      whether in tort (including negligence), contract, or otherwise,
      unless required by applicable law (such as deliberate and grossly
      negligent acts) or agreed to in writing, shall any Contributor be
      liable to You for damages, including any direct, indirect, special,
      incidental, or consequential damages of any character arising as a
      result of this License or out of the use or inability to use the
      Work (including but not limited to damages for loss of goodwill,
      work stoppage, computer failure or malfunction, or any and all
      other commercial damages or losses), even if such Contributor
      has been advised of the possibility of such damages.

   9. Accepting Warranty or Additional Liability. While redistributing
      the Work or Derivative Works thereof, You may choose to offer,
      and charge a fee for, acceptance of support, warranty, indemnity,
      or other liability obligations and/or rights consistent with this
      License. However, in accepting such obligations, You may act only
      on Your own behalf and on Your sole responsibility, not on behalf
      of any other Contributor, and only if You agree to indemnify,
      defend, and hold each Contributor harmless for any liability
      incurred by, or claims asserted against, such Contributor by reason
      of your accepting any such warranty or additional liability.

   END OF TERMS AND CONDITIONS

   APPENDIX: How to apply the Apache License to your work.

      To apply the Apache License to your work, attach the following
      boilerplate notice, with the fields enclosed by brackets "[]"
      replaced with your own identifying information. (Don't include
      the brackets!)  The text should be enclosed in the appropriate
      comment syntax for the file format. We also recommend that a
      file or class name and description of purpose be included on the
      same "printed page" as the copyright notice for easier
      identification within third-party archives.

   Copyright [yyyy] [name of copyright owner]

   Licensed under the Apache License, Version 2.0 (the "License");
   you may not use this file except in compliance with the License.
   You may obtain a copy of the License at

       http://www.apache.org/licenses/LICENSE-2.0

   Unless required by applicable law or agreed to in writing, software
   distributed under the License is distributed on an "AS IS" BASIS,
   WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
   See the License for the specific language governing permissions and
   limitations under the License.
```````

## File: README.md
```````markdown
# openrgb-rs-helper

[![Crates.io](https://img.shields.io/crates/v/openrgb-rs-helper.svg)](https://crates.io/crates/openrgb-rs-helper)
[![Documentation](https://docs.rs/openrgb-rs-helper/badge.svg)](https://docs.rs/openrgb-rs-helper)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](#license)

Async Rust client for the [OpenRGB SDK](https://openrgb.org/), **protocol v6 only**.

- **v6 only.** No v4/v5 index-based addressing — devices have stable 32-bit IDs.
- **Async only.** Requires a Tokio runtime.
- **Complete.** Full v6 protocol: devices, LEDs, modes, profiles, events,
  zone geometry, device configuration, settings, plugins, log manager,
  device info queries, cache, fingerprints, reconnect.
- **Zero panics on server data.** Every field is parsed with `Result`.
- **`#[non_exhaustive]`** on public enums — forward-compatible with future
  protocol additions.

## Requirements

- **OpenRGB >= 1.1** (protocol v6). Older servers are rejected at connect
  with `ProtocolError::UnsupportedProtocolVersion`.
- **Rust >= 1.75**.

## Quick start

~~~rust
use openrgb_rs_helper::{Color, OpenRgbClient};

#[tokio::main]
async fn main() -> Result<(), openrgb_rs_helper::Error> {
    let mut client = OpenRgbClient::connect("127.0.0.1:6742").await?;

    for id in client.device_ids().to_vec() {
        let data = client.get_controller_data(id).await?;
        println!("{}: {} LEDs", data.name, data.leds.len());

        client.set_custom_mode(id).await?;
        client.set_leds(id, &vec![Color::RED; data.leds.len()]).await?;
    }
    Ok(())
}
~~~

## Features

| Feature | Methods |
|---|---|
| **Connect** | `connect`, `connect_with_name`, `reconnect`, `server_flags`, `is_local_client` |
| **Device list** | `device_ids`, `refresh_device_ids` |
| **Controller data** | `get_controller_data`, `sync_controllers`, `cached`, `cached_all` |
| **Fingerprints** | `ControllerData::fingerprint`, `resync_devices`, `DeviceChanges`, `find_by_fingerprint` |
| **Search** | `find_by_name`, `find_by_name_contains`, `find_by_serial`, `find_by_type` |
| **LED updates** | `set_leds`, `set_zone_leds`, `set_led`, `set_all_leds` |
| **Modes** | `set_custom_mode`, `set_mode`, `save_mode`, `set_zone_mode` |
| **Profiles** | `profile_list`, `save_profile`, `load_profile`, `delete_profile`, `upload_profile`, `download_profile`, `get_active_profile`, `clear_active_profile` |
| **Device config** | `set_hidden`, `configure_device`, `set_device_specific_configuration`, `set_device_specific_zone_configuration` |
| **Zone geometry** | `resize_zone`, `clear_segments`, `add_segment`, `configure_zone` |
| **Settings** | `get_settings`, `get_settings_schema`, `set_settings`, `modify_settings`, `save_settings` |
| **Plugins** | `plugin_list`, `plugin_specific` |
| **Log manager** | `get_log_level`, `set_log_level`, `get_log_buffer`, `clear_log_buffer`, `Event::LoggedEntry` |
| **Device info** | `i2c_bus_info`, `hid_device_info`, `usb_device_info`, `serial_ports`, `usb_serial_ports`, `rescan_devices` |
| **Batching** | `Command` builder + `execute` — N commands in one TCP write |
| **Events** | `poll_events`, `next_event`, `next_event_timeout`, `signal_update_colors`, `signal_update_data` |
| **Color utils** | `Color::from_hsv`, `lerp`, `gradient`, `scale`, `to_hex`, `from_hex`, `to_u32`, `from_u32`, named constants |
| **Constants** | `device_type`, `mode_flag`, `controller_flag`, `zone_flag`, `segment_flag`, `client_flag`, `server_flag`, `signal_reason` |

## Examples

~~~bash
# Basic: connect, list devices, paint them red
cargo run --example basic

# Rainbow: high-FPS animated effect using Command batches
cargo run --example rainbow

# Events: react to server-initiated notifications (profile changes, hotplug)
cargo run --example events

# Modes: switch modes, tune speed/brightness, partial LED updates
cargo run --example modes

# Profiles: save/load/delete/download profiles (requires local client)
cargo run --example profiles

# Configuration: hide/rename devices, device-specific config, zone geometry
cargo run --example configuration

# Device info: I2C/HID/USB/serial queries, plugin list, log level, settings
cargo run --example device_info

# Search & reconnect: find_by_*, cache, reconnect loop
cargo run --example search_and_reconnect

# Fingerprint resync: stable device keys across rescans
cargo run --example fingerprint_resync

# Live: interactive diagnostic — cycles colors on every device (1.5s each)
cargo run --example live
~~~

All examples assume OpenRGB server is running on `127.0.0.1:6742`.
Pass a custom address as the first argument:

~~~bash
cargo run --example basic 192.168.1.5:6742
~~~

## Design

- **Cache.** `get_controller_data` populates an internal cache. Search and
  lookup methods (`find_by_name`, `cached`, etc.) use it; if not populated
  they fetch on demand.
- **Events.** Server-initiated packets (`DeviceListUpdated`, `SignalUpdate`,
  `Ack`, profile notifications, log entries, detection progress, ...) are
  buffered internally. Drain with `poll_events()` (non-blocking) or
  `next_event()` / `next_event_timeout()` (blocking with timeout).
- **Batching.** `Command::new().set_custom_mode(id).set_leds(id, &colors)`
  builds a buffer; `execute(cmd).await` sends it in **one TCP write** — one
  syscall instead of N. Critical for high-FPS loops with multiple devices.
- **Auto-ACK on `ProfileAboutToLoad`.** The server waits for ACKs before
  applying a profile; the client sends them automatically so it can't hang
  the server.
- **Fire-and-forget writes.** `set_leds`, `set_mode`, `set_custom_mode`, etc.
  don't wait for a server reply. Use `poll_events()` or `next_event()` to
  catch `SignalUpdate` / `Ack` when needed.
- **Fingerprints.** `DeviceId` is a per-session handle that can change after
  `rescan_devices`. Use `ControllerData::fingerprint()` (derived from
  serial/location/name) as a stable key across rescans. `resync_devices()`
  atomically re-fetches all devices and returns a diff keyed by fingerprint.

## Protocol notes

- **Device IDs** are stable 32-bit `DeviceId(u32)` in protocol v6, not array
  indices. They survive hotplug *without* rescan, but **`rescan_devices()`
  reassigns them** — the server rebuilds controllers from scratch. Use
  `ControllerData::fingerprint()` for anything that must persist across
  rescans (state maps, user config, URLs in a bridge's API).
- **`RGBColor`** wire format is `u32 = 0x00BBGGRR` (red in lowest byte).
  Wire bytes are `[r, g, b, 0]`; `Color::to_u32()` / `from_u32()` handle it.
- **Strings** in `ControllerData` are null-terminated; length prefix (`u16`)
  includes the null terminator. Handled transparently.
- **`data_size`** fields include the size field itself.
- **Zone matrices** are stored as `height x width` arrays of LED indices
  (`u32::MAX` = unused cell). Wire size is `8 + 4 * h * w` bytes.
- **Settings keys** are not prefixed with `OpenRGB/`. `get_settings_schema("")`
  returns the root schema whose top-level keys are sections (`Detectors`,
  `LogManager`, `ProfileManager`, `Server`). Query values/schemas per section.
- **Rescan is asynchronous.** After `rescan_devices()`, wait for
  `Event::DetectionComplete` before calling `refresh_device_ids()` /
  `resync_devices()` — intermediate `DeviceListUpdated` events arrive before
  detection finishes.

## Known limitations

- **Single connection.** One `OpenRgbClient` = one TCP stream. For concurrent
  access, wrap in `Arc<tokio::sync::Mutex<OpenRgbClient>>`.
- **`next_event` is not cancel-safe.** Don't use it in `tokio::select!`
  without acknowledging that a dropped future can leave the stream in an
  unknown state.
- **No v4/v5 support.** By design.
- **`plugin_specific` returns raw bytes.** Reply format is plugin-defined;
  parsing is on the caller (see each plugin's SDK docs, e.g. Effects plugin).
- **`set_settings` replaces the entire settings tree.** Use `modify_settings`
  for partial updates. Neither is exercised by live tests — destructive.
- **Fingerprint collisions.** Two devices with the same non-empty `serial`
  collide (bad manufacturer firmware); two devices with empty serial and
  empty location collide by `name|vendor|device_type`. `resync_devices`
  will see only one of them.

## Testing

~~~bash
cargo test                      # unit + integration + proptest
cargo clippy --all-targets -- -D warnings
cargo test --test live -- --ignored --nocapture   # requires live OpenRGB server
~~~

- **Unit tests** cover headers, packet IDs, payloads, color conversions,
  fingerprint derivation, error paths.
- **Property-based tests** (`tests/proptest_roundtrip.rs`) cover
  `ControllerData`, `ModeData`, `ZoneData`, and color conversions with
  arbitrary generated inputs.
- **Live tests** (`tests/live.rs`, `#[ignore]`) cover 14 scenarios against
  a real OpenRGB 1.1 server: connect, capabilities, search, LED updates,
  mode roundtrip, profile save/download/delete, log level, device info
  queries, reconnect, rescan + fingerprint stability.

## License

Licensed under either of

- Apache License, Version 2.0 (LICENSE-APACHE)
```````
