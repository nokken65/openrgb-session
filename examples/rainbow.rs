//! High-FPS rainbow effect using `Command` batches.
//!
//! All devices are painted every frame with a single TCP write via
//! `Command::execute`. This is the pattern to use for smooth animations
//! spanning multiple controllers.
//!
//! ```bash
//! cargo run --example rainbow
//! ```

use std::env;
use std::time::{Duration, Instant};

use openrgb_rs_helper::{Client, Color, Command, DeviceId};

const FPS: u64 = 60;

#[tokio::main]
async fn main() -> Result<(), openrgb_rs_helper::Error> {
    let addr = env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:6742".to_string());

    let mut client = Client::connect(&addr).await?;
    client.sync_controllers().await?;

    // Collect (id, led_count) pairs up front — cache is read-only during
    // the loop.
    let devices: Vec<(DeviceId, usize)> = client
        .cached_all()
        .map(|(id, data)| (id, data.leds.len()))
        .collect();

    if devices.is_empty() {
        println!("No devices.");
        return Ok(());
    }

    println!(
        "Animating {} device(s) at {FPS} FPS. Ctrl+C to stop.",
        devices.len()
    );

    let frame_time = Duration::from_millis(1000 / FPS);
    let start = Instant::now();
    let mut frame: u64 = 0;
    // One reusable batch for the whole loop: `clear` + `push_*` per frame
    // avoids re-allocating the ops vector, and `execute_ref` takes the
    // batch by reference so it survives across frames.
    let mut cmd = Command::new();

    loop {
        let phase = Instant::now().duration_since(start).as_secs_f32() * 360.0;

        cmd.clear();
        for &(id, led_count) in &devices {
            // Per-LED hue offset for a rainbow sweep across the strip.
            let colors: Vec<Color> = (0..led_count)
                .map(|i| {
                    let h = (phase + (i as f32 / led_count as f32) * 360.0) % 360.0;
                    Color::from_hsv(h, 1.0, 1.0)
                })
                .collect();

            cmd.push_leds(id, &colors);
        }

        client.execute_ref(&cmd).await?;
        frame += 1;

        // `frame` starts at 1 after the increment, so this fires once per
        // second of animation (frames 60, 120, ...) rather than at frame 0.
        if frame > 0 && frame % FPS == 0 {
            println!("frame {frame}");
        }
        tokio::time::sleep(frame_time).await;
    }
}
