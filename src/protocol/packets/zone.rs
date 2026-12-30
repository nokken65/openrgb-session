//! Zone descriptor and nested types.

use crate::error::ProtocolError;
use crate::protocol::{ByteReader, ByteWriter};

use super::mode::{ModeData, MIN_MODE_SIZE};

/// Smallest a `ZoneData` can be on the wire (no matrix, no segments, no
/// modes): name string, zone_type i32, three LED-count u32s, matrix-length
/// u16, segment-count u16, flags u32, active_mode i32, mode-count u16,
/// display-name string. Strings count as u16 length + NUL. Used to cap
/// zone-list pre-allocation against a lying count.
pub(crate) const MIN_ZONE_SIZE: usize = 3 + 4 + 3 * 4 + 2 + 2 + 4 + 4 + 2 + 3;

/// Smallest a `ZoneSegment` can be on the wire (no matrix): name string,
/// segment_type i32, start_idx u32, leds_count u32, matrix-length u16,
/// flags u32.
pub(crate) const MIN_SEGMENT_SIZE: usize = 3 + 4 + 4 + 4 + 2 + 4;

/// Physical layout of a zone.
///
/// Values per the `Zone Type` field in the SDK docs.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum ZoneType {
    /// Single-color zone (`0`).
    Single,
    /// Linear LED strip (`1`).
    Linear,
    /// 2D matrix (`2`).
    Matrix,
    /// Linear zone with wrap-around (`3`).
    LinearLoop,
    /// Matrix with X wrap-around (`4`).
    MatrixLoopX,
    /// Matrix with Y wrap-around (`5`).
    MatrixLoopY,
    /// Zone split into named segments (`6`).
    Segmented,
    /// A zone type outside the documented 0–6 range, kept verbatim.
    Other(i32),
}

impl ZoneType {
    /// Map a raw wire value to a zone type.
    pub const fn from_raw(v: i32) -> Self {
        match v {
            0 => Self::Single,
            1 => Self::Linear,
            2 => Self::Matrix,
            3 => Self::LinearLoop,
            4 => Self::MatrixLoopX,
            5 => Self::MatrixLoopY,
            6 => Self::Segmented,
            other => Self::Other(other),
        }
    }

    /// Raw wire value of this zone type.
    pub const fn as_raw(self) -> i32 {
        match self {
            Self::Single => 0,
            Self::Linear => 1,
            Self::Matrix => 2,
            Self::LinearLoop => 3,
            Self::MatrixLoopX => 4,
            Self::MatrixLoopY => 5,
            Self::Segmented => 6,
            Self::Other(v) => v,
        }
    }
}

/// 2D matrix map — `height * width` LED indices into the zone.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct MatrixMap {
    /// Matrix height in LEDs.
    pub height: u32,
    /// Matrix width in LEDs.
    pub width: u32,
    /// LED indices, row-major; must contain exactly `height * width` entries.
    pub positions: Vec<u32>,
}

impl MatrixMap {
    /// Wire size in bytes: 8 (height+width) + 4 * H * W.
    ///
    /// The size travels in a `u16` length prefix, so maps larger than
    /// 16381 entries (`(u16::MAX - 8) / 4`) are rejected with
    /// [`ProtocolError::TooManyItems`] instead of wrapping around.
    pub fn wire_size(&self) -> Result<u16, ProtocolError> {
        // checked_mul keeps the multiplier's overflow local instead
        // of relying on the allocation-bound to make it unreachable.
        let size = 4usize
            .checked_mul(self.positions.len())
            .and_then(|s| 8usize.checked_add(s))
            .and_then(|s| u16::try_from(s).ok());
        size.ok_or(ProtocolError::TooManyItems {
            count: self.positions.len(),
            max: (u16::MAX as u32 - 8) / 4,
        })
    }

