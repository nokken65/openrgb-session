//! LED-write methods on the session [`Client`](super::Client).
//!
//! Every method here is validated **in the actor** against the cached
//! geometry before the frame reaches the wire, closing the
//! gaps the legacy per-method validation left open: `set_zone_leds.zone_idx`
//! and `set_leds.colors.len()` are now checked, not trusted.

use crate::protocol::packets::{UpdateLeds, UpdateSingleLed, UpdateZoneLeds};
use crate::protocol::{ByteWriter, Color, DeviceId};
use crate::session::errors::Error;
use crate::session::handle::{actor_gone, Client};

impl Client {
    /// Update all LED colors on one controller (fire-and-forget).
    ///
    /// **Fire-and-forget**: the actor queues the frame with latest-wins
    /// coalescing per device; the reply resolves once the frame was accepted
    /// by the kernel — including when a newer frame for the same device
    /// superseded it (the reply resolves `Ok`: the device is about to
    /// receive an even newer state). Waiting for server ACKs would add
    /// a full round-trip per frame — high-FPS loops don't pay for it.
    ///
    /// # Validation
    ///
    /// The actor checks the color count against the cached LED count.
    /// If the device is unknown or its layout is unavailable, the call
    /// fails with [`crate::session::ValidationError`] and the session stays
    /// healthy.
    pub async fn set_leds(&self, device: DeviceId, colors: &[Color]) -> Result<(), Error> {
        // Size the packet against the descriptor `ensure_descriptor`
        // returned — it is post-fetch/post-event by construction, never a
        // stale pre-fetch snapshot.
        let desc = self.ensure_descriptor(device).await?;
        let count = desc.leds.len();
        if count == 0 {
            return Err(Error::Validation(
                crate::session::errors::ValidationError::NoLeds(device),
            ));
        }
        if colors.len() != count {
            return Err(Error::Validation(
                crate::session::errors::ValidationError::ColorCount {
                    got: colors.len(),
                    expected: count,
                },
            ));
        }
        self.set_leds_unchecked(device, colors).await
    }

    /// Send an `UpdateLeds` frame without re-validating (used internally
    /// after the checks above and by [`set_leds`](Self::set_leds)).
    pub(crate) async fn set_leds_unchecked(
        &self,
        device: DeviceId,
        colors: &[Color],
    ) -> Result<(), Error> {
        // Serialize once, at the inlet — the actor queues the wire
        // payload directly (no `Vec<Color>` copy, no serialization in the
        // drain pass). An over-large color list fails here, before the
        // command is even sent.
        let mut w = ByteWriter::with_capacity(6 + colors.len() * 4);
        UpdateLeds::serialize_colors(colors, &mut w).map_err(Error::Protocol)?;
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.send_cmd_pub(crate::session::command::Command::SetLeds {
            device,
            payload: w.into_bytes(),
            reply: tx,
        })
        .await?;
        rx.await.map_err(actor_gone)?
    }

    /// Update only LEDs in one zone. Colors are relative to the zone.
    ///
    /// Saves traffic vs [`set_leds`](Self::set_leds) when a controller has
    /// many zones and you're only touching a few.
    ///
    /// `zone_idx` is signed for consistency with the other zone-addressed
    /// methods; a negative index is rejected at serialization — the wire
    /// field is unsigned.
    ///
    /// **Fire-and-forget**, like [`set_leds`](Self::set_leds): waiting
    /// for server ACKs would add a full round-trip per frame.
    /// Consecutive calls for the same zone coalesce (latest-wins) — a
    /// slow server never sees a backlog of stale frames for one zone.
    /// A full-device write and a zone write for the same device keep
    /// their call order, so whichever was issued last wins the
    /// overlapping LEDs.
    ///
    /// # Validation
    ///
    /// A negative `zone_idx` is rejected at serialization — the wire
    /// field is unsigned. The actor then re-checks the zone index and
    /// the color count against the cached layout before the frame
    /// reaches the wire: an unknown device fails with
    /// [`ValidationError::NoSuchDevice`](crate::session::ValidationError::NoSuchDevice),
    /// a stale layout with
    /// [`ValidationError::LayoutUnavailable`](crate::session::ValidationError::LayoutUnavailable),
    /// an out-of-range zone with `ZoneIndex` and a wrong color count
    /// with `ColorCount`. Rejections leave the session healthy.
    pub async fn set_zone_leds(
        &self,
        device: DeviceId,
        zone_idx: i32,
        colors: &[Color],
    ) -> Result<(), Error> {
        self.ensure_descriptor(device).await?;
        let mut w = ByteWriter::new();
        UpdateZoneLeds::serialize(zone_idx, colors, &mut w).map_err(Error::Protocol)?;
        let payload = w.into_bytes();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.send_cmd_pub(crate::session::command::Command::SetZoneLeds {
            device,
            zone_idx,
            color_count: colors.len(),
            payload,
            reply: tx,
        })
        .await?;
        rx.await.map_err(actor_gone)?
    }

    /// Update a single LED by its index in the controller's LED array.
    ///
    /// Smallest LED packet (16-byte header + 8-byte payload), but the
    /// server processes it one at a time — for many LEDs, prefer
    /// [`set_leds`](Self::set_leds).
    ///
    /// **Fire-and-forget**, like [`set_leds`](Self::set_leds):
    /// consecutive calls for the same LED coalesce (latest-wins).
    ///
    /// # Validation
    ///
    /// Validates `led_idx` against the cached LED count before sending.
    /// An out-of-range index is rejected with
    /// [`crate::session::ValidationError::LedIndex`] and never reaches
    /// the wire.
    pub async fn set_led(&self, device: DeviceId, led_idx: u32, color: Color) -> Result<(), Error> {
        let desc = self.ensure_descriptor(device).await?;
        let count = desc.leds.len();
        if count == 0 {
            return Err(Error::Validation(
                crate::session::errors::ValidationError::NoLeds(device),
            ));
        }
        if led_idx >= count as u32 {
            return Err(Error::Validation(
                crate::session::errors::ValidationError::LedIndex {
                    idx: led_idx,
                    count: count as u32,
                },
            ));
        }
        let mut w = ByteWriter::new();
        UpdateSingleLed::serialize(led_idx, color, &mut w);
        let payload = w.into_bytes();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.send_cmd_pub(crate::session::command::Command::SetSingleLed {
            device,
            led_idx,
            payload,
            reply: tx,
        })
        .await?;
        rx.await.map_err(actor_gone)?
    }

    /// Set every LED on a controller to the same color.
    ///
    /// Uses the cached layout to determine the LED count; fetches the
    /// descriptor first when it is missing or stale — a packet sized against
    /// a stale layout would silently write the wrong number of colors.
    ///
    /// **Fire-and-forget**, like [`set_leds`](Self::set_leds): coalesces
    /// with other full-device writes for the same device
    /// (latest-wins).
    pub async fn set_all_leds(&self, device: DeviceId, color: Color) -> Result<(), Error> {
        let desc = self.ensure_descriptor(device).await?;
        let count = desc.leds.len();
        if count == 0 {
            return Err(Error::Validation(
                crate::session::errors::ValidationError::NoLeds(device),
            ));
        }
        // Serialize the repeated color directly instead of materializing a
        // `vec![color; count]` per call — hot loops call this every frame.
        let mut w = ByteWriter::new();
        UpdateLeds::serialize_repeated(color, count, &mut w).map_err(Error::Protocol)?;
        let payload = w.into_bytes();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.send_cmd_pub(crate::session::command::Command::SetLeds {
            device,
            payload,
            reply: tx,
        })
        .await?;
        rx.await.map_err(actor_gone)?
    }
}
