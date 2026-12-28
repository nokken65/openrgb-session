//! `Color` definition and convenience methods: HSV conversion,
//! interpolation, hex format, named constants.
//!
//! # Non-finite input policy
//!
//! Each floating-point entry point sanitizes NaN/±inf explicitly before
//! arithmetic, so no method can panic or produce garbage from non-finite
//! input. The policies differ per method by design (a "neutral" value per
//! method's meaning):
//!
//! | Method                 | Non-finite input      | Result                     |
//! |------------------------|-----------------------|----------------------------|
//! | [`Color::from_hsv`]    | any of h/s/v non-finite | [`Color::BLACK`]          |
//! | [`Color::lerp`]        | `t` non-finite         | `self` (t = 0 endpoint)    |
//! | [`Color::scale`]       | NaN / −inf             | black (factor → 0.0)       |
//! | [`Color::scale`]       | +inf                   | unchanged (factor → 1.0)   |
//! | [`Color::gradient`]    | via [`Color::lerp`]    | endpoint interpolation     |

/// An RGB color.
///
/// On the wire, colors are 4 bytes: `[r, g, b, 0]`. The trailing zero is
/// padding OpenRGB includes for historical reasons (aligned to u32).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Color {
    /// Red channel (0–255).
    pub r: u8,
    /// Green channel (0–255).
    pub g: u8,
    /// Blue channel (0–255).
    pub b: u8,
}

impl Color {
    /// Create a color from 8-bit RGB channels.
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    // ── Named constants ────────────────────────────────────────────────

    /// `(0, 0, 0)`.
    pub const BLACK: Color = Color::new(0, 0, 0);
    /// `(255, 255, 255)`.
    pub const WHITE: Color = Color::new(255, 255, 255);
    /// `(255, 0, 0)`.
    pub const RED: Color = Color::new(255, 0, 0);
    /// `(0, 255, 0)`.
    pub const GREEN: Color = Color::new(0, 255, 0);
    /// `(0, 0, 255)`.
    pub const BLUE: Color = Color::new(0, 0, 255);
    /// `(255, 255, 0)`.
    pub const YELLOW: Color = Color::new(255, 255, 0);
    /// `(0, 255, 255)`.
    pub const CYAN: Color = Color::new(0, 255, 255);
    /// `(255, 0, 255)`.
    pub const MAGENTA: Color = Color::new(255, 0, 255);
    /// `(255, 128, 0)`.
    pub const ORANGE: Color = Color::new(255, 128, 0);

    // ── HSV ────────────────────────────────────────────────────────────

    /// Convert from HSV.
    ///
    /// - `h` — hue in degrees `[0, 360)` (wraps on overflow)
    /// - `s` — saturation in `[0, 1]`
    /// - `v` — value (brightness) in `[0, 1]`
    ///
    /// # Precision
    ///
    /// The hue is reduced modulo 360 in `f64`, so even huge values (e.g.
    /// `1e10`) land in the correct sector — the reduction is exact for
    /// any finite `f32` input (audit v3 §4.3).
    ///
    /// # Non-finite behavior
    ///
    /// Any non-finite input (NaN or ±inf) yields `Color::BLACK`: the
    /// inputs are sanitized explicitly before the hue/clamp arithmetic,
    /// so `from_hsv(NaN, ..)` and `from_hsv(f32::INFINITY, ..)` never
    /// panic, wrap, or produce garbage.
    pub fn from_hsv(h: f32, s: f32, v: f32) -> Self {
        // Sanitize non-finite inputs explicitly. Without
        // this, a NaN hue propagated through rem_euclid/clamp and the
        // saturating `hp as u32` cast landed in sector 0 with c = NaN →
        // RED-ish output, contradicting the documented BLACK behavior.
        if !(h.is_finite() && s.is_finite() && v.is_finite()) {
            return Color::BLACK;
        }
        // Reduce the hue in `f64`: an `f32` carries ~7 significant digits,
        // so a huge value (e.g. `1e10`) quantizes to tens of degrees under
        // `f32` arithmetic (audit v3 §4.3). `f64` has ~15–16 digits — the
        // reduction is exact for any finite `f32` input.
        let h = (f64::from(h)).rem_euclid(360.0) as f32;
        let s = s.clamp(0.0, 1.0);
        let v = v.clamp(0.0, 1.0);

        let c = v * s;
        let hp = h / 60.0;
        let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
        let (r1, g1, b1) = match hp as u32 {
            0 => (c, x, 0.0),
            1 => (x, c, 0.0),
            2 => (0.0, c, x),
            3 => (0.0, x, c),
            4 => (x, 0.0, c),
            _ => (c, 0.0, x),
        };
        let m = v - c;
        let to_u8 = |f: f32| -> u8 { (f * 255.0).round().clamp(0.0, 255.0) as u8 };
        Color::new(to_u8(r1 + m), to_u8(g1 + m), to_u8(b1 + m))
    }