    /// Check that `positions.len() == height * width`.
    ///
    /// The SDK mandates exactly `Height * Width` entries; a mismatch means
    /// the map was built incorrectly (or, when parsed off the wire, that
    /// the server sent garbage).
    pub fn validate(&self) -> Result<(), ProtocolError> {
        let expected = (self.height as usize)
            .checked_mul(self.width as usize)
            .ok_or(ProtocolError::MatrixMapSizeMismatch {
                height: self.height,
                width: self.width,
                expected: usize::MAX,
                actual: self.positions.len(),
            })?;
        if expected != self.positions.len() {
            return Err(ProtocolError::MatrixMapSizeMismatch {
                height: self.height,
                width: self.width,
                expected,
                actual: self.positions.len(),
            });
        }
        Ok(())
    }

    /// Read matrix map from `r` — assumes `matrix_len` was already read and
    /// was `> 0`.
    ///
    /// Validates the length field before touching the buffer: a `len`
    /// below 8 or not 4-byte aligned after the height/width header would
    /// make the parser eat neighbouring fields, so it's rejected with
    /// [`ProtocolError::InvalidMatrixMap`] instead.
    fn parse_body(r: &mut ByteReader<'_>, matrix_len: u16) -> Result<Self, ProtocolError> {
        if matrix_len < 8 || !(matrix_len - 8).is_multiple_of(4) {
            return Err(ProtocolError::InvalidMatrixMap(matrix_len));
        }
        let height = r.read_u32()?;
        let width = r.read_u32()?;
        let entries = (matrix_len - 8) as usize / 4;
        // Cap the pre-allocation by the bytes actually left (same policy
        // as ByteReader::read_colors): a malformed or
        // truncated packet must not trigger a larger allocation than the
        // payload it was parsed from.
        let mut positions = Vec::with_capacity(entries.min(r.remaining() / 4));
        for _ in 0..entries {
            positions.push(r.read_u32()?);
        }
        let map = Self {
            height,
            width,
            positions,
        };
        map.validate()?;
        Ok(map)
    }

    fn serialize_body(&self, w: &mut ByteWriter) {
        w.write_u32(self.height);
        w.write_u32(self.width);
        for p in &self.positions {
            w.write_u32(*p);
        }
    }
}

/// A named segment inside a zone (v4+).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ZoneSegment {
    /// Human-readable segment name.
    pub name: String,
    /// Raw segment type value (SDK-defined, plugin-specific).
    pub segment_type: i32,
    /// Index of the first LED in the zone.
    pub start_idx: u32,
    /// Number of LEDs in this segment.
    pub leds_count: u32,
    /// Optional 2D layout for matrix-like segments.
    pub matrix: Option<MatrixMap>,
    /// Segment flags — see [`segment_flag`](crate::consts::segment_flag).
    pub flags: u32,
}

impl ZoneSegment {
    /// Parse from a Segment Data block.
    pub fn parse(r: &mut ByteReader<'_>) -> Result<Self, ProtocolError> {
        let name = r.read_string()?;
        let segment_type = r.read_i32()?;
        let start_idx = r.read_u32()?;
        let leds_count = r.read_u32()?;
        let matrix_len = r.read_u16()?;
        let matrix = if matrix_len > 0 {
            Some(MatrixMap::parse_body(r, matrix_len)?)
        } else {
            None
        };
        let flags = r.read_u32()?;
        Ok(Self {
            name,
            segment_type,
            start_idx,
            leds_count,
            matrix,
            flags,
        })
    }

    /// Serialize into a writer, matching the wire field order.
    pub fn serialize(&self, w: &mut ByteWriter) -> Result<(), ProtocolError> {
        w.write_string(&self.name)?;
        w.write_i32(self.segment_type);
        w.write_u32(self.start_idx);
        w.write_u32(self.leds_count);
        match &self.matrix {
            Some(m) => {
                m.validate()?;
                w.write_u16(m.wire_size()?);
                m.serialize_body(w);
            }
            None => w.write_u16(0),
        }
        w.write_u32(self.flags);
        Ok(())
    }
}

