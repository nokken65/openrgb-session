//! Device configuration and zone geometry demo.
//!
//! - set_hidden
//! - configure_device (rename, requires MANUALLY_CONFIGURABLE_NAME)
//! - set_device_specific_configuration / set_device_specific_zone_configuration
//! - resize_zone / clear_segments / add_segment / configure_zone
//!
//! Operations are capability-gated; the example checks the flags from the
//! snapshot and only sends when supported.
//!
//! Run:
//!   cargo run --example configuration

use openrgb_rs_helper::consts::{controller_flag, zone_flag};
use openrgb_rs_helper::{Client, Error, SessionConfig};
use openrgb_rs_helper::{DeviceId, ZoneSegment};

#[tokio::main]
async fn main() -> Result<(), Error> {
    let addr = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:6742".to_string());

    let client = Client::connect_with(SessionConfig::new(addr)).await?;

    let snap = client.snapshot();
    let devices: Vec<(DeviceId, std::sync::Arc<openrgb_rs_helper::ControllerData>)> = snap
        .ids
        .iter()
        .filter_map(|id| snap.controller(*id).map(|d| (*id, d)))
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
            let zidx = zi as i32;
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
                // Honest conversion instead of `as i32`: a zone that
                // large can't exist, but a silent wrap would be a
                // nasty surprise if it ever did.
                let new_size = i32::try_from(zone.leds_count - 1).expect("zone fits i32");
                println!(
                    "    resize_zone {zidx}: {} -> {}",
                    zone.leds_count, new_size
                );
                client.resize_zone(*id, zidx, new_size).await?;
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                client
                    .resize_zone(
                        *id,
                        zidx,
                        i32::try_from(zone.leds_count).expect("zone fits i32"),
                    )
                    .await?;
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
