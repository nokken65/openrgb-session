//! React to server-initiated events: profile changes, hotplug, signal updates.
//!
//! Demonstrates the event-stream pattern: `event_stream()` returns an
//! independent `EventStream` whose `next()` resolves with events. The
//! actor applies event *semantics* to the snapshot before broadcasting,
//! so a missed notification (a `Lagged` marker) never means a missed
//! state change — only a missed heads-up.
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

use openrgb_rs_helper::{signal_reason, Event};
use openrgb_rs_helper::{Client, Error, SessionConfig};

#[tokio::main]
async fn main() -> Result<(), Error> {
    let addr = env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:6742".to_string());

    let client = Client::connect_with(SessionConfig::new(addr)).await?;

    println!(
        "Connected. Watching events on {} device(s). Ctrl+C to stop.",
        client.device_ids().len()
    );

    let mut stream = client.event_stream();
    loop {
        match stream.next().await {
            // The actor announced its own exit: stop instead of
            // waiting on a dead session.
            Ok(Event::SessionClosed) => {
                println!("[event] session closed — exiting");
                break;
            }
            Ok(ev) => handle(&client, ev).await?,
            // Channel closed without a terminal event (e.g. the actor
            // task panicked): same meaning — nothing more will arrive.
            Err(_) => break,
        }
    }

    Ok(())
}

async fn handle(client: &Client, event: Event) -> Result<(), Error> {
    match event {
        Event::DeviceListUpdated => {
            // Pure heads-up: the actor doesn't apply this event, so the
            // snapshot is unchanged — resync() before trusting the
            // device set.
            println!("[event] device list updated — snapshot unchanged until resync()");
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
            // The actor applied the new descriptor to the snapshot already;
            // reading `cached_controller` shows the fresh state.
            if let Some(data) = client.cached_controller(device_id) {
                println!(
                    "[event] {device_id:?} now: {} modes, {} zones",
                    data.modes.len(),
                    data.zones.len()
                );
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
        Event::Lagged { count } => {
            println!("[event] lagged: {count} notification(s) dropped (state still consistent)");
        }
        _ => println!("[event] {:?}", event),
    }
    Ok(())
}
