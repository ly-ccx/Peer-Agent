//! Native menu tracking owns scrolling, sizing and dismissal. Choosing a baseline
//! changes the default for future worktrees, never the current checkout.

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    element::{View, element_ref},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::{GitOverviewState, WorkspaceAccessLevel},
    ui::{
        airspace::OverlayAirspaceCoordinator,
        i18n::UiStrings,
        icons::{PeerIconName, peer_icon},
        native_menu::{self, Anchor, Item},
        theme::{FONT_SIZE_META, FrostTheme, RADIUS_PILL},
    },
};

fn access_label(level: WorkspaceAccessLevel, strings: UiStrings) -> &'static str {
    match level {
        WorkspaceAccessLevel::AskBeforeLocal => strings.access_ask,
        WorkspaceAccessLevel::FullAccess => strings.access_full,
        WorkspaceAccessLevel::SessionOnly => strings.access_session,
        WorkspaceAccessLevel::ReadOnly => strings.access_readonly,
    }
}

fn access_icon(level: WorkspaceAccessLevel) -> PeerIconName {
    match level {
        WorkspaceAccessLevel::FullAccess => PeerIconName::ShieldCheck,
        WorkspaceAccessLevel::AskBeforeLocal | WorkspaceAccessLevel::SessionOnly => {
            PeerIconName::ShieldAlert
        }
        WorkspaceAccessLevel::ReadOnly => PeerIconName::Lock,
    }
}

/// Borderless permission scope trigger button (compacts to icon-only in narrow 3-pane layouts).
pub fn access_scope_trigger(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    level: WorkspaceAccessLevel,
    on_select: Rc<dyn Fn(WorkspaceAccessLevel)>,
    airspace: OverlayAirspaceCoordinator,
    compact: bool,
) -> View {
    let p = theme.get().palette();
    let hover_bg = p.control_hover;
    let ring = p.focus_ring;
    let button = element_ref();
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
        .element_ref(&button)
        .on_press(move || {
            let items = [
                WorkspaceAccessLevel::ReadOnly,
                WorkspaceAccessLevel::AskBeforeLocal,
                WorkspaceAccessLevel::SessionOnly,
                WorkspaceAccessLevel::FullAccess,
            ]
            .into_iter()
            .map(|opt| {
                let cb = on_select.clone();
                let hint = match (strings.locale.is_zh(), opt) {
                    (true, WorkspaceAccessLevel::ReadOnly) => {
                        "可查看非敏感文件和磁盘占用，不能更改文件。"
                    }
                    (true, WorkspaceAccessLevel::AskBeforeLocal) => {
                        "查看无需确认，修改前询问，已记住的目录除外。"
                    }
                    (true, WorkspaceAccessLevel::SessionOnly) => {
                        "可直接修改工作目录和已记住的目录，其他位置先询问。"
                    }
                    (true, WorkspaceAccessLevel::FullAccess) => {
                        "可按你的指令跨目录操作，隐私目录和高危操作仍受保护。"
                    }
                    (false, WorkspaceAccessLevel::ReadOnly) => {
                        "View ordinary files and disk usage without making changes."
                    }
                    (false, WorkspaceAccessLevel::AskBeforeLocal) => {
                        "Ask before changes outside remembered folders."
                    }
                    (false, WorkspaceAccessLevel::SessionOnly) => {
                        "Edit working and remembered folders. Ask elsewhere."
                    }
                    (false, WorkspaceAccessLevel::FullAccess) => {
                        "Follow your instructions across folders. Privacy and safety limits apply."
                    }
                };
                let mut item = Item::new(
                    format!("{}    {hint}", access_label(opt, strings)),
                    move || cb(opt),
                );
                item.checked = level == opt;
                Some(item)
            })
            .collect();
            native_menu::show(
                airspace,
                "access".into(),
                Anchor::Button(button),
                items,
                || {},
            );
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
            .child(peer_icon(PeerIconName::ChevronDown, 12., p.graphite_soft))
        })
}

