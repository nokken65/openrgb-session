//! High-FPS rainbow effect using the session client's coalescing writes.
//!
//! Each device gets its own animation task calling `set_leds` every frame.
//! The session actor coalesces LED frames latest-wins per device, so a
//! slow TCP window simply drops stale frames instead of building a
//! backpressure queue — the 60 FPS bridge never lags behind.
//!
//! ```bash
//! cargo run --example rainbow
//! ```

use std::env;
use std::sync::Arc;
use std::time::{Duration, Instant};

use openrgb_rs_helper::session::{Client, Error, SessionConfig};
use openrgb_rs_helper::{Color, DeviceId};

const FPS: u64 = 60;

#[tokio::main]
async fn main() -> Result<(), Error> {
    let addr = env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:6742".to_string());

    let client = Client::connect_with(SessionConfig {
        addr: addr.into(),
        ..Default::default()
    })
    .await?;

    // Collect (id, led_count) pairs up front — the snapshot is a stable
    // view for the whole loop.
    let snap = client.snapshot().await;
    let devices: Vec<(DeviceId, usize)> = snap
        .ids
        .iter()
        .filter_map(|id| snap.controller(*id).map(|d| (*id, d.leds.len())))
        .filter(|(_, n)| *n > 0)
        .collect();

    if devices.is_empty() {
        println!("No devices.");
        return Ok(());
    }

    println!(
        "Animating {} device(s) at {FPS} FPS. Ctrl+C to stop.",
        devices.len()
    );

    let client = Arc::new(client);
    let mut tasks = Vec::new();
    for (id, led_count) in devices {
        let client = Arc::clone(&client);
        tasks.push(tokio::spawn(async move {
            animate(client, id, led_count).await;
        }));
    }

    for t in tasks {
        let _ = t.await;
    }
    Ok(())
}

/// Run the rainbow animation for one device until the task is cancelled.
async fn animate(client: Arc<Client>, id: DeviceId, led_count: usize) {
    let frame_time = Duration::from_millis(1000 / FPS);
    let start = Instant::now();
    let mut frame: u64 = 0;

    loop {
        let phase = start.elapsed().as_secs_f32() * 360.0;

        // Per-LED hue offset for a rainbow sweep across the strip.
        let colors: Vec<Color> = (0..led_count)
            .map(|i| {
                let h = (phase + (i as f32 / led_count as f32) * 360.0) % 360.0;
                Color::from_hsv(h, 1.0, 1.0)
            })
            .collect();

        if let Err(e) = client.set_leds(id, &colors).await {
            eprintln!("{id:?}: {e}");
            return;
        }

        frame += 1;
        // `frame` starts at 1 after the increment, so this fires once per
        // second of animation (frames 60, 120, ...) rather than at frame 0.
        if frame > 0 && frame % FPS == 0 {
            println!("{id:?}: frame {frame}");
        }
        tokio::time::sleep(frame_time).await;
    }
}
