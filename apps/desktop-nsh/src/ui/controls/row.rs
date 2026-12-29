//! Unified Frost v2 selectable row primitive (`PeerSelectableRow`) for sidebar
//! Bot/subtask rows, work-panel matter rows, decision option strips, linked file
//! rows, and menu trigger rows.
//!
//! Guarantees all 5 states with zero left colored accent bars:
//! - `Rest` (surface fill or transparent)
//! - `Hover` (`100ms ease-out` color transition)
//! - `Pressed` (Frame-0 `Variant::ACTIVE`: real active surface fill + `scale(0.988)`)
//! - `Selected` (neutral `row_active_bg` / `control_active` / `paper_hover`)
//! - `FocusVisible` (neutral `2pt` `focus_ring`)
//! - `Disabled` (native `.disabled(...)` + `opacity(0.45)` or caller-controlled dim).

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{AccessibilityState, Cursor, element::View, geometry::px, prelude::*};

use crate::ui::{
    motion::{DURATION_HOVER_IN, reduced},
    surface_effects::{
        SurfaceEffectPolicy, interactive_glass_tint, interactive_regular_glass, sidebar,
    },
    theme::{CURVE, FrostTheme, RADIUS_CHIP, RADIUS_CONTROL, RADIUS_ROW},
};

/// Surface family matching Frost v2's three-layer hierarchy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowSurface {
    Chrome,
    ChromeGlass,
    Paper,
    OptionStrip,
}

/// Visual density preset for selectable rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowDensity {
    Compact,
    Regular,
    OptionStrip,
}

/// Unified interactive row builder returning `View` directly so callers can attach
/// `.test_id(...)`, `.on_mouse_enter(...)`, `.on_context_menu(...)`, or children.
pub struct PeerSelectableRow {
    theme: Signal<FrostTheme>,
    surface: RowSurface,
    density: RowDensity,
    label: String,
    selected: Rc<dyn Fn() -> bool>,
    disabled: Rc<dyn Fn() -> bool>,
    disabled_opacity: f32,
    radius: Option<f32>,
    inside_glass: bool,
    role: AccessibilityRole,
    on_press: Option<Rc<dyn Fn()>>,
}

impl PeerSelectableRow {
    pub fn new(theme: Signal<FrostTheme>, surface: RowSurface, label: impl Into<String>) -> Self {
        let density = match surface {
            RowSurface::OptionStrip => RowDensity::OptionStrip,
            _ => RowDensity::Regular,
        };
        Self {
            theme,
            surface,
            density,
            label: label.into(),
            selected: Rc::new(|| false),
            disabled: Rc::new(|| false),
            disabled_opacity: 0.45,
            radius: None,
            inside_glass: false,
            role: AccessibilityRole::Button,
            on_press: None,
        }
    }

    /// Marks that this row already lives inside a parent `glassEffect` container
    /// (e.g., `pinned_plate`) so it uses a translucent highlight wash instead of
    /// nesting a second `glassEffect` (`longbridge/nsh#6571` single-layer rule).
    pub fn inside_glass(mut self, inside: bool) -> Self {
        self.inside_glass = inside;
        self
    }

    pub fn density(mut self, density: RowDensity) -> Self {
        self.density = density;
        self
    }

    pub fn radius(mut self, r: f32) -> Self {
        self.radius = Some(r);
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = Rc::new(move || selected);
        self
    }

    pub fn selected_when(mut self, f: impl Fn() -> bool + 'static) -> Self {
        self.selected = Rc::new(f);
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = Rc::new(move || disabled);
        self
    }

    pub fn disabled_when(mut self, f: impl Fn() -> bool + 'static) -> Self {
        self.disabled = Rc::new(f);
        self
    }

    pub fn disabled_opacity(mut self, opacity: f32) -> Self {
        self.disabled_opacity = opacity;
        self
    }

    pub fn role(mut self, role: AccessibilityRole) -> Self {
        self.role = role;
        self
    }

    pub fn on_press(mut self, handler: impl Fn() + 'static) -> Self {
        self.on_press = Some(Rc::new(handler));
        self
    }

