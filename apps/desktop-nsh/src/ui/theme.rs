//! Frost v2 single-source-of-truth semantic design tokens for Paper (light)
//! and Obsidian (dark), aligned 1:1 with `apps/desktop/renderer/src/styles/tokens.css`,
//! `apps/desktop/renderer/src/styles/bot-list.css`, `bot-work-panel.css`, and
//! `apps/desktop/electron/main/native-window-chrome.mjs:11`.

#![forbid(unsafe_code)]

use nsh_core::{
    BoxShadow,
    color::{Hsla, rgb, rgba},
    geometry::px,
};

/// Frameless title bar height matching Electron `native-window-chrome.mjs:11`.
pub const TITLE_BAR_HEIGHT: f32 = 48.0;
/// Shared floating card header height (`--shell-card-header-height: 48px`).
pub const CARD_HEADER_HEIGHT: f32 = 48.0;
/// macOS traffic-light origin X optically equidistant for 48pt hidden title bar:
/// `(48 - 14) / 2 = 17.0pt` (aligned with `longbridge/nsh#6571`).
pub const TRAFFIC_LIGHTS_OFFSET_X: f32 = 17.0;
/// macOS traffic-light origin Y optically centered inside 48pt hidden title bar:
/// `(48 - 14) / 2 = 17.0pt`.
pub const TRAFFIC_LIGHTS_OFFSET_Y: f32 = 17.0;
/// Left inset reserved for macOS traffic lights inside the custom title bar
/// (`10px` column gutter + `74px` utilbar inset = `84px`).
pub const TRAFFIC_LIGHTS_CLEARANCE: f32 = 84.0;
/// Left sidebar width (`--chrome-sidebar-width: 264px`).
pub const SIDEBAR_WIDTH: f32 = 264.0;
/// Sidebar horizontal gutter (`--bot-column-gutter: 10px`).
pub const SIDEBAR_GUTTER: f32 = 10.0;
/// Right work panel (`工作现场`) width (`--work-panel-width: 352px`).
pub const WORK_PANEL_WIDTH: f32 = 352.0;
/// Full-width Settings Center left category navigation width (`224pt`, ADR 166 §4.2).
pub const SETTINGS_NAV_WIDTH: f32 = 224.0;
/// Execution engines (`runtimes`) & model providers (`providers`) secondary list width (`276pt`).
pub const SETTINGS_MASTER_WIDTH: f32 = 276.0;
/// Full-width Settings Center content paper padding (`28pt 32pt 36pt`, zero centered black gutters).
pub const SETTINGS_CONTENT_PAD_TOP: f32 = 28.0;
pub const SETTINGS_CONTENT_PAD_X: f32 = 32.0;
pub const SETTINGS_CONTENT_PAD_BOTTOM: f32 = 36.0;
/// Slide-over Bot Settings Drawer width (`460pt`).
pub const BOT_DRAWER_WIDTH: f32 = 460.0;
/// Gap between floating cards (`--bot-float-gap: 10px`, `--work-panel-gap: 10px`).
pub const SHELL_GAP: f32 = 10.0;
/// Outer padding around floating cards (`10px`).
pub const SHELL_PADDING: f32 = 10.0;

/// Concentric radius ladder (`--ui-radius-*` and Peer Native OS Design System).
pub const RADIUS_DETAIL: f32 = 4.0;
pub const RADIUS_SM: f32 = 6.0;
pub const RADIUS_CHIP: f32 = 8.0;
pub const RADIUS_CONTROL: f32 = 10.0;
pub const RADIUS_ROW: f32 = 10.0;
pub const RADIUS_INSET: f32 = 12.0;
pub const RADIUS_SHEET: f32 = 14.0;
pub const RADIUS_PANEL: f32 = 16.0;
pub const RADIUS_POPOVER: f32 = 18.0;
pub const RADIUS_DOCK: f32 = 22.0;
pub const RADIUS_PILL: f32 = 999.0;

/// Typography scale (CJK-first system sans, matching `tokens.css`).
pub const FONT_STACK_SANS: &str = "PingFang SC";
pub const FONT_STACK_MONO: &str = "Menlo";
pub const FONT_SIZE_MICRO: f32 = 11.0;
pub const FONT_SIZE_META: f32 = 12.0;
pub const FONT_SIZE_BODY: f32 = 13.0;
pub const FONT_SIZE_TITLE: f32 = 14.0;
pub const FONT_SIZE_HEADING: f32 = 15.0;
pub const FONT_SIZE_DISPLAY: f32 = 20.0;

/// Semantic Peer Native OS color mode (formerly Frost v2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FrostTheme {
    #[default]
    Paper,
    Obsidian,
}

/// Native OS design-system alias for [`FrostTheme`] (ADR 174, Item #739).
pub type PeerNativeTheme = FrostTheme;
/// Native OS design-system alias for [`FrostPalette`] (ADR 174, Item #739).
pub type NativePalette = FrostPalette;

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

    pub fn selected_on_card(self) -> Hsla {
        let pal = self.palette();
        if self.is_dark() {
            pal.row_active_bg
        } else {
            pal.control_fill
        }
    }
    pub fn material_tint(self) -> Hsla {
        c(if self.is_dark() {
            0x18181C
        } else {
            PAPER_PAPER_BASE_HEX
        })
    }

    pub fn palette(self) -> FrostPalette {
        match self {
            Self::Paper => FrostPalette::paper(),
            Self::Obsidian => FrostPalette::obsidian(),
        }
    }
}