/// One zone of a controller.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ZoneData {
    /// Human-readable zone name.
    pub name: String,
    /// Physical layout of the zone.
    pub zone_type: ZoneType,
    /// Minimum LED count the zone can have.
    pub leds_min: u32,
    /// Maximum LED count the zone can have.
    pub leds_max: u32,
    /// Current LED count in the zone.
    pub leds_count: u32,
    /// 2D layout, present for matrix-like zones.
    pub matrix: Option<MatrixMap>,
    /// Named segments inside the zone.
    pub segments: Vec<ZoneSegment>,
    /// Zone flags — see [`zone_flag`](crate::consts::zone_flag).
    pub flags: u32,
    /// Index of the zone's active mode, or `-1` for custom mode.
    pub active_mode: i32,
    /// Modes available for this zone.
    pub modes: Vec<ModeData>,
    /// LED display name(s), null-terminated on the wire.
    pub display_name: String,
}

impl ZoneData {
    /// Parse from a Zone Data block.
    pub fn parse(r: &mut ByteReader<'_>) -> Result<Self, ProtocolError> {
        let name = r.read_string()?;
        let zone_type = ZoneType::from_raw(r.read_i32()?);
        let leds_min = r.read_u32()?;
        let leds_max = r.read_u32()?;
        let leds_count = r.read_u32()?;

        let matrix_len = r.read_u16()?;
        let matrix = if matrix_len > 0 {
            Some(MatrixMap::parse_body(r, matrix_len)?)
        } else {
            None
        };

        let num_segments = r.read_u16()? as usize;
        // Cap the pre-allocation by the remaining buffer (see
        // MIN_SEGMENT_SIZE) so a bogus count can't OOM us.
        let mut segments = Vec::with_capacity(num_segments.min(r.remaining() / MIN_SEGMENT_SIZE));
        for _ in 0..num_segments {
            segments.push(ZoneSegment::parse(r)?);
        }

        let flags = r.read_u32()?;
        let active_mode = r.read_i32()?;

        let num_modes = r.read_u16()? as usize;
        // Cap by the remaining buffer (see MIN_MODE_SIZE).
        let mut modes = Vec::with_capacity(num_modes.min(r.remaining() / MIN_MODE_SIZE));
        for _ in 0..num_modes {
            modes.push(ModeData::parse(r)?);
        }

        let display_name = r.read_string()?;

        Ok(Self {
            name,
            zone_type,
            leds_min,
            leds_max,
            leds_count,
            matrix,
            segments,
            flags,
            active_mode,
            modes,
            display_name,
        })
    }

