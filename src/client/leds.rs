//! LED-update methods on [`Client`](super::Client).

use crate::error::{Error, ProtocolError};
use crate::protocol::packets::{UpdateLeds, UpdateSingleLed, UpdateZoneLeds};
use crate::protocol::{ByteWriter, Color, DeviceId, Header, PacketId};

use super::Client;

impl Client {
    /// Update all LED colors on one controller (fire-and-forget).
    ///
    /// **Fire-and-forget**: does not wait for a server response. This is
    /// intentional — the typical use case is a high-FPS color loop, and
    /// waiting for ACKs would add a full round-trip per frame.
    pub async fn set_leds(&mut self, id: DeviceId, colors: &[Color]) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        crate::protocol::UpdateLeds::serialize_colors(colors, &mut w)?;
        let payload = w.into_bytes();
        let header = Header::new(PacketId::UpdateLeds, id, payload.len() as u32);
        self.conn.send(&header, &payload).await
    }

    /// Update only LEDs in one zone. Colors are relative to the zone.
    ///
    /// Saves traffic vs [`set_leds`](Self::set_leds) when a controller has
    /// many zones and you're only touching a few.
    ///
    /// `zone_idx` is signed for consistency with the other zone-addressed
    /// methods; a negative index is rejected with
    /// [`ProtocolError::InvalidZoneIndex`]
    /// (the wire field is unsigned).
    pub async fn set_zone_leds(
        &mut self,
        id: DeviceId,
        zone_idx: i32,
        colors: &[Color],
    ) -> Result<(), Error> {
        let mut w = ByteWriter::new();
        UpdateZoneLeds::serialize(zone_idx, colors, &mut w)?;
        let payload = w.into_bytes();
        let header = Header::new(PacketId::UpdateZoneLeds, id, payload.len() as u32);
        self.conn.send(&header, &payload).await
    }

    /// Update a single LED by its index in the controller's LED array.
    ///
    /// Smallest LED packet (16-byte header + 8-byte payload), but the
    /// server processes it one at a time — for many LEDs, prefer
    /// [`set_leds`](Self::set_leds).
    ///
    /// # Validation
    ///
    /// Validates `led_idx` against the cached LED count before sending.
    /// If the cache is missing or stale, fetches first. Out-of-range indices
    /// are rejected with [`ProtocolError::OutOfRange`] rather than sent to
    /// the server, which may misinterpret or crash on invalid indices.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError::NoLeds`](crate::error::ClientError::NoLeds)
    /// for a legitimately empty controller (a 0-LED device has no valid
    /// index at all), or [`ProtocolError::OutOfRange`] for an index beyond
    /// the last LED.
    pub async fn set_led(&mut self, id: DeviceId, led_idx: u32, color: Color) -> Result<(), Error> {
        if !self.cache.contains_key(&id) || self.is_stale(id) {
            self.get_controller_data(id).await?;
        }
        let count = self.cache[&id].leds.len();
        if count == 0 {
            // Empty controller: any index is invalid, and reporting
            // OutOfRange{min: 0, max: 0} would be self-contradictory.
            return Err(Error::Client(crate::error::ClientError::NoLeds(id)));
        }
        if led_idx >= count as u32 {
            return Err(Error::Protocol(ProtocolError::OutOfRange {
                field: "led_idx",
                value: led_idx,
                min: 0,
                max: (count as u32).saturating_sub(1),
            }));
        }
        let mut w = ByteWriter::new();
        UpdateSingleLed::serialize(led_idx, color, &mut w);
        let payload = w.into_bytes();
        let header = Header::new(PacketId::UpdateSingleLed, id, payload.len() as u32);
        self.conn.send(&header, &payload).await
    }

    /// Set every LED on a controller to the same color.
    ///
    /// Uses the cache to determine the LED count; fetches if not cached or
    /// if the cached descriptor's layout is stale (e.g. after a zone resize)
    /// — sending a packet sized against a stale layout would silently
    /// write the wrong number of colors.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError::NoLeds`](crate::error::ClientError::NoLeds)
    /// for a legitimately empty controller, or any error from the
    /// automatic re-fetch when the cached layout is stale — a
    /// wrong-sized packet is never sent.
    pub async fn set_all_leds(&mut self, id: DeviceId, color: Color) -> Result<(), Error> {
        if !self.cache.contains_key(&id) || self.is_stale(id) {
            self.get_controller_data(id).await?;
        }
        let count = self.cache[&id].leds.len();
        if count == 0 {
            // An authoritative (freshly fetched) descriptor with zero
            // LEDs is an empty controller — nothing to send.
            return Err(Error::Client(crate::error::ClientError::NoLeds(id)));
        }
        // Serialize the repeated color directly instead of materializing a
        // `vec![color; count]` per call — hot loops call this every frame.
        let mut w = ByteWriter::new();
        UpdateLeds::serialize_repeated(color, count, &mut w)?;
        let payload = w.into_bytes();
        let header = Header::new(PacketId::UpdateLeds, id, payload.len() as u32);
        self.conn.send(&header, &payload).await
    }
}
