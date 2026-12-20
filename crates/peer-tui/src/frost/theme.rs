use ratatui::{buffer::Buffer, style::Color};

use crate::{DARK_PALETTE, LIGHT_PALETTE, ThemeScheme, TuiPalette};

const fn rgb(value: u32) -> Color {
    Color::Rgb((value >> 16) as u8, (value >> 8) as u8, value as u8)
}

const OBSIDIAN: [Color; 15] = [
    rgb(0x141417),
    rgb(0x19191D),
    rgb(0x202026),
    rgb(0x252018),
    rgb(0x2A2A33),
    rgb(0x4E5A72),
    rgb(0x7D5E29),
    rgb(0xECEEF2),
    rgb(0x9EA3B0),
    rgb(0x838796),
    rgb(0xE5B567),
    rgb(0x7AA2F7),
    rgb(0x6FCF97),
    rgb(0xF07178),
    rgb(0x8C919E),
];
const PAPER: [Color; 15] = [
    rgb(0xF5F5F7),
    rgb(0xFFFFFF),
    rgb(0xEFEFF3),
    rgb(0xFCF6EA),
    rgb(0xDFDFE7),
    rgb(0x5570A8),
    rgb(0xD6A44A),
    rgb(0x17171B),
    rgb(0x555865),
    rgb(0x686C7A),
    rgb(0x9A6208),
    rgb(0x2C5CC5),
    rgb(0x1E7A48),
    rgb(0xC43642),
    rgb(0x555865),
];
const OBSIDIAN_ANSI: [u8; 15] = [
    233, 234, 235, 235, 236, 60, 136, 255, 247, 242, 179, 111, 78, 204, 245,
];
const PAPER_ANSI: [u8; 15] = [
    255, 231, 255, 230, 254, 61, 179, 233, 240, 245, 94, 26, 29, 161, 240,
];

const fn frost(tokens: [Color; 15], base: TuiPalette) -> TuiPalette {
    let [
        canvas,
        panel,
        elevated,
        _,
        border,
        focus,
        _,
        primary,
        secondary,
        muted,
        amber,
        info,
        success,
        danger,
        slate,
    ] = tokens;
    TuiPalette {
        background: canvas,
        panel,
        panel_raised: elevated,
        user_panel: elevated,
        selection: elevated,
        input_bg: elevated,
        input_fg: primary,
        input_placeholder: muted,
        border,
        border_focus: focus,
        text: primary,
        text_soft: secondary,
        muted,
        subtle: slate,
        accent: info,
        accent_soft: info,
        link: info,
        user: info,
        info,
        success,
        warning: amber,
        danger,
        tool: success,
        tool_failed: danger,
        tool_running: info,
        tool_cancelled: slate,
        tool_detail: muted,
        code: primary,
        code_bg: elevated,
        diff_add: success,
        diff_delete: danger,
        diff_hunk: info,
        diff_meta: slate,
        ..base
    }
}

static DARK: TuiPalette = frost(OBSIDIAN, DARK_PALETTE);
static LIGHT: TuiPalette = frost(PAPER, LIGHT_PALETTE);

pub fn frost_palette(scheme: ThemeScheme) -> &'static TuiPalette {
    match scheme {
        ThemeScheme::Dark => &DARK,
        ThemeScheme::Light => &LIGHT,
    }
}

pub(super) fn amber_surface(palette: &TuiPalette) -> (Color, Color) {
    let tokens = if palette.background == PAPER[0] {
        PAPER
    } else {
        OBSIDIAN
    };
    (tokens[3], tokens[6])
}

pub fn terminal_supports_truecolor(colorterm: Option<&str>) -> bool {
    colorterm.is_some_and(|value| {
        value.eq_ignore_ascii_case("truecolor") || value.eq_ignore_ascii_case("24bit")
    })
}

pub fn frost_ansi(buffer: &mut Buffer, scheme: ThemeScheme) {
    let (tokens, indices) = match scheme {
        ThemeScheme::Dark => (OBSIDIAN, OBSIDIAN_ANSI),
        ThemeScheme::Light => (PAPER, PAPER_ANSI),
    };
    let color = |color| {
        if let Some(index) = tokens.iter().position(|token| *token == color) {
            return Color::Indexed(indices[index]);
        }
        if let Color::Rgb(r, g, b) = color {
            let level = |part: u8| ((u16::from(part) * 5 + 127) / 255) as u8;
            return Color::Indexed(16 + 36 * level(r) + 6 * level(g) + level(b));
        }
        color
    };
    for cell in &mut buffer.content {
        cell.fg = color(cell.fg);
        cell.bg = color(cell.bg);
    }
}

#[cfg(test)]
mod contrast_tests {
    use super::*;

    fn luminance(color: Color) -> f64 {
        let Color::Rgb(r, g, b) = color else {
            panic!("expected a truecolor palette entry");
        };
        [r, g, b]
            .into_iter()
            .zip([0.2126, 0.7152, 0.0722])
            .map(|(value, weight)| {
                let channel = f64::from(value) / 255.0;
                let linear = if channel <= 0.04045 {
                    channel / 12.92
                } else {
                    ((channel + 0.055) / 1.055).powf(2.4)
                };
                linear * weight
            })
            .sum()
    }

    #[test]
    fn muted_truecolor_text_has_four_point_five_to_one_on_both_canvases() {
        for theme in [ThemeScheme::Dark, ThemeScheme::Light] {
            let palette = frost_palette(theme);
            let text = luminance(palette.muted);
            let canvas = luminance(palette.background);
            let contrast = (text.max(canvas) + 0.05) / (text.min(canvas) + 0.05);
            assert!(contrast >= 4.5, "{theme:?}: {contrast:.2}:1");
        }
    }
}
