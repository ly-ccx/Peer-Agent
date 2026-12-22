//! Native window material, local glass and the opaque fallback share one policy.
#![forbid(unsafe_code)]
use super::theme::{FrostPalette, FrostTheme, RADIUS_POPOVER, popover_shadow};
use nsh_core::{
    GlassEffect, MacOsBackdrop, MacOsBackdropBlending, MacOsBackdropMaterial, MacOsBackdropState,
    color::{Hsla, black, white},
    desktop::Backdrop,
    element::{View, desktop::window_state, os, os_version},
    geometry::px,
    platform::Os,
    prelude::*,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Mac((u16, u16)),

    Windows(u32),
    Linux,
}
#[derive(Clone, Copy, Debug)]
pub struct SurfaceEffectPolicy {
    pub platform: Platform,
    pub dark: bool,
    pub glass_opacity: u8,
    pub reduce_transparency: bool,
    pub deterministic_capture: bool,
}

pub fn capture() -> bool {
    static CAPTURE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CAPTURE.get_or_init(|| {
        std::env::var_os("PEER_NSH_CAPTURE_DIR").is_some()
            || std::env::args_os().any(|a| a == "--capture" || a == "--smoke")
    })
}

#[cfg(windows)]
fn windows_build() -> u32 {
    use windows_registry::LOCAL_MACHINE;
    static BUILD: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *BUILD.get_or_init(|| {
        LOCAL_MACHINE
            .open(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion")
            .and_then(|key| key.get_string("CurrentBuildNumber"))
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0)
    })
}

