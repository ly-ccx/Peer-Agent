//! Frost v2 single-source-of-truth semantic design tokens for Paper (light)
//! and Obsidian (dark), matching `apps/desktop/renderer/src/styles/tokens.css`
//! and `apps/desktop/electron/main/native-window-chrome.mjs:11`.

use nsh_core::color::{Hsla, rgb, rgba};

/// Frameless title bar height matching Electron `native-window-chrome.mjs:11`.
pub const TITLE_BAR_HEIGHT: f32 = 48.0;
/// macOS traffic-light origin X matching `native-window-chrome.mjs:11`.
pub const TRAFFIC_LIGHTS_OFFSET_X: f32 = 16.0;
/// macOS traffic-light origin Y matching `native-window-chrome.mjs:11`.
pub const TRAFFIC_LIGHTS_OFFSET_Y: f32 = 18.0;
/// Left inset reserved for macOS traffic lights inside the custom title bar.
pub const TRAFFIC_LIGHTS_CLEARANCE: f32 = 84.0;

/// Concentric radius ladder (`--ui-radius-*` from `tokens.css`).
pub const RADIUS_DETAIL: f32 = 4.0;
pub const RADIUS_SM: f32 = 6.0;
pub const RADIUS_CHIP: f32 = 8.0;
pub const RADIUS_CONTROL: f32 = 10.0;
pub const RADIUS_ROW: f32 = 10.0;
pub const RADIUS_INSET: f32 = 12.0;
pub const RADIUS_SHEET: f32 = 14.0;
pub const RADIUS_PANEL: f32 = 16.0;
pub const RADIUS_POPOVER: f32 = 18.0;
pub const RADIUS_PILL: f32 = 999.0;

/// Semantic Frost v2 color mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FrostTheme {
    #[default]
    Paper,
    Obsidian,
}

impl FrostTheme {
    pub const fn is_dark(self) -> bool {
        matches!(self, Self::Obsidian)
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Paper => "Paper",
            Self::Obsidian => "Obsidian",
        }
    }

    pub const fn toggle(self) -> Self {
        match self {
            Self::Paper => Self::Obsidian,
            Self::Obsidian => Self::Paper,
        }
    }

    pub fn palette(self) -> FrostPalette {
        match self {
            Self::Paper => FrostPalette::paper(),
            Self::Obsidian => FrostPalette::obsidian(),
        }
    }
}

/// Exact RGB/RGBA semantic tokens for Frost v2 surfaces, text, controls, and
/// neutral focus rings (zero blue focus rings, zero blue CTA fills).
#[derive(Debug, Clone, Copy)]
pub struct FrostPalette {
    pub chrome_canvas: Hsla,
    pub chrome_sunken: Hsla,
    pub paper_base: Hsla,
    pub paper_sheet: Hsla,
    pub paper_raised: Hsla,
    pub paper_sunken: Hsla,
    pub control_fill: Hsla,
    pub control_hover: Hsla,
    pub control_composer: Hsla,
    pub row_active_bg: Hsla,
    pub keycap_bg: Hsla,
    pub keycap_fg: Hsla,
    pub segment_track: Hsla,
    pub segment_active_bg: Hsla,
    pub segment_active_fg: Hsla,
    pub graphite_base: Hsla,
    pub graphite_soft: Hsla,
    pub graphite_mute: Hsla,
    pub hairline: Hsla,
    pub hairline_strong: Hsla,
    pub focus_ring: Hsla,
    pub state_success: Hsla,
    pub state_warn: Hsla,
    pub state_danger: Hsla,
    pub badge_neutral_bg: Hsla,
    pub badge_neutral_fg: Hsla,
}

/// Raw sRGB hex values for deterministic testing and convention auditing.
pub const PAPER_CHROME_CANVAS_HEX: u32 = 0xEFEFF1;
pub const PAPER_PAPER_BASE_HEX: u32 = 0xFAFAFB;
pub const OBSIDIAN_CHROME_CANVAS_HEX: u32 = 0x151518;
pub const OBSIDIAN_PAPER_BASE_HEX: u32 = 0x19191C;

fn c(hex: u32) -> Hsla {
    rgb(hex).into()
}

fn ca(hex: u32) -> Hsla {
    rgba(hex).into()
}

