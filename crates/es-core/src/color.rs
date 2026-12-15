// SPDX-License-Identifier: ISC

use serde::{Deserialize, Serialize};

/// Warm flat paper background tone (no texture).
pub const PAPER_BG: Color = Color::rgb(0xF8, 0xF5, 0xEE);
/// Pure clean digital white background.
pub const WHITE_BG: Color = Color::rgb(0xFF, 0xFF, 0xFF);
/// Soft low-glare muted toned-paper background (readable with both dark and light ink).
pub const MUTED_BG: Color = Color::rgb(0x9A, 0x98, 0x93);

/// Default per-stroke shading step (20% toward black or white).
pub const SHADE_STEP: f32 = 0.20;

/// Shading operation applied by the Darken and Brighten brushes onto filled regions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ShadeMode {
    Darken,
    Brighten,
}

/// RGBA8 color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }

    pub const fn to_u32(self) -> u32 {
        ((self.r as u32) << 24)
            | ((self.g as u32) << 16)
            | ((self.b as u32) << 8)
            | (self.a as u32)
    }

    pub const fn from_u32(v: u32) -> Self {
        Self {
            r: ((v >> 24) & 0xFF) as u8,
            g: ((v >> 16) & 0xFF) as u8,
            b: ((v >> 8) & 0xFF) as u8,
            a: (v & 0xFF) as u8,
        }
    }

    pub fn to_rgba_f32(self) -> [f32; 4] {
        [
            self.r as f32 / 255.0,
            self.g as f32 / 255.0,
            self.b as f32 / 255.0,
            self.a as f32 / 255.0,
        ]
    }

    /// Perceptual brightness in `0.0..=255.0`.
    pub fn luma(self) -> f32 {
        0.299 * self.r as f32 + 0.587 * self.g as f32 + 0.114 * self.b as f32
    }

    /// Returns `true` when this color has low perceptual brightness (useful for
    /// choosing high-contrast grid lines and overlays on dark backgrounds).
    pub fn is_dark(self) -> bool {
        self.luma() < 128.0
    }

    /// Blends RGB channels toward black by `amount` (`0.0..=1.0`), preserving alpha.
    /// Guarantees at least a 1-unit step on non-zero channels when `amount > 0.0`.
    pub fn darken(self, amount: f32) -> Self {
        let t = amount.clamp(0.0, 1.0);
        let step = |c: u8| -> u8 {
            if c == 0 || t <= 0.0 {
                return c;
            }
            let scaled = (c as f32 * (1.0 - t)).round().clamp(0.0, 255.0) as u8;
            scaled.min(c.saturating_sub(1))
        };
        Self {
            r: step(self.r),
            g: step(self.g),
            b: step(self.b),
            a: self.a,
        }
    }

    /// Blends RGB channels toward white by `amount` (`0.0..=1.0`), preserving alpha.
    /// Guarantees at least a 1-unit step on non-255 channels when `amount > 0.0`.
    pub fn brighten(self, amount: f32) -> Self {
        let t = amount.clamp(0.0, 1.0);
        let step = |c: u8| -> u8 {
            if c == 255 || t <= 0.0 {
                return c;
            }
            let scaled = (c as f32 + (255.0 - c as f32) * t)
                .round()
                .clamp(0.0, 255.0) as u8;
            scaled.max(c.saturating_add(1))
        };
        Self {
            r: step(self.r),
            g: step(self.g),
            b: step(self.b),
            a: self.a,
        }
    }

    /// Applies one standard Darken or Brighten brush pass to this color.
    pub fn shaded(self, mode: ShadeMode) -> Self {
        match mode {
            ShadeMode::Darken => self.darken(SHADE_STEP),
            ShadeMode::Brighten => self.brighten(SHADE_STEP),
        }
    }

    pub fn from_rgba_f32(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self {
            r: (r.clamp(0.0, 1.0) * 255.0).round() as u8,
            g: (g.clamp(0.0, 1.0) * 255.0).round() as u8,
            b: (b.clamp(0.0, 1.0) * 255.0).round() as u8,
            a: (a.clamp(0.0, 1.0) * 255.0).round() as u8,
        }
    }

    pub fn to_hex_rgb(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }

    pub fn from_hex(s: &str) -> Option<Self> {
        let hex = s.trim().strip_prefix('#').unwrap_or(s.trim());
        match hex.len() {
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                Some(Self::rgb(r, g, b))
            }
            8 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
                Some(Self::rgba(r, g, b, a))
            }
            _ => None,
        }
    }
}

