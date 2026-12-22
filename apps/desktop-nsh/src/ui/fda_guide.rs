//! Frost v2 macOS Full Disk Access drag-guide card and optional on-demand
//! `WindowKind::Popup` helper (ADR 166 §4.1 #17, §5.3).
//!
//! Strictly adheres to Frost v2 visual rules:
//! - Paper & Obsidian matte neutral surfaces (zero blue CTA / zero blue focus ring);
//! - Zero horizontal divider lines, zero box-in-box, zero Emoji or Unicode arrows;
//! - Uses `PeerIconName` vector icons and embedded Dock app icon preview;
//! - Never auto-pops OS permission dialogs on launch — opened only on explicit demand.

#![forbid(unsafe_code)]

use std::rc::Rc;
mod dispatch;
pub(crate) use dispatch::{Guide, embedded};

use nsh_core::{
    desktop::{WindowAttributes, WindowKind, WindowPosition, Workspaces},
    element::{View, desktop::window, text, view},
    geometry::{Bounds, Points, Size, point, px},
    prelude::*,
};

use crate::{
    platform::permissions::{OsPermissionSnapshot, PermissionState},
    ui::{
        cat_avatar::{AvatarCornerMarker, BotAvatarSpec, CatMood, bot_avatar_view},
        icons::{PeerIconName, peer_icon},
        theme::{
            FONT_SIZE_BODY, FONT_SIZE_META, FONT_SIZE_MICRO, FONT_SIZE_TITLE, FrostTheme,
            RADIUS_CONTROL, RADIUS_INSET, RADIUS_PANEL, RADIUS_PILL, RADIUS_POPOVER, RADIUS_ROW,
            StatusTone, popover_shadow,
        },
    },
};

/// Logical dimensions of the optional floating FDA drag-guide popup.
pub const FDA_GUIDE_POPUP_WIDTH: f32 = 470.0;
pub const FDA_GUIDE_POPUP_HEIGHT: f32 = 364.0;

/// Actions emitted by [`fda_drag_guide_card`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FdaGuideAction {
    OpenSystemSettings,
    RevealAppInFinder,
    RecheckPermissions,
    TogglePopup,
    Dismiss,
}

fn permission_tone(state: PermissionState) -> StatusTone {
    match state {
        PermissionState::Granted => StatusTone::Success,
        PermissionState::Blocked => StatusTone::Warning,
        PermissionState::Unknown | PermissionState::Unsupported => StatusTone::Idle,
    }
}

/// Builds Window Model v2 `WindowAttributes` for the on-demand FDA drag-guide popup.
pub fn fda_guide_popup_attributes() -> WindowAttributes {
    let mut attrs = WindowAttributes::for_kind(WindowKind::Popup);
    attrs.activate = Some(true);
    attrs.close_on_escape = Some(true);
    attrs.close_on_blur = Some(false);
    attrs.taskbar = Some(false);
    attrs.workspaces = Some(Workspaces::All);
    attrs.backdrop = Some(crate::ui::surface_effects::backdrop(true));
    attrs.resizable = Some(false);
    attrs
}

