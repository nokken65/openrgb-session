//! Fire-and-forget command batches for
//! [`Client::execute`](crate::Client::execute).
//!
//! Serialize multiple LED updates into a single TCP write — the low-latency
//! path for animations.
//!
//! # Example
//!
//! ```no_run
//! # async fn example() -> Result<(), openrgb_rs_helper::Error> {
//! use openrgb_rs_helper::{Color, Command, DeviceId, Client};
//!
//! let mut client = Client::connect("127.0.0.1:6742").await?;
//! let ids = client.device_ids().to_vec();
//! let colors = vec![Color::new(255, 0, 0); 10];
//!
//! client
//!     .execute(
//!         Command::new()
//!             .set_custom_mode(ids[0])
//!             .set_leds(ids[0], &colors)
//!             .set_custom_mode(ids[1])
//!             .set_leds(ids[1], &colors),
//!     )
//!     .await?;
//! # Ok(())
//! # }
//! ```

use crate::error::Error;
use crate::protocol::{
    packets::{UpdateSingleLed, UpdateZoneLeds},
    ByteWriter, Color, DeviceId, Header, PacketId,
};

/// A batch of fire-and-forget commands for one or more devices.
///
/// Every op in the batch is serialized into the output buffer in order and
/// sent without waiting for any reply. Do **not** put `request`-style
/// operations here — for those, call
/// [`Client::get_controller_data`](crate::Client::get_controller_data)
/// directly.
#[derive(Debug, Default)]
pub struct Command {
    ops: Vec<CommandOp>,
}

#[derive(Debug)]
enum CommandOp {
    CustomMode(DeviceId),
    Leds {
        device: DeviceId,
        colors: Vec<Color>,
    },
    ZoneLeds {
        device: DeviceId,
        zone_idx: i32,
        colors: Vec<Color>,
    },
    SingleLed {
        device: DeviceId,
        led_idx: u32,
        color: Color,
    },
}

/// Serialize a payload into a scratch writer and append
/// `header + payload` to `buf` in one place.
///
/// Keeps the op arms from re-implementing the same
/// scratch-writer → header → `append_to` dance. The scratch writer
/// exists because the header's `packet_size` field needs the final
/// payload length, which isn't known until the payload is written;
/// writing into `buf` directly would require backpatching the header
/// afterwards for no measurable gain at batch sizes in use.
fn write_payload_into(
    buf: &mut Vec<u8>,
    packet_id: PacketId,
    device: DeviceId,
    write: impl FnOnce(&mut ByteWriter) -> Result<(), crate::error::ProtocolError>,
) -> Result<(), Error> {
    let mut w = ByteWriter::new();
    write(&mut w)?;
    let header = Header::new(packet_id, device, w.len() as u32);
    buf.extend_from_slice(&header.serialize());
    w.append_to(buf);
    Ok(())
}

impl Command {
    /// Construct an empty command batch.
    pub fn new() -> Self {
        Self::default()
    }

    /// Remove all operations, keeping the underlying allocation.
    ///
    /// Lets a `Command` be reused across frames in a high-FPS loop
    /// without re-allocating the ops vector every frame. Pair it with
    /// [`Client::execute_ref`](crate::Client::execute_ref), which takes
    /// `&Command` and therefore does not consume the batch:
    ///
    /// ```
    /// # use openrgb_rs_helper::{Command, DeviceId, Color};
    /// let mut cmd = Command::new();
    /// for _frame in 0..3 {
    ///     cmd.clear();
    ///     cmd.push_custom_mode(DeviceId(1));
    ///     cmd.push_leds(DeviceId(1), &[Color::BLACK]);
    ///     // ... client.execute_ref(&cmd).await? — not run in this doc
    ///     // example (execute() takes Command by value and would move it)
    /// }
    /// ```
    pub fn clear(&mut self) {
        self.ops.clear();
    }

    /// Returns `true` if no operations have been added.
    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    /// Number of operations in the batch.
    pub fn len(&self) -> usize {
        self.ops.len()
    }

    /// Append a `CustomMode` for `device`.
    ///
    /// Most controllers ignore `UpdateLeds` until they've been switched to
    /// custom mode, so this is typically the first op for each device.
    #[must_use]
    pub fn set_custom_mode(mut self, device: DeviceId) -> Self {
        self.ops.push(CommandOp::CustomMode(device));
        self
    }

    /// Append an `UpdateLeds` for `device` — replaces **all** LED colors.
    ///
    /// `colors` must have exactly as many entries as the controller has LEDs;
    /// the server does not validate the count. If you call this twice for the
    /// same device in one batch, **both packets are sent** — the second
    /// overwrites the first on the server. Future optimizations may coalesce
    /// duplicate writes, but for now the last value wins on the server while
    /// all packets still traverse the wire.
    ///
    /// The colors are copied into an owned `Vec` — a `Command` always
    /// outlives the call, so borrowing the slice isn't an option.
    #[must_use]
    pub fn set_leds(mut self, device: DeviceId, colors: &[Color]) -> Self {
        self.ops.push(CommandOp::Leds {
            device,
            colors: colors.to_vec(),
        });
        self
    }

