//! Colours, type and shadows from the design's tokens.

use crate::library::db::Tint;
use rune::{Color, Family, Shadow, TextStyle, oklch, oklcha};

pub const RADIUS_COVER: f32 = 2.0;
pub const RADIUS_CONTROL: f32 = 6.0;
pub const RADIUS_SHEET: f32 = 12.0;

/// The colours of one surface: the library's white wall, or one of the reader's four papers.
#[derive(Clone, Copy, PartialEq, Hash)]
pub struct Palette {
    pub wall: Color,
    pub ink: Color,
    pub label: Color,
    pub plinth: Color,
    pub hairline: Color,
    pub leader: Color,
    /// A floating panel, and the track and chosen segment of a segmented control on it.
    pub panel: Color,
    pub track: Color,
    pub segment: Color,
    pub dark: bool,
}

pub fn ribbon() -> Color {
    oklch(0.6, 0.21, 31.0)
}

/// The colours of a highlight: the band of a marker, and the stronger colour of a line under
/// or through the text. The bands are the mild palette of highlighte.rs, and the lines are
/// its stronger inks, which a thin line needs.
pub fn tint(tint: Tint) -> (Color, Color) {
    let (band, line) = match tint {
        Tint::Yellow => (0xF5E6A8, 0xF5C842),
        Tint::Green => (0xBFE0B2, 0x54C45F),
        Tint::Blue => (0xAACFE0, 0x3B7CF5),
        Tint::Pink => (0xEEC2CF, 0xFF6FAE),
        Tint::Orange => (0xF0CDB0, 0xFF8A3D),
        Tint::Purple => (0xCDC1E0, 0xA855F7),
    };
    (rgb(band), rgb(line))
}

fn black(alpha: f32) -> Color {
    oklcha(0.0, 0.0, 0.0, alpha)
}

fn white(alpha: f32) -> Color {
    oklcha(1.0, 0.0, 0.0, alpha)
}

pub fn rgb(hex: u32) -> Color {
    let channel = |shift: u32| rune::color::srgb_decode(((hex >> shift) & 0xFF) as f32 / 255.0);
    Color { r: channel(16), g: channel(8), b: channel(0), a: 1.0 }
}

impl Palette {
    pub fn day() -> Palette {
        Palette {
            wall: oklch(1.0, 0.0, 0.0),
            ink: oklch(0.2, 0.004, 60.0),
            label: oklch(0.46, 0.004, 60.0),
            plinth: oklch(0.962, 0.003, 80.0),
            hairline: oklch(0.93, 0.002, 80.0),
            leader: oklch(0.86, 0.003, 80.0),
            panel: oklch(1.0, 0.0, 0.0),
            track: oklch(0.962, 0.003, 80.0),
            segment: oklch(1.0, 0.0, 0.0),
            dark: false,
        }
    }

    pub fn paper() -> Palette {
        let ink = rgb(0x2B2620);
        Palette { wall: rgb(0xF3EDE0), ink, label: rgb(0x6B6257), plinth: rgb(0xE9E2D3), hairline: rgb(0xDDD5C4), leader: rgb(0xC4BBA8), panel: rgb(0xFBF7EE), track: rgb(0xE9E2D3), segment: rgb(0xFBF7EE), dark: false }
    }

    pub fn dusk() -> Palette {
        Palette { wall: rgb(0x2A2D33), ink: rgb(0xD5D7DB), label: rgb(0x9DA1A8), plinth: rgb(0x363A41), hairline: rgb(0x3D4149), leader: rgb(0x555A63), panel: rgb(0x22252A), track: rgb(0x1C1E22), segment: rgb(0x42464E), dark: true }
    }

    pub fn night() -> Palette {
        Palette {
            wall: oklch(0.0, 0.0, 0.0),
            ink: oklch(0.92, 0.0, 0.0),
            label: oklch(0.72, 0.0, 0.0),
            plinth: rgb(0x1F1F1F),
            hairline: oklch(0.27, 0.0, 0.0),
            leader: oklch(0.4, 0.0, 0.0),
            panel: rgb(0x0F0F0F),
            track: rgb(0x161616),
            segment: rgb(0x333333),
            dark: true,
        }
    }

    /// The wash under a row or a quiet button while the pointer is on it.
    pub fn hover(&self) -> Color {
        if self.dark { white(0.08) } else { black(0.05) }
    }