    /// Serialize into a writer, matching the wire field order.
    pub fn serialize(&self, w: &mut ByteWriter) -> Result<(), ProtocolError> {
        w.write_string(&self.name)?;
        w.write_i32(self.zone_type.as_raw());
        w.write_u32(self.leds_min);
        w.write_u32(self.leds_max);
        w.write_u32(self.leds_count);

        match &self.matrix {
            Some(m) => {
                m.validate()?;
                w.write_u16(m.wire_size()?);
                m.serialize_body(w);
            }
            None => w.write_u16(0),
        }

        w.write_u16_count(self.segments.len())?;
        for s in &self.segments {
            s.serialize(w)?;
        }

        w.write_u32(self.flags);
        w.write_i32(self.active_mode);
        w.write_u16_count(self.modes.len())?;
        for m in &self.modes {
            m.serialize(w)?;
        }
        w.write_string(&self.display_name)?;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_mode() -> ModeData {
        ModeData {
            name: "Static".into(),
            flags: 0,
            speed_min: 0,
            speed_max: 0,
            brightness_min: 0,
            brightness_max: 100,
            colors_min: 0,
            colors_max: 0,
            speed: 0,
            brightness: 100,
            direction: 0,
            color_mode: crate::protocol::ColorMode::None,
            colors: vec![],
        }
    }

    #[test]
    fn roundtrip_linear_zone() {
        let zone = ZoneData {
            name: "Strip".into(),
            zone_type: ZoneType::Linear,
            leds_min: 1,
            leds_max: 60,
            leds_count: 30,
            matrix: None,
            segments: vec![],
            flags: 0,
            active_mode: 0,
            modes: vec![empty_mode()],
            display_name: "".into(),
        };
        let mut w = ByteWriter::new();
        zone.serialize(&mut w).unwrap();
        let bytes = w.into_bytes();
        let mut r = ByteReader::new(&bytes);
        let parsed = ZoneData::parse(&mut r).unwrap();
        assert!(r.is_empty());
        assert_eq!(zone, parsed);
    }

    #[test]
    fn roundtrip_matrix_and_segments() {
        let zone = ZoneData {
            name: "Matrix".into(),
            zone_type: ZoneType::Matrix,
            leds_min: 4,
            leds_max: 4,
            leds_count: 4,
            matrix: Some(MatrixMap {
                height: 2,
                width: 2,
                positions: vec![0, 1, 2, 3],
            }),
            segments: vec![ZoneSegment {
                name: "Row 1".into(),
                segment_type: 0,
                start_idx: 0,
                leds_count: 2,
                matrix: None,
                flags: 1,
            }],
            flags: 0,
            active_mode: -1,
            modes: vec![],
            display_name: "Matrix Display".into(),
        };
        let mut w = ByteWriter::new();
        zone.serialize(&mut w).unwrap();
        let bytes = w.into_bytes();
        let mut r = ByteReader::new(&bytes);
        let parsed = ZoneData::parse(&mut r).unwrap();
        assert!(r.is_empty());
        assert_eq!(zone, parsed);
    }

    #[test]
    fn zone_type_roundtrip() {
        for (raw, expected) in [
            (0i32, ZoneType::Single),
            (1, ZoneType::Linear),
            (2, ZoneType::Matrix),
            (3, ZoneType::LinearLoop),
            (4, ZoneType::MatrixLoopX),
            (5, ZoneType::MatrixLoopY),
            (6, ZoneType::Segmented),
            (99, ZoneType::Other(99)),
        ] {
            assert_eq!(ZoneType::from_raw(raw), expected);
            assert_eq!(expected.as_raw(), raw);
        }
    }

    #[test]
    fn matrix_wire_size_rejects_overflow() {
        // u16 prefix holds 8 + 4*n, so at most (65535 - 8) / 4 = 16381 entries.
        let map = MatrixMap {
            height: 0,
            width: 0,
            positions: vec![0; 16_383],
        };
        assert!(matches!(
            map.wire_size().unwrap_err(),
            ProtocolError::TooManyItems { .. }
        ));
    }

    #[test]
    fn matrix_validate_checks_dimensions() {
        let map = MatrixMap {
            height: 2,
            width: 2,
            positions: vec![0, 1, 2], // only 3 of 4
        };
        assert!(matches!(
            map.validate().unwrap_err(),
            ProtocolError::MatrixMapSizeMismatch { .. }
        ));
    }

    #[test]
    fn matrix_parse_body_rejects_short_len() {
        // len < 8 would make the parser eat neighbouring fields.
        let bytes = [0u8; 32];
        let mut r = ByteReader::new(&bytes);
        assert!(matches!(
            MatrixMap::parse_body(&mut r, 4).unwrap_err(),
            ProtocolError::InvalidMatrixMap(4)
        ));
        // len not 4-aligned after the 8-byte header.
        let mut r = ByteReader::new(&bytes);
        assert!(matches!(
            MatrixMap::parse_body(&mut r, 9).unwrap_err(),
            ProtocolError::InvalidMatrixMap(9)
        ));
    }
}
