//! Native Frost v2 multi-Bot Group Chat Create / Edit modal (`GroupEditorModal`).
//!
//! Enforces Peer Core's `2..=6` member constraint, non-empty group title,
//! coordinator assignment, and two-step delete/archive confirmation with zero
//! blue focus rings or box-in-box strokes. Linked to [`OverlayAirspaceCoordinator`]
//! (`OVERLAY_GROUP_EDITOR`) while open.

#![forbid(unsafe_code)]

use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

use nsh_core::{
    element::{AnyElement, input, overlay, scroll},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::{
        BotListItem, GROUP_MAX_MEMBERS, GROUP_MIN_MEMBERS, GroupChatView,
        validate_group_editor_input,
    },
    ui::{
        cat_avatar::{AvatarCornerMarker, bot_avatar_view},
        controls::{
            PeerAsyncAction, PeerButtonVariant, async_button, icon_button, popover_card,
            primary_button, secondary_button,
        },
        i18n::UiStrings,
        icons::{PeerIconName, peer_icon},
        theme::{
            FONT_SIZE_BODY, FONT_SIZE_META, FONT_SIZE_MICRO, FONT_SIZE_TITLE, FrostTheme,
            RADIUS_CONTROL, RADIUS_DETAIL, RADIUS_ROW,
        },
    },
};

/// Editor modal operating mode (create new group vs edit existing group).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupEditorMode {
    Create,
    Edit(Box<GroupChatView>),
}

/// Submission bundle emitted by [`group_editor_modal`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupEditorSubmit {
    pub title: String,
    pub description: Option<String>,
    pub member_bot_ids: Vec<String>,
    pub coordinator_bot_id: Option<String>,
}

/// Callback bundle connecting the modal back to `shell.rs` & `RuntimeBridge`.
#[derive(Clone)]
pub struct GroupEditorCallbacks {
    pub on_create: Rc<dyn Fn(GroupEditorSubmit)>,
    pub on_update: Rc<dyn Fn(String, u64, GroupEditorSubmit)>,
    pub on_archive: Rc<dyn Fn(String, u64)>,
    pub on_close: Rc<dyn Fn()>,
}

