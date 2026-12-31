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
            secondary_button, settings_row, settings_section_card, stat_summary_cell, status_dot,
        },
        icons::{PeerIconName, peer_icon},
        theme::{
            FONT_SIZE_BODY, FONT_SIZE_DISPLAY, FONT_SIZE_META, FONT_SIZE_MICRO, FrostTheme,
            RADIUS_PILL, RADIUS_ROW, StatusTone,
        },
    },
};

fn access_rows(theme: Signal<FrostTheme>, zh: bool) -> View {
    use crate::ui::{
        airspace::OverlayAirspaceCoordinator,
        i18n::{Locale, UiStrings},
        shell_wave4::{SettingsDispatch, SurfaceState},
    };
    let (Some(state), Some(dispatch)) = (
        use_context::<SurfaceState>(),
        use_context::<SettingsDispatch>(),
    ) else {
        return view();
    };
    let s = state.0.get();
    let strings = UiStrings::for_locale(Locale::from_code(&s.locale));
    let airspace = use_context::<OverlayAirspaceCoordinator>().unwrap_or_default();
    let mut card = settings_section_card(
        theme,
        if zh {
            "机器人权限模式"
        } else {
            "Bot permissions"
        },
        Some(crate::ui::composer::worktree_pill::access_scope_notice(zh).into()),
    );
    for bot in &s.bots {
        let id = bot.workspace_id.clone();
        let send = dispatch.clone();
        let revision = s.access_revisions.get(&id).copied();
        let control = if let Some(level) = s.access_policies.get(&id) {
            crate::ui::composer::worktree_pill::access_scope_trigger(
                theme,
                strings,
                *level,
                Rc::new(move |level| {
                    (send.0)(crate::state::AppCommand::SetAccessLevel {
                        workspace_id: id.clone(),
                        revision,
                        level,
                    })
                }),
                airspace,
                false,
            )
        } else {
            neutral_badge(
                theme,
                if zh {
                    "权限暂不可用"
                } else {
                    "Permission unavailable"
                },
            )
        };
        card = card.child(settings_row(
            theme,
            bot.display_name().to_owned(),
            None,
            control,
        ));
    }
    card
}
/// Callback bundle for the Permissions & Security (`rules`) section.
#[derive(Clone)]
pub struct SecurityCallbacks {
    pub guide: Option<Rc<dyn Fn() -> View>>,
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
                .bg(move || theme.get().palette().paper_sunken)
                .child(
                    text(
                        match hook.as_str() {
                            "workspace-write-jail" => {
                                if zh {
                                    "工作区写入限制"
                                } else {
                                    "Workspace write limits"
                                }
                            }
                            "credential-path-deny" => {
                                if zh {
                                    "凭据路径保护"
                                } else {
                                    "Credential path protection"
                                }
                            }
                            "network-egress-audit" => {
                                if zh {
                                    "网络外发审计"
                                } else {
                                    "Outbound network audit"
                                }
                            }
                            "dispatch_identity" => {
                                if zh {
                                    "执行身份"
                                } else {
                                    "Identity"
                                }
                            }
                            "file_read" | "sensitive_path_protection" => {
                                if zh {
                                    "敏感路径保护"
                                } else {
                                    "Sensitive paths"
                                }
                            }
                            "checkpoint" | "checkpoint_strategy" => {
                                if zh {
                                    "检查点"
                                } else {
                                    "Checkpoints"
                                }
                            }
                            "destructive_command" => {
                                if zh {
                                    "破坏性命令"
                                } else {
                                    "Destructive commands"
                                }
                            }
                            "settled_output_scan" | "verified_output_scan" => {
                                if zh {
                                    "输出检查"
                                } else {
                                    "Output review"
                                }
                            }
                            "commit_gate" | "commit_gate_and_scan" => {
                                if zh {
                                    "提交检查"
                                } else {
                                    "Commit review"
                                }
                            }
                            "handoff_scan" => {
                                if zh {
                                    "交接检查"
                                } else {
                                    "Handoff review"
                                }
                            }
                            _ => {
                                if zh {
                                    "执行检查"
                                } else {
                                    "Execution review"
                                }
                            }
                        }
                        .to_owned(),
                    )
                    .text_size(px(FONT_SIZE_MICRO))
                    .text_color(move || theme.get().palette().graphite_base),
                ),
        );
    }

    // Embedded WorkspaceVault standing approval rules
    let mut rules_card = settings_section_card(
        theme,
        if zh {
            "长期授权规则与模板"
        } else {
            "WorkspaceVault Standing Rules & Templates"
        },
        Some(
            if zh {
                "查看已授权的操作范围，随时撤销长期授权。"
            } else {
                "Review and revoke standing grants at any time."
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
                .bg(move || theme.get().palette().paper_sunken)
                .child(
                    text(if zh {
                        "当前没有长期授权规则，所有高风险工具调用均需实时确认。"
                    } else {
                        "No standing approval rules; sensitive tools require live confirmation."
                    })
                    .text_size(px(FONT_SIZE_META))
                    .text_color(move || theme.get().palette().graphite_soft),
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
                    rule.scope_label,
                    rule.decision,
                    crate::local_time::date_time(&rule.created_at)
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
                                .text_color(move || theme.get().palette().graphite_base),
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
                        .text_color(move || theme.get().palette().graphite_soft),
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
                        .text_color(move || theme.get().palette().graphite_base),
                )
                .child(
                    text(if zh {
                        "查看本机隔离状态，管理电脑操控、急停快捷键和长期授权。"
                    } else {
                        "Local OS execution sandbox baseline, Computer Use safety gates, emergency stop, and Vault."
                    })
                    .text_size(px(FONT_SIZE_META))
                    .text_color(move || theme.get().palette().graphite_soft),
                ),
        )
        .child(callbacks.guide.map_or_else(view,|g|g()))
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
                    sandbox_label(security.sandbox_enforced,zh).to_owned(),
                    Some(if security.sandbox_platform.eq_ignore_ascii_case("macos"){"macOS".into()}else{security.sandbox_platform.clone()}),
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
                    Some(if security.active_hotkey.is_none(){if zh{"急停快捷键未注册"}else{"Shortcut inactive"}}else if zh{"可在下方设置急停快捷键"}else{"Configure emergency stop below"}.to_owned()),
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
        .child(dynamic(move||access_rows(theme,zh)))
        // Computer Use card
        .child(
            settings_section_card(
                theme,
                if zh {
                    "电脑操控与急停快捷键"
                } else {
                    "Computer Use & Emergency Stop"
                },
                Some(
                    if zh {
                        "可在此立即急停。快捷键仅在注册成功后可用。"
                    } else {
                        "Stop here at any time. Shortcuts require successful registration."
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
                Some(if zh{"点击键帽录制新组合，按 Esc 取消。"}else{"Click the keys to record. Press Esc to cancel."}.into()),
                view().flex_row().items_center().gap(px(8.)).child({
                    let recording = use_context::<super::session::OtherDraft>()
                        .map(|d| d.recording)
                        .unwrap_or_else(|| signal(false));
                    let is_mac = cfg!(target_os = "macos");
                    let nsh_val = move || {
                        super::personal::peer_accel_to_nsh_keystroke(&hotkey_sig.get(), is_mac)
                            .into()
                    };
                    let placeholder = if zh { "按下组合键" } else { "Press keys" };
                    nsh_base::shortcut_input()
                        .value(move || Some(nsh_val()))
                        .placeholder(Some(placeholder.into()))
                        .accessibility_label(Some("emergency-stop-hotkey".into()))
                        .on_focus(move || recording.set(true))
                        .on_blur(move || recording.set(false))
                        .on_change(move |recorded: &SharedString| {
                            recording.set(false);
                            if let Some(key) =
                                super::personal::nsh_keystroke_to_peer_accel(recorded.as_str())
                            {
                                hotkey_sig.set(key.clone());
                                save_hotkey_cb(key);
                            }
                        })
                        .h(px(28.))
                        .min_w(px(74.))
                        .px(px(10.))
                        .rounded(px(crate::ui::theme::RADIUS_SM))
                        .border_curve(crate::ui::theme::CURVE)
                        .border_1() // physical keycap edge cue (R12 allowlisted)
                        .border_color(move || theme.get().palette().hairline)
                        .bg(move || {
                            let t = theme.get();
                            if t.is_dark() {
                                t.palette().control_fill
                            } else {
                                t.palette().paper_raised
                            }
                        })
                        .hover(move |s| s.bg(move || theme.get().palette().control_hover))
                        .focus(move |s| {
                            s.bg(move || theme.get().palette().control_active)
                                .outline(px(2.0))
                                .outline_offset(px(1.0))
                                .outline_color(move || theme.get().palette().focus_ring)
                        })
                        .items_center()
                        .justify_center()
                        .text_size(px(FONT_SIZE_BODY))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(move || theme.get().palette().graphite_base)
                })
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
                        .bg(move || theme.get().palette().state_warn_soft)
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .child(dynamic(move || {
                            peer_icon(
                                PeerIconName::ShieldAlert,
                                14.0,
                                theme.get().palette().state_warn,
                            )
                        }))
                        .child(
                            text(if zh {
                                "已触发急停：Computer Use 已强制关闭并撤销活跃桌面控制会话。"
                            } else {
                                "Emergency stop triggered: Computer Use disabled and active sessions terminated."
                            })
                            .text_size(px(FONT_SIZE_META))
                            .text_color(move || theme.get().palette().graphite_base),
                        ),
                )
            }),
        )
        // Local OS Execution Sandbox baseline card
        .child(
            settings_section_card(
                theme,
                if zh {
                    "本机执行隔离"
                } else {
                    "Local OS Execution Sandbox Baseline"
                },
                (!security.sandbox_summary.is_empty()).then_some(security.sandbox_summary),
            )
            .child(settings_row(
                theme,
                security.sandbox_platform.clone(),
                None,
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(dynamic(move || {
                        status_dot(
                            if security.sandbox_enforced == Some(true) {
                                StatusTone::Success
                            } else {
                                StatusTone::Warning
                            },
                            7.0,
                            None,
                            theme.get().palette(),
                        )
                    }))
                    .child(neutral_badge(
                        theme,
                        sandbox_label(security.sandbox_enforced,zh),
                    )),
            ))
            .when(!security.sandbox_hooks.is_empty(), |card| {
                card.child(hooks_row)
            }),
        )
        // Embedded WorkspaceVault rules & templates card
        .child(rules_card)
}

fn sandbox_label(enforced: Option<bool>, zh: bool) -> &'static str {
    match (enforced, zh) {
        (Some(true), true) => "已生效",
        (Some(false), true) => "受限降级",
        (None, true) => "未确认（探测失败）",
        (Some(true), false) => "Enforced",
        (Some(false), false) => "Degraded",
        (None, false) => "Unconfirmed",
    }
}
