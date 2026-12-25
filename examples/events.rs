//! React to server-initiated events: profile changes, hotplug, signal updates.
//!
//! Demonstrates the polling pattern (`poll_events`) in a tight loop, plus
//! occasional `next_event_timeout` to catch events when idle.
//!
//! ```bash
//! cargo run --example events
//! ```
//!
//! In another terminal, try:
//!   - `openrgb --profile "SomeProfile"` — triggers `ActiveProfileChanged`
//!   - plug/unplug a USB device — triggers `DeviceListUpdated`
//!   - change a mode in the OpenRGB GUI — triggers `SignalUpdate`

use std::env;
use std::time::Duration;

use openrgb_rs_helper::{signal_reason, Event, OpenRgbClient};

#[tokio::main]
async fn main() -> Result<(), openrgb_rs_helper::Error> {
    let addr = env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:6742".to_string());

    let mut client = OpenRgbClient::connect(&addr).await?;
    client.sync_controllers().await?;

    println!(
        "Connected. Watching events on {} device(s). Ctrl+C to stop.",
        client.device_ids().len()
    );

    loop {
        // Wait up to 1s for an event. `Ok(None)` = timeout, no event.
        match client.next_event_timeout(Duration::from_secs(1)).await? {
            None => {
                // Idle tick — nothing happened. Good place to poll for
                // buffered events if you were doing other work in parallel.
                for event in client.poll_events() {
                    handle(&mut client, event).await?;
                }
            }
            Some(event) => handle(&mut client, event).await?,
        }
    }
}

async fn handle(client: &mut OpenRgbClient, event: Event) -> Result<(), openrgb_rs_helper::Error> {
    match event {
        Event::DeviceListUpdated => {
            println!("[event] device list updated — resyncing");
            client.refresh_device_ids().await?;
            client.sync_controllers().await?;
        }
        Event::SignalUpdate {
            device_id, reason, ..
        } => {
            match reason {
                signal_reason::UPDATELEDS => {
                    println!("[event] {device_id:?}: LEDs changed externally")
                }
                signal_reason::UPDATEMODE => {
                    println!("[event] {device_id:?}: mode changed externally")
                }
                signal_reason::HIDDEN | signal_reason::UNHIDDEN => {
                    println!("[event] {device_id:?}: visibility changed")
                }
                other => println!("[event] {device_id:?}: signal_update reason={other}"),
            }
            // Optionally refresh cached data for this device.
            if client.cached(device_id).is_some() {
                let _ = client.get_controller_data(device_id).await;
            }
        }
        Event::ActiveProfileChanged(name) => {
            println!("[event] active profile: {name:?}");
        }
        Event::ProfileListUpdated(names) => {
            println!("[event] profile list updated: {names:?}");
        }
        Event::ProfileLoaded(json) => {
            println!("[event] profile loaded ({} bytes JSON)", json.len());
        }
        Event::ProfileAboutToLoad => {
            println!("[event] profile about to load (ACK sent automatically)");
        }
        Event::ServerName(name) => println!("[event] server name: {name:?}"),
        Event::ServerFlags(flags) => println!("[event] server flags: {flags:#x}"),
        Event::Ack {
            device_id,
            acked_packet_id,
            status,
        } => {
            println!(
                "[event] ACK from {device_id:?}: packet_id={acked_packet_id} status={status:?}"
            );
        }
        Event::DetectionStarted => println!("[event] detection started"),
        Event::DetectionProgress { percent, message } => {
            println!("[event] detection {percent}%: {message}");
        }
        Event::DetectionComplete => println!("[event] detection complete"),
        _ => println!("[event] {:?}", event),
    }
    Ok(())
}