/// Renders the Frost v2 Full Disk Access permission & drag-guide surface used inside
/// Settings -> Updates/System and inside the optional on-demand floating popup.
pub fn fda_drag_guide_card(
    snap: &OsPermissionSnapshot,
    theme: FrostTheme,
    zh: bool,
    compact_popup: bool,
    on_action: impl Fn(FdaGuideAction) + Clone + 'static,
) -> View {
    let p = if compact_popup {
        crate::ui::surface_effects::panel_palette(theme, crate::ui::surface_effects::Panel::Tray)
    } else {
        theme.palette()
    };
    let fda_tone = permission_tone(snap.fda_state);
    let app_name = if snap.drag_target.display_name.trim().is_empty() {
        "Peer Agent"
    } else {
        snap.drag_target.display_name.as_str()
    };
    let app_path = if snap.drag_target.app_path.trim().is_empty() {
        "/Applications/Peer Agent.app"
    } else {
        snap.drag_target.app_path.as_str()
    };

    let heading = if zh {
        "macOS 完全磁盘访问引导"
    } else {
        "macOS Full Disk Access Guide"
    };
    let subtitle = if zh {
        "如需读写受保护的目录，请按以下步骤操作。复检不会请求新权限。"
    } else {
        "Probed passively at launch with zero system prompts. Drag Peer Agent into System Settings when workspace access is needed."
    };

    let mut header = view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .min_w_0()
                .child(peer_icon(
                    PeerIconName::ShieldCheck,
                    16.0,
                    p.status_color(fda_tone),
                ))
                .child(
                    text(heading)
                        .text_size(px(FONT_SIZE_TITLE))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.graphite_base)
                        .truncate(),
                ),
        )
        .child(
            view().flex_row().items_center().gap(px(6.0)).child(
                view()
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(RADIUS_PILL))
                    .bg(p.status_soft_bg(fda_tone))
                    .child(
                        text(snap.fda_state.label(zh))
                            .text_size(px(FONT_SIZE_MICRO))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.status_color(fda_tone)),
                    ),
            ),
        );

    if compact_popup {
        let on_close = on_action.clone();
        header = header.child(
            view()
                .w(px(26.0))
                .h(px(26.0))
                .rounded(px(RADIUS_CONTROL))
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(p.control_hover))
                .on_press(move || on_close(FdaGuideAction::Dismiss))
                .label(if zh {
                    "关闭引导浮窗"
                } else {
                    "Close FDA guide"
                })
                .child(peer_icon(PeerIconName::Close, 13.0, p.graphite_soft)),
        );
    }

    let on_reveal = on_action.clone();
    let drag_target_strip = view()
        .flex_row()
        .items_center()
        .gap(px(12.0))
        .p(px(12.0))
        .rounded(px(RADIUS_INSET))
        .bg(p.paper_sunken)
        .child(bot_avatar_view(
            BotAvatarSpec::global_peer(),
            None,
            40.0,
            10.0,
            theme.is_dark(),
            CatMood::Idle,
            None,
            None,
            AvatarCornerMarker::None,
            p.paper_sunken,
            p,
        ))
        .child(
            view()
                .flex_col()
                .gap(px(2.0))
                .flex_1()
                .min_w_0()
                .child(
                    text(if zh {
                        format!("将 {app_name} 拖入「完全磁盘访问权限」列表")
                    } else {
                        format!("Drag {app_name} into the Full Disk Access list")
                    })
                    .text_size(px(FONT_SIZE_BODY))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.graphite_base)
                    .truncate(),
                )
                .child(
                    text(app_path.to_owned())
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.graphite_soft)
                        .truncate(),
                ),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(5.0))
                .px(px(10.0))
                .py(px(6.0))
                .rounded(px(RADIUS_CONTROL))
                .bg(p.control_fill)
                .cursor_pointer()
                .hover(move |s| s.bg(p.control_hover))
                .focus_visible(move |s| {
                    s.outline(px(2.0))
                        .outline_offset(px(1.0))
                        .outline_color(p.focus_ring)
                })
                .test_id(if compact_popup {
                    "guide-reveal"
                } else {
                    "card-reveal"
                })
                .on_press(move || on_reveal(FdaGuideAction::RevealAppInFinder))
                .label(if zh { "定位应用" } else { "Reveal App" })
                .child(peer_icon(PeerIconName::FolderOpen, 13.0, p.graphite_base))
                .child(
                    text(if zh { "定位应用" } else { "Reveal App" })
                        .text_size(px(FONT_SIZE_META))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.graphite_base),
                ),
        );

    let steps_list: [(&str, &str); 3] = if zh {
        [
            ("1", "点击下方按钮打开「系统设置」的完全磁盘访问权限面板。"),
            (
                "2",
                "系统列表不会自动列出应用，请把上方定位的 Peer Agent 图标直接拖入列表。",
            ),
            (
                "3",
                "开启开关后点「立即复检」。若仍待授权，请重启 Peer Agent。",
            ),
        ]
    } else {
        [
            (
                "1",
                "Open System Settings to Privacy & Security > Full Disk Access below.",
            ),
            (
                "2",
                "macOS does not auto-list apps; drag the Peer Agent bundle above into the list.",
            ),
            (
                "3",
                "Enable the toggle, then click Re-check now or relaunch Peer Agent.",
            ),
        ]
    };

    let mut steps_col = view().flex_col().gap(px(6.0));
    for (num, copy) in steps_list {
        steps_col = steps_col.child(
            view()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    view()
                        .w(px(18.0))
                        .h(px(18.0))
                        .rounded(px(RADIUS_PILL))
                        .bg(p.badge_neutral_bg)
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .child(
                            text(num)
                                .text_size(px(FONT_SIZE_MICRO))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.graphite_base),
                        ),
                )
                .child(
                    text(copy)
                        .text_size(px(FONT_SIZE_META))
                        .text_color(p.graphite_soft)
                        .flex_1(),
                ),
        );
    }

    let mut status_row = view().flex_row().flex_wrap().gap(px(8.0));
    for item in &snap.items {
        let tone = permission_tone(item.state);
        status_row = status_row.child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .px(px(9.0))
                .py(px(5.0))
                .rounded(px(RADIUS_ROW))
                .bg(p.paper_sunken)
                .child(crate::ui::controls::status_dot(tone, 7., None, p))
                .child(
                    text(item.title.clone())
                        .text_size(px(FONT_SIZE_MICRO))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.graphite_base),
                )
                .child(
                    text(item.state.label(zh))
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.graphite_soft),
                ),
        );
    }

    let on_open_settings = on_action.clone();
    let on_recheck = on_action.clone();
    let on_float = on_action;
    let mut actions = view()
        .flex_row()
        .items_center()
        .flex_wrap()
        .gap(px(8.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .px(px(12.0))
                .py(px(7.0))
                .rounded(px(RADIUS_CONTROL))
                .bg(p.keycap_bg)
                .cursor_pointer()
                .focus_visible(move |s| {
                    s.outline(px(2.0))
                        .outline_offset(px(1.0))
                        .outline_color(p.focus_ring)
                })
                .test_id(if compact_popup {
                    "guide-settings"
                } else {
                    "card-settings"
                })
                .on_press(move || on_open_settings(FdaGuideAction::OpenSystemSettings))
                .label(if zh {
                    "打开系统设置"
                } else {
                    "Open System Settings"
                })
                .child(peer_icon(PeerIconName::ExternalLink, 13.0, p.keycap_fg))
                .child(
                    text(if zh {
                        "打开系统设置"
                    } else {
                        "Open System Settings"
                    })
                    .text_size(px(FONT_SIZE_META))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.keycap_fg),
                ),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .px(px(12.0))
                .py(px(7.0))
                .rounded(px(RADIUS_CONTROL))
                .bg(p.control_fill)
                .cursor_pointer()
                .hover(move |s| s.bg(p.control_hover))
                .focus_visible(move |s| {
                    s.outline(px(2.0))
                        .outline_offset(px(1.0))
                        .outline_color(p.focus_ring)
                })
                .test_id(if compact_popup {
                    "guide-probe"
                } else {
                    "card-probe"
                })
                .on_press(move || on_recheck(FdaGuideAction::RecheckPermissions))
                .label(if zh { "立即复检" } else { "Re-check Now" })
                .child(peer_icon(PeerIconName::Refresh, 13.0, p.graphite_base))
                .child(
                    text(if zh { "立即复检" } else { "Re-check Now" })
                        .text_size(px(FONT_SIZE_META))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.graphite_base),
                ),
        );

    if !compact_popup {
        actions = actions.child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .px(px(10.0))
                .py(px(7.0))
                .rounded(px(RADIUS_CONTROL))
                .bg(p.control_fill)
                .cursor_pointer()
                .hover(move |s| s.bg(p.control_hover))
                .focus_visible(move |s| {
                    s.outline(px(2.0))
                        .outline_offset(px(1.0))
                        .outline_color(p.focus_ring)
                })
                .on_press(move || on_float(FdaGuideAction::TogglePopup))
                .label(if zh { "浮窗引导" } else { "Floating Guide" })
                .child(peer_icon(PeerIconName::Monitor, 13.0, p.graphite_soft))
                .child(
                    text(if zh { "浮窗引导" } else { "Floating Guide" })
                        .text_size(px(FONT_SIZE_META))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.graphite_base),
                ),
        );
    }

    let mut card = view()
        .flex_col()
        .gap(px(12.0))
        .p(px(16.0))
        .rounded(px(if compact_popup {
            RADIUS_POPOVER
        } else {
            RADIUS_PANEL
        }))
        .border_curve(crate::ui::theme::CURVE)
        .bg(
            if compact_popup
                && !crate::ui::surface_effects::capture()
                && crate::ui::surface_effects::backdrop(true) != nsh_core::desktop::Backdrop::None
            {
                crate::ui::surface_effects::popup_veil(theme)
            } else {
                theme.palette().paper_raised
            },
        )
        .border_1()
        .border_color(p.hairline)
        .child(header)
        .child(
            text(subtitle)
                .text_size(px(FONT_SIZE_META))
                .text_color(p.graphite_soft),
        )
        .child(drag_target_strip)
        .child(steps_col);

    if !compact_popup && !snap.items.is_empty() {
        card = card.child(status_row);
    }

    card = card.child(actions);
    if let Some(guide) = use_context::<Guide>() {
        let note = guide.note;
        card = card.child(when(
            move || note.with(|s| !s.is_empty()),
            move || {
                text(move || note.get())
                    .text_size(px(FONT_SIZE_META))
                    .text_color(p.graphite_base)
            },
        ));
    }

    if compact_popup {
        card = card.shadow(popover_shadow(theme));
    }

    card
}

