//! Minimal example: connect, list devices, paint them red.
//!
//! Run:
//!   cargo run --example basic
//!   cargo run --example basic 192.168.1.5:6742

use openrgb_rs_helper::Color;
use openrgb_rs_helper::{Client, Error, SessionConfig};

#[tokio::main]
async fn main() -> Result<(), Error> {
    let addr = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:6742".to_string());

    let client = Client::connect_with(SessionConfig::new(addr)).await?;

    // The snapshot is an O(1) Arc clone — read it without any actor
    // round-trip. Connect already fetched every descriptor, so the
    // None branch below only trips for devices whose fetch failed.
    let snap = client.snapshot().await;
    for id in snap.ids.iter() {
        match snap.controller(*id) {
            Some(data) => println!(
                "{id:?} - {} ({} LEDs, {} zones, {} modes)",
                data.name,
                data.leds.len(),
                data.zones.len(),
                data.modes.len()
            ),
            None => println!("{id:?} - (descriptor fetch failed)"),
        }
    }

    for id in snap.ids.iter().copied() {
        client.set_custom_mode(id).await?;
        client.set_all_leds(id, Color::RED).await?;
    }
    println!("Painted every device red.");

    Ok(())
}
