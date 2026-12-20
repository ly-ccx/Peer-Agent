//! Native window material, local glass and the opaque fallback share one policy.
#![forbid(unsafe_code)]
use super::theme::{FrostPalette, FrostTheme, RADIUS_POPOVER, popover_shadow};
use nsh_core::{
    GlassEffect, MacOsBackdrop, MacOsBackdropBlending, MacOsBackdropMaterial, MacOsBackdropState,
    color::Hsla,
    desktop::Backdrop,
    element::{View, desktop::window_state, os, os_version},
    geometry::px,
    platform::Os,
    prelude::*,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Mac((u16, u16)),
    // NSH checks the build itself when only the major/minor pair is available.
    Windows(Option<u32>),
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

impl SurfaceEffectPolicy {
    pub fn current(theme: FrostTheme) -> Self {
        let deterministic_capture = capture();
        let platform = match os() {
            Os::MacOs => Platform::Mac(os_version()),
            Os::Windows => Platform::Windows(None),
            _ => Platform::Linux,
        };
        #[cfg(target_os = "macos")]
        let reduce_transparency = matches!(platform, Platform::Mac(_))
            && !deterministic_capture
            && nsh_platform_macos::objc2_app_kit::NSWorkspace::sharedWorkspace()
                .accessibilityDisplayShouldReduceTransparency();
        #[cfg(not(target_os = "macos"))]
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
            Platform::Windows(None | Some(22621..)) => Backdrop::Window,
            _ => return Backdrop::None,
        };
        if popup { Backdrop::Popover } else { base }
    }
    fn glass(self) -> bool {
        matches!(self.platform, Platform::Mac((26.., _))) && self.backdrop(false) != Backdrop::None
    }
    fn alpha(self) -> f32 {
        if self.backdrop(false) == Backdrop::None {
            return 1.;
        }
        let s = (self.glass_opacity.clamp(40, 100) as f32 - 40.) / 60.;
        if self.dark {
            0.92 - 0.22 * s
        } else {
            0.90 - 0.24 * s
        }
    }
}

pub fn backdrop(popup: bool) -> Backdrop {
    // Recheck preferences on activation without rebuilding the views that own drafts.
    let _ = window_state();
    SurfaceEffectPolicy::current(FrostTheme::Paper).backdrop(popup)
}
pub fn shell_color(theme: FrostTheme, glass_opacity: u8) -> Hsla {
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
        // Soft paper ink alone fails AA on a black wallpaper. Use the stronger
        // neutral pair only over the exposed chrome, leaving paper tokens intact.
        p.graphite_soft = p.chrome_ink;
        p.graphite_fade = p.chrome_ink;
        p.graphite_mute = p.chrome_ink;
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

pub fn popover(theme: Signal<FrostTheme>, panel: Panel) -> View {
    let policy = SurfaceEffectPolicy::current(theme.get());
    let p = theme.get().palette();
    let card = view()
        .rounded(px(RADIUS_POPOVER))
        .border_curve(super::theme::CURVE);
    // Standalone popups already have a window shadow.
    let card = if panel == Panel::Tray {
        card
    } else {
        card.style_with(move |s| s.shadow(popover_shadow(theme.get())))
    };
    if policy.backdrop(true) == Backdrop::None
        || (panel != Panel::Tray && !matches!(policy.platform, Platform::Mac(_)))
    {
        return card
            .bg(move || theme.get().palette().paper_raised)
            .overflow_hidden();
    }
    let frame = if matches!(policy.platform, Platform::Windows(_)) {
        card
    } else if policy.glass() {
        card.glass_effect(GlassEffect::Regular)
            .glass_tint_color(Some(p.chrome_canvas.opacity(0.24).into()))
    } else {
        let mut b = MacOsBackdrop::default();
        b.material = panel.material();
        b.blending = MacOsBackdropBlending::WithinWindow;
        b.state = MacOsBackdropState::Active;
        card.macos_backdrop(Some(b))
    };
    frame.overflow_hidden().child(
        view()
            .absolute()
            .inset(px(3.))
            .pointer_events(nsh_core::PointerEvents::None)
            .rounded(px(RADIUS_POPOVER - 3.))
            .border_curve(super::theme::CURVE)
            .bg(move || theme.get().palette().paper_raised),
    )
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
            (Windows(Some(19045)), Backdrop::None, false),
            (Windows(Some(22000)), Backdrop::None, false),
            (Windows(Some(22621)), Backdrop::Window, false),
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
    fn chrome_ink_survives_worst_srgb_wallpaper_and_selection() {
        for theme in [FrostTheme::Paper, FrostTheme::Obsidian] {
            let dark = theme.is_dark();
            let palette = theme.palette();
            for glass_opacity in 40..=100 {
                let p = SurfaceEffectPolicy {
                    dark,
                    glass_opacity,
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
                        assert!(ratio >= 4.5, "{theme:?} {glass_opacity}: {ratio}");
                    }
                }
            }
        }
    }
}
