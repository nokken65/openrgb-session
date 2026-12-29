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

use openrgb_rs_helper::Color;
use openrgb_rs_helper::{Client, Error, SessionConfig};

#[tokio::main]
async fn main() -> Result<(), Error> {
    let addr = env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:6742".to_string());

    println!("Connecting to {addr}...");
    let client = Client::connect_with(SessionConfig::new(addr)).await?;

    let ids: Vec<_> = client.device_ids().to_vec();
    println!("Found {} controller(s): {:?}", ids.len(), ids);

    if ids.is_empty() {
        println!("No controllers detected — nothing to test.");
        return Ok(());
    }

    let mut controllers = Vec::new();
    // One snapshot for the whole scan — the colors it prints are
    // informational, not a per-device consistency requirement.
    let snap = client.snapshot();
    for &id in &ids {
        println!("\nReading controller data for {:?}...", id);
        let data = client.controller_data(id).await?;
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
        if let Some(colors) = snap.colors(id) {
            println!("  colors:      {}", colors.len());
        }
        controllers.push((id, data.leds.len()));
    }

    let phases = [
        ("RED", Color::new(255, 0, 0)),
        ("GREEN", Color::new(0, 255, 0)),
        ("BLUE", Color::new(0, 0, 255)),
        ("OFF", Color::new(0, 0, 0)),
    ];

    // One reusable frame buffer (sized to the largest device) instead
    // of a fresh allocation per color per device.
    let max_leds = controllers.iter().map(|(_, n)| *n).max().unwrap_or(0);
    let mut frame = vec![Color::BLACK; max_leds];

    for &(id, led_count) in &controllers {
        println!("\nTesting {:?} ({} LEDs)...", id, led_count);
        client.set_custom_mode(id).await?;

        for (name, color) in phases {
            println!("  -> {name}");
            // Slice to *this* device's LED count: the buffer is sized
            // to the largest device, and `set_leds` validates the color
            // count against the cached descriptor — sending the whole
            // buffer would be rejected on every smaller controller.
            frame[..led_count].fill(color);
            client.set_leds(id, &frame[..led_count]).await?;
            tokio::time::sleep(Duration::from_millis(1500)).await;
        }
    }

    println!("\nDone.");
    Ok(())
}
