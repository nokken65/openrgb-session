# openrgb-rs-helper

[![Crates.io](https://img.shields.io/crates/v/openrgb-rs-helper.svg)](https://crates.io/crates/openrgb-rs-helper)
[![Documentation](https://docs.rs/openrgb-rs-helper/badge.svg)](https://docs.rs/openrgb-rs-helper)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](#license)

Async Rust client for the [OpenRGB SDK](https://openrgb.org/), **protocol v6 only**.

- **v6 only.** No v4/v5 index-based addressing — devices have stable 32-bit IDs.
- **Async only.** Requires a Tokio runtime.
- **Complete.** Full v6 protocol: devices, LEDs, modes, profiles, events,
  zone geometry, device configuration, settings, plugins, log manager,
  device info queries, cache, fingerprints, reconnect.
- **Zero panics on server data.** Every field is parsed with `Result`.
- **`#[non_exhaustive]`** on public enums — forward-compatible with future
  protocol additions.

## Requirements

- **OpenRGB >= 1.1** (protocol v6). Older servers are rejected at connect
  with `ProtocolError::UnsupportedProtocolVersion`.
- **Rust >= 1.81** (pinned by `thiserror` 2).

## Quick start

~~~rust
use openrgb_rs_helper::{Client, Color};

#[tokio::main]
async fn main() -> Result<(), openrgb_rs_helper::Error> {
    let mut client = Client::connect("127.0.0.1:6742").await?;

    for id in client.device_ids().to_vec() {
        let data = client.get_controller_data(id).await?;
        println!("{}: {} LEDs", data.name, data.leds.len());

        client.set_custom_mode(id).await?;
        client.set_leds(id, &vec![Color::RED; data.leds.len()]).await?;
    }
    Ok(())
}
~~~

## Features

| Feature | Methods |
|---|---|
| **Connect** | `connect`, `connect_with_name`, `reconnect`, `server_flags`, `is_local_client` |
| **Device list** | `device_ids`, `refresh_device_ids` |
| **Controller data** | `get_controller_data`, `sync_controllers`, `cached`, `cached_all` |
| **Fingerprints** | `ControllerData::fingerprint`, `resync_devices`, `DeviceChanges`, `find_by_fingerprint` |
| **Search** | `find_by_name`, `find_by_name_contains`, `find_by_serial`, `find_by_type` |
| **LED updates** | `set_leds`, `set_zone_leds`, `set_led`, `set_all_leds` |
| **Modes** | `set_custom_mode`, `set_mode`, `save_mode`, `set_zone_mode` |
| **Profiles** | `profile_list`, `save_profile`, `load_profile`, `delete_profile`, `upload_profile`, `download_profile`, `get_active_profile`, `clear_active_profile` |
| **Device config** | `set_hidden`, `configure_device`, `set_device_specific_configuration`, `set_device_specific_zone_configuration` |
| **Zone geometry** | `resize_zone`, `clear_segments`, `add_segment`, `configure_zone` |
| **Settings** | `get_settings`, `get_settings_schema`, `set_settings`, `modify_settings`, `save_settings` |
| **Plugins** | `plugin_list`, `plugin_specific` |
| **Log manager** | `get_log_level`, `set_log_level`, `get_log_buffer`, `clear_log_buffer`, `Event::LoggedEntry` |
| **Device info** | `i2c_bus_info`, `hid_device_info`, `usb_device_info`, `serial_ports`, `usb_serial_ports`, `rescan_devices` |
| **Batching** | `Command` builder + `execute` — N commands in one TCP write |
| **Events** | `poll_events`, `next_event`, `next_event_timeout`, `signal_update_colors`, `signal_update_data` |
| **Color utils** | `Color::from_hsv`, `lerp`, `gradient`, `scale`, `to_hex`, `from_hex`, `to_u32`, `from_u32`, named constants |
| **Constants** | `device_type`, `mode_flag`, `controller_flag`, `zone_flag`, `segment_flag`, `client_flag`, `server_flag`, `signal_reason` |

## Examples

~~~bash
# Basic: connect, list devices, paint them red
cargo run --example basic

# Rainbow: high-FPS animated effect using Command batches
cargo run --example rainbow

# Events: react to server-initiated notifications (profile changes, hotplug)
cargo run --example events

# Modes: switch modes, tune speed/brightness, partial LED updates
cargo run --example modes

# Profiles: save/load/delete/download profiles (requires local client)
cargo run --example profiles

# Configuration: hide/rename devices, device-specific config, zone geometry
cargo run --example configuration

# Device info: I2C/HID/USB/serial queries, plugin list, log level, settings
cargo run --example device_info

# Search & reconnect: find_by_*, cache, reconnect loop
cargo run --example search_and_reconnect

# Fingerprint resync: stable device keys across rescans
cargo run --example fingerprint_resync

# Live: interactive diagnostic — cycles colors on every device (1.5s each)
cargo run --example live
~~~

All examples assume OpenRGB server is running on `127.0.0.1:6742`.
Pass a custom address as the first argument:

~~~bash
cargo run --example basic 192.168.1.5:6742
~~~

## Design

- **Cache.** `get_controller_data` populates an internal cache. Search and
  lookup methods (`find_by_name`, `cached`, etc.) use it; if not populated
  they fetch on demand.
- **Events.** Server-initiated packets (`DeviceListUpdated`, `SignalUpdate`,
  `Ack`, profile notifications, log entries, detection progress, ...) are
  buffered internally. Drain with `poll_events()` (non-blocking) or
  `next_event()` / `next_event_timeout()` (blocking with timeout).
- **Batching.** `Command::new().set_custom_mode(id).set_leds(id, &colors)`
  builds a buffer; `execute(cmd).await` sends it in **one TCP write** — one
  syscall instead of N. Critical for high-FPS loops with multiple devices.
- **Auto-ACK on `ProfileAboutToLoad`.** The server waits for ACKs before
  applying a profile; the client sends them automatically so it can't hang
  the server.
- **Fire-and-forget writes.** `set_leds`, `set_mode`, `set_custom_mode`, etc.
  don't wait for a server reply. Use `poll_events()` or `next_event()` to
  catch `SignalUpdate` / `Ack` when needed.
- **Fingerprints.** `DeviceId` is a per-session handle that can change after
  `rescan_devices`. Use `ControllerData::fingerprint()` (derived from
  serial/location/name) as a stable key across rescans. `resync_devices()`
  atomically re-fetches all devices and returns a diff keyed by fingerprint.

## Connection semantics

- **Request timeouts.** Every request is bounded by a deadline (default 5s,
  override with `set_request_timeout`). `reconnect()` preserves the custom
  timeout.
- **Connection poisoning.** A write failure, write-deadline expiry, or a
  cancelled write future can leave a partial frame on the wire, so the
  connection is **poisoned**: subsequent operations fail with
  `Error::ConnectionPoisoned` until `reconnect()` (or a new client) rebuilds
  it. This trades availability for wire safety — arbitrary hardware commands
  must never be sent on a desynchronized stream.
- **Cancelled and timed-out requests are absorbed safely.** Dropping a
  request future mid-wait, or letting it time out, leaves its slot behind as
  a *tombstone*. A late server reply for the abandoned attempt is absorbed
  (dropped) instead of being misrouted to a future request with the same
  (packet id, device id) key. **Caveat:** while the tombstone is present
  (until the late reply arrives, up to 30s, or the connection is rebuilt via
  `reconnect()`), a new request with the same key is rejected with
  `ClientError::DuplicateRequest` — this is deliberate: the v6 wire format
  cannot distinguish identical requests, so blocking is the only
  misroute-free option.
- **Event overflow.** The internal event queue is bounded; on overflow the
  oldest events are dropped and an `Event::Lagged { count }` marker reports
  how many were lost. Buffered + lagged counts are conserved.

## Protocol notes

- **Device IDs** are stable 32-bit `DeviceId(u32)` in protocol v6, not array
  indices. They survive hotplug *without* rescan, but **`rescan_devices()`
  reassigns them** — the server rebuilds controllers from scratch. Use
  `ControllerData::fingerprint()` for anything that must persist across
  rescans (state maps, user config, URLs in a bridge's API).
- **`RGBColor`** wire format is `u32 = 0x00BBGGRR` (red in lowest byte).
  Wire bytes are `[r, g, b, 0]`; `Color::to_u32()` / `from_u32()` handle it.
- **Strings** in `ControllerData` are null-terminated; length prefix (`u16`)
  includes the null terminator. Handled transparently.
- **`data_size`** fields include the size field itself.
- **Zone matrices** are stored as `height x width` arrays of LED indices
  (`u32::MAX` = unused cell). Wire size is `8 + 4 * h * w` bytes.
- **Settings keys** are not prefixed with `OpenRGB/`. `get_settings_schema("")`
  returns the root schema whose top-level keys are sections (`Detectors`,
  `LogManager`, `ProfileManager`, `Server`). Query values/schemas per section.
- **Rescan is asynchronous.** After `rescan_devices()`, wait for
  `Event::DetectionComplete` before calling `refresh_device_ids()` /
  `resync_devices()` — intermediate `DeviceListUpdated` events arrive before
  detection finishes.

## Known limitations

- **Single connection.** One `Client` = one TCP stream. For concurrent
  access, wrap in `Arc<tokio::sync::Mutex<Client>>`.
- **`next_event` is cancel-safe.** It parks on a notify-based event
  queue; dropping the future mid-wait loses nothing, so it is safe to
  use in `tokio::select!`.
- **No v4/v5 support.** By design.
- **`plugin_specific` returns raw bytes.** Reply format is plugin-defined;
  parsing is on the caller (see each plugin's SDK docs, e.g. Effects plugin).
- **`set_settings` replaces the entire settings tree.** Use `modify_settings`
  for partial updates. Neither is exercised by live tests — destructive.
- **Fingerprint collisions.** Two devices with the same non-empty `serial`
  collide (bad manufacturer firmware); two devices with empty serial and
  empty location collide by `name|vendor|device_type`. Both devices stay
  in the cache (the fingerprint index maps to a list of IDs and logs a
  warning), but `find_by_fingerprint` resolves to only one of them and
  `resync_devices` sees only one in the diff.

## Reconnect with exponential backoff

`reconnect()` invalidates all cached state up front, so a failed attempt
never leaves the client looking connected. A typical supervision loop:

~~~rust
use std::time::Duration;

async fn reconnect_with_backoff(client: &mut openrgb_rs_helper::Client) {
    let mut delay = Duration::from_secs(1);
    let max_delay = Duration::from_secs(30);
    loop {
        match client.reconnect().await {
            Ok(()) => {
                log::info!("reconnected");
                delay = Duration::from_secs(1); // reset
                return; // or continue serving
            }
            Err(e) => {
                log::warn!("reconnect failed: {e}, retrying in {delay:?}");
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(max_delay);
            }
        }
    }
}
~~~

For a clean teardown use `client.close().await` — it shuts the reader
task down and sends FIN deterministically (plain `Drop` can only close
the socket eventually).

## Testing

~~~bash
cargo test                      # unit + integration + proptest
cargo clippy --all-targets -- -D warnings
cargo test --test live -- --ignored --nocapture   # requires live OpenRGB server
~~~

- **Unit tests** cover headers, packet IDs, payloads, color conversions,
  fingerprint derivation, error paths.
- **Property-based tests** (`tests/proptest_roundtrip.rs`) cover
  `ControllerData`, `ModeData`, `ZoneData`, and color conversions with
  arbitrary generated inputs.
- **Live tests** (`tests/live.rs`, `#[ignore]`) cover 15 scenarios against
  a real OpenRGB 1.1 server: connect, capabilities, search, LED updates,
  mode roundtrip, profile save/download/delete, log level, device info
  queries, reconnect, rescan + fingerprint stability.

## License

Licensed under the Apache License, Version 2.0 — see [LICENSE](LICENSE).