impl FrostPalette {
    pub fn paper() -> Self {
        Self {
            chrome_canvas: c(PAPER_CHROME_CANVAS_HEX),
            chrome_sunken: c(0xE4E4E8),
            paper_base: c(PAPER_PAPER_BASE_HEX),
            paper_sheet: c(PAPER_PAPER_BASE_HEX),
            paper_raised: c(0xFFFFFF),
            paper_sunken: c(0xEFEFF2),
            control_fill: c(0xEFEFF2),
            control_hover: c(0xE6E6EB),
            control_composer: c(0xFFFFFF),
            row_active_bg: ca(0xFFFFFFD1),
            keycap_bg: c(0x1A1B1E),
            keycap_fg: c(0xFAFAFB),
            segment_track: ca(0x14161A11),
            segment_active_bg: c(0xFFFFFF),
            segment_active_fg: c(0x1A1B1E),
            graphite_base: c(0x1A1B1E),
            graphite_soft: c(0x585B64),
            graphite_mute: c(0xA4A8B2),
            hairline: ca(0x00000016),
            hairline_strong: ca(0x0000002E),
            focus_ring: ca(0x1A1B1E8F),
            state_success: c(0x3E7A6B),
            state_warn: c(0xB4690E),
            state_danger: c(0x7A3E50),
            badge_neutral_bg: ca(0x18181B12),
            badge_neutral_fg: c(0x27272A),
        }
    }

    pub fn obsidian() -> Self {
        Self {
            chrome_canvas: c(OBSIDIAN_CHROME_CANVAS_HEX),
            chrome_sunken: c(0x101012),
            paper_base: c(OBSIDIAN_PAPER_BASE_HEX),
            paper_sheet: c(OBSIDIAN_PAPER_BASE_HEX),
            paper_raised: c(0x212125),
            paper_sunken: c(0x131316),
            control_fill: c(0x28282D),
            control_hover: c(0x313137),
            control_composer: c(0x212125),
            row_active_bg: ca(0xFFFFFF17),
            keycap_bg: c(0xE6E8EC),
            keycap_fg: c(0x121316),
            segment_track: ca(0xFFFFFF12),
            segment_active_bg: c(0xE6E8EC),
            segment_active_fg: c(0x121316),
            graphite_base: c(0xF2F3F5),
            graphite_soft: c(0xA1A5AE),
            graphite_mute: c(0x585C66),
            hairline: ca(0xFFFFFF16),
            hairline_strong: ca(0xFFFFFF2E),
            focus_ring: ca(0xF2F3F599),
            state_success: c(0x6BC28F),
            state_warn: c(0xD99B4E),
            state_danger: c(0xD493A7),
            badge_neutral_bg: ca(0xF4F4F51A),
            badge_neutral_fg: c(0xE4E4E7),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb_spread(hex: u32) -> u8 {
        let r = ((hex >> 16) & 0xFF) as u8;
        let g = ((hex >> 8) & 0xFF) as u8;
        let b = (hex & 0xFF) as u8;
        r.max(g).max(b) - r.min(g).min(b)
    }

    #[test]
    fn frost_v2_obsidian_surfaces_are_matte_neutral_without_blue_cast() {
        for hex in [
            OBSIDIAN_CHROME_CANVAS_HEX,
            OBSIDIAN_PAPER_BASE_HEX,
            0x101012,
            0x212125,
            0x131316,
            0x28282D,
        ] {
            assert!(
                rgb_spread(hex) <= 7,
                "Obsidian surface #{hex:06X} exceeds neutral RGB channel spread <= 7"
            );
        }
    }

    #[test]
    fn frost_v2_focus_rings_remain_neutral_graphite_and_warm_white() {
        // Paper focus ring (#1A1B1E) and Obsidian focus ring (#F2F3F5) must stay neutral.
        assert!(rgb_spread(0x1A1B1E) <= 7);
        assert!(rgb_spread(0xF2F3F5) <= 7);
        let paper = FrostTheme::Paper.palette();
        let obsidian = FrostTheme::Obsidian.palette();
        assert!(
            paper.focus_ring.s <= 0.15,
            "Paper focus ring must stay neutral"
        );
        assert!(
            obsidian.focus_ring.s <= 0.15,
            "Obsidian focus ring must stay neutral"
        );
    }

    #[test]
    fn window_chrome_constants_match_electron_baseline() {
        assert_eq!(TITLE_BAR_HEIGHT, 48.0);
        assert_eq!(TRAFFIC_LIGHTS_OFFSET_X, 16.0);
        assert_eq!(TRAFFIC_LIGHTS_OFFSET_Y, 18.0);
    }
}
