//! Mode control, partial LED updates, and Color helpers.
//!
//! - set_custom_mode, set_mode, save_mode, set_zone_mode
//! - set_zone_leds, set_led, set_leds
//! - ControllerData::find_mode / find_mode_ci
//! - Color: from_hsv, to_hsv, lerp, gradient, scale, to_hex, from_hex, to_u32
//!
//! Run:
//!   cargo run --example modes

use openrgb_rs_helper::consts::mode_flag;
use openrgb_rs_helper::session::{Client, Error, SessionConfig};
use openrgb_rs_helper::{Color, ColorMode, DeviceId};

#[tokio::main]
async fn main() -> Result<(), Error> {
    let addr = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:6742".to_string());

    let client = Client::connect_with(SessionConfig {
        addr: addr.into(),
        ..Default::default()
    })
    .await?;

    // Snapshot first; write methods fetch descriptors on demand when a
    // device's geometry is missing or stale.
    let snap = client.snapshot().await;
    let devices: Vec<(DeviceId, std::sync::Arc<openrgb_rs_helper::ControllerData>)> = snap
        .ids
        .iter()
        .filter_map(|id| snap.controller(*id).map(|d| (*id, d)))
        .collect();

    for (id, data) in &devices {
        println!("\n=== {:?}: {} ===", id, data.name);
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
            client.set_zone_leds(*id, zi as i32, &colors).await?;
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
