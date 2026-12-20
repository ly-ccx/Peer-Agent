//! Settings Center `rules` panel (`SecuritySettings` + embedded `WorkspaceVault`):
//! - Computer Use default-OFF switch, safety boundary, emergency stop hotkey (`⌘⇧.` /
//!   `Ctrl+Shift+.`) and immediate Emergency Stop trigger;
//! - Honest local OS execution sandbox baseline status (`sandbox.status` + hooks);
//! - Embedded `WorkspaceVault` standing approval rules (with one-click revoke) and
//!   reusable authorization templates. Zero horizontal divider lines!

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{element::View, geometry::px, prelude::*};

use crate::{
    rpc::SecurityCenterState,
    ui::{
        controls::{
            frost_switch_on_change, neutral_badge, primary_button, raised_section_card,
            recessed_input, secondary_button, settings_row, settings_section_card,
            stat_summary_cell, status_dot,
        },
        icons::{PeerIconName, peer_icon},
        theme::{
            FONT_SIZE_BODY, FONT_SIZE_DISPLAY, FONT_SIZE_META, FONT_SIZE_MICRO, FrostTheme,
            RADIUS_PILL, RADIUS_ROW, StatusTone,
        },
    },
};

/// Callback bundle for the Permissions & Security (`rules`) section.
#[derive(Clone)]
pub struct SecurityCallbacks {
    pub on_toggle_computer_use: Rc<dyn Fn(bool)>,
    pub on_set_emergency_hotkey: Rc<dyn Fn(String)>,
    pub on_trigger_emergency_stop: Rc<dyn Fn()>,
    pub on_revoke_rule: Rc<dyn Fn(String)>,
}