/// Semantic tone for status dots and non-CTA status hints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StatusTone {
    #[default]
    Idle,
    Running,
    Success,
    Warning,
    Error,
}

impl StatusTone {
    pub fn from_status(status: &str) -> Self {
        match status.trim().to_ascii_lowercase().as_str() {
            "running" | "working" | "active" | "in_progress" | "starting" | "verifying"
            | "thinking" | "streaming" | "responding" | "stopping" | "settling" | "checking"
            | "preparing" => StatusTone::Running,
            "done" | "ok" | "success" | "succeeded" | "completed" | "verified" | "passed"
            | "ready" | "connected" | "granted" => StatusTone::Success,
            "failed" | "error" | "blocked" | "denied" | "unavailable" => StatusTone::Error,
            "warn" | "warning" | "needs_you" | "needs_user" | "waiting" | "waiting_input"
            | "waiting_user" | "waiting_approval" | "pending_approval" | "effect_unknown" => {
                StatusTone::Warning
            }
            _ => StatusTone::Idle,
        }
    }
}

/// Exact RGB/RGBA semantic tokens for Frost v2 surfaces, text, controls, and
/// neutral focus rings (zero blue focus rings, zero blue CTA fills).
#[derive(Debug, Clone, Copy)]
pub struct FrostPalette {
    dark: bool,
    pub chrome_ink: Hsla,
    // ── Chrome layer ──
    pub chrome_canvas: Hsla,
    pub chrome_sunken: Hsla,
    pub chrome_hover: Hsla,
    pub chrome_active: Hsla,
    pub chrome_glass_hover: Hsla,
    pub chrome_glass_row_active: Hsla,
    pub chrome_glass_row_border: Hsla,

    // ── Paper content layer ──
    pub paper_base: Hsla,
    pub paper_sheet: Hsla,
    pub paper_raised: Hsla,
    pub paper_sunken: Hsla,
    pub paper_hover: Hsla,
    pub paper_active: Hsla,

    // ── Control layer ──
    pub control_fill: Hsla,
    pub control_hover: Hsla,
    pub control_active: Hsla,
    pub control_composer: Hsla,

    // ── Dual-tier activation (A × G) ──
    pub row_active_bg: Hsla,
    pub keycap_bg: Hsla,
    pub keycap_fg: Hsla,

    // ── Segmented & popup menus (strictly zero border) ──
    pub segment_track: Hsla,
    pub segment_active_bg: Hsla,
    pub segment_active_fg: Hsla,
    pub menu_item_hover: Hsla,

    // ── Graphite text ladder ──
    pub graphite_base: Hsla,
    pub graphite_soft: Hsla,
    pub graphite_fade: Hsla,
    pub graphite_mute: Hsla,
    pub input_placeholder: Hsla,

    // ── Hairlines & neutral focus ring ──
    pub hairline: Hsla,
    pub hairline_strong: Hsla,
    pub focus_ring: Hsla,

    // ── Semantic states (status dots & hints only, never CTA/focus) ──
    pub state_success: Hsla,
    pub state_success_soft: Hsla,
    pub state_warn: Hsla,
    pub state_warn_soft: Hsla,
    pub state_danger: Hsla,
    pub state_danger_soft: Hsla,
    pub state_info: Hsla,
    pub state_info_soft: Hsla,

    // ── Semantic Diff tones (restrained Frost v2 Paper/Obsidian, WCAG AA >= 4.5:1) ──
    pub diff_add_bg: Hsla,
    pub diff_add_gutter: Hsla,
    pub diff_add_fg: Hsla,
    pub diff_del_bg: Hsla,
    pub diff_del_gutter: Hsla,
    pub diff_del_fg: Hsla,
    pub diff_hunk_bg: Hsla,
    pub diff_hunk_fg: Hsla,
    pub diff_select_bg: Hsla,

    // ── Attention pill, neutral badges, avatar badges, boolean controls ──
    pub attention_bg: Hsla,
    pub attention_fg: Hsla,
    pub badge_neutral_bg: Hsla,
    pub badge_neutral_fg: Hsla,
    pub runtime_badge_fill: Hsla,
    pub runtime_badge_shadow: Hsla,
    pub star_badge_bg: Hsla,
    pub star_badge_fg: Hsla,
    pub switch_track_off: Hsla,
    pub switch_track_on: Hsla,
    pub switch_thumb: Hsla,

    // ── Floating conversation scrubber / search overlays ──
    pub scrubber_surface_bg: Hsla,
    pub scrubber_surface_border: Hsla,
    pub scrubber_lens_bg: Hsla,
    pub scrubber_lens_border: Hsla,
    pub scrubber_lens_active_bg: Hsla,
    pub scrubber_rail_hover_bg: Hsla,
    pub scrubber_search_btn_hover_bg: Hsla,
    pub scrubber_search_btn_active_bg: Hsla,