impl SurfaceEffectPolicy {
    pub fn current(theme: FrostTheme) -> Self {
        let deterministic_capture = capture()
            && !matches!(
                std::env::var("PEER_NSH_CAPTURE_SUITE").as_deref(),
                Ok("tahoe-chat"
                    | "tahoe-fast-mode-picker"
                    | "tahoe-fast-mode-routing"
                    | "tahoe-motion-surfaces"
                    | "tahoe-runtime-unready-guide"
                    | "tahoe-usage-antigravity-stats"
                    | "tahoe-workpanel-expanded"
                    | "tahoe-usage-loading"
                    | "tahoe-processing-gap"
                    | "tahoe-processing-multiline"
                    | "tahoe-reply-gap"
                    | "tahoe-empty"
                    | "tahoe-model-mismatch"
                    | "tahoe-settings"
                    | "work-panel-fenced-worktree"
                    | "fenced-worktree-confirm-modal"
                    | "working-matter"
                    | "startup-error-centered"
                    | "running-attempt-reattach"
                    | "pinned-single-selected"
                    | "process-panel"
                    | "process-waterfall"
                    | "process-wide-canvas"
                    | "quoted-reply"
                    | "startup-glass"
                    | "startup-glass-probe"
                    | "startup-glass-texture"
                    | "composer-live-telemetry"
                    | "glass-probe"
                    | "surfaces"
                    | "message-actions"
                    | "pinned-multi"
                    | "pinned-two"
                    | "pinned-probe"
                    | "composer-telemetry"
                    | "privacy-guide"
                    | "follow-system")
            );
        let platform = match os() {
            Os::MacOs => Platform::Mac(os_version()),
            #[cfg(windows)]
            Os::Windows => Platform::Windows(windows_build()),
            _ => Platform::Linux,
        };
        #[cfg(target_os = "macos")]
        let reduce_transparency = matches!(platform, Platform::Mac(_))
            && !deterministic_capture
            && nsh_platform_macos::objc2_app_kit::NSWorkspace::sharedWorkspace()
                .accessibilityDisplayShouldReduceTransparency();
        #[cfg(windows)]
        let reduce_transparency = windows_registry::CURRENT_USER
            .open(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
            .and_then(|key| key.get_u32("EnableTransparency"))
            .unwrap_or(0)
            == 0;
        #[cfg(not(any(target_os = "macos", windows)))]
        let reduce_transparency = false;
        Self {
            platform,
            dark: theme.is_dark(),
            glass_opacity: 72,
            reduce_transparency,
            deterministic_capture,
        }
    }
    pub fn backdrop(self, popup: bool) -> Backdrop {
        if self.deterministic_capture || self.reduce_transparency {
            return Backdrop::None;
        }
        let base = match self.platform {
            Platform::Mac((14.., _)) => Backdrop::Sidebar,
            Platform::Windows(22621..) => Backdrop::Window,
            _ => return Backdrop::None,
        };
        if popup { Backdrop::Popover } else { base }
    }
    pub(super) fn glass(self) -> bool {
        matches!(self.platform, Platform::Mac((26.., _))) && self.backdrop(false) != Backdrop::None
    }
    pub(super) fn alpha(self) -> f32 {
        if self.backdrop(false) == Backdrop::None {
            return 1.;
        }
        let s = (self.glass_opacity.clamp(40, 100) as f32 - 40.) / 60.;
        (if self.dark { 0.88 } else { 0.85 }) * (1.0 - s).powf(2.0)
    }
}

pub fn backdrop(popup: bool) -> Backdrop {
    // Recheck preferences on activation without rebuilding the views that own drafts.
    let _ = window_state();
    SurfaceEffectPolicy::current(FrostTheme::Paper).backdrop(popup)
}
pub fn shell_color(theme: FrostTheme, glass_opacity: u8) -> Hsla {
    if capture()
        && matches!(
            std::env::var("PEER_NSH_CAPTURE_SUITE").as_deref(),
            Ok("pinned-probe" | "startup-glass-probe")
        )
    {
        return theme.palette().state_success.opacity(0.72);
    }
    let policy = SurfaceEffectPolicy {
        glass_opacity,
        ..SurfaceEffectPolicy::current(theme)
    };
    let _ = window_state();
    theme.palette().chrome_canvas.opacity(policy.alpha())
}

pub fn sidebar(theme: FrostTheme) -> FrostPalette {
    let mut p = theme.palette();
    if SurfaceEffectPolicy::current(theme).backdrop(false) != Backdrop::None {
        // Use stronger neutral ink on the system material, leaving paper intact.
        p.graphite_soft = p.chrome_ink;
        p.graphite_fade = p.chrome_ink;
        p.graphite_mute = p.chrome_ink;
        p.chrome_glass_hover = if theme.is_dark() {
            white().opacity(0.075)
        } else {
            black().opacity(0.055)
        };
        p.chrome_glass_row_active = white().opacity(if theme.is_dark() { 0.14 } else { 0.68 });
        p.row_active_bg = p.chrome_glass_row_active;
    }
    p
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    Tray,
    Peek,
    Search,
    Composer,
}

impl Panel {
    fn material(self) -> MacOsBackdropMaterial {
        match self {
            Self::Search => MacOsBackdropMaterial::HudWindow,
            Self::Composer | Self::Peek | Self::Tray => MacOsBackdropMaterial::Popover,
        }
    }
}

pub fn floating(card: View, theme: FrostTheme) -> View {
    if SurfaceEffectPolicy::current(theme).glass() {
        card.bg(white().opacity(0.))
            .border_curve(super::theme::CURVE)
            .glass_effect(GlassEffect::Regular.interactive())
            .glass_tint_color(None)
    } else {
        card
    }
}

pub(super) fn pin_highlight(dark: bool, selected: bool) -> Hsla {
    white().opacity(if !selected {
        0.
    } else if dark {
        0.045
    } else {
        0.10
    })
}
pub(super) fn startup_material(theme: FrostTheme) -> View {
    let policy = SurfaceEffectPolicy::current(theme);
    let layer = view().absolute().inset_0().bg(white().opacity(0.));
    if policy.glass() {
        layer
            .glass_effect(GlassEffect::Clear)
            .glass_tint_color(None)
    } else if policy.backdrop(false) == Backdrop::None {
        layer.bg(theme.palette().chrome_canvas)
    } else {
        // The window already owns Sidebar / Mica behind the transparent shell.
        layer
    }
}

pub(super) fn pinned_plate(card: View, theme: FrostTheme) -> View {
    let policy = SurfaceEffectPolicy::current(theme);
    let plate = view()
        .relative()
        .w_full()
        .test_id("pinned-plate")
        .rounded(px(16.))
        .border_curve(super::theme::CURVE)
        .py(px(12.))
        .px(px(10.));
    if policy.glass() {
        // AppKit can resolve Regular to a solid fallback when the host is
        // inactive. Composite the material separately so underlying colours
        // always contribute without fading the cats, controls or their labels.
        let glass = view()
            .absolute()
            .inset_0()
            .rounded(px(16.))
            .border_curve(super::theme::CURVE)
            .bg(white().opacity(0.))
            .glass_effect(GlassEffect::Clear)
            .glass_tint_color(None)
            .opacity(0.22);
        return plate
            .bg(white().opacity(if theme.is_dark() { 0.085 } else { 0.44 }))
            .shadow(super::theme::rim(theme))
            .child(glass)
            .child(
                view()
                    .absolute()
                    .inset_0()
                    .rounded(px(16.))
                    .border_t_1()
                    .border_color(white().opacity(if theme.is_dark() { 0.14 } else { 0.95 }))
                    .pointer_events(nsh_core::PointerEvents::None),
            )
            .child(card);
    }
    let plate = plate.child(card);
    if policy.backdrop(false) == Backdrop::None {
        return plate.bg(theme.palette().paper_sunken);
    }
    let plate = plate.bg(white().opacity(if theme.is_dark() { 0.08 } else { 0.32 }));
    if matches!(policy.platform, Platform::Mac(_)) {
        let mut effect = MacOsBackdrop::default();
        effect.material = MacOsBackdropMaterial::Sidebar;
        effect.blending = MacOsBackdropBlending::BehindWindow;
        effect.state = MacOsBackdropState::Active;
        plate.macos_backdrop(Some(effect))
    } else {
        plate
    }
}

pub fn panel_palette(theme: FrostTheme, panel: Panel) -> FrostPalette {
    let mut p = theme.palette();
    if SurfaceEffectPolicy::current(theme).native_panel(panel) {
        p.graphite_soft = p.chrome_ink;
        p.graphite_fade = p.chrome_ink;
        p.graphite_mute = p.chrome_ink;
        p.paper_sunken = if theme.is_dark() {
            white().opacity(0.04)
        } else {
            black().opacity(0.03)
        };
        p.control_fill = white().opacity(if theme.is_dark() { 0.12 } else { 0.48 });
        p.paper_raised = p.control_fill;
        p.paper_hover = p.menu_item_hover;
        p.segment_track = p.paper_sunken;
        p.segment_active_bg = p.control_fill;
    }
    p
}

impl SurfaceEffectPolicy {
    fn native_panel(self, panel: Panel) -> bool {
        self.backdrop(true) != Backdrop::None
            && (panel == Panel::Tray || matches!(self.platform, Platform::Mac(_)))
    }
    fn tint(self, theme: FrostTheme) -> Hsla {
        theme
            .material_tint()
            .opacity(match (self.glass(), self.dark) {
                (true, _) => 0.,
                (false, false) => 0.42,
                (false, true) => 0.48,
            })
    }
}

pub fn popup_veil(theme: FrostTheme) -> Hsla {
    SurfaceEffectPolicy::current(theme).tint(theme)
}

pub fn popover(theme: Signal<FrostTheme>, panel: Panel) -> View {
    let policy = SurfaceEffectPolicy::current(theme.get());
    let tint = policy.tint(theme.get());
    let card = view()
        .rounded(px(RADIUS_POPOVER))
        .border_curve(super::theme::CURVE);
    // Standalone popups already have a window shadow.
    let card = if panel == Panel::Tray {
        card
    } else {
        card.style_with(move |s| s.shadow(popover_shadow(theme.get())))
    };
    if !policy.native_panel(panel) {
        return card
            .border_1()
            .border_color(theme.get().palette().hairline)
            .bg(move || theme.get().palette().paper_raised)
            .overflow_hidden();
    }
    let frame = if policy.glass() {
        card.glass_effect(GlassEffect::Regular)
            .glass_tint_color(None)
    } else if matches!(policy.platform, Platform::Mac(_)) {
        let mut b = MacOsBackdrop::default();
        b.material = panel.material();
        b.blending = if panel == Panel::Tray {
            MacOsBackdropBlending::BehindWindow
        } else {
            MacOsBackdropBlending::WithinWindow
        };
        b.state = MacOsBackdropState::Active;
        card.macos_backdrop(Some(b)).bg(tint)
    } else {
        card.bg(tint)
    };
    frame.overflow_hidden()
}

/// One native backing layer per island. Keep the input and its responders
/// outside the backing view so material changes never remount the editor.
pub(crate) fn island(theme: FrostTheme, radius: f32, dock: bool) -> View {
    let native = SurfaceEffectPolicy::current(theme).glass();
    let p = theme.palette();
    let material = view()
        .absolute()
        .inset_0()
        .rounded(px(radius))
        .border_curve(super::theme::CURVE)
        .pointer_events(nsh_core::PointerEvents::None)
        .when(native, |v| {
            v.glass_effect(GlassEffect::Clear)
                .glass_tint_color(None)
                .opacity(0.20)
        });
    let tint = if theme.is_dark() {
        p.control_composer.opacity(if dock { 0.98 } else { 0.96 })
    } else {
        white().opacity(if dock { 0.98 } else { 0.96 })
    };
    view()
        .relative()
        .rounded(px(radius))
        .border_curve(super::theme::CURVE)
        .shadow(super::theme::popover_shadow(theme))
        .child(
            view()
                .absolute()
                .inset_0()
                .rounded(px(radius))
                .border_curve(super::theme::CURVE)
                .pointer_events(nsh_core::PointerEvents::None)
                .bg(if native { tint } else { p.control_composer })
                .child(material)
                .child(
                    view()
                        .absolute()
                        .inset_0()
                        .rounded(px(radius))
                        .border_t_1()
                        .border_color(white().opacity(if theme.is_dark() { 0.18 } else { 0.96 }))
                        .pointer_events(nsh_core::PointerEvents::None),
                ),
        )
}

pub(crate) fn panel_fill(theme: FrostTheme, inspector: bool) -> Hsla {
    let p = theme.palette();
    if SurfaceEffectPolicy::current(theme).backdrop(false) == Backdrop::None {
        return p.chrome_canvas;
    }
    if theme.is_dark() {
        p.chrome_canvas.opacity(if inspector { 0.91 } else { 0.90 })
    } else {
        p.chrome_canvas.opacity(if inspector { 0.90 } else { 0.87 })
    }
}
pub(crate) fn inspector(theme: Signal<FrostTheme>) -> View {
    view()
        .overflow_hidden()
        .bg(move || panel_fill(theme.get(), true))
}
pub(crate) fn sheet(theme: Signal<FrostTheme>) -> View {
    view()
        .rounded(px(super::theme::RADIUS_SHEET))
        .border_curve(super::theme::CURVE)
        .bg(move || white().opacity(if theme.get().is_dark() { 0.065 } else { 0.62 }))
        .border_t(px(0.5))
        .border_color(white().opacity(if theme.get().is_dark() { 0.12 } else { 0.85 }))
        .overflow_hidden()
}
// The underlying scroll layer is sharp. End the transition *before* the
// controls, then cover their whole footprint, including a growing IME editor.
pub(crate) const HEADER_FADE: f32 = 52.;
pub(crate) const DOCK_FADE: f32 = 16.;
pub(crate) fn edge(theme: FrostTheme, top: bool) -> View {
    let color = if top {
        theme.palette().paper_sheet
    } else {
        super::theme::stage(theme)
    };
    let layer = || {
        view()
            .absolute()
            .left(px(0.))
            .right(px(0.))
            .pointer_events(nsh_core::PointerEvents::None)
    };
    let backing = layer().bg(color);
    let ramp = layer()
        .h(px(if top { HEADER_FADE } else { DOCK_FADE }))
        .bg_linear_to_b();
    if top {
        let height = super::theme::CARD_HEADER_HEIGHT;
        layer()
            .top(px(0.))
            .h(px(height + HEADER_FADE))
            .child(backing.top(px(0.)).h(px(height)))
            .child(
                ramp.top(px(height))
                    .gradient_from(color)
                    .gradient_to(color.opacity(0.)),
            )
    } else {
        layer()
            .inset_0()
            .child(
                ramp.top(px(0.))
                    .gradient_from(color.opacity(0.))
                    .gradient_to(color),
            )
            .child(backing.top(px(DOCK_FADE)).bottom(px(0.)))
    }
}

pub(crate) fn window_glass(theme: FrostTheme) -> View {
    view()
        .absolute()
        .inset_0()
        .pointer_events(nsh_core::PointerEvents::None)
        .when(SurfaceEffectPolicy::current(theme).glass(), |v| {
            v.glass_effect(GlassEffect::Clear)
                .glass_tint_color(None)
                .opacity(0.20)
        })
}
#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::color::{black, white};