    /// Convert to HSV.
    ///
    /// Returns `(hue_degrees, saturation, value)` with
    /// `h ∈ [0, 360)`, `s ∈ [0, 1]`, `v ∈ [0, 1]`.
    pub fn to_hsv(self) -> (f32, f32, f32) {
        let r = self.r as f32 / 255.0;
        let g = self.g as f32 / 255.0;
        let b = self.b as f32 / 255.0;

        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let delta = max - min;

        let h = if delta == 0.0 {
            0.0
        } else if max == r {
            60.0 * (((g - b) / delta) % 6.0)
        } else if max == g {
            60.0 * ((b - r) / delta + 2.0)
        } else {
            60.0 * ((r - g) / delta + 4.0)
        };
        let h = if h < 0.0 { h + 360.0 } else { h };

        let s = if max == 0.0 { 0.0 } else { delta / max };
        (h, s, max)
    }

    // ── Interpolation ──────────────────────────────────────────────────

    /// Linear interpolation: `self` at `t = 0`, `other` at `t = 1`.
    ///
    /// `t` is clamped to `[0, 1]`. A NaN `t` yields `self` (sanitized
    /// explicitly — `f32::clamp` returns NaN for NaN,
    /// which previously flowed into the saturating casts and produced
    /// BLACK instead of the documented `self`).
    pub fn lerp(self, other: Color, t: f32) -> Color {
        if !t.is_finite() {
            return self;
        }
        let t = t.clamp(0.0, 1.0);
        let l = |a: u8, b: u8| -> u8 {
            (a as f32 + (b as f32 - a as f32) * t)
                .round()
                .clamp(0.0, 255.0) as u8
        };
        Color::new(l(self.r, other.r), l(self.g, other.g), l(self.b, other.b))
    }

    /// Generate `count` colors evenly spaced from `start` to `end`
    /// (inclusive of both endpoints).
    ///
    /// - `count == 0` → empty
    /// - `count == 1` → `[start]`
    /// - `count >= 2` → `start` at index 0, `end` at index `count - 1`
    pub fn gradient(start: Color, end: Color, count: usize) -> Vec<Color> {
        if count == 0 {
            return Vec::new();
        }
        if count == 1 {
            return vec![start];
        }
        (0..count)
            .map(|i| {
                let t = i as f32 / (count - 1) as f32;
                start.lerp(end, t)
            })
            .collect()
    }

    /// Scale brightness by `factor` (0.0 = black, 1.0 = unchanged).
    ///
    /// The factor is clamped to `[0, 1]`; non-finite factors are
    /// sanitized first (NaN/−inf → 0.0 = black, +inf → 1.0 = unchanged),
    /// matching the non-finite policy of [`from_hsv`](Self::from_hsv)
    /// and [`lerp`](Self::lerp) (no surprising partial results).
    pub fn scale(self, factor: f32) -> Color {
        let f = if factor.is_nan() || factor == f32::NEG_INFINITY {
            0.0
        } else if factor == f32::INFINITY {
            1.0
        } else {
            factor.clamp(0.0, 1.0)
        };
        let s = |v: u8| -> u8 { (v as f32 * f).round().clamp(0.0, 255.0) as u8 };
        Color::new(s(self.r), s(self.g), s(self.b))
    }

    // ── OpenRGB wire format (`u32 = 0x00BBGGRR`) ───────────────────────

    /// Pack into `RGBColor` (`u32 = 0x00BBGGRR`).
    pub const fn to_u32(self) -> u32 {
        (self.r as u32) | ((self.g as u32) << 8) | ((self.b as u32) << 16)
    }

    /// Unpack from `RGBColor` (`u32 = 0x00BBGGRR`).
    pub const fn from_u32(v: u32) -> Self {
        Color {
            r: (v & 0xFF) as u8,
            g: ((v >> 8) & 0xFF) as u8,
            b: ((v >> 16) & 0xFF) as u8,
        }
    }