    // ── Wave 4: strictly neutral sliders, high-contrast QR card, scrim & charts ──
    pub slider_track: Hsla,
    pub slider_fill: Hsla,
    pub slider_thumb: Hsla,
    pub qr_bg: Hsla,
    pub qr_fg: Hsla,
    pub modal_scrim: Hsla,
    pub chart_bar: Hsla,
    pub chart_bar_muted: Hsla,
    pub chart_bar_active: Hsla,
    // ── r45 emerald 5-step calendar heatmap scale (Paper & Obsidian tuned) ──
    pub heat_0: Hsla,
    pub heat_1: Hsla,
    pub heat_2: Hsla,
    pub heat_3: Hsla,
    pub heat_4: Hsla,
}

impl FrostPalette {
    /// Five-state indicators only. Never use these for focus, CTA or sliders.
    pub fn dot_color(self, tone: StatusTone) -> Hsla {
        c(match (self.dark, tone) {
            (false, StatusTone::Success) => 0x05805A,
            (true, StatusTone::Success) => 0x34D399,
            (false, StatusTone::Running) => 0x2563EB,
            (true, StatusTone::Running) => 0x60A5FA,
            (false, StatusTone::Error) => 0xDC2626,
            (true, StatusTone::Error) => 0xF87171,
            (false, StatusTone::Warning) => 0xB95805,
            (true, StatusTone::Warning) => 0xFBBF24,
            (false, StatusTone::Idle) => 0x727782,
            (true, StatusTone::Idle) => 0x9298A2,
        })
    }
    /// Small status text over recessed paper needs more contrast than a dot.
    pub(crate) fn recessed_status_ink(self, tone: StatusTone) -> Hsla {
        match (self.dark, tone) {
            (false, StatusTone::Success) => c(0x296556),
            (false, StatusTone::Warning) => c(0x914A04),
            _ => self.status_color(tone),
        }
    }
    pub fn status_color(self, tone: StatusTone) -> Hsla {
        match tone {
            StatusTone::Idle => self.graphite_fade,
            StatusTone::Running => self.state_info,
            StatusTone::Success => self.state_success,
            StatusTone::Warning => self.state_warn,
            StatusTone::Error => self.state_danger,
        }
    }

    pub fn status_soft_bg(self, tone: StatusTone) -> Hsla {
        match tone {
            StatusTone::Idle => self.badge_neutral_bg,
            StatusTone::Running => self.state_info_soft,
            StatusTone::Success => self.state_success_soft,
            StatusTone::Warning => self.state_warn_soft,
            StatusTone::Error => self.state_danger_soft,
        }
    }
}

/// Single-source-of-truth Frost v2 SVG color strings for offline Mermaid diagram rendering
/// (keeps `mermaid.rs` free of bare hex literals).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MermaidSvgPalette {
    pub background: &'static str,
    pub node_fill: &'static str,
    pub node_stroke: &'static str,
    pub accent_fill: &'static str,
    pub text: &'static str,
    pub muted_text: &'static str,
    pub edge: &'static str,
}

impl FrostTheme {
    pub const fn mermaid_svg_palette(self) -> MermaidSvgPalette {
        match self {
            Self::Paper => MermaidSvgPalette {
                background: "#FAFAFB",
                node_fill: "#FFFFFF",
                node_stroke: "#D4D6DC",
                accent_fill: "#EFEFF2",
                text: "#1A1B1E",
                muted_text: "#585B64",
                edge: "#585B64",
            },
            Self::Obsidian => MermaidSvgPalette {
                background: "#19191C",
                node_fill: "#212125",
                node_stroke: "#3A3A41",
                accent_fill: "#28282D",
                text: "#F2F3F5",
                muted_text: "#A1A5AE",
                edge: "#A1A5AE",
            },
        }
    }

    /// Tints a monochrome `#000000` macOS template tray SVG for in-window Frost v2 preview
    /// surfaces (Paper graphite `#1A1B1E` / Obsidian warm white `#F2F3F5`).
    pub fn tint_tray_template_svg(self, raw_svg: &str) -> String {
        let fill = match self {
            Self::Paper => "#1A1B1E",
            Self::Obsidian => "#F2F3F5",
        };
        raw_svg.replace("#000000", fill)
    }

    /// Single-source-of-truth SVG stroke colors `(track, progress_arc)` for the sidebar
    /// updater download ring (strictly neutral graphite / semantic status, zero blue CTA).
    pub const fn updater_ring_svg_colors(self, tone: StatusTone) -> (&'static str, &'static str) {
        let track = match self {
            Self::Paper => "#D8D9DF",
            Self::Obsidian => "#323238",
        };
        let stroke = match (self, tone) {
            (Self::Paper, StatusTone::Success) => "#2E6A5A",
            (Self::Obsidian, StatusTone::Success) => "#6BC28F",
            (Self::Paper, StatusTone::Warning) => "#914A04",
            (Self::Obsidian, StatusTone::Warning) => "#D99B4E",
            (Self::Paper, StatusTone::Error) => "#7A3E50",
            (Self::Obsidian, StatusTone::Error) => "#D493A7",
            (Self::Paper, _) => "#1A1B1E",
            (Self::Obsidian, _) => "#E6E8EC",
        };
        (track, stroke)
    }
}

