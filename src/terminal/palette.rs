//! Terminal color palette and ANSI / 256-color / TrueColor resolution.

use alacritty_terminal::term::color::Colors as TermColors;
use alacritty_terminal::vte::ansi::{Color as AnsiColor, NamedColor, Rgb};
use cpui::Color;

/// A Tabby-inspired dark terminal color scheme.
#[derive(Debug, Clone)]
pub struct TerminalPalette {
    pub foreground: Color,
    pub background: Color,
    pub cursor: Color,
    pub cursor_text: Color,
    pub selection_bg: Color,
    pub ansi: [Color; 16],
}

impl Default for TerminalPalette {
    fn default() -> Self {
        // Clean dark scheme inspired by Tabby / One Dark / Catppuccin Mocha.
        Self {
            foreground: Color::hex(0xdce0e8),
            background: Color::hex(0x14171f),
            cursor: Color::hex(0x61afef),
            cursor_text: Color::hex(0x14171f),
            selection_bg: Color::hex(0x61afef).alpha(0.32),
            ansi: [
                // Normal 0..7
                Color::hex(0x1e222a), // Black
                Color::hex(0xe06c75), // Red
                Color::hex(0x98c379), // Green
                Color::hex(0xe5c07b), // Yellow
                Color::hex(0x61afef), // Blue
                Color::hex(0xc678dd), // Magenta
                Color::hex(0x56b6c2), // Cyan
                Color::hex(0xabb2bf), // White
                // Bright 8..15
                Color::hex(0x5c6370), // BrightBlack
                Color::hex(0xf48771), // BrightRed
                Color::hex(0xb5e890), // BrightGreen
                Color::hex(0xf2d08b), // BrightYellow
                Color::hex(0x7cc4ff), // BrightBlue
                Color::hex(0xd998f0), // BrightMagenta
                Color::hex(0x73d8e5), // BrightCyan
                Color::hex(0xf0f4f8), // BrightWhite
            ],
        }
    }
}

impl TerminalPalette {
    /// Resolve an `alacritty_terminal` color against the dynamic OSC color table
    /// and this static palette.
    pub fn resolve(&self, color: AnsiColor, overrides: &TermColors) -> Color {
        match color {
            AnsiColor::Spec(rgb) => rgb_to_cpui(rgb),
            AnsiColor::Indexed(idx) => {
                if let Some(rgb) = overrides[idx as usize] {
                    return rgb_to_cpui(rgb);
                }
                self.indexed(idx)
            }
            AnsiColor::Named(named) => {
                if let Some(rgb) = overrides[named] {
                    return rgb_to_cpui(rgb);
                }
                self.named(named)
            }
        }
    }

    pub fn named(&self, named: NamedColor) -> Color {
        match named {
            NamedColor::Black => self.ansi[0],
            NamedColor::Red => self.ansi[1],
            NamedColor::Green => self.ansi[2],
            NamedColor::Yellow => self.ansi[3],
            NamedColor::Blue => self.ansi[4],
            NamedColor::Magenta => self.ansi[5],
            NamedColor::Cyan => self.ansi[6],
            NamedColor::White => self.ansi[7],
            NamedColor::BrightBlack => self.ansi[8],
            NamedColor::BrightRed => self.ansi[9],
            NamedColor::BrightGreen => self.ansi[10],
            NamedColor::BrightYellow => self.ansi[11],
            NamedColor::BrightBlue => self.ansi[12],
            NamedColor::BrightMagenta => self.ansi[13],
            NamedColor::BrightCyan => self.ansi[14],
            NamedColor::BrightWhite => self.ansi[15],
            NamedColor::Foreground => self.foreground,
            NamedColor::Background => self.background,
            NamedColor::Cursor => self.cursor,
            NamedColor::BrightForeground => self.ansi[15],
            NamedColor::DimForeground => dim_color(self.foreground),
            NamedColor::DimBlack => dim_color(self.ansi[0]),
            NamedColor::DimRed => dim_color(self.ansi[1]),
            NamedColor::DimGreen => dim_color(self.ansi[2]),
            NamedColor::DimYellow => dim_color(self.ansi[3]),
            NamedColor::DimBlue => dim_color(self.ansi[4]),
            NamedColor::DimMagenta => dim_color(self.ansi[5]),
            NamedColor::DimCyan => dim_color(self.ansi[6]),
            NamedColor::DimWhite => dim_color(self.ansi[7]),
        }
    }

    pub fn indexed(&self, idx: u8) -> Color {
        match idx {
            0..=15 => self.ansi[idx as usize],
            16..=231 => {
                let v = idx - 16;
                let r = cube_channel(v / 36);
                let g = cube_channel((v / 6) % 6);
                let b = cube_channel(v % 6);
                color_rgb(r, g, b)
            }
            232..=255 => {
                let gray = 8 + (idx - 232) * 10;
                color_rgb(gray, gray, gray)
            }
        }
    }
}

#[inline]
const fn color_rgb(r: u8, g: u8, b: u8) -> Color {
    Color {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a: 1.0,
    }
}

#[inline]
fn rgb_to_cpui(rgb: Rgb) -> Color {
    color_rgb(rgb.r, rgb.g, rgb.b)
}

#[inline]
fn cube_channel(level: u8) -> u8 {
    if level == 0 { 0 } else { 55 + level * 40 }
}

/// Dim a color by ~33% for SGR dim (faint) text.
#[inline]
pub fn dim_color(c: Color) -> Color {
    Color {
        r: c.r * 0.66,
        g: c.g * 0.66,
        b: c.b * 0.66,
        a: c.a,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_256_cube_and_grayscale() {
        let palette = TerminalPalette::default();
        // Index 16 is (0, 0, 0)
        assert_eq!(palette.indexed(16), color_rgb(0, 0, 0));
        // Index 196 is pure red in the 6x6x6 cube: 16 + 5*36 = 196
        assert_eq!(palette.indexed(196), color_rgb(255, 0, 0));
        // Index 232 is dark gray 8
        assert_eq!(palette.indexed(232), color_rgb(8, 8, 8));
        // Index 255 is bright gray 238
        assert_eq!(palette.indexed(255), color_rgb(238, 238, 238));
    }
}