    fn policy(platform: Platform) -> SurfaceEffectPolicy {
        SurfaceEffectPolicy {
            platform,
            dark: false,
            glass_opacity: 72,
            reduce_transparency: false,
            deterministic_capture: false,
        }
    }
    #[test]
    fn composer_material_and_live_translucency() {
        assert!(matches!(
            Panel::Composer.material(),
            MacOsBackdropMaterial::Popover
        ));
        let mut p = policy(Platform::Mac((15, 0)));
        let normal = p.alpha();
        p.glass_opacity = 100;
        assert!(p.alpha() < normal);
        p.glass_opacity = 40;
        assert!(p.alpha() > normal);
        p.reduce_transparency = true;
        assert_eq!(p.alpha(), 1.);
    }
    #[test]
    fn platform_matrix_and_accessibility_override() {
        use Platform::*;
        for (platform, main, is_glass) in [
            (Mac((13, 6)), Backdrop::None, false),
            (Mac((14, 0)), Backdrop::Sidebar, false),
            (Mac((15, 6)), Backdrop::Sidebar, false),
            (Mac((26, 0)), Backdrop::Sidebar, true),
            (Windows(19045), Backdrop::None, false),
            (Windows(22000), Backdrop::None, false),
            (Windows(22621), Backdrop::Window, false),
            (Linux, Backdrop::None, false),
        ] {
            for dark in [false, true] {
                for deterministic_capture in [false, true] {
                    for reduce_transparency in [false, true] {
                        let p = SurfaceEffectPolicy {
                            dark,
                            deterministic_capture,
                            reduce_transparency,
                            ..policy(platform)
                        };
                        let solid =
                            deterministic_capture || reduce_transparency || main == Backdrop::None;
                        assert_eq!(p.backdrop(false), if solid { Backdrop::None } else { main });
                        assert_eq!(
                            p.backdrop(true),
                            if solid {
                                Backdrop::None
                            } else {
                                Backdrop::Popover
                            }
                        );
                        assert_eq!(p.glass(), !solid && is_glass);
                        assert_eq!(p.alpha() == 1., solid);
                    }
                }
            }
        }
    }
    #[test]
    fn opaque_fallback_ink_survives_both_wallpaper_extremes() {
        for theme in [FrostTheme::Paper, FrostTheme::Obsidian] {
            let dark = theme.is_dark();
            let palette = theme.palette();
            for (reduce_transparency, deterministic_capture) in [(true, false), (false, true)] {
                let p = SurfaceEffectPolicy {
                    dark,
                    reduce_transparency,
                    deterministic_capture,
                    ..policy(Platform::Mac((14, 0)))
                };
                let background = if dark { white() } else { black() }
                    .blend(palette.chrome_canvas.opacity(p.alpha()));
                for surface in [
                    background,
                    background.blend(palette.chrome_glass_hover),
                    background.blend(palette.chrome_glass_row_active),
                ] {
                    for ink in [palette.graphite_base, palette.chrome_ink] {
                        let ratio = ink.contrast_ratio(surface);
                        assert!(ratio >= 4.5, "{theme:?} fallback: {ratio}");
                    }
                }
            }
        }
    }
    #[test]
    fn native_curve_and_panel_coverage() {
        for (dark, start, default) in [(false, 0.85, 0.18511), (true, 0.88, 0.19164)] {
            for (glass_opacity, expected) in [(40, start), (72, default), (100, 0.)] {
                let p = SurfaceEffectPolicy {
                    dark,
                    glass_opacity,
                    ..policy(Platform::Mac((26, 0)))
                };
                assert!((p.alpha() - expected).abs() < 0.00001);
                assert!(p.native_panel(Panel::Composer));
            }
        }
        let source = include_str!("surface_effects.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        assert!(
            !source
                .split("pub fn popover(")
                .last()
                .unwrap()
                .contains(".inset(")
        );
    }
}