/// Raw sRGB hex values for deterministic testing and convention auditing.
pub const PAPER_CHROME_CANVAS_HEX: u32 = 0xEFEFF1;
pub const PAPER_PAPER_BASE_HEX: u32 = 0xFAFAFB;
pub const PAPER_PAPER_RAISED_HEX: u32 = 0xFFFFFF;
pub const PAPER_KEYCAP_BG_HEX: u32 = 0x1A1B1E;
pub const PAPER_KEYCAP_FG_HEX: u32 = 0xFAFAFB;
pub const PAPER_GRAPHITE_BASE_HEX: u32 = 0x1A1B1E;
pub const PAPER_GRAPHITE_SOFT_HEX: u32 = 0x585B64;
pub const PAPER_DIFF_ADD_BG_HEX: u32 = 0xEBF5EE;
pub const PAPER_DIFF_ADD_FG_HEX: u32 = 0x1E5641;
pub const PAPER_DIFF_DEL_BG_HEX: u32 = 0xFAEEF0;
pub const PAPER_DIFF_DEL_FG_HEX: u32 = 0x7A283A;

pub const OBSIDIAN_CHROME_CANVAS_HEX: u32 = 0x151518;
pub const OBSIDIAN_PAPER_BASE_HEX: u32 = 0x19191C;
pub const OBSIDIAN_PAPER_RAISED_HEX: u32 = 0x212125;
pub const OBSIDIAN_KEYCAP_BG_HEX: u32 = 0xE6E8EC;
pub const OBSIDIAN_KEYCAP_FG_HEX: u32 = 0x121316;
pub const OBSIDIAN_GRAPHITE_BASE_HEX: u32 = 0xF2F3F5;
pub const OBSIDIAN_GRAPHITE_SOFT_HEX: u32 = 0xA1A5AE;
pub const OBSIDIAN_DIFF_ADD_BG_HEX: u32 = 0x1B2822;
pub const OBSIDIAN_DIFF_ADD_FG_HEX: u32 = 0xA7D8BC;
pub const OBSIDIAN_DIFF_DEL_BG_HEX: u32 = 0x2B1D21;
pub const OBSIDIAN_DIFF_DEL_FG_HEX: u32 = 0xE6B0BE;

/// Continuous Apple superellipse corner curve for cards, panels, popovers, menus, and sheets.
pub const CURVE: nsh_core::element::BorderCurve = nsh_core::element::BorderCurve::Continuous;
/// Circular corner curve for full-rounded pills, capsules, and circular controls (`#6571`).
pub const CURVE_PILL: nsh_core::element::BorderCurve = nsh_core::element::BorderCurve::Circular;

fn c(hex: u32) -> Hsla {
    rgb(hex).into()
}

fn ca(hex: u32) -> Hsla {
    rgba(hex).into()
}

