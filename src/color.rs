// SPDX-License-Identifier: GPL-3.0-or-later
//! Small RGB/HSV color type used by the theme and the color wheel.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgb {
    pub r: f64,
    pub g: f64,
    pub b: f64,
}

impl Rgb {
    pub const fn new(r: f64, g: f64, b: f64) -> Self {
        Self { r, g, b }
    }

    /// Parses `#rgb`, `#rrggbb` (the `#` is optional).
    pub fn from_hex(s: &str) -> Option<Self> {
        let s = s.trim().trim_start_matches('#');
        let expanded: String = match s.len() {
            3 => s.chars().flat_map(|c| [c, c]).collect(),
            6 => s.to_string(),
            _ => return None,
        };
        let channel = |i: usize| u8::from_str_radix(&expanded[i..i + 2], 16).ok();
        Some(Self::new(
            channel(0)? as f64 / 255.0,
            channel(2)? as f64 / 255.0,
            channel(4)? as f64 / 255.0,
        ))
    }

    pub fn to_hex(self) -> String {
        let c = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        format!("#{:02x}{:02x}{:02x}", c(self.r), c(self.g), c(self.b))
    }

    /// CSS `rgba()` string with the given alpha.
    pub fn css(self, alpha: f64) -> String {
        let c = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        format!("rgba({},{},{},{:.3})", c(self.r), c(self.g), c(self.b), alpha)
    }

    /// Linear blend: `t = 0` is `self`, `t = 1` is `other`.
    pub fn mix(self, other: Rgb, t: f64) -> Rgb {
        Rgb::new(
            self.r + (other.r - self.r) * t,
            self.g + (other.g - self.g) * t,
            self.b + (other.b - self.b) * t,
        )
    }

    /// Relative luminance (WCAG).
    pub fn luminance(self) -> f64 {
        let lin = |c: f64| {
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(self.r) + 0.7152 * lin(self.g) + 0.0722 * lin(self.b)
    }

    /// Black or white, whichever reads better on top of this color.
    pub fn contrast_fg(self) -> Rgb {
        if self.luminance() > 0.4 {
            Rgb::new(0.07, 0.07, 0.09)
        } else {
            Rgb::new(1.0, 1.0, 1.0)
        }
    }

    /// Returns (hue in degrees 0..360, saturation 0..1, value 0..1).
    pub fn to_hsv(self) -> (f64, f64, f64) {
        let max = self.r.max(self.g).max(self.b);
        let min = self.r.min(self.g).min(self.b);
        let d = max - min;
        let h = if d == 0.0 {
            0.0
        } else if max == self.r {
            60.0 * (((self.g - self.b) / d).rem_euclid(6.0))
        } else if max == self.g {
            60.0 * ((self.b - self.r) / d + 2.0)
        } else {
            60.0 * ((self.r - self.g) / d + 4.0)
        };
        let s = if max == 0.0 { 0.0 } else { d / max };
        (h, s, max)
    }

    pub fn from_hsv(h: f64, s: f64, v: f64) -> Rgb {
        let h = h.rem_euclid(360.0) / 60.0;
        let c = v * s;
        let x = c * (1.0 - (h % 2.0 - 1.0).abs());
        let (r, g, b) = match h as u32 {
            0 => (c, x, 0.0),
            1 => (x, c, 0.0),
            2 => (0.0, c, x),
            3 => (0.0, x, c),
            4 => (x, 0.0, c),
            _ => (c, 0.0, x),
        };
        let m = v - c;
        Rgb::new(r + m, g + m, b + m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_roundtrip() {
        for hex in ["#000000", "#ffffff", "#7aa2f7", "#1e1f26"] {
            assert_eq!(Rgb::from_hex(hex).unwrap().to_hex(), hex);
        }
        assert_eq!(Rgb::from_hex("fff").unwrap().to_hex(), "#ffffff");
        assert!(Rgb::from_hex("#12345").is_none());
        assert!(Rgb::from_hex("#gggggg").is_none());
    }

    #[test]
    fn hsv_roundtrip() {
        for hex in ["#7aa2f7", "#ff0000", "#00ff00", "#0000ff", "#808080", "#e0af68"] {
            let c = Rgb::from_hex(hex).unwrap();
            let (h, s, v) = c.to_hsv();
            assert_eq!(Rgb::from_hsv(h, s, v).to_hex(), hex);
        }
    }
}
