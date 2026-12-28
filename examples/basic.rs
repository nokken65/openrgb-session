//! Minimal example: connect, list devices, paint them red.
//!
//! Run:
//!   cargo run --example basic
//!   cargo run --example basic 192.168.1.5:6742

use openrgb_rs_helper::session::{Client, Error, SessionConfig};
use openrgb_rs_helper::Color;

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

    // The snapshot is an O(1) Arc clone — read it without any actor
    // round-trip. Descriptors are fetched on demand by the write methods
    // below, so there is no separate "sync" step.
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
            None => println!("{id:?} - (descriptor not fetched yet)"),
        }
    }

    for id in snap.ids.iter().copied() {
        client.set_custom_mode(id).await?;
        client.set_all_leds(id, Color::RED).await?;
    }
    println!("Painted every device red.");

    Ok(())
}