/// Renders the Frost v2 modal overlay for creating or editing a 2–6 Bot group chat.
pub fn group_editor_modal(
    presence: crate::ui::motion::Presence,
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    mode: GroupEditorMode,
    all_bots: Vec<BotListItem>,
    custom_avatars: HashMap<String, String>,
    callbacks: GroupEditorCallbacks,
) -> AnyElement {
    let (init_title, init_desc, init_members, init_coord, editing_meta) = match &mode {
        GroupEditorMode::Create => {
            let defaults: Vec<String> = all_bots
                .iter()
                .take(GROUP_MIN_MEMBERS)
                .map(|b| b.workspace_id.clone())
                .collect();
            let coord = defaults.first().cloned();
            (String::new(), String::new(), defaults, coord, None)
        }
        GroupEditorMode::Edit(group) => (
            group.meta.title.clone(),
            group.meta.description.clone().unwrap_or_default(),
            group.meta.member_bot_ids.clone(),
            group.meta.coordinator_bot_id.clone(),
            Some((group.meta.id.clone(), group.meta.revision)),
        ),
    };

    let title_sig = signal(init_title);
    let desc_sig = signal(init_desc);
    let selected_sig = signal(init_members);
    let coord_sig = signal(init_coord);
    let confirm_delete_sig = signal(false);
    let delete_action = PeerAsyncAction::new();
    let fields_ctx = use_context::<crate::ui::runtime_fields::RuntimeFields>();
    let init_err = fields_ctx.and_then(|f| f.error.get_untracked());
    let delete_watch = delete_action.clone();
    if let Some(f) = fields_ctx {
        effect(move || {
            let err = f.error.get();
            if err.is_some()
                && err != init_err
                && delete_watch
                    .state
                    .with_untracked(crate::ui::controls::AsyncActionState::is_locked)
            {
                delete_watch.reset();
            }
        });
    }

    let p = theme.get().palette();
    let dark = theme.get().is_dark();
    let hover_bg = p.paper_hover;
    let heading = if editing_meta.is_some() {
        strings.group_editor_edit_title
    } else {
        strings.group_editor_create_title
    };

    let close_backdrop = Rc::clone(&callbacks.on_close);
    let close_x = Rc::clone(&callbacks.on_close);
    let close_cancel = Rc::clone(&callbacks.on_close);

    let modal_card = popover_card(theme)
        .w(px(460.0))
        .max_h(px(640.0))
        .p(px(18.0))
        .flex_col()
        .gap(px(14.0))
        // Header
        .child(
            view()
                .w_full()
                .flex_shrink_0()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    text(heading)
                        .text_size(px(FONT_SIZE_TITLE))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.graphite_base),
                )
                .child(icon_button(
                    theme,
                    PeerIconName::Close,
                    14.0,
                    28.0,
                    if matches!(strings.locale, crate::ui::i18n::Locale::ZhCn) {
                        "关闭"
                    } else {
                        "Close"
                    },
                    || false,
                    move || close_x(),
                )),
        )
        // Group name field
        .child(
            view()
                .w_full()
                .flex_shrink_0()
                .flex_col()
                .gap(px(5.0))
                .child(
                    text(strings.group_editor_name_label)
                        .text_size(px(FONT_SIZE_MICRO))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.graphite_soft),
                )
                .child(
                    input()
                        .w_full()
                        .h(px(34.0))
                        .px(px(10.0))
                        .rounded(px(RADIUS_CONTROL))
                        .bg(p.paper_sunken)
                        .border_1()
                        .border_color(p.hairline)
                        .text_size(px(FONT_SIZE_BODY))
                        .text_color(p.graphite_base)
                        .placeholder(strings.group_editor_name_placeholder)
                        .placeholder_color(p.graphite_mute)
                        .caret_color(p.graphite_base)
                        .focus_visible(move |s| s.bg(theme.get().palette().control_hover))
                        .value(move || title_sig.get())
                        .on_change(move |v: &str| title_sig.set(v.to_owned()))
                        .label(strings.group_editor_name_label),
                ),
        )
        // Topic description field
        .child(
            view()
                .w_full()
                .flex_shrink_0()
                .flex_col()
                .gap(px(5.0))
                .child(
                    text(strings.group_editor_desc_label)
                        .text_size(px(FONT_SIZE_MICRO))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.graphite_soft),
                )
                .child(
                    input()
                        .w_full()
                        .h(px(34.0))
                        .px(px(10.0))
                        .rounded(px(RADIUS_CONTROL))
                        .bg(p.paper_sunken)
                        .border_1()
                        .border_color(p.hairline)
                        .text_size(px(FONT_SIZE_BODY))
                        .text_color(p.graphite_base)
                        .placeholder(strings.group_editor_desc_placeholder)
                        .placeholder_color(p.graphite_mute)
                        .caret_color(p.graphite_base)
                        .focus_visible(move |s| s.bg(theme.get().palette().control_hover))
                        .value(move || desc_sig.get())
                        .on_change(move |v: &str| desc_sig.set(v.to_owned()))
                        .label(strings.group_editor_desc_label),
                ),
        )
        // Member selection heading + live 2..=6 counter
        .child(
            view()
                .w_full()
                .flex_shrink_0()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    text(strings.group_editor_members_hint)
                        .text_size(px(FONT_SIZE_MICRO))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.graphite_soft),
                )
                .child(dynamic(move || {
                    let count = selected_sig.with(Vec::len);
                    let pal = theme.get().palette();
                    let valid_range = (GROUP_MIN_MEMBERS..=GROUP_MAX_MEMBERS).contains(&count);
                    text(strings.selected_members_count(count))
                        .text_size(px(FONT_SIZE_MICRO))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if valid_range {
                            pal.graphite_soft
                        } else {
                            pal.state_danger
                        })
                })),
        )
        // Scrollable Bot roster checklist
        .child(scroll().w_full().h(px(210.0)).child(dynamic(move || {
            let selected_set: HashSet<String> = selected_sig.get().into_iter().collect();
            let current_coord = coord_sig.get();
            let pal = theme.get().palette();
            let mut col = view().w_full().flex_col().gap(px(4.0));

            for bot in &all_bots {
                let ws_id = bot.workspace_id.clone();
                let is_checked = selected_set.contains(&ws_id);
                let is_coord = current_coord.as_deref() == Some(ws_id.as_str());
                let (exec_kind, manifest_id) = bot.effective_runtime();
                let name = bot.display_name().to_owned();
                let role = bot
                    .profile
                    .role_summary
                    .clone()
                    .unwrap_or_else(|| strings.group_member_badge.to_owned());

                let ws_toggle = ws_id.clone();
                let ws_coord = ws_id.clone();

                let check_box = if is_checked {
                    view()
                        .w(px(16.0))
                        .h(px(16.0))
                        .rounded(px(RADIUS_DETAIL))
                        .bg(pal.keycap_bg)
                        .flex_shrink_0()
                        .items_center()
                        .justify_center()
                        .child(peer_icon(PeerIconName::Check, 11.0, pal.keycap_fg))
                } else {
                    view()
                        .w(px(16.0))
                        .h(px(16.0))
                        .rounded(px(RADIUS_DETAIL))
                        .bg(pal.paper_raised)
                        .border_1()
                        .border_color(pal.hairline_strong)
                        .flex_shrink_0()
                };

                let row = view()
                    .w_full()
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(RADIUS_ROW))
                    .flex_row()
                    .items_center()
                    .gap(px(9.0))
                    .cursor_pointer()
                    .border_1()
                    .border_color(if is_checked {
                        pal.graphite_base
                    } else {
                        pal.hairline.opacity(0.)
                    })
                    .bg(if is_checked {
                        pal.control_fill
                    } else {
                        pal.paper_raised.opacity(0.0)
                    })
                    .hover(move |s| s.bg(hover_bg))
                    .on_press(move || {
                        selected_sig.update(|ids| {
                            if let Some(pos) = ids.iter().position(|x| x == &ws_toggle) {
                                ids.remove(pos);
                                if coord_sig.get_untracked().as_deref() == Some(ws_toggle.as_str())
                                {
                                    coord_sig.set(ids.first().cloned());
                                }
                            } else if ids.len() < GROUP_MAX_MEMBERS {
                                ids.push(ws_toggle.clone());
                                if coord_sig.get_untracked().is_none() {
                                    coord_sig.set(Some(ws_toggle.clone()));
                                }
                            }
                        });
                    })
                    .label(name.clone())
                    .child(check_box)
                    .child(bot_avatar_view(
                        bot.avatar_spec(),
                        custom_avatars.get(&bot.workspace_id).map(String::as_str),
                        26.0,
                        7.0,
                        dark,
                        bot.mood(),
                        exec_kind,
                        manifest_id,
                        AvatarCornerMarker::None,
                        pal.paper_raised,
                        pal,
                    ))
                    .child(
                        view()
                            .flex_1()
                            .min_w_0()
                            .flex_col()
                            .gap(px(1.0))
                            .child(
                                text(name)
                                    .text_size(px(FONT_SIZE_BODY))
                                    .font_weight(FontWeight::MEDIUM)
                                    .truncate()
                                    .text_color(pal.graphite_base),
                            )
                            .child(
                                text(role)
                                    .text_size(px(FONT_SIZE_MICRO))
                                    .truncate()
                                    .text_color(pal.graphite_soft),
                            ),
                    )
                    .when(is_checked, |v| {
                        let coord_label = if is_coord {
                            strings.group_coordinator_badge
                        } else {
                            strings.group_editor_set_coordinator
                        };
                        v.child(
                            view()
                                .role(AccessibilityRole::Button)
                                .px(px(8.0))
                                .py(px(3.0))
                                .rounded(px(6.0))
                                .cursor_pointer()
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
                                .bg(if is_coord {
                                    pal.keycap_bg
                                } else {
                                    pal.badge_neutral_bg
                                })
                                .hover(|s| s.opacity(0.86))
                                .active(move |s| {
                                    let s = s.opacity(0.76);
                                    if crate::ui::motion::reduced() {
                                        s
                                    } else {
                                        s.scale(0.96)
                                    }
                                })
                                .focus_visible(move |s| {
                                    s.outline(px(2.0))
                                        .outline_offset(px(1.0))
                                        .outline_color(pal.focus_ring)
                                })
                                .label(coord_label)
                                .on_press(move || {
                                    coord_sig.set(Some(ws_coord.clone()));
                                })
                                .child(
                                    text(coord_label)
                                        .text_size(px(FONT_SIZE_MICRO))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(if is_coord {
                                            pal.keycap_fg
                                        } else {
                                            pal.badge_neutral_fg
                                        }),
                                ),
                        )
                    });

                col = col.child(row);
            }
            col
        })))
        // Footer actions (optional 2-step Delete on left; Cancel + G-tier Save on right)
        .child(dynamic(move || {
            let cur_title = title_sig.get();
            let cur_members = selected_sig.get();
            let is_valid = validate_group_editor_input(&cur_title, &cur_members).is_ok();
            let pal = theme.get().palette();

            let on_create = Rc::clone(&callbacks.on_create);
            let on_update = Rc::clone(&callbacks.on_update);
            let on_archive = Rc::clone(&callbacks.on_archive);

            let _on_close_del = Rc::clone(&callbacks.on_close);
            let cancel_cb = Rc::clone(&close_cancel);
            let edit_meta = editing_meta.clone();
            let edit_meta_del = editing_meta.clone();
            let delete_action = delete_action.clone();

            let left_delete = if let Some((gid, rev)) = edit_meta_del {
                if confirm_delete_sig.get() {
                    let locked = delete_action.is_locked();
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(async_button(
                            theme,
                            PeerButtonVariant::Danger,
                            delete_action,
                            strings.group_editor_confirm_delete,
                            None,
                            move |_op_id| {
                                // Keep modal open until Core confirms archive success
                                // (state.rs emits CloseGroupEditor on confirmed success).
                                on_archive(gid.clone(), rev);
                            },
                        ))
                        .when(!locked, |row| {
                            row.child(secondary_button(
                                theme,
                                strings.group_editor_cancel,
                                None,
                                move || confirm_delete_sig.set(false),
                            ))
                        })
                } else {
                    secondary_button(
                        theme,
                        strings.group_editor_delete,
                        Some(PeerIconName::Trash),
                        move || confirm_delete_sig.set(true),
                    )
                }
            } else {
                view()
            };

            let save_btn = if is_valid {
                primary_button(theme, strings.group_editor_save, None, move || {
                    let t = title_sig.get_untracked().trim().to_owned();
                    let d = desc_sig.get_untracked().trim().to_owned();
                    let members = selected_sig.get_untracked();
                    if validate_group_editor_input(&t, &members).is_err() {
                        return;
                    }
                    let coord = coord_sig
                        .get_untracked()
                        .filter(|c| members.iter().any(|m| m == c))
                        .or_else(|| members.first().cloned());
                    let submit = GroupEditorSubmit {
                        title: t,
                        description: (edit_meta.is_some() || !d.is_empty()).then_some(d),
                        member_bot_ids: members,
                        coordinator_bot_id: coord,
                    };
                    if let Some((gid, rev)) = &edit_meta {
                        on_update(gid.clone(), *rev, submit);
                    } else {
                        on_create(submit);
                    }
                })
            } else {
                view()
                    .h(px(32.0))
                    .px(px(12.0))
                    .rounded(px(RADIUS_CONTROL))
                    .bg(pal.control_fill)
                    .items_center()
                    .justify_center()
                    .label(strings.group_editor_save)
                    .child(
                        text(strings.group_editor_save)
                            .text_size(px(FONT_SIZE_META))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.graphite_mute),
                    )
            };

            view()
                .w_full()
                .pt(px(4.0))
                .flex_row()
                .items_center()
                .justify_between()
                .child(left_delete)
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(secondary_button(
                            theme,
                            strings.group_editor_cancel,
                            None,
                            move || cancel_cb(),
                        ))
                        .child(save_btn),
                )
        }));

    overlay()
        .pointer_events(move || presence.pointer())
        .accessibility_elements_hidden(move || !presence.interactive.get())
        .w_full()
        .h_full()
        .child(
            view()
                .absolute()
                .inset_0()
                .bg(p.graphite_base.opacity(if dark { 0.45 } else { 0.18 }))
                .bind_opacity(&presence.scrim)
                .on_press(move || close_backdrop()),
        )
        .child(
            view()
                .absolute()
                .inset_0()
                .items_center()
                .justify_center()
                .child(presence.bind(view().child(modal_card))),
        )
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_editor_enforces_two_to_six_members_and_non_empty_title() {
        assert!(validate_group_editor_input("", &["a".into(), "b".into()]).is_err());
        assert!(validate_group_editor_input("   ", &["a".into(), "b".into()]).is_err());
        assert!(validate_group_editor_input("小组", &["a".into()]).is_err());
        assert!(validate_group_editor_input("小组", &["a".into(), "a".into()]).is_err());
        assert!(validate_group_editor_input("小组", &["a".into(), "b".into()]).is_ok());

        let six: Vec<String> = (1..=6).map(|i| format!("b-{i}")).collect();
        assert!(validate_group_editor_input("六人组", &six).is_ok());

        let seven: Vec<String> = (1..=7).map(|i| format!("b-{i}")).collect();
        assert!(validate_group_editor_input("七人组", &seven).is_err());
    }
}
