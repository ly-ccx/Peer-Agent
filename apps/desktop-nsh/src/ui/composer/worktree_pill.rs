//! Composer left-side borderless capsules:
//! - Permission scope selector (`完全访问` / `仅当前会话` / `只读`)
//! - Managed worktrees & Git baseline branch selector (`BotBranchPill.tsx` 1:1)
//!
//! Both pills automatically compact when three panes are open at `1280pt` so the
//! right-side unified runtime capsule and circular G-tier send/stop CTA never overflow.
//! Both popovers coordinate with `OverlayAirspaceCoordinator` to prevent WebView occlusion.

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    element::{AnyElement, View, overlay},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::{GitOverviewState, WorkspaceAccessLevel},
    ui::{
        airspace::{OVERLAY_ACCESS_POPOVER, OVERLAY_WORKTREE_POPOVER, OverlayAirspaceCoordinator},
        controls::popover_card,
        i18n::UiStrings,
        icons::{PeerIconName, peer_icon},
        theme::{FONT_SIZE_META, FONT_SIZE_MICRO, FrostTheme, RADIUS_PILL, RADIUS_ROW},
    },
};

fn access_label(level: WorkspaceAccessLevel, strings: UiStrings) -> &'static str {
    match level {
        WorkspaceAccessLevel::FullAccess => strings.access_full,
        WorkspaceAccessLevel::SessionOnly => strings.access_session,
        WorkspaceAccessLevel::ReadOnly => strings.access_readonly,
    }
}

fn access_icon(level: WorkspaceAccessLevel) -> PeerIconName {
    match level {
        WorkspaceAccessLevel::FullAccess => PeerIconName::ShieldCheck,
        WorkspaceAccessLevel::SessionOnly => PeerIconName::ShieldAlert,
        WorkspaceAccessLevel::ReadOnly => PeerIconName::Lock,
    }
}

/// Borderless permission scope trigger button (compacts to icon-only in narrow 3-pane layouts).
pub fn access_scope_trigger(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    level: WorkspaceAccessLevel,
    popover_open: Signal<bool>,
    airspace: OverlayAirspaceCoordinator,
    compact: bool,
) -> View {
    let p = theme.get().palette();
    let hover_bg = p.control_hover;
    let ring = p.focus_ring;
    let label_str = access_label(level, strings);

    view()
        .h(px(30.0))
        .px(px(if compact { 8.0 } else { 10.0 }))
        .rounded(px(RADIUS_PILL))
        .bg(p.control_fill)
        .hover(move |s| s.bg(hover_bg))
        .focus_visible(move |s| {
            s.outline(px(2.0))
                .outline_offset(px(1.0))
                .outline_color(ring)
        })
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .flex_shrink_0()
        .cursor_pointer()
        .on_press(move || {
            let next = !popover_open.get_untracked();
            popover_open.set(next);
            airspace.set_open(OVERLAY_ACCESS_POPOVER, next);
        })
        .label(label_str)
        .child(peer_icon(access_icon(level), 13.5, p.graphite_soft))
        .when(!compact, |r| {
            r.child(
                text(label_str)
                    .text_size(px(FONT_SIZE_META))
                    .whitespace_nowrap()
                    .text_color(p.graphite_base),
            )
        })
}