    /// Serialize the whole batch into `buf`.
    ///
    /// Returns [`Error`] if any op's payload exceeds its wire counter (e.g.
    /// more than `u16::MAX` colors, or a negative `zone_idx`) — the same
    /// validation [`Client::set_leds`](crate::Client::set_leds)
    /// applies, so the two paths can't diverge. On error `buf` may be
    /// partially written; callers should discard it.
    pub(crate) fn write_into(&self, buf: &mut Vec<u8>) -> Result<(), Error> {
        // Rough estimate: 12 bytes header per op + 4 bytes count + 4 bytes
        // per color. Avoids repeated reallocs for typical batches.
        let capacity_hint = self
            .ops
            .iter()
            .map(|op| match op {
                CommandOp::CustomMode(_) => 16,
                CommandOp::Leds { colors, .. } => 16 + 6 + colors.len() * 4,
                CommandOp::ZoneLeds { colors, .. } => 16 + 10 + colors.len() * 4,
                CommandOp::SingleLed { .. } => 16 + 8,
            })
            .sum::<usize>();
        buf.reserve(capacity_hint);

        for op in &self.ops {
            match op {
                CommandOp::CustomMode(device) => {
                    let header = Header::new(PacketId::SetCustomMode, *device, 0);
                    buf.extend_from_slice(&header.serialize());
                }
                // Each op serializes into a scratch writer, then splices
                // straight into `buf` via `append_to` — no intermediate
                // `Vec<u8>` + copy per op.
                CommandOp::Leds { device, colors } => {
                    write_payload_into(buf, PacketId::UpdateLeds, *device, |w| {
                        crate::protocol::UpdateLeds::serialize_colors(colors, w)
                    })?;
                }
                CommandOp::ZoneLeds {
                    device,
                    zone_idx,
                    colors,
                } => {
                    write_payload_into(buf, PacketId::UpdateZoneLeds, *device, |w| {
                        UpdateZoneLeds::serialize(*zone_idx, colors, w)
                    })?;
                }
                CommandOp::SingleLed {
                    device,
                    led_idx,
                    color,
                } => {
                    write_payload_into(buf, PacketId::UpdateSingleLed, *device, |w| {
                        UpdateSingleLed::serialize(*led_idx, *color, w);
                        Ok(())
                    })?;
                }
            }
        }
        Ok(())
    }

    /// Append an `UpdateZoneLeds` — updates only one zone.
    ///
    /// `zone_idx` is signed to match the rest of the zone-addressed API
    /// (see [`Client::set_zone_leds`](crate::Client::set_zone_leds));
    /// a negative index is rejected when the batch is serialized.
    #[must_use]
    pub fn set_zone_leds(mut self, device: DeviceId, zone_idx: i32, colors: &[Color]) -> Self {
        self.ops.push(CommandOp::ZoneLeds {
            device,
            zone_idx,
            colors: colors.to_vec(),
        });
        self
    }

    /// Append an `UpdateSingleLed` — updates one LED.
    #[must_use]
    pub fn set_led(mut self, device: DeviceId, led_idx: u32, color: Color) -> Self {
        self.ops.push(CommandOp::SingleLed {
            device,
            led_idx,
            color,
        });
        self
    }

    // ── Push-style variants for reusable batches ─────────────────────────
    //
    // The consuming builder methods above (`set_custom_mode`, `set_leds`,
    // …) suit one-shot chains. In a high-FPS loop, keep a single
    // `Command` alive and reuse it via [`clear`](Self::clear) plus these
    // `&mut self` methods — no re-allocation of the ops vector per frame.
    //
    // Note: [`Client::execute`](crate::Client::execute) takes `Command` by
    // value (it moves the batch), so for a reused batch pair these methods
    // with [`Client::execute_ref`](crate::Client::execute_ref), which takes
    // `&Command`. Each `push_*` still copies the colors into an owned
    // `Vec` — a `Command` must outlive the call, so borrowing the slice is
    // not an option; the reuse saves the ops-vector allocation, not the
    // color copy.

    /// Push a `CustomMode` op (see [`set_custom_mode`](Self::set_custom_mode)).
    pub fn push_custom_mode(&mut self, device: DeviceId) {
        self.ops.push(CommandOp::CustomMode(device));
    }

    /// Push an `UpdateLeds` op (see [`set_leds`](Self::set_leds)).
    pub fn push_leds(&mut self, device: DeviceId, colors: &[Color]) {
        self.ops.push(CommandOp::Leds {
            device,
            colors: colors.to_vec(),
        });
    }

