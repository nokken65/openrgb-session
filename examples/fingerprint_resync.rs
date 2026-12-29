//! Demonstrate stable device fingerprints across rescans.
//!
//! Loops: rescans the server every 5 seconds, waits for DetectionComplete,
//! calls `resync()`, and prints a diff keyed by `DeviceFingerprint`.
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

use openrgb_rs_helper::{Client, Error, LookupError, SessionConfig};
use openrgb_rs_helper::{DeviceChanges, Event};

#[tokio::main]
async fn main() -> Result<(), Error> {
    let addr = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:6742".to_string());

    let client = Client::connect_with(SessionConfig::new(addr)).await?;

    println!("initial fingerprint map:");
    let snap = client.snapshot();
    for (id, data) in snap
        .ids
        .iter()
        .filter_map(|id| snap.controller(*id).map(|d| (*id, d)))
    {
        println!(
            "  {id:?} -> {}  [{} by {}]",
            data.fingerprint(),
            data.name,
            data.vendor
        );
    }
    println!();

    let mut round: u64 = 0;

    // Ctrl+C handler, registered once for the whole loop.
    let stopped = tokio::signal::ctrl_c();
    tokio::pin!(stopped);

    loop {
        round += 1;
        println!("──────── round {round}: rescan ────────");

        // Subscribe before triggering the rescan: the broadcast channel
        // doesn't replay, and detection events can start firing the instant
        // the rescan command is processed.
        let mut stream = client.event_stream();
        client.rescan_devices().await?;

        // Wait for DetectionComplete. Intermediate DeviceListUpdated events
        // arrive before completion — keep waiting.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let mut complete = false;
        while tokio::time::Instant::now() < deadline && !complete {
            let ev = tokio::select! {
                ev = stream.next() => ev,
                _ = tokio::time::sleep(Duration::from_millis(500)) => continue,
            };
            match ev {
                Ok(Event::DetectionStarted) => println!("  detection started"),
                Ok(Event::DetectionProgress { percent, message }) => {
                    if !message.is_empty() {
                        println!("  {percent}%: {message}");
                    }
                }
                Ok(Event::DetectionComplete) => {
                    println!("  detection complete");
                    complete = true;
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
        if !complete {
            println!("  warning: detection did not complete within 30s");
        }

        // Diff by fingerprint.
        let changes: DeviceChanges = client.resync().await?;
        print_changes(&changes);

        println!("\ncurrent fingerprint map:");
        let snap = client.snapshot();
        for (id, data) in snap
            .ids
            .iter()
            .filter_map(|id| snap.controller(*id).map(|d| (*id, d)))
        {
            println!("  {id:?} -> {}", data.fingerprint());
        }

        // Look up each fingerprint through the new API — should round-trip.
        let fps: Vec<_> = snap
            .ids
            .iter()
            .filter_map(|id| snap.controller(*id))
            .map(|d| d.fingerprint())
            .collect();
        for fp in &fps {
            match client.find_by_fingerprint(fp).await {
                Ok(id) => println!("  find_by_fingerprint({fp}) -> Ok({id:?})"),
                Err(LookupError::NotFound) => {
                    println!("  find_by_fingerprint({fp}) -> NotFound  ← BUG?")
                }
                Err(LookupError::Ambiguous(ids)) => {
                    println!("  find_by_fingerprint({fp}) -> Ambiguous({ids:?})")
                }
                // `LookupError` is non_exhaustive — future variants land
                // here instead of breaking the build.
                Err(other) => println!("  find_by_fingerprint({fp}) -> {other:?}"),
            }
        }

        println!();
        // Wait between iterations, but break out on Ctrl+C so the
        // client gets closed gracefully instead of the process being
        // killed mid-write.
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(5)) => {}
            _ = &mut stopped => {
                println!("interrupted — closing session");
                break;
            }
        }
    }
    client.close().await.ok();
    Ok(())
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
    if !changes.failed.is_empty() {
        println!("  ! failed ({}):", changes.failed.len());
        for f in &changes.failed {
            println!("    {:?}: {}", f.device, f.message);
        }
    }
    if !changes.unchanged.is_empty() {
        println!("  = unchanged ({}):", changes.unchanged.len());
        for fp in &changes.unchanged {
            println!("    {fp}");
        }
    }
}