impl FrostPalette {
    pub fn paper() -> Self {
        Self {
            dark: false,
            chrome_ink: c(0x303136),
            chrome_canvas: c(PAPER_CHROME_CANVAS_HEX),
            chrome_sunken: c(0xE4E4E8),
            chrome_hover: c(0xE6E6EA),
            chrome_active: c(0xDCDCE1),
            chrome_glass_hover: c(0xE6E6EA).opacity(0.92),
            chrome_glass_row_active: c(0xFFFFFF).opacity(0.96),
            chrome_glass_row_border: ca(0x00000013),

            paper_base: c(PAPER_PAPER_BASE_HEX),
            paper_sheet: c(PAPER_PAPER_BASE_HEX),
            paper_raised: c(PAPER_PAPER_RAISED_HEX),
            paper_sunken: c(0xEFEFF2),
            paper_hover: c(0xF2F2F5),
            paper_active: c(0xE8E8EC),

            control_fill: c(0xEFEFF2),
            control_hover: c(0xE6E6EB),
            control_active: c(0xDCDCE2),
            control_composer: c(0xFFFFFF),

            row_active_bg: ca(0xFFFFFFD1),
            keycap_bg: c(PAPER_KEYCAP_BG_HEX),
            keycap_fg: c(PAPER_KEYCAP_FG_HEX),

            segment_track: ca(0x14161A11),
            segment_active_bg: c(0xFFFFFF),
            segment_active_fg: c(PAPER_GRAPHITE_BASE_HEX),
            menu_item_hover: ca(0x14161A0E),

            graphite_base: c(PAPER_GRAPHITE_BASE_HEX),
            graphite_soft: c(PAPER_GRAPHITE_SOFT_HEX),
            graphite_fade: c(0x595D67),
            graphite_mute: c(0x67686E),
            input_placeholder: c(0x6A6B71),

            hairline: ca(0x00000016),
            hairline_strong: ca(0x0000002E),
            focus_ring: ca(0x1A1B1E8F),

            state_success: c(0x2E6A5A),
            state_success_soft: ca(0x2E6A5A1A),
            state_warn: c(0x914A04),
            state_warn_soft: ca(0x914A041C),
            state_danger: c(0x7A3E50),
            state_danger_soft: ca(0x7A3E501A),
            state_info: c(0x256490),
            state_info_soft: ca(0x2564901A),

            diff_add_bg: c(PAPER_DIFF_ADD_BG_HEX),
            diff_add_gutter: c(0xDCF0E3),
            diff_add_fg: c(PAPER_DIFF_ADD_FG_HEX),
            diff_del_bg: c(PAPER_DIFF_DEL_BG_HEX),
            diff_del_gutter: c(0xF3DCE0),
            diff_del_fg: c(PAPER_DIFF_DEL_FG_HEX),
            diff_hunk_bg: c(0xF1F2F6),
            diff_hunk_fg: c(0x4E525C),
            diff_select_bg: c(0xE4E5EC),

            attention_bg: ca(0x73500624),
            attention_fg: c(0x735006),
            badge_neutral_bg: ca(0x18181B12),
            badge_neutral_fg: c(0x27272A),
            runtime_badge_fill: c(0xFFFFFF),
            runtime_badge_shadow: ca(0x0F172A29),
            star_badge_bg: c(0xB4690E),
            star_badge_fg: c(0xFAFAFB),
            switch_track_off: c(0xD4D5DC),
            switch_track_on: c(PAPER_KEYCAP_BG_HEX),
            switch_thumb: c(0xFFFFFF),

            scrubber_surface_bg: c(0xFFFFFF),
            scrubber_surface_border: ca(0x0F172A17),
            scrubber_lens_bg: c(0xFFFFFF),
            scrubber_lens_border: ca(0x0F172A17),
            scrubber_lens_active_bg: c(0xEEF0F4),
            scrubber_rail_hover_bg: ca(0x0F172A09),
            scrubber_search_btn_hover_bg: ca(0x0F172A0D),
            scrubber_search_btn_active_bg: ca(0x0F172A10),

            slider_track: c(0xDCDDE2),
            slider_fill: c(PAPER_KEYCAP_BG_HEX),
            slider_thumb: c(PAPER_KEYCAP_BG_HEX),
            qr_bg: c(0xFFFFFF),
            qr_fg: c(PAPER_GRAPHITE_BASE_HEX),
            modal_scrim: ca(0x14161A3D),
            chart_bar: c(0x3A3D44),
            chart_bar_muted: c(0xD8D9DF),
            chart_bar_active: c(PAPER_KEYCAP_BG_HEX),
            heat_0: c(0xEBEDF0),
            heat_1: c(0xD3F0DC),
            heat_2: c(0x8ED9A8),
            heat_3: c(0x3DB068),
            heat_4: c(0x1E7E45),
        }
    }

    pub fn obsidian() -> Self {
        Self {
            dark: true,
            chrome_ink: c(0xE6E8EC),
            chrome_canvas: c(OBSIDIAN_CHROME_CANVAS_HEX),
            chrome_sunken: c(0x101012),
            chrome_hover: ca(0xFFFFFF0F),
            chrome_active: ca(0xFFFFFF1C),
            chrome_glass_hover: c(0x212125).opacity(0.92),
            chrome_glass_row_active: c(0x28282D).opacity(0.96),
            chrome_glass_row_border: ca(0xFFFFFF17),

            paper_base: c(OBSIDIAN_PAPER_BASE_HEX),
            paper_sheet: c(OBSIDIAN_PAPER_BASE_HEX),
            paper_raised: c(OBSIDIAN_PAPER_RAISED_HEX),
            paper_sunken: c(0x131316),
            paper_hover: c(0x26262B),
            paper_active: c(0x2E2E34),

            control_fill: c(0x28282D),
            control_hover: c(0x313137),
            control_active: c(0x3A3A41),
            control_composer: c(0x212125),

            row_active_bg: ca(0xFFFFFF17),
            keycap_bg: c(OBSIDIAN_KEYCAP_BG_HEX),
            keycap_fg: c(OBSIDIAN_KEYCAP_FG_HEX),

            segment_track: ca(0xFFFFFF13),
            segment_active_bg: c(0x313137),
            segment_active_fg: c(OBSIDIAN_GRAPHITE_BASE_HEX),
            menu_item_hover: ca(0xFFFFFF12),

            graphite_base: c(OBSIDIAN_GRAPHITE_BASE_HEX),
            graphite_soft: c(OBSIDIAN_GRAPHITE_SOFT_HEX),
            graphite_fade: c(0xA3A7B1),
            graphite_mute: c(0x909096),
            input_placeholder: c(0x8F8F95),

            hairline: ca(0xFFFFFF16),
            hairline_strong: ca(0xFFFFFF2E),
            focus_ring: ca(0xF2F3F599),

            state_success: c(0x6BC28F),
            state_success_soft: ca(0x6BC28F24),
            state_warn: c(0xD99B4E),
            state_warn_soft: ca(0xD99B4E24),
            state_danger: c(0xD493A7),
            state_danger_soft: ca(0xD493A724),
            state_info: c(0x5D9CBF),
            state_info_soft: ca(0x5D9CBF24),

            diff_add_bg: c(OBSIDIAN_DIFF_ADD_BG_HEX),
            diff_add_gutter: c(0x20312A),
            diff_add_fg: c(OBSIDIAN_DIFF_ADD_FG_HEX),
            diff_del_bg: c(OBSIDIAN_DIFF_DEL_BG_HEX),
            diff_del_gutter: c(0x352328),
            diff_del_fg: c(OBSIDIAN_DIFF_DEL_FG_HEX),
            diff_hunk_bg: c(0x212125),
            diff_hunk_fg: c(0xA1A5AE),
            diff_select_bg: c(0x2B2B31),

            attention_bg: ca(0xE4BE6829),
            attention_fg: c(0xE4BE68),
            badge_neutral_bg: ca(0xF4F4F51A),
            badge_neutral_fg: c(0xE4E4E7),
            runtime_badge_fill: c(0x2C2C32),
            runtime_badge_shadow: ca(0x0000007A),
            star_badge_bg: c(0xD99B4E),
            star_badge_fg: c(0x121316),
            switch_track_off: c(0x36363D),
            switch_track_on: c(OBSIDIAN_KEYCAP_BG_HEX),
            switch_thumb: c(OBSIDIAN_KEYCAP_FG_HEX),

            scrubber_surface_bg: c(0x202024),
            scrubber_surface_border: ca(0xFFFFFF1F),
            scrubber_lens_bg: c(0x1C1C20),
            scrubber_lens_border: ca(0xFFFFFF1C),
            scrubber_lens_active_bg: ca(0xFFFFFF17),
            scrubber_rail_hover_bg: ca(0xFFFFFF0A),
            scrubber_search_btn_hover_bg: ca(0xFFFFFF14),
            scrubber_search_btn_active_bg: ca(0xFFFFFF1C),

            slider_track: c(0x323238),
            slider_fill: c(OBSIDIAN_KEYCAP_BG_HEX),
            slider_thumb: c(OBSIDIAN_GRAPHITE_BASE_HEX),
            qr_bg: c(0xFFFFFF),
            qr_fg: c(PAPER_GRAPHITE_BASE_HEX),
            modal_scrim: ca(0x00000070),
            chart_bar: c(0xC9CACF),
            chart_bar_muted: c(0x2D2D33),
            chart_bar_active: c(OBSIDIAN_KEYCAP_BG_HEX),
            heat_0: c(0x22252A),
            heat_1: c(0x173826),
            heat_2: c(0x205F3C),
            heat_3: c(0x2E955A),
            heat_4: c(0x4ED485),
        }
    }
}

