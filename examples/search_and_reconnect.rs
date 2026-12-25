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