/// Borderless Git worktree & baseline branch trigger (`2 工作树 · main` / compact branch badge).
pub fn worktree_baseline_trigger(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    workspace_id: String,
    git: Option<&GitOverviewState>,
    on_select: Rc<dyn Fn(String, String)>,
    airspace: OverlayAirspaceCoordinator,
    compact: bool,
) -> View {
    let Some(overview) = git.filter(|g| g.mode != "none" && !g.repos.is_empty()) else {
        return view();
    };
    let p = theme.get().palette();
    let hover_bg = p.control_hover;
    let ring = p.focus_ring;
    let button = element_ref();
    let git = overview.clone();
    let bridge = use_context::<std::sync::Arc<crate::state::RuntimeBridge>>();
    let pending = Rc::new(std::cell::Cell::new(false));
    let loading = signal(false);
    let active_bg = p.control_active;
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
        .role(AccessibilityRole::Button)
        .origin_center()
        .transition_colors()
        .duration(move || {
            if crate::ui::motion::reduced() {
                0.0
            } else {
                crate::ui::motion::DURATION_HOVER_IN
            }
        })
        .ease_out()
        .disabled(move || loading.get())
        .disabled_style(|s| s.opacity(0.6).cursor(nsh_core::Cursor::Default))
        .hover(move |s| s.bg(hover_bg))
        .active(move |s| {
            let s = s.bg(active_bg);
            if crate::ui::motion::reduced() {
                s
            } else {
                s.scale(0.975)
            }
        })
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
        .element_ref(&button)
        .on_press(move || {
            let node = button.node();
            if node.is_none() || pending.replace(true) {
                return;
            }
            loading.set(true);
            let pending = pending.clone();
            let bridge = bridge.clone();
            let ws = workspace_id.clone();
            let git = git.clone();
            let select = on_select.clone();
            let session = airspace.native.get_untracked();
            nsh_core::element::spawn(async move {
                let fresh = match bridge {
                    Some(bridge) => bridge.git_menu(ws, git).await,
                    None => Some(git), // Standalone composer fixture.
                };
                pending.set(false);
                let _ = loading.try_set(false);
                if button.node() != node || airspace.native.try_get() != Some(session) {
                    return;
                }
                let rows = match fresh {
                    Some(git) => branch_items(&git, strings, select),
                    None => {
                        let mut error = Item::new(strings.worktree_refresh_failed, || {});
                        error.disabled = true;
                        vec![Some(error)]
                    }
                };
                native_menu::show(
                    airspace,
                    "worktree".into(),
                    Anchor::Button(button),
                    rows,
                    || {},
                );
            });
        })
        .label(strings.worktree_chip_label(count, &base))
        .child(dynamic(move || {
            if loading.get() {
                crate::ui::controls::delayed_spinner(move || loading.get(), 13.0, p.graphite_soft)
            } else {
                peer_icon(PeerIconName::GitBranch, 13.5, p.graphite_soft)
            }
        }))
        .child(
            text(caption)
                .max_w(px(if compact { 88. } else { 180. }))
                .truncate()
                .text_size(px(FONT_SIZE_META))
                .text_color(p.graphite_base),
        )
}

fn branch_items(
    git: &GitOverviewState,
    strings: UiStrings,
    select: Rc<dyn Fn(String, String)>,
) -> Vec<Option<Item>> {
    let mut rows = Vec::new();
    let Some(repo) = git.repos.first() else {
        return rows;
    };
    let active = git.active_base_ref();
    let heading = |title: &str| {
        let mut item = Item::new(title, || {});
        item.disabled = true;
        Some(item)
    };
    rows.push(heading(strings.worktree_choose_base));
    if !active.is_empty() {
        let mut current = Item::new(active.clone(), || {});
        current.checked = true;
        rows.push(Some(current));
    }
    for branch in &git.candidate_branches {
        if branch == &active {
            continue;
        }
        let cb = select.clone();
        let key = repo.repo_key.clone();
        let name = branch.clone();
        rows.push(Some(Item::new(branch, move || {
            cb(key.clone(), name.clone())
        })));
    }
    if !git.managed_worktrees.is_empty() {
        rows.push(None);
        rows.push(heading(strings.worktree_managed_heading));
        for wt in &git.managed_worktrees {
            let label = wt.task_title.as_ref().map_or_else(
                || wt.branch.clone(),
                |task| format!("{} · {task}", wt.branch),
            );
            rows.push(heading(&label));
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn long_branches_keep_native_titles_and_one_checked_base() {
        let mut git = GitOverviewState::default();
        git.repos.push(Default::default());
        git.repos[0].head_ref = Some("refs/heads/main".into());
        git.candidate_branches = (0..40)
            .map(|i| format!("refactor/rc55-wave1b-mcp-and-retire-vault-session-{i}"))
            .collect();
        git.candidate_branches.push("main".into());
        let clicked = Rc::new(std::cell::RefCell::new(String::new()));
        let out = clicked.clone();
        let items = branch_items(
            &git,
            UiStrings::for_locale(Default::default()),
            Rc::new(move |_, name| *out.borrow_mut() = name),
        );
        let choices: Vec<_> = items.iter().flatten().filter(|i| !i.disabled).collect();
        assert_eq!(choices.len(), 41);
        assert_eq!(choices.iter().filter(|i| i.checked).count(), 1);
        assert!(choices[0].checked && choices[0].label == "main");
        for (choice, branch) in choices[1..].iter().zip(&git.candidate_branches) {
            assert_eq!(&choice.label, branch);
            (choice.action)();
            assert_eq!(&*clicked.borrow(), branch);
        }
        let body = include_str!("worktree_pill.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap();
        assert_eq!(body.matches("native_menu::show(").count(), 2);
        assert!(!body.contains("overlay()"));
    }
}