/// Hosts the on-demand FDA drag guide in a native floating `WindowKind::Popup`.
pub(crate) fn fda_guide_popup_window(
    guide: Guide,
    open: Signal<bool>,
    theme: Signal<FrostTheme>,
    perms: Signal<OsPermissionSnapshot>,
    zh: Signal<bool>,
    on_action: Rc<dyn Fn(FdaGuideAction)>,
) -> impl IntoElement {
    let dismiss = Rc::clone(&on_action);
    when(
        move || open.get(),
        move || {
            let dismiss_cb = Rc::clone(&dismiss);
            let act_cb = Rc::clone(&on_action);
            let guide = guide.clone();
            window()
                .id("fda-guide-popup")
                .kind(WindowKind::Popup)
                .title("Peer Agent")
                .default_size(Size::new(
                    px(FDA_GUIDE_POPUP_WIDTH),
                    px(FDA_GUIDE_POPUP_HEIGHT),
                ))
                .default_position(WindowPosition::Center)
                .attributes(fda_guide_popup_attributes)
                .open(move || open.get())
                .on_open_change(move |ev| {
                    if !ev.open {
                        dismiss_cb(FdaGuideAction::Dismiss);
                    }
                })
                .content(move || {
                    provide_context(guide.clone());
                    let cb_inner = Rc::clone(&act_cb);
                    dynamic(move || {
                        let snap = perms.get();
                        let cur_theme = theme.get();
                        let is_zh = zh.get();
                        let cb = Rc::clone(&cb_inner);
                        view()
                            .w_full()
                            .h_full()
                            .p(px(4.0))
                            .child(fda_drag_guide_card(
                                &snap,
                                cur_theme,
                                is_zh,
                                true,
                                move |a| cb(a),
                            ))
                    })
                })
        },
    )
}

/// Computes bounded placement below an anchor rect for the floating FDA guide popup.
pub fn compute_fda_guide_bounds(anchor: Bounds<Points>) -> Bounds<Points> {
    let x = anchor.origin.x.0 + ((anchor.size.width.0 - FDA_GUIDE_POPUP_WIDTH) * 0.5);
    let y = anchor.origin.y.0 + anchor.size.height.0 - FDA_GUIDE_POPUP_HEIGHT - 8.0;
    Bounds::new(
        point(px(x.max(12.0)), px(y.max(36.0))),
        Size::new(px(FDA_GUIDE_POPUP_WIDTH), px(FDA_GUIDE_POPUP_HEIGHT)),
    )
}