    pub fn build(self) -> View {
        let theme = self.theme;
        let surface = self.surface;
        let selected = self.selected;
        let disabled = self.disabled;
        let disabled_opacity = self.disabled_opacity;
        let inside_glass = self.inside_glass;
        let sel_bg = Rc::clone(&selected);
        let sel_hover = Rc::clone(&selected);
        let sel_glass = Rc::clone(&selected);
        let sel_a11y = Rc::clone(&selected);
        let dis_a11y = Rc::clone(&disabled);
        let dis_press = Rc::clone(&disabled);
        let hover_ms = move || if reduced() { 0.0 } else { DURATION_HOVER_IN };
        let radius = self.radius.unwrap_or(match self.density {
            RowDensity::Compact => RADIUS_CHIP,
            RowDensity::Regular => RADIUS_ROW,
            RowDensity::OptionStrip => RADIUS_CONTROL,
        });

        let mut row = view()
            .role(self.role)
            .w_full()
            .rounded(px(radius))
            .border_curve(CURVE)
            .cursor_pointer()
            .origin_center()
            .transition_colors()
            .duration(hover_ms)
            .ease_out()
            .disabled(move || dis_a11y())
            .disabled_style(move |s| s.opacity(disabled_opacity).cursor(Cursor::Default))
            .accessibility_state(move || AccessibilityState {
                selected: sel_a11y(),
                ..AccessibilityState::default()
            })
            .style_with(move |s| {
                let t = theme.get();
                if surface == RowSurface::ChromeGlass
                    && !inside_glass
                    && sel_glass()
                    && SurfaceEffectPolicy::current(t).glass()
                {
                    s.glass_effect(interactive_regular_glass())
                        .glass_tint_color(Some(interactive_glass_tint(t).into()))
                } else {
                    s
                }
            })
            .bg(move || {
                let t = theme.get();
                let is_sel = sel_bg();
                let glass_chrome = surface == RowSurface::ChromeGlass
                    && !inside_glass
                    && SurfaceEffectPolicy::current(t).glass();
                let p = if surface == RowSurface::ChromeGlass {
                    sidebar(t)
                } else {
                    t.palette()
                };
                match (surface, is_sel) {
                    (RowSurface::Chrome, true) => p.row_active_bg,
                    (RowSurface::Chrome, false) => p.chrome_canvas.opacity(0.0),
                    (RowSurface::ChromeGlass, true) if glass_chrome => p.chrome_canvas.opacity(0.0),
                    (RowSurface::ChromeGlass, true) => p.chrome_glass_row_active,
                    (RowSurface::ChromeGlass, false) => p.chrome_canvas.opacity(0.0),
                    (RowSurface::Paper, true) => p.paper_hover,
                    (RowSurface::Paper, false) => p.paper_raised.opacity(0.0),
                    (RowSurface::OptionStrip, true) => p.control_active,
                    (RowSurface::OptionStrip, false) => p.control_fill,
                }
            })
            .hover(move |s| {
                s.style_with(move |s| {
                    let t = theme.get();
                    let is_sel = sel_hover();
                    let glass_chrome = surface == RowSurface::ChromeGlass
                        && !inside_glass
                        && SurfaceEffectPolicy::current(t).glass();
                    let p = if surface == RowSurface::ChromeGlass {
                        sidebar(t)
                    } else {
                        t.palette()
                    };
                    if is_sel {
                        return match surface {
                            RowSurface::OptionStrip => s.bg(p.control_active),
                            RowSurface::ChromeGlass if glass_chrome => s,
                            RowSurface::ChromeGlass => s.bg(p.chrome_glass_row_active),
                            RowSurface::Chrome => s.bg(p.row_active_bg),
                            RowSurface::Paper => s.bg(p.paper_hover),
                        };
                    }
                    match surface {
                        RowSurface::Chrome | RowSurface::ChromeGlass => s.bg(p.chrome_glass_hover),
                        RowSurface::Paper => s.bg(p.paper_hover),
                        RowSurface::OptionStrip => s.bg(p.control_hover),
                    }
                })
            })
            .active(move |s| {
                let s = s.bg(move || {
                    let p = theme.get().palette();
                    match surface {
                        RowSurface::Chrome | RowSurface::ChromeGlass => p.chrome_active,
                        RowSurface::Paper => p.paper_active,
                        RowSurface::OptionStrip => p.control_active,
                    }
                });
                if reduced() { s } else { s.scale(0.988) }
            })
            .focus_visible(move |s| {
                s.outline(px(2.0))
                    .outline_offset(px(1.0))
                    .outline_color(move || theme.get().palette().focus_ring)
            })
            .label(self.label);

        if let Some(handler) = self.on_press {
            row = row.on_press(move || {
                if !dis_press() {
                    handler();
                }
            });
        }
        row
    }
}