/// Editable 6-color palette persisted with the document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Palette {
    pub slots: [Color; 6],
}

impl Default for Palette {
    fn default() -> Self {
        Self {
            slots: [
                Color::rgb(0x1E, 0x1E, 0x22), // Charcoal Ink
                Color::rgb(0x63, 0x5E, 0x56), // Warm Graphite
                Color::rgb(0xC8, 0x3E, 0x37), // Crimson Ink
                Color::rgb(0x28, 0x59, 0xA8), // Cobalt Blue
                Color::rgb(0xD4, 0x8F, 0x2A), // Ochre Gold
                Color::rgb(0x2F, 0x6F, 0x4E), // Forest Green
            ],
        }
    }
}

impl Palette {
    pub fn get(&self, slot: usize) -> Color {
        self.slots[slot.min(5)]
    }

    pub fn set(&mut self, slot: usize, color: Color) {
        if slot < 6 {
            self.slots[slot] = color;
        }
    }

    /// Named built-in 6-color schemes a user can apply per document.
    pub fn presets() -> [(&'static str, Palette); 4] {
        [
            ("Ink & Paper", Palette::default()),
            (
                "Blueprint",
                Palette {
                    slots: [
                        Color::rgb(0x16, 0x26, 0x3B), // Deep Navy
                        Color::rgb(0x2B, 0x5C, 0x8F), // Technical Blue
                        Color::rgb(0x4E, 0x8D, 0xC4), // Cyan Ink
                        Color::rgb(0xD9, 0x52, 0x3A), // Drafting Red
                        Color::rgb(0xE0, 0x9F, 0x3E), // Amber Callout
                        Color::rgb(0x6B, 0x7A, 0x8C), // Slate Gray
                    ],
                },
            ),
            (
                "Botanical",
                Palette {
                    slots: [
                        Color::rgb(0x26, 0x23, 0x1F), // Umber Black
                        Color::rgb(0x3B, 0x6E, 0x4C), // Moss Green
                        Color::rgb(0x7B, 0x9E, 0x5B), // Sage Leaf
                        Color::rgb(0xB8, 0x50, 0x42), // Terracotta
                        Color::rgb(0xD9, 0xA0, 0x4E), // Marigold
                        Color::rgb(0x6C, 0x5B, 0x7B), // Plum Ink
                    ],
                },
            ),
            (
                "Monochrome",
                Palette {
                    slots: [
                        Color::rgb(0x14, 0x14, 0x16), // Jet Black
                        Color::rgb(0x3D, 0x3D, 0x42), // Charcoal
                        Color::rgb(0x6E, 0x6E, 0x75), // Mid Gray
                        Color::rgb(0xA4, 0xA4, 0xAC), // Light Graphite
                        Color::rgb(0xC8, 0x3E, 0x37), // Accent Red
                        Color::rgb(0x2A, 0x62, 0xB8), // Accent Blue
                    ],
                },
            ),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_roundtrip_u32_and_hex() {
        let c = Color::rgba(0xC8, 0x3E, 0x37, 0x99);
        assert_eq!(Color::from_u32(c.to_u32()), c);
        assert_eq!(Color::from_hex("#c83e3799"), Some(c));
        assert_eq!(c.to_hex_rgb(), "#c83e37");
    }

    #[test]
    fn darken_and_brighten_preserve_alpha_and_clamp_cleanly() {
        let crimson = Color::rgba(200, 62, 55, 220);
        let darker = crimson.shaded(ShadeMode::Darken);
        let brighter = crimson.shaded(ShadeMode::Brighten);
        assert_eq!(darker.a, 220);
        assert_eq!(brighter.a, 220);
        assert!(darker.luma() < crimson.luma());
        assert!(brighter.luma() > crimson.luma());

        // Extremes stay clamped cleanly; brightening pure black and darkening pure white work.
        let black = Color::rgb(0, 0, 0);
        assert_eq!(black.shaded(ShadeMode::Darken), black);
        assert!(black.shaded(ShadeMode::Brighten).luma() > 0.0);

        let white = Color::rgb(255, 255, 255);
        assert_eq!(white.shaded(ShadeMode::Brighten), white);
        assert!(white.shaded(ShadeMode::Darken).luma() < 255.0);

        // Near-extremes still step monotonically by at least 1.
        assert_eq!(Color::rgb(2, 1, 0).darken(0.05), Color::rgb(1, 0, 0));
        assert_eq!(Color::rgb(253, 254, 255).brighten(0.05), Color::rgb(254, 255, 255));
    }
}
