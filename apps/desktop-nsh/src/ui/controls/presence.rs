//! Frost v2 motion presence, critically damped collapse (`PeerCollapse`), and
//! identity-anchored morphing (`PeerStateMorph`) primitives.
//!
//! All transitions degrade instantaneously under `motion::reduced()` and keep
//! `0.0%` idle CPU (finite drivers only; zero polling timers).

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_base::collapsible;
use nsh_core::{
    PointerEvents,
    color::Hsla,
    element::{AnimatedValue, Dialog, ElementRef, LayoutTransition, ModalAnimation, Spring, View},
    prelude::*,
};

use crate::ui::{
    motion::{DURATION_COLLAPSE_MS, DURATION_MORPH_MS, Presence, reduced},
    theme::FrostTheme,
};

/// Thin Frost alias over [`Presence`] with `inline()` (`150/120ms`) and `toast()` (`160/130ms`).
pub use crate::ui::motion::Presence as PeerPresence;

/// Critically damped zero-overshoot collapse region backed by `nsh_base::Collapsible`.
/// Preserves inner element state (drafts, scroll position) across open/close cycles.
pub fn peer_collapse(open: impl Fn() -> bool + 'static, content: impl FnOnce() -> View) -> View {
    let open_sig = computed(open);
    let spring = Spring::new(DURATION_COLLAPSE_MS).damping_ratio(1.0);
    view().w_full().child(
        collapsible()
            .open(move || open_sig.get())
            .reveal(move || !reduced())
            .reveal_spring(Some(spring))
            .content(content()),
    )
}

/// Critically damped collapse wrapping a header/trigger view directly above the revealed content.
pub fn peer_collapse_with_header(
    open: impl Fn() -> bool + 'static,
    header: View,
    content: impl FnOnce() -> View,
) -> View {
    let open_sig = computed(open);
    let spring = Spring::new(DURATION_COLLAPSE_MS).damping_ratio(1.0);
    view().w_full().child(
        collapsible()
            .open(move || open_sig.get())
            .reveal(move || !reduced())
            .reveal_spring(Some(spring))
            .content(content())
            .child(header),
    )
}

/// Identity-anchored container that smoothly animates local layout changes when
/// `morph_key` changes (decision card states, approval card settlement, send↔stop).
pub fn peer_state_morph<K: PartialEq + Clone + 'static>(
    morph_key: impl Fn() -> K + 'static,
    child: View,
) -> View {
    let anchor: ElementRef = element_ref();
    let key = computed(morph_key);
    let prev = std::cell::RefCell::new(key.get_untracked());
    effect(move || {
        let next = key.get();
        if prev.replace(next.clone()) != next && !reduced() {
            let spring = Spring::new(DURATION_MORPH_MS).damping_ratio(1.0);
            anchor.animate_layout(LayoutTransition::spring(spring));
        }
    });
    child.element_ref(&anchor)
}

/// Inline appearance wrapper (`150ms` enter / `120ms` exit, `4pt` vertical lift).
pub fn peer_inline_presence(
    open: impl Fn() -> bool + 'static,
    content: impl Fn() -> View + 'static,
) -> View {
    let presence = Presence::inline(open);
    view().child(when(
        move || presence.mounted.get(),
        move || presence.bind(content()).into_element(),
    ))
}

/// Unified Frost v2 overlay backdrop primitive (`PeerOverlayBackdrop`) for modals,
/// drawers, and floating popovers.
///
/// Centralizes:
/// - `Escape` dismissal (`on_cancel`)
/// - Optional scrim fade opacity (`Presence::scrim`)
/// - Accessibility hiding so screen readers remain inside the dialog
/// - Pointer capture preventing click-through to underlying surfaces
/// - Click-outside dismissal paired with [`peer_overlay_content`].
pub struct PeerOverlayBackdrop {
    bg: Option<Rc<dyn Fn() -> Hsla>>,
    scrim_opacity: Option<AnimatedValue>,
    interactive: Option<Rc<dyn Fn() -> bool>>,
    on_dismiss: Rc<dyn Fn()>,
}

impl PeerOverlayBackdrop {
    /// Theme-aware modal/drawer scrim backdrop (`FrostPalette::modal_scrim`).
    pub fn scrim(theme: Signal<FrostTheme>, on_dismiss: impl Fn() + 'static) -> Self {
        Self {
            bg: Some(Rc::new(move || theme.get().palette().modal_scrim)),
            scrim_opacity: None,
            interactive: None,
            on_dismiss: Rc::new(on_dismiss),
        }
    }

    /// Transparent click-outside dismissal layer for anchored popovers and menus.
    pub fn transparent(on_dismiss: impl Fn() + 'static) -> Self {
        Self {
            bg: None,
            scrim_opacity: None,
            interactive: None,
            on_dismiss: Rc::new(on_dismiss),
        }
    }

    /// Overrides the backdrop fill color (e.g. subtle tinted inline guide scrim).
    pub fn color(mut self, bg: impl Fn() -> Hsla + 'static) -> Self {
        self.bg = Some(Rc::new(bg));
        self
    }