    pub fn field_edge(&self) -> Color {
        if self.dark { white(0.14) } else { black(0.14) }
    }

    pub fn selection(&self) -> Color {
        if self.dark { white(0.22) } else { black(0.13) }
    }
}

/// Literata at a size, weight and line height, all in points.
pub fn face(size: f32, weight: f32, line: f32) -> TextStyle {
    TextStyle { line_height: line, ..TextStyle::new(size, weight) }
}

pub fn italic(size: f32, line: f32) -> TextStyle {
    face(size, 400.0, line).italic()
}

/// Figures of one width, so a column of numbers lines up.
pub fn tabular(style: TextStyle) -> TextStyle {
    TextStyle { features: "'tnum' 1", ..style }
}

pub fn old_style(style: TextStyle) -> TextStyle {
    TextStyle { features: "'onum' 1", ..style }
}

/// The font's own small capitals for every letter, with figures of their height.
pub fn small_caps(style: TextStyle) -> TextStyle {
    TextStyle { features: "'smcp' 1, 'c2sc' 1, 'onum' 1", ..style }
}

pub fn tracked(style: TextStyle, em: f32) -> TextStyle {
    TextStyle { tracking: style.size * em, ..style }
}

pub fn family(style: TextStyle, name: &'static str) -> TextStyle {
    style.family(Family::Named(name))
}

fn shadow(y: f32, blur: f32, spread: f32, alpha: f32) -> Shadow {
    Shadow { x: 0.0, y, blur, spread, color: black(alpha), inset: false }
}

pub fn ring(width: f32, color: Color) -> Shadow {
    Shadow { x: 0.0, y: 0.0, blur: 0.0, spread: width, color, inset: false }
}

pub fn inner_edge(color: Color) -> Shadow {
    Shadow { x: 0.0, y: 0.0, blur: 0.0, spread: 1.0, color, inset: true }
}

/// The shadow stack of a raised white button, at rest and under the pointer.
pub fn raised(hover: bool) -> [Shadow; 3] {
    if hover {
        [shadow(0.0, 0.0, 1.0, 0.10), shadow(1.0, 3.0, 0.0, 0.08), shadow(4.0, 10.0, -4.0, 0.14)]
    } else {
        [shadow(0.0, 0.0, 1.0, 0.07), shadow(1.0, 2.0, 0.0, 0.05), shadow(3.0, 8.0, -4.0, 0.08)]
    }
}

/// The shadow of a book that stands on the wall: where it touches, the light near it and the
/// light of the room. Under the pointer the book comes forward.
pub fn cover_shadow(hover: bool) -> [Shadow; 3] {
    if hover {
        [shadow(2.0, 3.0, 0.0, 0.12), shadow(8.0, 14.0, -3.0, 0.14), shadow(20.0, 30.0, -12.0, 0.30)]
    } else {
        [shadow(1.0, 2.0, 0.0, 0.10), shadow(4.0, 8.0, -2.0, 0.10), shadow(12.0, 20.0, -10.0, 0.26)]
    }
}

/// The shadow under a dark floating bar: the selection menu and the bulk actions.
pub fn floating() -> [Shadow; 2] {
    [shadow(2.0, 6.0, 0.0, 0.12), shadow(14.0, 32.0, -10.0, 0.30)]
}

/// The shadow of a dialog, which stands well off the dimmed window.
pub fn sheet() -> [Shadow; 3] {
    [shadow(0.0, 0.0, 1.0, 0.06), shadow(8.0, 20.0, -6.0, 0.14), shadow(32.0, 64.0, -16.0, 0.28)]
}

/// The edge and the shadow of the library's page on the desk.
pub fn page() -> [Shadow; 3] {
    [shadow(0.0, 0.0, 1.0, 0.06), shadow(1.0, 2.0, 0.0, 0.04), shadow(4.0, 12.0, -4.0, 0.06)]
}

pub fn scrim() -> Color {
    black(0.3)
}

pub fn cover_edge() -> Shadow {
    inner_edge(black(0.10))
}

/// The light on the hinge of a cover: a crease near the spine, and the board that rises after it.
pub fn spine() -> [(f32, Color); 4] {
    [(0.0, black(0.10)), (0.3, white(0.16)), (0.55, black(0.07)), (1.0, black(0.0))]
}

pub fn check_edge() -> Shadow {
    inner_edge(black(0.30))
}

pub fn panel_ring() -> Shadow {
    ring(1.0, white(0.10))
}