/// Renders the `rules` (Permissions, Sandbox, Computer Use & Vault) full-width page.
pub fn security_settings_view(
    theme: Signal<FrostTheme>,
    zh: bool,
    security: SecurityCenterState,
    callbacks: SecurityCallbacks,
) -> View {
    let p = theme.get().palette();
    let cu_sig = signal(security.computer_use_enabled);
    let hotkey_sig = signal(security.emergency_stop_hotkey.clone());

    let toggle_cu_cb = Rc::clone(&callbacks.on_toggle_computer_use);
    let save_hotkey_cb = Rc::clone(&callbacks.on_set_emergency_hotkey);
    let stop_cb = Rc::clone(&callbacks.on_trigger_emergency_stop);

    // Sandbox hooks chips
    let mut hooks_row = view().w_full().flex_row().flex_wrap().gap(px(6.0));
    for hook in &security.sandbox_hooks {
        hooks_row = hooks_row.child(
            view()
                .px(px(10.0))
                .py(px(4.0))
                .rounded(px(RADIUS_PILL))
                .bg(p.paper_sunken)
                .child(
                    text(hook.clone())
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.graphite_base),
                ),
        );
    }

    // Embedded WorkspaceVault standing approval rules
    let mut rules_card = settings_section_card(
        theme,
        if zh {
            "WorkspaceVault 长期授权规则与模板"
        } else {
            "WorkspaceVault Standing Rules & Templates"
        },
        Some(
            if zh {
                "所有本地能力执行必须通过 PermissionGrant 授权链，可随时一键吊销任意长期放行规则。"
            } else {
                "All local capabilities flow through PermissionGrant; revoke standing grants anytime."
            }
            .to_owned(),
        ),
    );

    if security.approval_rules.is_empty() {
        rules_card = rules_card.child(
            view()
                .w_full()
                .p(px(12.0))
                .rounded(px(RADIUS_ROW))
                .bg(p.paper_sunken)
                .child(
                    text(if zh {
                        "当前没有长期授权规则，所有高风险工具调用均需实时确认。"
                    } else {
                        "No standing approval rules; sensitive tools require live confirmation."
                    })
                    .text_size(px(FONT_SIZE_META))
                    .text_color(p.graphite_soft),
                ),
        );
    } else {
        for rule in &security.approval_rules {
            let rid = rule.rule_id.clone();
            let revoke_cb = Rc::clone(&callbacks.on_revoke_rule);
            rules_card = rules_card.child(settings_row(
                theme,
                rule.capability.clone(),
                Some(format!(
                    "{} · {} · {}",
                    rule.scope_label, rule.decision, rule.created_at
                )),
                secondary_button(
                    theme,
                    if zh { "吊销授权" } else { "Revoke" },
                    Some(PeerIconName::Trash),
                    move || revoke_cb(rid.clone()),
                ),
            ));
        }
    }

    // Vault reusable templates strip
    let mut tpl_row = view().w_full().flex_row().gap(px(10.0));
    for tpl in &security.templates {
        tpl_row = tpl_row.child(
            raised_section_card(theme)
                .flex_1()
                .min_w_0()
                .p(px(12.0))
                .flex_col()
                .gap(px(4.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            text(tpl.name.clone())
                                .text_size(px(FONT_SIZE_BODY))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.graphite_base),
                        )
                        .child(neutral_badge(
                            theme,
                            if zh {
                                format!("{} 条规则", tpl.rule_count)
                            } else {
                                format!("{} rules", tpl.rule_count)
                            },
                        )),
                )
                .child(
                    text(tpl.summary.clone())
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.graphite_soft),
                ),
        );
    }
    if !security.templates.is_empty() {
        rules_card = rules_card.child(tpl_row);
    }

    view()
        .w_full()
        .flex_col()
        .gap(px(22.0))
        .child(
            view()
                .flex_col()
                .gap(px(4.0))
                .child(
                    text(if zh { "权限与安全" } else { "Permissions & Security" })
                        .text_size(px(FONT_SIZE_DISPLAY))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.graphite_base),
                )
                .child(
                    text(if zh {
                        "本地执行沙箱基线、Computer Use 默认关闭护栏、急停热键与 WorkspaceVault 长期授权。"
                    } else {
                        "Local OS execution sandbox baseline, Computer Use safety gates, emergency stop, and Vault."
                    })
                    .text_size(px(FONT_SIZE_META))
                    .text_color(p.graphite_soft),
                ),
        )
        // 3-column summary grid
        .child(
            view()
                .w_full()
                .flex_row()
                .items_stretch()
                .gap(px(12.0))
                .child(stat_summary_cell(
                    theme,
                    if zh { "本机执行沙箱" } else { "OS Execution Sandbox" },
                    security.sandbox_backend.clone(),
                    Some(security.sandbox_platform.clone()),
                ))
                .child(stat_summary_cell(
                    theme,
                    "Computer Use",
                    if security.computer_use_enabled {
                        if zh { "已显式开启" } else { "Explicitly enabled" }
                    } else if zh {
                        "默认关闭"
                    } else {
                        "Disabled by default"
                    },
                    Some(if security.computer_use_enabled {security.active_hotkey.clone().unwrap_or_else(||if zh{"急停快捷键未注册".into()}else{"Shortcut inactive".into()})}else{security.emergency_stop_hotkey.clone()}),
                ))
                .child(stat_summary_cell(
                    theme,
                    if zh { "长期授权规则" } else { "Standing Rules" },
                    format!("{}", security.approval_rules.len()),
                    Some(if zh {
                        format!("{} 套策略模板", security.templates.len())
                    } else {
                        format!("{} policy templates", security.templates.len())
                    }),
                )),
        )
        // Computer Use card
        .child(
            settings_section_card(
                theme,
                if zh {
                    "Computer Use 桌面操控与急停热键"
                } else {
                    "Computer Use & Emergency Stop"
                },
                Some(
                    if zh {
                        "默认关闭；开启后仍受急停热键全局保护，按下急停瞬间立即切断全部自动化输入。"
                    } else {
                        "Disabled by default; protected by a global emergency stop hotkey when enabled."
                    }
                    .to_owned(),
                ),
            )
            .child(settings_row(
                theme,
                if zh { "允许受控 Computer Use" } else { "Allow controlled Computer Use" },
                Some(
                    if zh {
                        "仅在主动开启且经逐次授权后生效"
                    } else {
                        "Active only when explicitly enabled and authorized"
                    }
                    .to_owned(),
                ),
                frost_switch_on_change(
                    theme,
                    cu_sig,
                    if zh { "开启" } else { "Enable" },
                    Rc::new(move |next| {
                        toggle_cu_cb(next);
                    }),
                ),
            ))
            .child(settings_row(
                theme,
                if zh { "急停热键" } else { "Emergency stop hotkey" },
                Some(
                    if zh {
                        "默认 macOS ⌘⇧. / Windows & Linux Ctrl+Shift+."
                    } else {
                        "Default: ⌘⇧. on macOS, Ctrl+Shift+. on Windows/Linux"
                    }
                    .to_owned(),
                ),
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(view().w(px(180.0)).child(recessed_input(
                        theme,
                        move || hotkey_sig.get(),
                        "CmdOrCtrl+Shift+.",
                        "emergency-stop-hotkey",
                        move |v| hotkey_sig.set(v.to_owned()),
                    )))
                    .child(secondary_button(
                        theme,
                        if zh { "应用热键" } else { "Apply" },
                        None,
                        move || save_hotkey_cb(hotkey_sig.get_untracked()),
                    ))
                    .child(primary_button(
                        theme,
                        if zh { "立即急停" } else { "Emergency Stop" },
                        Some(PeerIconName::ShieldAlert),
                        move || stop_cb(),
                    )),
            ))
            .when(security.emergency_stop_triggered, |card| {
                card.child(
                    view()
                        .w_full()
                        .px(px(12.0))
                        .py(px(8.0))
                        .rounded(px(RADIUS_ROW))
                        .bg(p.state_warn_soft)
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(peer_icon(PeerIconName::ShieldAlert, 14.0, p.state_warn))
                        .child(
                            text(if zh {
                                "已触发急停：Computer Use 已强制关闭并撤销活跃桌面控制会话。"
                            } else {
                                "Emergency stop triggered: Computer Use disabled and active sessions terminated."
                            })
                            .text_size(px(FONT_SIZE_META))
                            .text_color(p.graphite_base),
                        ),
                )
            }),
        )
        // Local OS Execution Sandbox baseline card
        .child(
            settings_section_card(
                theme,
                if zh {
                    "本机 OS 执行沙箱基线状态"
                } else {
                    "Local OS Execution Sandbox Baseline"
                },
                Some(security.sandbox_summary),
            )
            .child(settings_row(
                theme,
                format!("{} · {}", security.sandbox_platform, security.sandbox_backend),
                None,
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(status_dot(
                        if security.sandbox_enforced {
                            StatusTone::Good
                        } else {
                            StatusTone::Warn
                        },
                        7.0,
                        None,
                        p,
                    ))
                    .child(neutral_badge(
                        theme,
                        if security.sandbox_enforced {
                            if zh { "已生效" } else { "Enforced" }
                        } else if zh {
                            "受限降级"
                        } else {
                            "Degraded"
                        },
                    )),
            ))
            .when(!security.sandbox_hooks.is_empty(), |card| {
                card.child(hooks_row)
            }),
        )
        // Embedded WorkspaceVault rules & templates card
        .child(rules_card)
}
