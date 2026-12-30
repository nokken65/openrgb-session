//! Zone configuration payloads: ResizeZone, ClearSegments, AddSegment,
//! ConfigureZone.
//!
//! Wire formats per SDK docs:
//!
//! - `ResizeZone`     — `i32 zone_idx`, `i32 new_size`.
//! - `ClearSegments`  — `i32 zone_idx`.
//! - `AddSegment`     — `u32 data_size`, `u32 zone_idx`, `Segment Data`.
//! - `ConfigureZone`  — `u32 data_size`, `u32 zone_idx`, `Zone Data`.

use crate::error::ProtocolError;
use crate::protocol::packets::{ZoneData, ZoneSegment};
use crate::protocol::ByteWriter;

/// Payload of `NET_PACKET_ID_RGBCONTROLLER_RESIZEZONE` (1000).
///
/// No `data_size` field — payload is exactly 8 bytes. Both fields are
/// signed `i32` on the wire (the C++ API is `ResizeZone(int, int)`).
///
/// # Errors
///
/// Returns [`ProtocolError::InvalidZoneIndex`] if `zone_idx` is negative —
/// the same error the other zone-addressed payloads use, so clients
/// matching on it don't have to special-case resize. A negative
/// `new_size` is rejected with [`ProtocolError::NegativeValue`].
pub fn serialize_resize_zone(
    zone_idx: i32,
    new_size: i32,
    w: &mut ByteWriter,
) -> Result<(), ProtocolError> {
    if zone_idx < 0 {
        return Err(ProtocolError::InvalidZoneIndex(zone_idx));
    }
    if new_size < 0 {
        return Err(ProtocolError::NegativeValue {
            field: "new_size",
            value: new_size as i64,
        });
    }
    w.write_i32(zone_idx);
    w.write_i32(new_size);
    Ok(())
}

/// Payload of `NET_PACKET_ID_RGBCONTROLLER_CLEARSEGMENTS` (1001).
///
/// No `data_size` field — payload is exactly 4 bytes. The zone index is
/// signed on the wire (matching the C++ `ClearSegments(int)` API), but a
/// negative index is rejected here like the other zone-addressed payloads.
///
/// # Errors
///
/// Returns [`ProtocolError::InvalidZoneIndex`] if `zone_idx` is negative.
pub fn serialize_clear_segments(zone_idx: i32, w: &mut ByteWriter) -> Result<(), ProtocolError> {
    if zone_idx < 0 {
        return Err(ProtocolError::InvalidZoneIndex(zone_idx));
    }
    w.write_i32(zone_idx);
    Ok(())
}

/// Payload of `NET_PACKET_ID_RGBCONTROLLER_ADDSEGMENT` (1002).
///
/// The `zone_idx` field is an unsigned `u32` on the wire (per SDK docs),
/// while the C++ API takes `int zone` — a negative index is rejected.
///
/// # Errors
///
/// Returns [`ProtocolError::InvalidZoneIndex`] if `zone_idx` is negative.
pub fn serialize_add_segment(
    zone_idx: i32,
    segment: &ZoneSegment,
    w: &mut ByteWriter,
) -> Result<(), ProtocolError> {
    let zone_idx =
        u32::try_from(zone_idx).map_err(|_| ProtocolError::InvalidZoneIndex(zone_idx))?;
    let mut seg_w = ByteWriter::new();
    segment.serialize(&mut seg_w)?;
    let seg_bytes = seg_w.into_bytes();

    // Back-filled data_size (4 for the size field + 4 for zone_idx +
    // segment bytes); the scratch serialization above already failed
    // before anything was written to `w`.
    w.write_data_size_prefixed(|w| {
        w.write_u32(zone_idx);
        w.write_bytes(&seg_bytes);
        Ok(())
    })
}

