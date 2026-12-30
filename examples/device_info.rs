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
use openrgb_rs_helper::Event;
use openrgb_rs_helper::{Client, Error, SessionConfig};

#[tokio::main]
async fn main() -> Result<(), Error> {
    let addr = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:6742".to_string());

    let client = Client::connect_with(SessionConfig::new(addr)).await?;

    let flags = client.server_flags();
    println!("server_flags = {flags:#x}");
    println!("local_client = {}", client.is_local_client());

    // ── Rescan + wait for DetectionComplete ───────────────────────────
    println!("\n[rescan] requesting device rescan...");
    let ids_before = client.device_ids().to_vec();
    // Subscribe *before* triggering the rescan: the broadcast channel
    // doesn't replay, so DetectionStarted (which can fire the instant the
    // rescan command is processed) would be missed if we subscribed after.
    let mut stream = client.event_stream();
    client.rescan_devices().await?;
    let mut saw_complete = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while tokio::time::Instant::now() < deadline && !saw_complete {
        let ev = tokio::select! {
            ev = stream.next() => ev,
            _ = tokio::time::sleep(Duration::from_millis(500)) => continue,
        };
        match ev {
            Ok(Event::DetectionStarted) => println!("  detection started"),
            Ok(Event::DetectionProgress { percent, message }) => {
                // Suppress empty progress lines to keep output readable.
                if !message.is_empty() {
                    println!("  detection {percent}%: {message}");
                }
            }
            Ok(Event::DetectionComplete) => {
                println!("  detection complete");
                saw_complete = true;
            }
            Ok(Event::DeviceListUpdated) => {
                println!("  device list updated (intermediate)");
            }
            Ok(_) => {}
            Err(_) => {
                println!("  event channel closed");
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
        println!("  device IDs changed: {ids_before:?} -> {ids_after:?}");
    }
    let snap = client.snapshot();
    println!("  {} controller(s) in cache", snap.controllers.len());

    // ── Device info queries ──────────────────────────────────────────
    if flags & server_flag::SUPPORTS_DEVICE_INFO != 0 {
        println!("\n[device info]");

        let i2c = client.i2c_bus_info().await?;
        println!("  I2C buses: {} (raw {} bytes)", i2c.count, i2c.raw.len());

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
        println!("  serial ports: {serial:?}");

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

        // Subscribe *before* requesting the buffer: LoggedEntry packets
        // can start arriving the instant the request is processed, and
        // the broadcast channel doesn't replay.
        let mut stream = client.event_stream();
        println!("  get_log_buffer (entries arrive as Event::LoggedEntry)...");
        client.get_log_buffer().await?;

        let mut entries = 0;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        while tokio::time::Instant::now() < deadline {
            let ev = tokio::select! {
                ev = stream.next() => ev,
                _ = tokio::time::sleep(Duration::from_millis(200)) => continue,
            };
            match ev {
                Ok(Event::LoggedEntry {
                    log_level,
                    line,
                    timestamp,
                    filename,
                    text,
                }) => {
                    println!("    [{log_level}] {filename}:{line} ({timestamp}): {text}");
                    entries += 1;
                }
                Ok(_) => {}
                Err(_) => break,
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
                let head: String = schema.chars().take(80).collect();
                println!(
                    "  root schema: {} bytes (starts with {head}...)",
                    schema.len()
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