    /// Binds backdrop opacity to a finite [`Presence::scrim`] driver.
    pub fn scrim_opacity(mut self, value: AnimatedValue) -> Self {
        self.scrim_opacity = Some(value);
        self
    }

    /// Controls whether the backdrop accepts pointer events and stays visible to AT.
    pub fn interactive_when(mut self, f: impl Fn() -> bool + 'static) -> Self {
        self.interactive = Some(Rc::new(f));
        self
    }

    /// Builds the full-bleed backdrop layer (safe to place beneath modal or popover cards).
    pub fn build(self) -> View {
        let dismiss = self.on_dismiss;
        let interactive_ptr = self.interactive.clone();
        let interactive_at = self.interactive;
        let mut layer = view()
            .absolute()
            .inset_0()
            .accessibility_elements_hidden(move || interactive_at.as_ref().is_none_or(|f| !f()));
        if let Some(bg) = self.bg {
            layer = layer.bg(move || bg());
        }
        if let Some(opacity) = self.scrim_opacity {
            layer = layer.bind_opacity(&opacity);
        }
        if let Some(interactive) = interactive_ptr {
            layer = layer.pointer_events(move || {
                if interactive() {
                    PointerEvents::Auto
                } else {
                    PointerEvents::None
                }
            });
        } else {
            layer = layer.pointer_events(PointerEvents::Auto);
        }
        layer.on_press(move || dismiss())
    }

    /// A blocking surface owns one native focus scope, including its backdrop.
    /// NSH restores the previous responder after the last exit frame. Presence
    /// owns the animation, so a platform slide would animate the card twice.
    pub(crate) fn dialog(self, title: impl IntoReactive<SharedString>) -> Dialog {
        // The newest live dialog owns Escape, even when the root responder
        // holds focus. NSH consumes the key before macOS forwards it again,
        // and suppresses bindings during marked-text composition.
        let escape = Rc::clone(&self.on_dismiss);
        let open = self.interactive.clone();
        effect(move || {
            if open.as_ref().is_none_or(|active| active()) {
                let dismiss = Rc::clone(&escape);
                nsh_core::element::on_key_with(
                    "escape",
                    nsh_core::element::KeyOptions {
                        when: nsh_core::keymap::When::Always,
                        ..Default::default()
                    },
                    move |_| dismiss(),
                );
            }
        });
        let cancel = Rc::clone(&self.on_dismiss);
        let interactive = self.interactive.clone();
        let mut host = nsh_base::dialog()
            .label(title)
            .animation(ModalAnimation::None)
            .w_full()
            .h_full()
            .on_cancel(move || {
                if interactive.as_ref().is_none_or(|open| open()) {
                    cancel();
                }
            });
        if let Some(open) = self.interactive.clone() {
            let active = Rc::clone(&open);
            let visible = Rc::clone(&open);
            host = host
                .closing(move || !open())
                .pointer_events(move || {
                    if active() {
                        PointerEvents::Auto
                    } else {
                        PointerEvents::None
                    }
                })
                .accessibility_elements_hidden(move || !visible());
        }
        host.child(self.build())
    }

    pub(crate) fn wrap_modal(
        self,
        title: impl IntoReactive<SharedString>,
        content: impl IntoElement,
    ) -> Dialog {
        self.dialog(title)
            .items_center()
            .justify_center()
            .child(peer_overlay_content(content))
    }
}

/// Click-absorbing wrapper for modal/drawer card content layered over
/// [`PeerOverlayBackdrop`] so clicks inside the dialog never bleed through.
pub fn peer_overlay_content(content: impl IntoElement) -> View {
    view()
        .pointer_events(PointerEvents::Auto)
        .on_press(|| {})
        .child(content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_and_toast_presence_retire_cleanly() {
        #[component]
        fn Harness() -> impl IntoElement {
            let open = signal(false);
            let inline = PeerPresence::inline(move || open.get());
            let toast = PeerPresence::toast(move || open.get());
            view()
                .child(
                    view()
                        .on_press(move || open.update(|v| *v = !*v))
                        .child(text("toggle")),
                )
                .child(when(
                    move || inline.mounted.get(),
                    move || inline.bind(view().child(text("inline-body"))),
                ))
                .child(when(
                    move || toast.mounted.get(),
                    move || toast.bind(view().child(text("toast-body"))),
                ))
                .child(text(move || {
                    format!("active={}", crate::ui::motion::active_count())
                }))
        }

        let mut config = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<Harness>());
        config.clock = nsh_engine::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let mut app = nsh_testing::Headless::start(config).unwrap();
        app.wait_for("toggle").unwrap();
        app.press("toggle").unwrap();
        app.wait_for("inline-body").unwrap();
        app.wait_for("toast-body").unwrap();
        app.wait_for("active=0").unwrap();
        app.press("toggle").unwrap();
        app.wait(std::time::Duration::from_millis(200)).unwrap();
        assert!(!app.shows("inline-body"));
        assert!(!app.shows("toast-body"));
        app.wait_for("active=0").unwrap();
    }
}