    // ── Hex ────────────────────────────────────────────────────────────

    /// Format as `#RRGGBB` (uppercase).
    pub fn to_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    /// Parse `#RRGGBB` / `RRGGBB` or the short `#RGB` / `RGB` form
    /// (case-insensitive).
    ///
    /// Short form expands each nibble to a pair (`#F0A` → `#FF00AA`),
    /// matching the CSS spec.
    ///
    /// Returns `None` if the input isn't 3 or 6 hex digits.
    pub fn from_hex(hex: &str) -> Option<Self> {
        // Strip exactly one optional leading '#'. `trim_start_matches`
        // would also eat "##FF0000", which must be rejected.
        let h = match hex.strip_prefix('#') {
            Some(rest) => rest,
            None => hex,
        };
        if !h.is_ascii() {
            return None;
        }
        match h.len() {
            6 => {
                let r = u8::from_str_radix(&h[0..2], 16).ok()?;
                let g = u8::from_str_radix(&h[2..4], 16).ok()?;
                let b = u8::from_str_radix(&h[4..6], 16).ok()?;
                Some(Color::new(r, g, b))
            }
            3 => {
                let nib = |i: usize| -> Option<u8> {
                    u8::from_str_radix(&h[i..i + 1], 16).ok().map(|v| v * 17)
                };
                Some(Color::new(nib(0)?, nib(1)?, nib(2)?))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_constants() {
        assert_eq!(Color::RED, Color::new(255, 0, 0));
        assert_eq!(Color::BLACK, Color::new(0, 0, 0));
        assert_eq!(Color::WHITE, Color::new(255, 255, 255));
    }

    #[test]
    fn hsv_primary_colors() {
        assert_eq!(Color::from_hsv(0.0, 1.0, 1.0), Color::RED);
        assert_eq!(Color::from_hsv(120.0, 1.0, 1.0), Color::GREEN);
        assert_eq!(Color::from_hsv(240.0, 1.0, 1.0), Color::BLUE);
        assert_eq!(Color::from_hsv(0.0, 0.0, 0.0), Color::BLACK);
        assert_eq!(Color::from_hsv(0.0, 0.0, 1.0), Color::WHITE);
    }

    #[test]
    fn hsv_hue_wraps() {
        assert_eq!(Color::from_hsv(360.0, 1.0, 1.0), Color::RED);
        assert_eq!(Color::from_hsv(480.0, 1.0, 1.0), Color::GREEN);
        assert_eq!(Color::from_hsv(-120.0, 1.0, 1.0), Color::BLUE);
    }

    /// §4.3: huge hues are reduced modulo 360 in `f64` before the sector
    /// arithmetic, so even values like `1e10` land in the right hue
    /// sector. `1e10` is exactly representable in `f32`
    /// (10^10 = 5^10 · 2^10); `1e10 mod 360 = 280`. The roundtrip through
    /// u8 RGB quantizes hue slightly, hence the tolerance.
    #[test]
    fn hsv_huge_hue_precise() {
        for &h in &[1.0e10f32, -1.0e10, 1.0e6, -1.0e6] {
            let expected = (f64::from(h)).rem_euclid(360.0);
            let (got, _, _) = Color::from_hsv(h, 1.0, 1.0).to_hsv();
            let diff = f64::from(got) - expected;
            let diff = diff.rem_euclid(360.0);
            let dist = diff.min(360.0 - diff);
            assert!(dist < 2.0, "hue {got} for h={h}, expected {expected}");
        }
    }

    #[test]
    fn hsv_roundtrip() {
        for &c in &[
            Color::RED,
            Color::GREEN,
            Color::BLUE,
            Color::WHITE,
            Color::BLACK,
        ] {
            let (h, s, v) = c.to_hsv();
            assert_eq!(Color::from_hsv(h, s, v), c, "roundtrip failed for {c:?}");
        }
    }

    #[test]
    fn lerp_endpoints() {
        let a = Color::new(0, 0, 0);
        let b = Color::new(255, 255, 255);
        assert_eq!(a.lerp(b, 0.0), a);
        assert_eq!(a.lerp(b, 1.0), b);
        assert_eq!(a.lerp(b, 0.5), Color::new(128, 128, 128));
    }

    #[test]
    fn lerp_clamps_t() {
        let a = Color::new(100, 0, 0);
        let b = Color::new(200, 0, 0);
        assert_eq!(a.lerp(b, -1.0), a);
        assert_eq!(a.lerp(b, 2.0), b);
    }

    /// NaN/inf inputs must produce the documented
    /// results — from_hsv yields BLACK for any non-finite component,
    /// lerp with a non-finite t yields `self`. Before the fix, a NaN hue
    /// flowed through the saturating casts into sector 0 (RED-ish output)
    /// and a NaN t produced BLACK instead of `self`.
    #[test]
    fn non_finite_inputs_sanitized() {
        let nan = f32::NAN;
        let inf = f32::INFINITY;
        assert_eq!(Color::from_hsv(nan, 1.0, 1.0), Color::BLACK);
        assert_eq!(Color::from_hsv(0.0, nan, 1.0), Color::BLACK);
        assert_eq!(Color::from_hsv(0.0, 1.0, nan), Color::BLACK);
        assert_eq!(Color::from_hsv(inf, 1.0, 1.0), Color::BLACK);
        assert_eq!(Color::from_hsv(0.0, 1.0, -inf), Color::BLACK);

        let a = Color::new(10, 20, 30);
        let b = Color::new(200, 100, 50);
        assert_eq!(a.lerp(b, nan), a);
        assert_eq!(a.lerp(b, inf), a);
        assert_eq!(a.lerp(b, -inf), a);
    }

    #[test]
    fn gradient_basic() {
        let g = Color::gradient(Color::BLACK, Color::WHITE, 3);
        assert_eq!(g.len(), 3);
        assert_eq!(g[0], Color::BLACK);
        assert_eq!(g[1], Color::new(128, 128, 128));
        assert_eq!(g[2], Color::WHITE);
    }

    #[test]
    fn gradient_edge_cases() {
        assert!(Color::gradient(Color::RED, Color::BLUE, 0).is_empty());
        assert_eq!(
            Color::gradient(Color::RED, Color::BLUE, 1),
            vec![Color::RED]
        );
    }

    #[test]
    fn scale_brightness() {
        assert_eq!(Color::new(200, 100, 50).scale(0.5), Color::new(100, 50, 25));
        assert_eq!(Color::new(200, 100, 50).scale(0.0), Color::BLACK);
        // Non-finite factors follow the documented policy:
        // NaN/-inf → black, +inf → unchanged.
        assert_eq!(Color::new(200, 100, 50).scale(f32::NAN), Color::BLACK);
        assert_eq!(
            Color::new(200, 100, 50).scale(f32::NEG_INFINITY),
            Color::BLACK
        );
        assert_eq!(
            Color::new(200, 100, 50).scale(f32::INFINITY),
            Color::new(200, 100, 50)
        );
        assert_eq!(
            Color::new(200, 100, 50).scale(1.0),
            Color::new(200, 100, 50)
        );
    }

    #[test]
    fn u32_roundtrip() {
        for &c in &[
            Color::RED,
            Color::GREEN,
            Color::BLUE,
            Color::new(0x12, 0x34, 0x56),
        ] {
            assert_eq!(Color::from_u32(c.to_u32()), c);
        }
        // Verify wire format: RED = 0x000000FF
        assert_eq!(Color::RED.to_u32(), 0x0000_00FF);
    }

    #[test]
    fn hex_roundtrip() {
        let c = Color::new(0xAB, 0xCD, 0xEF);
        assert_eq!(c.to_hex(), "#ABCDEF");
        assert_eq!(Color::from_hex("#ABCDEF"), Some(c));
        assert_eq!(Color::from_hex("abcdef"), Some(c)); // lowercase, no #
        assert_eq!(Color::from_hex("zzzzzz"), None); // not hex
        assert_eq!(Color::from_hex("#zzz"), None); // short, not hex
        assert_eq!(Color::from_hex("#ab"), None); // neither 3 nor 6
        assert_eq!(Color::from_hex("#abcde"), None); // 5 digits
        assert_eq!(Color::from_hex("##FF0000"), None); // only one # allowed
    }

    #[test]
    fn hex_short_form() {
        // #RGB expands each nibble to a pair (CSS convention).
        assert_eq!(Color::from_hex("#F0A"), Some(Color::new(0xFF, 0x00, 0xAA)));
        assert_eq!(Color::from_hex("f0a"), Some(Color::new(0xFF, 0x00, 0xAA)));
        assert_eq!(Color::from_hex("#fff"), Some(Color::WHITE));
        assert_eq!(Color::from_hex("#000"), Some(Color::BLACK));
    }
}