/// Frost v2 Scene 1 shadow (`--shadow-card` from `tokens.css`):
/// Paper: `0 1px 2px rgba(26,29,33,.08), 0 10px 28px rgba(26,29,33,.10)`
/// Obsidian: `0 1px 2px rgba(0,0,0,.30), 0 12px 30px rgba(0,0,0,.34)`
pub fn card_shadow(theme: FrostTheme) -> [BoxShadow; 2] {
    match theme {
        FrostTheme::Paper => [
            BoxShadow {
                color: rgba(0x1A1D2114).into(),
                offset_x: px(0.0),
                offset_y: px(1.0),
                blur: px(2.0),
                spread: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: rgba(0x1A1D211A).into(),
                offset_x: px(0.0),
                offset_y: px(10.0),
                blur: px(28.0),
                spread: px(0.0),
                inset: false,
            },
        ],
        FrostTheme::Obsidian => [
            BoxShadow {
                color: rgba(0x0000004D).into(),
                offset_x: px(0.0),
                offset_y: px(1.0),
                blur: px(2.0),
                spread: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: rgba(0x00000057).into(),
                offset_x: px(0.0),
                offset_y: px(12.0),
                blur: px(30.0),
                spread: px(0.0),
                inset: false,
            },
        ],
    }
}

/// Frost v2 Scene 2 shadow (`--shadow-popover` from `tokens.css`):
/// Paper: `0 6px 20px rgba(26,29,33,.07), 0 1px 3px rgba(26,29,33,.04)`
/// Obsidian: `0 6px 20px rgba(0,0,0,.20), 0 1px 3px rgba(0,0,0,.12)`
pub fn popover_shadow(theme: FrostTheme) -> [BoxShadow; 2] {
    match theme {
        FrostTheme::Paper => [
            BoxShadow {
                color: rgba(0x1A1D2112).into(),
                offset_x: px(0.0),
                offset_y: px(6.0),
                blur: px(20.0),
                spread: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: rgba(0x1A1D210A).into(),
                offset_x: px(0.0),
                offset_y: px(1.0),
                blur: px(3.0),
                spread: px(0.0),
                inset: false,
            },
        ],
        FrostTheme::Obsidian => [
            BoxShadow {
                color: rgba(0x00000033).into(),
                offset_x: px(0.0),
                offset_y: px(6.0),
                blur: px(20.0),
                spread: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: rgba(0x0000001F).into(),
                offset_x: px(0.0),
                offset_y: px(1.0),
                blur: px(3.0),
                spread: px(0.0),
                inset: false,
            },
        ],
    }
}