    /// Push an `UpdateZoneLeds` op (see [`set_zone_leds`](Self::set_zone_leds)).
    pub fn push_zone_leds(&mut self, device: DeviceId, zone_idx: i32, colors: &[Color]) {
        self.ops.push(CommandOp::ZoneLeds {
            device,
            zone_idx,
            colors: colors.to_vec(),
        });
    }

    /// Push an `UpdateSingleLed` op (see [`set_led`](Self::set_led)).
    pub fn push_led(&mut self, device: DeviceId, led_idx: u32, color: Color) {
        self.ops.push(CommandOp::SingleLed {
            device,
            led_idx,
            color,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_command_produces_no_bytes() {
        let mut buf = Vec::new();
        Command::new().write_into(&mut buf).unwrap();
        assert!(buf.is_empty());
        assert!(Command::new().is_empty());
    }

    #[test]
    fn single_set_custom_mode() {
        let mut buf = Vec::new();
        Command::new()
            .set_custom_mode(DeviceId(7))
            .write_into(&mut buf)
            .unwrap();
        assert_eq!(buf.len(), 16);

        let h = Header::parse(&buf).unwrap();
        assert_eq!(h.packet_id, PacketId::SetCustomMode);
        assert_eq!(h.device_id, DeviceId(7));
        assert_eq!(h.packet_size, 0);
    }

    #[test]
    fn set_custom_mode_then_set_leds_concatenated() {
        let colors = [Color::new(255, 0, 0), Color::new(0, 255, 0)];
        let mut buf = Vec::new();
        Command::new()
            .set_custom_mode(DeviceId(1))
            .set_leds(DeviceId(1), &colors)
            .write_into(&mut buf)
            .unwrap();

        // CustomMode: 16
        // UpdateLeds:    16 (hdr) + 14 (payload: 4 + 2 + 8) = 30
        // Total:         46
        assert_eq!(buf.len(), 46);

        let h1 = Header::parse(&buf[..16]).unwrap();
        assert_eq!(h1.packet_id, PacketId::SetCustomMode);
        assert_eq!(h1.device_id, DeviceId(1));
        assert_eq!(h1.packet_size, 0);

        let h2 = Header::parse(&buf[16..32]).unwrap();
        assert_eq!(h2.packet_id, PacketId::UpdateLeds);
        assert_eq!(h2.device_id, DeviceId(1));
        assert_eq!(h2.packet_size, 14); // data_size(4) + count(2) + 2 colors(8)
    }

    #[test]
    fn batch_for_multiple_devices() {
        let colors = [Color::new(0, 0, 255)];
        let mut buf = Vec::new();
        Command::new()
            .set_custom_mode(DeviceId(1))
            .set_leds(DeviceId(1), &colors)
            .set_custom_mode(DeviceId(2))
            .set_leds(DeviceId(2), &colors)
            .write_into(&mut buf)
            .unwrap();

        // Per device: 16 (custom mode) + 16 (hdr) + 10 (payload: 4 + 2 + 4) = 42
        // 2 devices = 84
        assert_eq!(buf.len(), 84);
    }

    #[test]
    fn len_and_is_empty_track_ops() {
        let cmd = Command::new();
        assert!(cmd.is_empty());
        assert_eq!(cmd.len(), 0);

        let cmd = cmd.set_custom_mode(DeviceId(1));
        assert!(!cmd.is_empty());
        assert_eq!(cmd.len(), 1);

        let cmd = cmd.set_leds(DeviceId(1), &[]);
        assert_eq!(cmd.len(), 2);
    }

    #[test]
    fn single_set_zone_leds() {
        let colors = [Color::new(255, 0, 0)];
        let mut buf = Vec::new();
        Command::new()
            .set_zone_leds(DeviceId(1), 2, &colors)
            .write_into(&mut buf)
            .unwrap();

        // hdr(16) + data_size(4) + zone_idx(4) + count(2) + 1*4 = 30
        assert_eq!(buf.len(), 30);

        let h = Header::parse(&buf[..16]).unwrap();
        assert_eq!(h.packet_id, PacketId::UpdateZoneLeds);
        assert_eq!(h.device_id, DeviceId(1));
        assert_eq!(h.packet_size, 14); // 4+4+2+4
    }

    #[test]
    fn single_set_led() {
        let mut buf = Vec::new();
        Command::new()
            .set_led(DeviceId(1), 7, Color::new(255, 0, 0))
            .write_into(&mut buf)
            .unwrap();

        // hdr(16) + led_idx(4) + color(4) = 24
        assert_eq!(buf.len(), 24);

        let h = Header::parse(&buf[..16]).unwrap();
        assert_eq!(h.packet_id, PacketId::UpdateSingleLed);
        assert_eq!(h.device_id, DeviceId(1));
        assert_eq!(h.packet_size, 8);
    }
}
