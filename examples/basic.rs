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
