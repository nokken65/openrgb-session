//! Search helpers, snapshot reads, reconnect loop.
//!
//! - find_by_name / find_by_name_contains / find_by_serial / find_by_type
//! - snapshot reads (O(1) Arc clone, no actor round-trip)
//! - reconnect (new session; the actor auto-resyncs by fingerprint)
//!
//! Run:
//!   cargo run --example search_and_reconnect

use std::time::Duration;

use openrgb_rs_helper::consts::device_type;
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

    let snap = client.snapshot().await;
    println!("cached controllers ({}):", snap.controllers.len());
    for (id, data) in snap
        .ids
        .iter()
        .filter_map(|id| snap.controller(*id).map(|d| (*id, d)))
    {
        println!("  {id:?} {} ({})", data.name, data.vendor);
    }

    // ── Search by name / substring / serial / type ────────────────────
    let first = snap.ids.iter().filter_map(|id| snap.controller(*id)).next();
    if let Some(first) = &first {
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
    let ids_before = client.device_ids().await.to_vec();
    let gen_before = client.generation().await;
    client.reconnect().await?;
    let ids_after = client.device_ids().await.to_vec();
    let gen_after = client.generation().await;
    println!(
        "reconnected (generation {gen_before} -> {gen_after}): {} device(s) \
         (IDs before={ids_before:?}, after={ids_after:?})",
        ids_after.len()
    );

    // ── LED write after reconnect ─────────────────────────────────────
    // The actor resyncs by fingerprint after a reconnect, so descriptors
    // are refetched automatically; layout-dependent writes fetch what is
    // missing or stale on demand.
    let snap = client.snapshot().await;
    if let Some((id, data)) = snap
        .ids
        .iter()
        .filter_map(|id| snap.controller(*id).map(|d| (*id, d)))
        .next()
    {
        if !data.leds.is_empty() {
            let cyan = vec![Color::CYAN; data.leds.len()];
            client.set_leds(id, &cyan).await?;
            println!("set_leds after reconnect OK ({} LEDs)", data.leds.len());

            // Restore original colors.
            if data.colors.len() == data.leds.len() {
                client.set_leds(id, &data.colors).await?;
                println!("restored original colors");
            }
        } else {
            println!("controller {id:?} has no LEDs — set_leds skipped");
        }
    } else {
        println!("no controllers — LED check skipped");
    }

    tokio::time::sleep(Duration::from_millis(100)).await;
    println!("\nDone.");
    Ok(())
}