/// Payload of `NET_PACKET_ID_RGBCONTROLLER_CONFIGUREZONE` (1003).
///
/// The `zone`'s `flags` field controls which properties are updated on the
/// server — set `MANUALLY_CONFIGURED_*` flags to mark the properties you
/// want to change.
///
/// The `zone_idx` field is an unsigned `u32` on the wire (per SDK docs),
/// while the C++ API takes `int zone_idx` — a negative index is rejected.
///
/// # Errors
///
/// Returns [`ProtocolError::InvalidZoneIndex`] if `zone_idx` is negative.
pub fn serialize_configure_zone(
    zone_idx: i32,
    zone: &ZoneData,
    w: &mut ByteWriter,
) -> Result<(), ProtocolError> {
    let zone_idx =
        u32::try_from(zone_idx).map_err(|_| ProtocolError::InvalidZoneIndex(zone_idx))?;
    let mut zone_w = ByteWriter::new();
    zone.serialize(&mut zone_w)?;
    let zone_bytes = zone_w.into_bytes();

    // Back-filled data_size (4 for the size field + 4 for zone_idx +
    // zone bytes); the scratch serialization above already failed
    // before anything was written to `w`.
    w.write_data_size_prefixed(|w| {
        w.write_u32(zone_idx);
        w.write_bytes(&zone_bytes);
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::packets::{MatrixMap, ZoneType};
    use crate::protocol::ByteReader;

    #[test]
    fn resize_zone_layout() {
        let mut w = ByteWriter::new();
        serialize_resize_zone(2, 30, &mut w).unwrap();
        let bytes = w.into_bytes();
        assert_eq!(bytes.len(), 8);
        assert_eq!(i32::from_le_bytes(bytes[0..4].try_into().unwrap()), 2);
        assert_eq!(i32::from_le_bytes(bytes[4..8].try_into().unwrap()), 30);
    }

    /// Negative values must be rejected — the wire carries signed i32s,
    /// and a negative zone index can't be addressed. The zone index gets
    /// the same `InvalidZoneIndex` error as the other zone-addressed
    /// payloads; `new_size` keeps `NegativeValue`.
    #[test]
    fn resize_zone_rejects_negative() {
        let mut w = ByteWriter::new();
        assert!(matches!(
            serialize_resize_zone(2, -1, &mut w),
            Err(ProtocolError::NegativeValue {
                field: "new_size",
                ..
            })
        ));
        assert!(matches!(
            serialize_resize_zone(-1, 30, &mut w),
            Err(ProtocolError::InvalidZoneIndex(-1))
        ));
    }

    /// AddSegment/ConfigureZone carry zone_idx as u32 on the wire; a
    /// negative i32 must be rejected instead of wrapping.
    #[test]
    fn negative_zone_idx_rejected_for_add_segment_and_configure_zone() {
        let mut w = ByteWriter::new();
        let seg = ZoneSegment {
            name: "Top".into(),
            segment_type: 1,
            start_idx: 0,
            leds_count: 3,
            matrix: None,
            flags: 0,
        };
        assert!(matches!(
            serialize_add_segment(-1, &seg, &mut w),
            Err(ProtocolError::InvalidZoneIndex(-1))
        ));
        let zone = ZoneData {
            name: "Zone".into(),
            zone_type: ZoneType::Linear,
            leds_min: 1,
            leds_max: 60,
            leds_count: 30,
            matrix: None,
            segments: vec![],
            flags: 0,
            active_mode: -1,
            modes: vec![],
            display_name: "".into(),
        };
        assert!(matches!(
            serialize_configure_zone(-1, &zone, &mut w),
            Err(ProtocolError::InvalidZoneIndex(-1))
        ));
    }

    #[test]
    fn clear_segments_layout() {
        let mut w = ByteWriter::new();
        serialize_clear_segments(5, &mut w).unwrap();
        let bytes = w.into_bytes();
        assert_eq!(bytes.len(), 4);
        assert_eq!(i32::from_le_bytes(bytes[0..4].try_into().unwrap()), 5);
    }

    #[test]
    fn add_segment_layout() {
        let seg = ZoneSegment {
            name: "Top".into(),
            segment_type: 1,
            start_idx: 0,
            leds_count: 3,
            matrix: None,
            flags: 0,
        };
        let mut w = ByteWriter::new();
        serialize_add_segment(2, &seg, &mut w).unwrap();
        let bytes = w.into_bytes();

        let data_size = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
        assert_eq!(data_size, bytes.len());
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 2);

        // Roundtrip the segment part
        let mut r = ByteReader::new(&bytes[8..]);
        let parsed = ZoneSegment::parse(&mut r).unwrap();
        assert!(r.is_empty());
        assert_eq!(parsed, seg);
    }

    #[test]
    fn configure_zone_layout() {
        let zone = ZoneData {
            name: "Zone".into(),
            zone_type: ZoneType::Linear,
            leds_min: 1,
            leds_max: 60,
            leds_count: 30,
            matrix: Some(MatrixMap {
                height: 2,
                width: 15,
                positions: (0..30).collect(),
            }),
            segments: vec![],
            flags: 0,
            active_mode: -1,
            modes: vec![],
            display_name: "".into(),
        };
        let mut w = ByteWriter::new();
        serialize_configure_zone(1, &zone, &mut w).unwrap();
        let bytes = w.into_bytes();

        let data_size = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
        assert_eq!(data_size, bytes.len());
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 1);

        let mut r = ByteReader::new(&bytes[8..]);
        let parsed = ZoneData::parse(&mut r).unwrap();
        assert!(r.is_empty());
        assert_eq!(parsed, zone);
    }
}
