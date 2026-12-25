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
