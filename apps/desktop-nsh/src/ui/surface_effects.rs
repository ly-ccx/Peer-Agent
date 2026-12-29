//! Native window material, local glass and the opaque fallback share one policy.
#![forbid(unsafe_code)]
use super::theme::{
    CURVE, CURVE_PILL, FrostPalette, FrostTheme, RADIUS_PILL, RADIUS_POPOVER, glass_pill_shadow,
    popover_shadow,
};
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
        let capture_glass = std::env::var("PEER_NSH_CAPTURE_GLASS").as_deref() == Ok("1");
        let suite = std::env::var("PEER_NSH_CAPTURE_SUITE").ok();
        let suite_allows_glass = suite.as_deref().is_some_and(|s| {
            s.starts_with("r42-")
                || s.starts_with("r43-")
                || s.starts_with("r44-native-")
                || s.starts_with("r45-native-")
                || matches!(
                    s,
                    "r25-timeline"
                        | "r25-work"
                        | "r25-font"
                        | "r25-quota"
                        | "r24-scroll"
                        | "r24-quote"
                        | "r24-empty"
                        | "r23-chat"
                        | "r23-process"
                        | "r23-peer"
                        | "r23-research"
                        | "r23-appearance"
                        | "tahoe-chat"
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
                        | "follow-system"
                )
        });
        let deterministic_capture = capture() && !capture_glass && !suite_allows_glass;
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
    pub(crate) fn glass(self) -> bool {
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

/// Returns `false` when an interactive desktop window is unfocused so its chrome
/// quietly settles to a calm opaque surface instead of letting background wallpaper
/// bleed through inactive windows (`longbridge/nsh#6571`). Offscreen capture suites
/// and headless tests without a host window keep active translucency deterministic.
pub(crate) fn window_focused() -> bool {
    if capture() {
        return true;
    }
    window_state().is_none_or(|w| w.focused)
}

/// Returns a `MacOsBackdrop` strictly on macOS 14–15 (`#6571`).
/// On macOS 26+ this ALWAYS returns `None` because an explicit `macos.backdrop`
/// overrides and suppresses `NSGlassEffectView` (`nsh-platform-macos/src/visual.rs`).
pub(crate) fn pre_liquid_macos_backdrop(
    policy: SurfaceEffectPolicy,
    material: MacOsBackdropMaterial,
    blending: MacOsBackdropBlending,
) -> Option<MacOsBackdrop> {
    if policy.backdrop(false) == Backdrop::None
        || !matches!(policy.platform, Platform::Mac((14..=15, _)))
    {
        return None;
    }
    let mut effect = MacOsBackdrop::default();
    effect.material = material;
    effect.blending = blending;
    effect.state = MacOsBackdropState::Active;
    Some(effect)
}

/// Whisper-light calibrated `glassTintColor` for interactive Liquid Glass capsules
/// (`#6571`: dark ~0.06 white, light ~0.22 white so refraction & pointer sheen stay vivid).
pub(crate) fn interactive_glass_tint(theme: FrostTheme) -> Hsla {
    white().opacity(if theme.is_dark() { 0.06 } else { 0.22 })
}

/// Interactive Liquid Glass (`GlassEffect::Regular.interactive()`) for live desktop windows
/// on macOS 26/27+ (enabling native press swell and pointer highlight). Inside offscreen
/// AppKit `cacheDisplayInRect_toBitmapImageRep` captures (`capture() == true`), falls back
/// to non-interactive `GlassEffect::Regular` so macOS 27+'s `ClippedGlass` content view
/// never clears the shared software bitmap of enclosing clipped panes.
pub(crate) fn interactive_regular_glass() -> nsh_core::Glass {
    if capture() {
        GlassEffect::Regular.into()
    } else {
        GlassEffect::Regular.interactive()
    }
}

/// Calibrated `glassTintColor` for floating glass panels & popovers over dense content
/// (`#6571`: light ~0.28 material tint to stay airy without turning gray, dark ~0.56).
pub(crate) fn panel_glass_tint(theme: FrostTheme) -> Hsla {
    theme
        .material_tint()
        .opacity(if theme.is_dark() { 0.56 } else { 0.28 })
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
    if !window_focused() {
        return theme.palette().chrome_canvas;
    }
    theme.palette().chrome_canvas.opacity(policy.alpha())
}

pub fn sidebar(theme: FrostTheme) -> FrostPalette {
    let mut p = theme.palette();
    if SurfaceEffectPolicy::current(theme).backdrop(false) != Backdrop::None {
        // Use stronger neutral ink on the system material, leaving paper intact.
        p.graphite_soft = p.chrome_ink;
        p.graphite_fade = p.chrome_ink;
        p.graphite_mute = p.chrome_ink;
        p.input_placeholder = p.chrome_ink;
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
            .border_curve(CURVE)
            .glass_effect(interactive_regular_glass())
            .glass_tint_color(Some(interactive_glass_tint(theme).into()))
            .backdrop_blur(px(24.0))
    } else {
        card
    }
}

/// Interactive circular Liquid Glass capsule (`longbridge/nsh#6571`):
/// - Uses `BorderCurve::Circular` for true pill geometry;
/// - On macOS 26+: bare `GlassEffect::Regular.interactive()` with whisper-light calibrated
///   `glassTintColor` (~0.06 dark / ~0.22 light), zero smothering opaque fill, and subtle
///   0.5pt hairline lift shadow;
/// - On macOS 14–15, Windows, Linux, and deterministic captures: crisp frosted/solid fallback.
pub fn interactive_glass_pill(card: View, theme: FrostTheme) -> View {
    let policy = SurfaceEffectPolicy::current(theme);
    let card = card.border_curve(CURVE_PILL);
    if policy.glass() {
        card.bg(white().opacity(0.))
            .glass_effect(interactive_regular_glass())
            .glass_tint_color(Some(interactive_glass_tint(theme).into()))
            .backdrop_blur(px(24.0))
            .shadow(glass_pill_shadow(theme))
    } else if let Some(b) = pre_liquid_macos_backdrop(
        policy,
        MacOsBackdropMaterial::Popover,
        MacOsBackdropBlending::WithinWindow,
    ) {
        let p = theme.palette();
        card.macos_backdrop(Some(b))
            .bg(p
                .paper_raised
                .opacity(if theme.is_dark() { 0.56 } else { 0.72 }))
            .shadow(popover_shadow(theme))
    } else {
        card.bg(theme.palette().paper_raised)
            .shadow(popover_shadow(theme))
    }
}

/// Like [`floating`], but preserves a semantic tint veil (such as amber warning bars or
/// feedback toasts) on an explicit layer above the full-strength native glass surface so
/// macOS 26 Tahoe never strips the caller's background fill.
/// Append foreground children *after* calling this helper so the veil stays behind content.
/// Callers must already be a positioned container (`.relative()` for flow bars, or wrapped
/// in an outer `.absolute()` box); this helper must never overwrite `.absolute()`.
pub fn floating_tinted(card: View, theme: FrostTheme, tint: Hsla) -> View {
    if SurfaceEffectPolicy::current(theme).glass() {
        card.overflow_hidden()
            .bg(white().opacity(0.))
            .border_curve(CURVE)
            .glass_effect(interactive_regular_glass())
            .glass_tint_color(Some(interactive_glass_tint(theme).into()))
            .backdrop_blur(px(24.0))
            .child(
                view()
                    .test_id("floating-tint-veil")
                    .absolute()
                    .inset_0()
                    .bg(tint)
                    .pointer_events(nsh_core::PointerEvents::None),
            )
    } else {
        card.bg(theme.palette().paper_raised.blend(tint))
    }
}

/// Like [`floating_tinted`], but uses passive non-interactive glass so
/// macOS 26/27 `HitTarget::InteractiveGlass` never intercepts clicks on
/// embedded action/close buttons (e.g. feedback toast `×`).
pub fn floating_tinted_passive(card: View, theme: FrostTheme, tint: Hsla) -> View {
    if SurfaceEffectPolicy::current(theme).glass() {
        card.overflow_hidden()
            .bg(white().opacity(0.))
            .border_curve(CURVE)
            .glass_effect(GlassEffect::Regular)
            .glass_tint_color(Some(panel_glass_tint(theme).into()))
            .backdrop_blur(px(24.0))
            .child(
                view()
                    .test_id("floating-tint-veil")
                    .absolute()
                    .inset_0()
                    .bg(tint)
                    .pointer_events(nsh_core::PointerEvents::None),
            )
    } else {
        card.bg(theme.palette().paper_raised.blend(tint))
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
        .rounded(px(super::theme::RADIUS_PANEL))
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
            .rounded(px(super::theme::RADIUS_PANEL))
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
                    .rounded(px(super::theme::RADIUS_PANEL))
                    .border_t_1()
                    .border_color(white().opacity(if theme.is_dark() { 0.14 } else { 0.80 }))
                    .pointer_events(nsh_core::PointerEvents::None),
            )
            .child(card);
    }
    let plate = plate.child(card);
    if policy.backdrop(false) == Backdrop::None {
        return plate.bg(theme.palette().paper_sunken);
    }
    let plate = plate.bg(white().opacity(if theme.is_dark() { 0.08 } else { 0.32 }));
    if let Some(effect) = pre_liquid_macos_backdrop(
        policy,
        MacOsBackdropMaterial::UnderWindowBackground,
        MacOsBackdropBlending::BehindWindow,
    ) {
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
        p.input_placeholder = p.chrome_ink;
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
    let t = theme.get();
    let policy = SurfaceEffectPolicy::current(t);
    let tint = policy.tint(t);
    let card = view()
        .rounded(px(RADIUS_POPOVER))
        .border_curve(CURVE)
        .cursor(nsh_core::Cursor::Default);
    // Standalone popups already have a window shadow; floating glass panels use
    // the lighter 0.5pt hairline lift per `#6571`.
    let card = if panel == Panel::Tray {
        card
    } else if policy.glass() {
        card.style_with(move |s| {
            s.shadow(glass_pill_shadow(theme.get()))
                .cursor(nsh_core::Cursor::Default)
        })
    } else {
        card.style_with(move |s| {
            s.shadow(popover_shadow(theme.get()))
                .cursor(nsh_core::Cursor::Default)
        })
    };
    if !policy.native_panel(panel) {
        return card
            .bg(move || theme.get().palette().paper_raised)
            .overflow_hidden();
    }
    let frame = if policy.glass() {
        card.glass_effect(GlassEffect::Regular)
            .glass_tint_color(Some(panel_glass_tint(t).into()))
            .backdrop_blur(px(24.0))
    } else if let Some(b) = pre_liquid_macos_backdrop(
        policy,
        panel.material(),
        if panel == Panel::Tray {
            MacOsBackdropBlending::BehindWindow
        } else {
            MacOsBackdropBlending::WithinWindow
        },
    ) {
        card.macos_backdrop(Some(b)).bg(tint)
    } else {
        card.bg(tint)
    };
    frame.overflow_hidden()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Material {
    Solid,
    Regular,
    WithinWindow,
    Direct2D,
}

impl SurfaceEffectPolicy {
    fn local_material(self, overlapping: bool) -> Material {
        if self.backdrop(false) == Backdrop::None {
            return Material::Solid;
        }
        match self.platform {
            Platform::Mac((26.., _)) => Material::Regular,
            Platform::Mac((14..=15, _)) if !overlapping => Material::WithinWindow,
            // The main conversation stage draws directly into the window target.
            Platform::Windows(22621..) if !overlapping => Material::Direct2D,
            _ => Material::Solid,
        }
    }
}

// Subscribe only inside decorative leaves. Changes to accessibility preferences,
// window geometry and menus must never remount an editor or a scrolling list.
fn material(theme: FrostTheme) -> Material {
    let window = window_state();
    let policy = SurfaceEffectPolicy::current(theme);
    let overlapping = !policy.glass()
        && (window.is_some_and(|w| {
            let size = w.content_bounds.size;
            size.width.0 < 720. || size.height.0 < 480.
        }) || use_context::<super::airspace::OverlayAirspaceCoordinator>()
            .is_some_and(|a| a.is_active()));
    policy.local_material(overlapping)
}

fn plate(radius: f32) -> View {
    view()
        .absolute()
        .inset_0()
        .rounded(px(radius))
        .border_curve(super::theme::CURVE)
        .pointer_events(nsh_core::PointerEvents::None)
}

fn backing(theme: FrostTheme, radius: f32, kind: Material) -> View {
    let base = theme.palette().control_composer;
    let layer = plate(radius);
    let layer = match kind {
        Material::Regular => layer
            .glass_effect(GlassEffect::Regular)
            .glass_tint_color(None),
        Material::WithinWindow => layer.macos_backdrop(Some(MacOsBackdrop::default())),
        Material::Direct2D => layer.backdrop_blur(px(18.)),
        Material::Solid => layer.bg(base),
    };
    // Only the front veil is translucent. Keep the sampling surface at full strength.
    plate(radius).child(layer.test_id("island-material")).child(
        plate(radius)
            .test_id("island-veil")
            .bg(base.opacity(if theme.is_dark() { 0.22 } else { 0.18 }))
            .border_t_1()
            .border_color(white().opacity(if theme.is_dark() { 0.16 } else { 0.80 })),
    )
}

/// The highlight inside a header pill has circular ends, including when an
/// icon grows into a wider count button. Keep the original hit and focus node.
pub(crate) fn header_action(control: View) -> View {
    control.rounded(px(RADIUS_PILL)).border_curve(CURVE_PILL)
}

pub(crate) fn header_island(theme: FrostTheme, right: bool) -> View {
    let base = if SurfaceEffectPolicy::current(theme).glass() {
        interactive_glass_pill(view().relative().rounded(px(18.)), theme)
    } else {
        island(theme, 18.).border_curve(CURVE_PILL)
    };
    base.h(px(36.))
        .px(px(if right { 6. } else { 8. }))
        .flex_row()
        .items_center()
        .gap(px(if right { 4. } else { 6. }))
        .when(right, |v| v.flex_shrink_0())
        .when(!right, |v| v.min_w_0())
}

pub(crate) fn island(theme: FrostTheme, radius: f32) -> View {
    let kind = computed(move || material(theme));
    view()
        .relative()
        .rounded(px(radius))
        .border_curve(super::theme::CURVE)
        .shadow(super::theme::popover_shadow(theme))
        .child(dynamic(move || backing(theme, radius, kind.get())))
}

pub(crate) fn panel_fill(theme: FrostTheme, inspector: bool) -> Hsla {
    let p = theme.palette();
    if SurfaceEffectPolicy::current(theme).backdrop(false) == Backdrop::None || !window_focused() {
        return p.chrome_canvas;
    }
    if theme.is_dark() {
        p.chrome_canvas.opacity(if inspector { 0.91 } else { 0.90 })
    } else {
        p.chrome_canvas.opacity(if inspector { 0.90 } else { 0.87 })
    }
}
pub(crate) fn inspector(theme: Signal<FrostTheme>) -> View {
    // A standalone column needs a definite scroll height. The resize handle
    // owns the only separator shared by the center and inspector.
    view()
        .h_full()
        .overflow_hidden()
        .bg(move || panel_fill(theme.get(), false))
        .relative()
}
pub(crate) fn sheet(theme: Signal<FrostTheme>) -> View {
    // `#6571` Mode 1 & Peer Native OS rule: content reading cards (right Work Panel
    // matters/workbench/archive cards and structured conversation cards) keep a crisp
    // opaque reading surface (`paper_raised`) over the translucent glass chrome frame,
    // never a washed-out translucent glass layer that reduces legibility.
    let t = theme.get();
    let card = view()
        .relative()
        .rounded(px(super::theme::RADIUS_SHEET))
        .border_curve(super::theme::CURVE)
        .bg(move || theme.get().palette().paper_raised)
        .overflow_hidden();
    if !SurfaceEffectPolicy::current(t).glass() {
        return card;
    }
    card.shadow(super::theme::rim(t))
}
// Keep the insets even when native material makes the opaque guards unnecessary.
pub(crate) const HEADER_FADE: f32 = 52.;
pub(crate) const DOCK_FADE: f32 = 16.;
pub(crate) fn header_guard(theme: FrostTheme) -> impl IntoElement {
    when(
        move || material(theme) == Material::Solid,
        move || opaque_header(theme),
    )
}

/// Soft vertical gradient fade behind the top floating header islands when native glass
/// is active so scrolled message text dissolves cleanly before the top window edge
/// without leaving half-clipped lines above the rounded capsules. Does not emit
/// `opaque-edge` test id.
pub(crate) fn header_fade(theme: FrostTheme) -> impl IntoElement {
    when(
        move || material(theme) != Material::Solid,
        move || {
            let color = theme.palette().paper_sheet;
            let layer = || {
                view()
                    .absolute()
                    .left(px(0.))
                    .right(px(0.))
                    .pointer_events(nsh_core::PointerEvents::None)
            };
            layer()
                .top(px(0.))
                .h(px(super::theme::CARD_HEADER_HEIGHT))
                .child(layer().top(px(0.)).h(px(12.)).bg(color))
                .child(
                    layer()
                        .top(px(12.))
                        .h(px(super::theme::CARD_HEADER_HEIGHT - 12.))
                        .bg_linear_to_b()
                        .gradient_from(color.opacity(0.96))
                        .gradient_to(color.opacity(0.)),
                )
        },
    )
}

/// Fade only the messages, measured upwards from the bottom of the viewport.
/// The opaque reading surface and its ambient color stay behind the whole dock.
pub(crate) fn dock_fade<T: Styled>(feed: T, bottom: impl Fn() -> f32 + 'static) -> T {
    feed.mask_linear(nsh_core::geometry::deg(0.), move || {
        let inset = bottom();
        vec![
            (black().opacity(0.), px(inset)).into(),
            (black(), px(inset + DOCK_FADE)).into(),
        ]
    })
}

fn opaque_header(theme: FrostTheme) -> View {
    let color = theme.palette().paper_sheet;
    let height = super::theme::CARD_HEADER_HEIGHT;
    let layer = || {
        view()
            .absolute()
            .left(px(0.))
            .right(px(0.))
            .pointer_events(nsh_core::PointerEvents::None)
    };
    layer()
        .top(px(0.))
        .h(px(height + HEADER_FADE))
        .child(
            layer()
                .test_id("opaque-edge")
                .top(px(0.))
                .h(px(height))
                .bg(color),
        )
        .child(
            layer()
                .top(px(height))
                .h(px(HEADER_FADE))
                .bg_linear_to_b()
                .gradient_from(color)
                .gradient_to(color.opacity(0.)),
        )
}

pub(crate) static GLASS_MOUNT_COUNT: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

pub(crate) fn window_glass(theme: Signal<FrostTheme>) -> View {
    GLASS_MOUNT_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    #[cfg(test)]
    if let Some(probe) = use_context::<crate::ui::runtime_fields::MountProbe>() {
        probe
            .glass_mounts
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    let _ = theme.get_untracked();
    // Single-layer Liquid Glass rule (`longbridge/nsh#6571`):
    // The window already owns the native behind-window `Backdrop::Sidebar` / Mica carrier.
    // Never mount a full-window `glassEffect` beneath leaf glass surfaces (`pinned_plate`,
    // `sheet`, `island`, `header_island`, `popover`, interactive glass pills) or AppKit
    // composites double-nested `NSGlassEffectView` rims that gray out transparency.
    view()
        .test_id("window-glass-layer")
        .absolute()
        .inset_0()
        .pointer_events(nsh_core::PointerEvents::None)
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
    fn material_fallback_matrix_never_stacks_within_window() {
        use Platform::*;
        for (os, expected) in [
            (Mac((26, 0)), Material::Regular),
            (Mac((14, 0)), Material::WithinWindow),
            (Mac((15, 0)), Material::WithinWindow),
            (Windows(22621), Material::Direct2D),
            (Windows(19045), Material::Solid),
            (Linux, Material::Solid),
        ] {
            let mut p = policy(os);
            assert_eq!(p.local_material(false), expected);
            assert_eq!(
                p.local_material(true),
                if expected == Material::Regular {
                    expected
                } else {
                    Material::Solid
                }
            );
            p.reduce_transparency = true;
            assert_eq!(p.local_material(false), Material::Solid);
        }
    }

    #[test]
    fn mounted_glass_is_full_strength_below_veil_with_no_opaque_guard() {
        use nsh_core::MountItem;
        use std::time::Duration;
        #[component]
        fn Islands() -> impl IntoElement {
            let t = FrostTheme::Paper;
            view()
                .child(header_guard(t))
                .child(island(t, 18.).h(px(36.)))
                .child(dock_fade(view().test_id("masked-feed").h(px(240.)), || {
                    124.
                }))
                .child(island(t, 22.).h(px(124.)).child(text("editor")))
        }
        for (version, native) in [(26, true), (13, false)] {
            let mut cfg = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<Islands>());
            cfg.environment.os = Os::MacOs;
            cfg.environment.os_version = (version, 0);
            let mut app = nsh_testing::Headless::start(cfg).unwrap();
            let mut styles = std::collections::HashMap::new();
            let mut batch = app.next_batch(Duration::from_secs(3));
            while let Some(b) = batch {
                for item in b.items {
                    if let MountItem::ViewStyle { id, style } = item {
                        if let Some(e) = &style.effects {
                            assert!(e.mask_images.is_empty() || e.backdrop_filters.is_empty());
                        }
                        styles.insert(id, style);
                    }
                }
                batch = app.next_batch(Duration::from_millis(50));
            }
            let nodes = app.screen().layout_nodes();
            let named = |name: &str| {
                nodes
                    .iter()
                    .filter(|n| n.test_id.as_deref() == Some(name))
                    .collect::<Vec<_>>()
            };
            // The fallback header still needs a solid guard. The dock only masks
            // messages, even on the solid fallback where a flat fill hid the ink.
            assert_eq!(named("opaque-edge").len(), if native { 0 } else { 1 });
            let feed = &styles[&named("masked-feed")[0].id];
            let masks = &feed.effects.as_ref().unwrap().mask_images;
            assert_eq!(masks.len(), 1);
            assert_eq!(
                masks[0].kind,
                nsh_core::GradientKind::Linear {
                    angle: nsh_core::geometry::deg(0.),
                }
            );
            assert_eq!(masks[0].stops[0], (black().opacity(0.), px(124.)).into());
            assert_eq!(masks[0].stops[1], (black(), px(124. + DOCK_FADE)).into());
            let layers = named("island-material");
            assert_eq!(layers.len(), 2);
            for (layer, radius) in layers.into_iter().zip([18., 22.]) {
                let s = &styles[&layer.id];
                assert_eq!(s.border_radius, px(radius));
                assert_eq!(s.opacity, 1.);
                assert_eq!(s.background_color.0 & 255, if native { 0 } else { 255 });
                assert!(
                    s.effects
                        .as_ref()
                        .is_none_or(|e| e.backdrop_filters.is_empty() && e.mask_images.is_empty())
                );
                if native {
                    assert_eq!(s.glass_effect, GlassEffect::Regular);
                }
                assert_eq!(styles[&layer.parent].background_color.0 & 255, 0);
                let siblings = nodes
                    .iter()
                    .filter(|n| n.parent == layer.parent)
                    .collect::<Vec<_>>();
                assert_eq!(siblings[0].id, layer.id);
                assert_eq!(siblings[1].test_id.as_deref(), Some("island-veil"));
                assert!((45..=47).contains(&(styles[&siblings[1].id].background_color.0 & 255)));
            }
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

    #[test]
    fn liquid_glass_never_sets_macos_backdrop_on_macos_26_and_calibrates_tints() {
        use Platform::*;
        // `#6571`: macOS 26+ must NEVER attach `macos_backdrop` (it overrides `glassEffect`).
        assert!(
            pre_liquid_macos_backdrop(
                policy(Mac((26, 0))),
                MacOsBackdropMaterial::UnderWindowBackground,
                MacOsBackdropBlending::BehindWindow,
            )
            .is_none()
        );
        // macOS 14-15 fallback retains `NSVisualEffectView` backdrop.
        for ver in [(14, 0), (15, 6)] {
            let b = pre_liquid_macos_backdrop(
                policy(Mac(ver)),
                MacOsBackdropMaterial::UnderWindowBackground,
                MacOsBackdropBlending::BehindWindow,
            );
            assert!(b.is_some(), "macOS {ver:?} must retain fallback backdrop");
        }
        // macOS 13, Windows, Linux, and reduced transparency return None.
        assert!(
            pre_liquid_macos_backdrop(
                policy(Mac((13, 6))),
                MacOsBackdropMaterial::Popover,
                MacOsBackdropBlending::BehindWindow,
            )
            .is_none()
        );
        assert!(
            pre_liquid_macos_backdrop(
                policy(Linux),
                MacOsBackdropMaterial::Popover,
                MacOsBackdropBlending::BehindWindow,
            )
            .is_none()
        );
        // `#6571` interactive pill glass tint calibration: dark ~0.06 white, light ~0.22 white.
        let light_tint = interactive_glass_tint(FrostTheme::Paper);
        let dark_tint = interactive_glass_tint(FrostTheme::Obsidian);
        assert!(
            (light_tint.a - 0.22).abs() < 0.01,
            "light tint alpha: {}",
            light_tint.a
        );
        assert!(
            (dark_tint.a - 0.06).abs() < 0.01,
            "dark tint alpha: {}",
            dark_tint.a
        );
    }

    #[test]
    fn window_glass_never_nests_glass_effect_under_leaf_surfaces() {
        use nsh_core::MountItem;
        use std::time::Duration;

        #[component]
        fn SingleLayerAudit() -> impl IntoElement {
            let theme = signal(FrostTheme::Paper);
            view()
                .w(px(900.0))
                .h(px(640.0))
                .relative()
                .child(window_glass(theme))
                .child(pinned_plate(
                    view().h(px(40.0)).child(text("Pinned")),
                    FrostTheme::Paper,
                ))
                .child(header_island(FrostTheme::Paper, false).child(text("Nav")))
                .child(interactive_glass_pill(
                    view().px(px(12.0)).h(px(32.0)).child(text("Bottom")),
                    FrostTheme::Paper,
                ))
                .child(
                    sheet(theme)
                        .test_id("reading-sheet")
                        .h(px(60.0))
                        .child(text("Card")),
                )
                .child(
                    popover(theme, Panel::Composer)
                        .h(px(60.0))
                        .child(text("Menu")),
                )
        }

        let mut cfg =
            nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<SingleLayerAudit>());
        cfg.environment.os = Os::MacOs;
        cfg.environment.os_version = (26, 0);
        let mut app = nsh_testing::Headless::start(cfg).unwrap();
        let mut styles = std::collections::HashMap::new();
        let mut batch = app.next_batch(Duration::from_secs(3));
        while let Some(b) = batch {
            for item in b.items {
                if let MountItem::ViewStyle { id, style } = item {
                    styles.insert(id, style);
                }
            }
            batch = app.next_batch(Duration::from_millis(50));
        }
        let nodes = app.screen().layout_nodes();
        let parent_of: std::collections::HashMap<_, _> =
            nodes.iter().map(|n| (n.id, n.parent)).collect();
        let glass_layer = nodes
            .iter()
            .find(|n| n.test_id.as_deref() == Some("window-glass-layer"))
            .expect("window-glass-layer mounted");
        assert!(
            styles
                .get(&glass_layer.id)
                .is_none_or(|s| s.glass_effect == GlassEffect::None),
            "window-glass-layer must not attach GlassEffect beneath leaf glass surfaces"
        );
        let mut glass_count = 0usize;
        for (id, style) in &styles {
            if style.glass_effect != GlassEffect::None {
                glass_count += 1;
                // On macOS 26+, glassEffect must never be overridden by macos_backdrop.
                assert!(
                    style.macos_backdrop.is_none(),
                    "node {id:?} set both glass_effect and macos_backdrop on macOS 26+"
                );
                // Walk ancestors to enforce single-layer glass rule (`#6571`).
                let mut cur = parent_of.get(id).copied();
                while let Some(anc) = cur {
                    if let Some(anc_style) = styles.get(&anc) {
                        assert_eq!(
                            anc_style.glass_effect,
                            GlassEffect::None,
                            "nested glass_effect detected: child {id:?} inside ancestor {anc:?}"
                        );
                    }
                    let next = parent_of.get(&anc).copied();
                    if next == Some(anc) {
                        break;
                    }
                    cur = next;
                }
            }
        }
        let reading_sheet = nodes
            .iter()
            .find(|n| n.test_id.as_deref() == Some("reading-sheet"))
            .expect("reading-sheet mounted");
        let sheet_style = styles
            .get(&reading_sheet.id)
            .expect("reading-sheet style recorded");
        assert_eq!(
            sheet_style.glass_effect,
            GlassEffect::None,
            "reading sheet cards must stay crisp solid reading paper (#6571 Mode 1)"
        );
        assert_eq!(
            sheet_style.background_color.0 & 255,
            255,
            "reading sheet cards must keep 100% opaque paper fill"
        );
        assert!(
            glass_count >= 4,
            "expected leaf glass surfaces mounted on macOS 26+, found {glass_count}"
        );
    }
}