/// Elevated shadow for opaque-frosted floating conversation overlays (search pill, preview lens).
pub fn floating_overlay_shadow(theme: FrostTheme) -> [BoxShadow; 2] {
    match theme {
        FrostTheme::Paper => [
            BoxShadow {
                color: rgba(0x0F172A1F).into(),
                offset_x: px(0.0),
                offset_y: px(12.0),
                blur: px(32.0),
                spread: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: rgba(0x0F172A0F).into(),
                offset_x: px(0.0),
                offset_y: px(2.0),
                blur: px(8.0),
                spread: px(0.0),
                inset: false,
            },
        ],
        FrostTheme::Obsidian => [
            BoxShadow {
                color: rgba(0x00000080).into(),
                offset_x: px(0.0),
                offset_y: px(14.0),
                blur: px(36.0),
                spread: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: rgba(0x0000004D).into(),
                offset_x: px(0.0),
                offset_y: px(2.0),
                blur: px(8.0),
                spread: px(0.0),
                inset: false,
            },
        ],
    }
}

/// Subtle 1px elevation for the selected chip inside a segmented control.
pub fn segment_active_shadow(theme: FrostTheme) -> [BoxShadow; 1] {
    let color = match theme {
        FrostTheme::Paper => rgba(0x0F121817).into(),
        FrostTheme::Obsidian => rgba(0x00000052).into(),
    };
    [BoxShadow {
        color,
        offset_x: px(0.0),
        offset_y: px(1.0),
        blur: px(2.0),
        spread: px(0.0),
        inset: false,
    }]
}

/// Restrained floating glass shadow per `longbridge/nsh#6571`:
/// 0.5pt hairline edge + gentle atmospheric lift so shadows never look muddy through glass.
pub fn glass_pill_shadow(theme: FrostTheme) -> [BoxShadow; 2] {
    match theme {
        FrostTheme::Paper => [
            BoxShadow {
                color: rgba(0x00000029).into(),
                offset_x: px(0.0),
                offset_y: px(0.0),
                blur: px(0.0),
                spread: px(0.5),
                inset: false,
            },
            BoxShadow {
                color: rgba(0x1A1D2112).into(),
                offset_x: px(0.0),
                offset_y: px(4.0),
                blur: px(14.0),
                spread: px(0.0),
                inset: false,
            },
        ],
        FrostTheme::Obsidian => [
            BoxShadow {
                color: rgba(0xFFFFFF1A).into(),
                offset_x: px(0.0),
                offset_y: px(0.0),
                blur: px(0.0),
                spread: px(0.5),
                inset: false,
            },
            BoxShadow {
                color: rgba(0x00000038).into(),
                offset_x: px(0.0),
                offset_y: px(4.0),
                blur: px(14.0),
                spread: px(0.0),
                inset: false,
            },
        ],
    }
}

pub(crate) fn rim(theme: FrostTheme) -> [BoxShadow; 1] {
    [BoxShadow {
        color: c(0xffffff)
            .opacity(if theme.is_dark() { 0.22 } else { 0.94 })
            .into(),
        offset_x: px(0.),
        offset_y: px(1.),
        blur: px(0.),
        spread: px(0.),
        inset: true,
    }]
}
pub(crate) fn ink_base(theme: FrostTheme) -> Hsla {
    if theme.is_dark() {
        c(0x141417)
    } else {
        c(0xFAFAFB)
    }
}

