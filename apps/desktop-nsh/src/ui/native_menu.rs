//! A menu lives under its trigger's NSH owner. A dismissal never selects an action.
#![forbid(unsafe_code)]
use super::{
    airspace::{OVERLAY_CONTEXT_MENU, OverlayAirspaceCoordinator},
    controls::{OverflowMenuAction, icon_button},
    icons::PeerIconName,
    theme::{FONT_SIZE_META, FrostTheme},
};
use nsh_core::{
    element::{
        ElementRef, View,
        desktop::{MenuItem, popup_menu, popup_menu_at},
        element_ref, next_frame, spawn,
    },
    geometry::{Point, Points, px},
    prelude::*,
};
use std::rc::Rc;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Session {
    generation: u64,
    target: Option<String>,
    selected: bool,
}

struct Lease {
    airspace: OverlayAirspaceCoordinator,
    key: Session,
    close: Option<Box<dyn FnOnce()>>,
}
impl Lease {
    fn acquire(
        airspace: OverlayAirspaceCoordinator,
        id: String,
        close: impl FnOnce() + 'static,
    ) -> Option<Self> {
        let previous = airspace.native.get_untracked();
        if previous.target.is_some() {
            return None;
        }
        let key = Session {
            generation: previous.generation.wrapping_add(1),
            target: Some(id),
            selected: false,
        };
        airspace.native.set(key.clone());
        airspace.set_open(OVERLAY_CONTEXT_MENU, true);
        Some(Self {
            airspace,
            key,
            close: Some(Box::new(close)),
        })
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        // Engine shutdown can drop the future after the reactive graph is gone.
        if nsh_core::element::engine_id().is_none() {
            return;
        }
        let Some(mut state) = self.airspace.native.try_get() else {
            return;
        };
        if state.generation == self.key.generation && state.target == self.key.target {
            state.target = None;
            self.airspace.native.set(state);
            self.airspace.set_open(OVERLAY_CONTEXT_MENU, false);
            if let Some(close) = self.close.take() {
                close()
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Anchor {
    Point(Point<Points>),
    Button(ElementRef),
}
#[derive(Clone)]
pub(super) struct Item {
    pub label: String,
    pub disabled: bool,
    pub checked: bool,
    pub action: Rc<dyn Fn()>,
}
impl Item {
    pub fn new(label: impl Into<String>, action: impl Fn() + 'static) -> Self {
        Self {
            label: label.into(),
            disabled: false,
            checked: false,
            action: Rc::new(action),
        }
    }
}

fn claim(airspace: OverlayAirspaceCoordinator, key: &Session) -> bool {
    if airspace.native.try_get().as_ref() != Some(key) {
        return false;
    }
    airspace.native.update(|s| s.selected = true);
    true
}

pub(super) fn show(
    airspace: OverlayAirspaceCoordinator,
    id: String,
    at: Anchor,
    entries: Vec<Option<Item>>,
    close: impl FnOnce() + 'static,
) -> bool {
    let Some(lease) = Lease::acquire(airspace, id, close) else {
        return false;
    };
    let trigger = match at {
        Anchor::Button(b) => Some((b, b.node())),
        Anchor::Point(_) => None,
    };
    let items = entries
        .into_iter()
        .map(|entry| {
            let Some(item) = entry else {
                return MenuItem::separator();
            };
            let key = lease.key.clone();
            MenuItem::new(item.label)
                .checked(item.checked)
                .disabled(item.disabled)
                .on_select(move || {
                    if !item.disabled
                        && trigger
                            .is_none_or(|(button, node)| node.is_some() && button.node() == node)
                        && claim(airspace, &key)
                    {
                        (item.action)()
                    }
                })
        })
        .collect();
    spawn(async move {
        // Commit WebView suspension before entering the native tracking loop.
        next_frame().await;
        if airspace.native.try_get().as_ref() != Some(&lease.key) {
            return;
        }
        if !trigger.is_none_or(|(button, node)| node.is_some() && button.node() == node) {
            return;
        }
        let point = match at {
            Anchor::Point(pt) => Some(pt),
            Anchor::Button(button) => button.measure().await.map(|m| Point {
                x: m.page.x,
                y: m.page.y + m.frame.size.height,
            }),
        };
        if trigger.is_some_and(|(button, node)| button.node() != node) {
            return;
        }
        match point {
            Some(pt) => popup_menu_at(items, pt).await,
            None => popup_menu(items).await,
        }
        drop(lease);
    });
    true
}

pub(in crate::ui) fn menu_button(
    theme: Signal<FrostTheme>,
    label: String,
    items: impl Fn() -> Vec<Option<Item>> + 'static,
) -> View {
    let button = element_ref();
    let airspace = use_context::<OverlayAirspaceCoordinator>().unwrap_or_default();
    let p = theme.get().palette();
    let id = label.clone();
    crate::ui::controls::peer_pressable(theme, label.clone(), move || {
        show(airspace, id.clone(), Anchor::Button(button), items(), || {});
    })
    .element_ref(&button)
    .h(px(30.))
    .px(px(9.))
    .min_w_0()
    .max_w(px(145.))
    .rounded(px(crate::ui::theme::RADIUS_CHIP))
    .bg(p.control_fill)
    .flex_row()
    .items_center()
    .gap(px(5.))
    .child(
        text(label)
            .truncate()
            .min_w_0()
            .text_size(px(FONT_SIZE_META))
            .text_color(p.graphite_base),
    )
    .child(crate::ui::icons::peer_icon(
        PeerIconName::ChevronDown,
        12.,
        p.graphite_soft,
    ))
}

pub(in crate::ui) fn picker(
    theme: Signal<FrostTheme>,
    selected: Signal<usize>,
    options: Vec<(usize, String)>,
    change: Rc<dyn Fn(usize)>,
) -> View {
    view().child(dynamic(move || {
        let current = selected.get();
        let label = options
            .iter()
            .find(|(id, _)| *id == current)
            .map(|(_, s)| s.clone())
            .unwrap_or_default();
        let choices = options.clone();
        let change = change.clone();
        menu_button(theme, label, move || {
            choices
                .iter()
                .map(|(id, label)| {
                    let value = *id;
                    let cb = change.clone();
                    let mut item = Item::new(label.clone(), move || {
                        selected.set(value);
                        cb(value)
                    });
                    item.checked = current == value;
                    Some(item)
                })
                .collect()
        })
    }))
}
pub(super) fn overflow(
    theme: Signal<FrostTheme>,
    airspace: OverlayAirspaceCoordinator,
    id: String,
    label: &str,
    size: f32,
    entries: Vec<Item>,
) -> View {
    overflow_on_open(theme, airspace, id, label, size, move || entries.clone())
}

// Resolve the displayed model once per opening. After this point the native
// tracking loop owns those entries even if the underlying directory changes.
pub(super) fn overflow_on_open(
    theme: Signal<FrostTheme>,
    airspace: OverlayAirspaceCoordinator,
    id: String,
    label: &str,
    size: f32,
    entries: impl Fn() -> Vec<Item> + 'static,
) -> View {
    let button = element_ref();
    let open = signal(false);
    icon_button(
        theme,
        PeerIconName::Ellipsis,
        14.,
        size,
        label.to_owned(),
        move || open.get(),
        move || {
            if open.get_untracked() {
                return;
            }
            let items = entries().into_iter().map(Some).collect();
            if show(
                airspace,
                id.clone(),
                Anchor::Button(button),
                items,
                move || {
                    open.try_set(false);
                },
            ) {
                open.set(true)
            }
        },
    )
    .element_ref(&button)
}

impl From<OverflowMenuAction> for Item {
    fn from(a: OverflowMenuAction) -> Self {
        Self {
            label: a.label,
            disabled: false,
            checked: false,
            action: a.on_select,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::airspace::OVERLAY_SEARCH_MODAL;
    use super::*;
    #[test]
    fn dismiss_reopen_stale_selection_and_single_dispatch() {
        #[component]
        fn Harness() -> impl IntoElement {
            let airspace = OverlayAirspaceCoordinator::new();
            airspace.set_open(OVERLAY_SEARCH_MODAL, true);
            let closed = signal(0);
            let first = Lease::acquire(airspace, "bot".into(), move || closed.set(1)).unwrap();
            let old = first.key.clone();
            assert_eq!(airspace.depth(), 2);
            assert!(Lease::acquire(airspace, "other".into(), || {}).is_none());
            drop(first);
            assert_eq!(closed.get_untracked(), 1);
            assert_eq!(airspace.depth(), 1);
            assert!(!claim(airspace, &old));
            let second = Lease::acquire(airspace, "bot".into(), || {}).unwrap();
            assert!(!claim(airspace, &old));
            assert!(claim(airspace, &second.key));
            assert!(!claim(airspace, &second.key));
            drop(second);
            assert!(airspace.is_slot_open(OVERLAY_SEARCH_MODAL));
            airspace.set_open(OVERLAY_SEARCH_MODAL, false);
            assert!(!airspace.is_active());
            view().child(text("native-menu-ok"))
        }
        let root = nsh_testing::windowed_root::<Harness>();
        let mut app =
            nsh_testing::Headless::start(nsh_engine::EngineConfig::new(root)).expect("start");
        app.wait_for("native-menu-ok").expect("lease harness");
    }
}