/// Floating borderless permission scope popover menu.
pub fn access_scope_popover(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    current: WorkspaceAccessLevel,
    popover_open: Signal<bool>,
    airspace: OverlayAirspaceCoordinator,
    on_select: Rc<dyn Fn(WorkspaceAccessLevel)>,
) -> AnyElement {
    let p = theme.get().palette();
    let options = [
        WorkspaceAccessLevel::FullAccess,
        WorkspaceAccessLevel::SessionOnly,
        WorkspaceAccessLevel::ReadOnly,
    ];

    let mut items_col = view().p(px(6.0)).flex_col().gap(px(2.0)).child(
        text(strings.access_title)
            .px(px(8.0))
            .py(px(4.0))
            .text_size(px(FONT_SIZE_MICRO))
            .font_weight(FontWeight::MEDIUM)
            .text_color(p.graphite_fade),
    );

    for opt in options {
        let selected = opt == current;
        let hover_bg = p.menu_item_hover;
        let cb = Rc::clone(&on_select);
        let lbl = access_label(opt, strings);
        items_col = items_col.child(
            view()
                .w_full()
                .px(px(10.0))
                .py(px(7.0))
                .rounded(px(RADIUS_ROW))
                .bg(if selected {
                    p.control_fill
                } else {
                    p.paper_raised.opacity(0.0)
                })
                .hover(move |s| s.bg(hover_bg))
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .cursor_pointer()
                .on_press(move || {
                    cb(opt);
                    popover_open.set(false);
                    airspace.set_open(OVERLAY_ACCESS_POPOVER, false);
                })
                .label(lbl)
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(7.0))
                        .child(peer_icon(access_icon(opt), 13.5, p.graphite_soft))
                        .child(
                            text(lbl)
                                .text_size(px(FONT_SIZE_META))
                                .text_color(p.graphite_base),
                        ),
                )
                .when(selected, |r| {
                    r.child(peer_icon(PeerIconName::Check, 13.0, p.graphite_base))
                }),
        );
    }

    overlay()
        .w_full()
        .h_full()
        .child(view().absolute().inset_0().on_press(move || {
            popover_open.set(false);
            airspace.set_open(OVERLAY_ACCESS_POPOVER, false);
        }))
        .child(
            view()
                .absolute()
                .bottom(px(88.0))
                .left(px(300.0))
                .w(px(208.0))
                .child(popover_card(theme).w_full().child(items_col)),
        )
        .into_element()
}

/// Borderless Git worktree & baseline branch trigger (`2 工作树 · main` / compact branch badge).
pub fn worktree_baseline_trigger(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    workspace_id: String,
    menu_git: Signal<Option<GitOverviewState>>,
    git: Option<&GitOverviewState>,
    popover_open: Signal<bool>,
    airspace: OverlayAirspaceCoordinator,
    compact: bool,
) -> View {
    let Some(overview) = git.filter(|g| g.mode != "none" && !g.repos.is_empty()) else {
        return view();
    };
    let p = theme.get().palette();
    let hover_bg = p.control_hover;
    let ring = p.focus_ring;
    let git = overview.clone();
    let bridge = use_context::<std::sync::Arc<crate::state::RuntimeBridge>>();
    let pending = Rc::new(std::cell::Cell::new(false));
    let base = overview.active_base_ref();
    let count = overview.managed_worktrees.len();
    let caption = if compact {
        if count > 0 {
            format!("{count}")
        } else {
            base.clone()
        }
    } else {
        strings.worktree_chip_label(count, &base)
    };

    view()
        .h(px(30.0))
        .px(px(if compact { 8.0 } else { 10.0 }))
        .rounded(px(RADIUS_PILL))
        .bg(p.control_fill)
        .hover(move |s| s.bg(hover_bg))
        .focus_visible(move |s| {
            s.outline(px(2.0))
                .outline_offset(px(1.0))
                .outline_color(ring)
        })
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .flex_shrink_0()
        .cursor_pointer()
        .on_press(move || {
            if popover_open.get_untracked() {
                popover_open.set(false);
                airspace.set_open(OVERLAY_WORKTREE_POPOVER, false);
                return;
            }
            if pending.replace(true) {
                return;
            }
            let pending = pending.clone();
            let bridge = bridge.clone();
            let ws = workspace_id.clone();
            let git = git.clone();
            nsh_core::element::spawn(async move {
                let fresh = match bridge {
                    Some(bridge) => bridge.git_menu(ws, git).await,
                    None => Some(git),
                };
                pending.set(false);
                if popover_open.try_get() == Some(false) {
                    menu_git.set(fresh);
                    popover_open.set(true);
                    airspace.set_open(OVERLAY_WORKTREE_POPOVER, true);
                }
            });
        })
        .label(strings.worktree_chip_label(count, &base))
        .child(peer_icon(PeerIconName::GitBranch, 13.5, p.graphite_soft))
        .child(
            text(caption)
                .text_size(px(FONT_SIZE_META))
                .whitespace_nowrap()
                .text_color(p.graphite_base),
        )
}

