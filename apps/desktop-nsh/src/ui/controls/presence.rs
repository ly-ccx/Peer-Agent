//! Frost v2 motion presence, critically damped collapse (`PeerCollapse`), and
//! identity-anchored morphing (`PeerStateMorph`) primitives.
//!
//! All transitions degrade instantaneously under `motion::reduced()` and keep
//! `0.0%` idle CPU (finite drivers only; zero polling timers).

#![forbid(unsafe_code)]

use nsh_base::collapsible;
use nsh_core::{
    element::{ElementRef, LayoutTransition, Spring, View},
    prelude::*,
};

use crate::ui::motion::{DURATION_COLLAPSE_MS, DURATION_MORPH_MS, Presence, reduced};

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
