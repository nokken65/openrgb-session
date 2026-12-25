//! Zone descriptor and nested types.

use crate::error::ProtocolError;
use crate::protocol::{ByteReader, ByteWriter};

use super::mode::ModeData;

/// Physical layout of a zone.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum ZoneType {
    Single,
    Linear,
    Matrix,
    LinearLoop,
    MatrixLoopX,
    MatrixLoopY,
    Segmented,
    Other(i32),
}

impl ZoneType {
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
    pub height: u32,
    pub width: u32,
    pub positions: Vec<u32>,
}

impl MatrixMap {
    /// Wire size in bytes: 8 (height+width) + 4 * H * W.
    pub fn wire_size(&self) -> u16 {
        (8 + 4 * self.positions.len()) as u16
    }

    /// Read matrix map from `r` — assumes `matrix_len` was already read and
    /// was `> 0`.
    fn parse_body(r: &mut ByteReader<'_>, matrix_len: u16) -> Result<Self, ProtocolError> {
        let height = r.read_u32()?;
        let width = r.read_u32()?;
        let expected_entries = matrix_len.saturating_sub(8) as usize / 4;
        let mut positions = Vec::with_capacity(expected_entries);
        for _ in 0..expected_entries {
            positions.push(r.read_u32()?);
        }
        Ok(Self {
            height,
            width,
            positions,
        })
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
    pub name: String,
    pub segment_type: i32,
    pub start_idx: u32,
    pub leds_count: u32,
    pub matrix: Option<MatrixMap>,
    pub flags: u32,
}

impl ZoneSegment {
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

    pub fn serialize(&self, w: &mut ByteWriter) -> Result<(), ProtocolError> {
        w.write_string(&self.name)?;
        w.write_i32(self.segment_type);
        w.write_u32(self.start_idx);
        w.write_u32(self.leds_count);
        match &self.matrix {
            Some(m) => {
                w.write_u16(m.wire_size());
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
    pub name: String,
    pub zone_type: ZoneType,
    pub leds_min: u32,
    pub leds_max: u32,
    pub leds_count: u32,
    pub matrix: Option<MatrixMap>,
    pub segments: Vec<ZoneSegment>,
    pub flags: u32,
    pub active_mode: i32,
    pub modes: Vec<ModeData>,
    pub display_name: String,
}

impl ZoneData {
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
        let mut segments = Vec::with_capacity(num_segments);
        for _ in 0..num_segments {
            segments.push(ZoneSegment::parse(r)?);
        }

        let flags = r.read_u32()?;
        let active_mode = r.read_i32()?;

        let num_modes = r.read_u16()? as usize;
        let mut modes = Vec::with_capacity(num_modes);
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

    pub fn serialize(&self, w: &mut ByteWriter) -> Result<(), ProtocolError> {
        w.write_string(&self.name)?;
        w.write_i32(self.zone_type.as_raw());
        w.write_u32(self.leds_min);
        w.write_u32(self.leds_max);
        w.write_u32(self.leds_count);

        match &self.matrix {
            Some(m) => {
                w.write_u16(m.wire_size());
                m.serialize_body(w);
            }
            None => w.write_u16(0),
        }

        w.write_u16(self.segments.len() as u16);
        for s in &self.segments {
            s.serialize(w)?;
        }

        w.write_u32(self.flags);
        w.write_i32(self.active_mode);
        w.write_u16(self.modes.len() as u16);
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
    use crate::protocol::Color;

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
        // Reference unused Color import
        let _ = Color::new(0, 0, 0);
    }
}