/// Floating worktree & baseline popover: displays active managed worktrees and allows
/// picking a default baseline branch without mutating the main workspace checkout.
pub fn worktree_baseline_popover(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    git: Option<&GitOverviewState>,
    popover_open: Signal<bool>,
    airspace: OverlayAirspaceCoordinator,
    on_select_base: Rc<dyn Fn(String, String)>,
) -> AnyElement {
    let p = theme.get().palette();
    let failed = git.is_none();
    let empty = GitOverviewState::default();
    let git = git.unwrap_or(&empty);
    let repo_key = git
        .repos
        .first()
        .map(|r| r.repo_key.clone())
        .unwrap_or_else(|| ".".to_owned());
    let active_base = git.active_base_ref();

    let mut content = view().p(px(10.0)).flex_col().gap(px(8.0)).child(
        view()
            .flex_col()
            .gap(px(2.0))
            .child(
                text(strings.worktree_baseline_title)
                    .text_size(px(FONT_SIZE_META))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.graphite_base),
            )
            .child(
                text(if failed {
                    strings.worktree_refresh_failed
                } else {
                    strings.worktree_baseline_note
                })
                .text_size(px(FONT_SIZE_MICRO))
                .text_color(p.graphite_soft),
            ),
    );

    if !git.managed_worktrees.is_empty() {
        let mut wt_col = view().flex_col().gap(px(4.0)).child(
            text(strings.worktree_managed_heading)
                .text_size(px(FONT_SIZE_MICRO))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.graphite_fade),
        );
        for wt in &git.managed_worktrees {
            wt_col = wt_col.child(
                view()
                    .w_full()
                    .px(px(8.0))
                    .py(px(5.0))
                    .rounded(px(RADIUS_ROW))
                    .bg(p.paper_sunken)
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        text(wt.branch.clone())
                            .text_size(px(FONT_SIZE_MICRO))
                            .font_weight(FontWeight::MEDIUM)
                            .truncate()
                            .text_color(p.graphite_base),
                    )
                    .when_some(wt.task_title.clone(), |r, title| {
                        r.child(
                            text(title)
                                .text_size(px(FONT_SIZE_MICRO))
                                .truncate()
                                .text_color(p.graphite_soft),
                        )
                    }),
            );
        }
        content = content.child(wt_col);
    }

    if !git.candidate_branches.is_empty() {
        let mut br_col = view().flex_col().gap(px(2.0)).child(
            text(strings.worktree_choose_base)
                .text_size(px(FONT_SIZE_MICRO))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.graphite_fade),
        );
        for branch in &git.candidate_branches {
            let selected = branch == &active_base;
            let hover_bg = p.menu_item_hover;
            let cb = Rc::clone(&on_select_base);
            let rk = repo_key.clone();
            let br_val = branch.clone();
            br_col = br_col.child(
                view()
                    .w_full()
                    .px(px(8.0))
                    .py(px(6.0))
                    .rounded(px(RADIUS_ROW))
                    .bg(if selected {
                        p.control_fill
                    } else {
                        p.paper_raised.opacity(0.0)
                    })
                    .hover(move |s| s.bg(hover_bg))
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .on_press(move || {
                        cb(rk.clone(), br_val.clone());
                        popover_open.set(false);
                        airspace.set_open(OVERLAY_WORKTREE_POPOVER, false);
                    })
                    .label(branch.clone())
                    .child(
                        text(branch.clone())
                            .text_size(px(FONT_SIZE_META))
                            .truncate()
                            .text_color(p.graphite_base),
                    )
                    .when(selected, |r| {
                        r.child(peer_icon(PeerIconName::Check, 13.0, p.graphite_base))
                    }),
            );
        }
        content = content.child(br_col);
    }

    overlay()
        .w_full()
        .h_full()
        .child(view().absolute().inset_0().on_press(move || {
            popover_open.set(false);
            airspace.set_open(OVERLAY_WORKTREE_POPOVER, false);
        }))
        .child(
            view()
                .absolute()
                .bottom(px(88.0))
                .left(px(340.0))
                .w(px(292.0))
                .child(popover_card(theme).w_full().child(content)),
        )
        .into_element()
}