pub(crate) fn stage(theme: FrostTheme) -> Hsla {
    if theme.is_dark() {
        c(0x151518)
    } else {
        c(0xF7F7FA)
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
            OBSIDIAN_PAPER_RAISED_HEX,
            0x101012,
            0x131316,
            0x141417,
            0x151518,
            0x1C1C20,
            0x202024,
            0x26262B,
            0x28282D,
            0x2C2C32,
            0x2E2E34,
            0x313137,
            0x3A3A41,
            0x8F8F95,
            0x909096,
        ] {
            assert!(
                rgb_spread(hex) <= 7,
                "Obsidian surface #{hex:06X} exceeds neutral RGB channel spread <= 7"
            );
        }
    }

    #[test]
    fn peer_native_os_graphite_mute_and_semantic_tokens_meet_wcag_aa() {
        let paper = FrostTheme::Paper.palette();
        let obsidian = FrostTheme::Obsidian.palette();
        for (label, fg, bg) in [
            (
                "paper graphite_mute on paper_sheet",
                paper.graphite_mute,
                paper.paper_sheet,
            ),
            (
                "paper graphite_mute on control_fill",
                paper.graphite_mute,
                paper.control_fill,
            ),
            (
                "paper input_placeholder on control_fill",
                paper.input_placeholder,
                paper.control_fill,
            ),
            (
                "paper input_placeholder on paper_raised",
                paper.input_placeholder,
                paper.paper_raised,
            ),
            (
                "paper state_success on paper_sunken",
                paper.state_success,
                paper.paper_sunken,
            ),
            (
                "paper state_warn on paper_sheet",
                paper.state_warn,
                paper.paper_sheet,
            ),
            (
                "paper state_warn on state_warn_soft",
                paper.state_warn,
                paper.paper_sheet.blend(paper.state_warn_soft),
            ),
            (
                "paper state_info on paper_sheet",
                paper.state_info,
                paper.paper_sheet,
            ),
            (
                "paper state_info on state_info_soft",
                paper.state_info,
                paper.paper_sheet.blend(paper.state_info_soft),
            ),
            (
                "paper attention_fg on attention_bg",
                paper.attention_fg,
                paper.paper_sheet.blend(paper.attention_bg),
            ),
            (
                "obsidian graphite_mute on paper_sheet",
                obsidian.graphite_mute,
                obsidian.paper_sheet,
            ),
            (
                "obsidian graphite_mute on control_fill",
                obsidian.graphite_mute,
                obsidian.control_fill,
            ),
            (
                "obsidian input_placeholder on control_fill",
                obsidian.input_placeholder,
                obsidian.control_fill,
            ),
            (
                "obsidian danger keycap_fg on state_danger",
                obsidian.keycap_fg,
                obsidian.state_danger,
            ),
        ] {
            let ratio = fg.contrast_ratio(bg);
            assert!(
                ratio >= 4.5,
                "{label} contrast {ratio:.2}:1 must meet WCAG AA >= 4.5:1"
            );
        }
        assert_eq!(RADIUS_DOCK, 22.0);
    }

    #[test]
    fn frost_v2_focus_rings_and_keycaps_remain_neutral_without_azure() {
        for hex in [
            PAPER_KEYCAP_BG_HEX,
            PAPER_KEYCAP_FG_HEX,
            OBSIDIAN_KEYCAP_BG_HEX,
            OBSIDIAN_KEYCAP_FG_HEX,
        ] {
            assert!(rgb_spread(hex) <= 7, "keycap #{hex:06X} must stay neutral");
        }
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
        assert!(
            paper.keycap_bg.s <= 0.15,
            "Paper CTA keycap must stay neutral"
        );
        assert!(
            obsidian.keycap_bg.s <= 0.15,
            "Obsidian CTA keycap must stay neutral"
        );
    }

    #[test]
    fn card_and_popover_shadows_differ_between_paper_and_obsidian() {
        let p_card = card_shadow(FrostTheme::Paper);
        let o_card = card_shadow(FrostTheme::Obsidian);
        assert_eq!(p_card[1].offset_y, px(10.0));
        assert_eq!(p_card[1].blur, px(28.0));
        assert_eq!(o_card[1].offset_y, px(12.0));
        assert_eq!(o_card[1].blur, px(30.0));

        let p_pop = popover_shadow(FrostTheme::Paper);
        let o_pop = popover_shadow(FrostTheme::Obsidian);
        assert_eq!(p_pop[0].offset_y, px(6.0));
        assert_eq!(p_pop[0].blur, px(20.0));
        assert_eq!(o_pop[0].offset_y, px(6.0));
        assert_eq!(o_pop[0].blur, px(20.0));
    }

    #[test]
    fn window_chrome_constants_match_electron_baseline() {
        assert_eq!(TITLE_BAR_HEIGHT, 48.0);
        assert_eq!(CARD_HEADER_HEIGHT, 48.0);
        assert_eq!(TRAFFIC_LIGHTS_OFFSET_X, 17.0);
        assert_eq!(TRAFFIC_LIGHTS_OFFSET_Y, 17.0);
        assert_eq!(TRAFFIC_LIGHTS_CLEARANCE, 84.0);
        assert_eq!(SIDEBAR_WIDTH, 264.0);
        assert_eq!(WORK_PANEL_WIDTH, 352.0);
    }

    fn relative_luminance(hex: u32) -> f64 {
        fn lin(ch: u32) -> f64 {
            let v = (ch as f64) / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        }
        let r = (hex >> 16) & 0xFF;
        let g = (hex >> 8) & 0xFF;
        let b = hex & 0xFF;
        0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
    }

    fn contrast_ratio(fg: u32, bg: u32) -> f64 {
        let l1 = relative_luminance(fg);
        let l2 = relative_luminance(bg);
        let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn frost_v2_diff_colors_meet_wcag_aa_and_stay_restrained() {
        assert!(contrast_ratio(PAPER_DIFF_ADD_FG_HEX, PAPER_DIFF_ADD_BG_HEX) >= 4.5);
        assert!(contrast_ratio(PAPER_DIFF_DEL_FG_HEX, PAPER_DIFF_DEL_BG_HEX) >= 4.5);
        assert!(contrast_ratio(OBSIDIAN_DIFF_ADD_FG_HEX, OBSIDIAN_DIFF_ADD_BG_HEX) >= 4.5);
        assert!(contrast_ratio(OBSIDIAN_DIFF_DEL_FG_HEX, OBSIDIAN_DIFF_DEL_BG_HEX) >= 4.5);
        assert!(contrast_ratio(PAPER_GRAPHITE_BASE_HEX, PAPER_DIFF_ADD_BG_HEX) >= 4.5);
        assert!(contrast_ratio(PAPER_GRAPHITE_BASE_HEX, PAPER_DIFF_DEL_BG_HEX) >= 4.5);
        assert!(contrast_ratio(OBSIDIAN_GRAPHITE_BASE_HEX, OBSIDIAN_DIFF_ADD_BG_HEX) >= 4.5);
        assert!(contrast_ratio(OBSIDIAN_GRAPHITE_BASE_HEX, OBSIDIAN_DIFF_DEL_BG_HEX) >= 4.5);
    }
}
