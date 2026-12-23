use crate::{
    state::{AppCommand, RuntimeBridge},
    ui::{
        controls::{
            PeerButton, delayed_spinner, ghost_button, peer_collapse_with_header,
            raised_section_card, secondary_button,
        },
        i18n::UiStrings,
        icons::PeerIconName,
        runtime_fields::RuntimeFields,
        theme::{FONT_SIZE_BODY, FONT_SIZE_META, FONT_SIZE_MICRO, FONT_STACK_MONO, FrostTheme},
    },
};
use nsh_core::{geometry::px, prelude::*};
use std::sync::Arc;
pub(crate) fn pending(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    ws: String,
    session: Option<String>,
) -> impl IntoElement {
    let fields = use_context::<RuntimeFields>();
    let bridge = use_context::<Arc<RuntimeBridge>>();
    let rows = computed(move || {
        fields.and_then(|f| {
            f.live.with(|s| {
                s.conversations.get(&ws).map(|c| {
                    (
                        ws.clone(),
                        c.pending.clone(),
                        s.groups
                            .iter()
                            .find(|g| g.receipt_for(&ws))
                            .map(|g| (g.meta.id.clone(), g.meta.title.clone())),
                    )
                })
            })
        })
    });
    dynamic(move || {
        let b = bridge.clone()?;
        let (ws, rows, group) = rows.get()?;
        let mut list = view().w_full().flex_col().gap(px(6.));
        let mut any = false;
        if session.is_none()
            && rows.is_empty()
            && let Some((id, title)) = group
        {
            any = true;
            let bridge = b.clone();
            let workspace = ws.clone();
            let action = if strings.locale.is_zh() {
                "打开群聊"
            } else {
                "Open group"
            };
            list = list.child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        text(title)
                            .text_size(px(FONT_SIZE_META))
                            .text_color(theme.get().palette().graphite_soft),
                    )
                    .child(secondary_button(theme, action, None, move || {
                        bridge.send_worker_command(AppCommand::OpenGroupReceipt(
                            workspace.clone(),
                            id.clone(),
                        ))
                    })),
            );
        }
        for row in rows.iter().filter(|r| {
            session
                .as_ref()
                .is_none_or(|sid| !sid.is_empty() && sid == &r.session)
        }) {
            any = true;
            list = list.child(approval_card(theme, strings, &b, &ws, row));
        }
        any.then(|| {
            nsh_core::element::scroll()
                .max_h(px(290.))
                .w_full()
                .child(list)
        })
    })
}

pub(crate) fn approval_card(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    b: &Arc<RuntimeBridge>,
    ws: &str,
    row: &crate::state::approvals::Pending,
) -> nsh_core::element::View {
    let mut actions = view().flex_row().flex_wrap().gap(px(6.));
    let zh = strings.locale.is_zh();
    let review = serde_json::from_str::<serde_json::Value>(&row.review).unwrap_or_default();
    let plan = &review["fileReview"];
    let cleanup = plan["method"] == "trash";
    let write = plan["method"] == "write";
    let remember = signal(false);
    let can_remember = write && row.actions.iter().any(|a| a == "allow_always");
    let size = |v: &serde_json::Value| {
        v.as_u64()
            .map(|n| {
                if n >= 1_000_000_000 {
                    format!("{:.1} GB", n as f64 / 1_000_000_000.)
                } else if n >= 1_000_000 {
                    format!("{:.1} MB", n as f64 / 1_000_000.)
                } else {
                    format!("{n} B")
                }
            })
            .unwrap_or_else(|| {
                if zh {
                    "大小未知".into()
                } else {
                    "Unknown size".into()
                }
            })
    };
    let total = size(&plan["totalBytes"]);
    let group = &review["groupReview"];
    let is_group = group["version"] == 1;
    let mut tech_detail: Option<String> = None;
    let summary = if is_group {
        let members = group["members"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let display = |m: &serde_json::Value| {
            let n = m["name"].as_str().unwrap_or_default();
            if members.iter().filter(|v| v["name"] == n).count() > 1 {
                format!("{n} ({})", m["botId"].as_str().unwrap_or_default())
            } else {
                n.to_owned()
            }
        };
        let name = |key: &str| {
            members
                .iter()
                .find(|m| m["botId"] == group[key])
                .map(display)
        };
        let who = name("actorBotId").unwrap_or_default();
        let all = members.iter().map(display).collect::<Vec<_>>().join(" · ");
        let target = match (zh, name("replyToBotId")) {
            (true, Some(n)) => format!("请{n}先回应"),
            (false, Some(n)) => format!("Ask {n} to respond first"),
            (true, None) => "不请求回应".into(),
            (false, None) => "No reply requested".into(),
        };
        let body = group["text"].as_str().unwrap_or(if zh {
            "不发送开场白"
        } else {
            "No opening message"
        });
        if zh {
            format!("发起人  {who}    ·    {target}\n群成员  {all}\n\n{body}")
        } else {
            format!("From  {who}    ·    {target}\nMembers  {all}\n\n{body}")
        }
    } else if cleanup || write {
        let mut lines = plan["items"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|i| {
                format!(
                    "{}   ·   {}",
                    i["path"].as_str().unwrap_or_default(),
                    size(&i["bytes"])
                )
            })
            .collect::<Vec<_>>();
        if cleanup {
            lines.push(if zh {
                "清空废纸篓后才会释放空间。".into()
            } else {
                "Space is freed only after emptying the Trash.".into()
            });
        }
        if write {
            if let Some(args) = review.get("arguments").filter(|v| !v.is_null()) {
                tech_detail =
                    Some(serde_json::to_string_pretty(args).unwrap_or_else(|_| args.to_string()));
            }
            lines.push(if zh {
                "写入范围已列在上方，确认后再执行。".into()
            } else {
                "Write targets are listed above. Confirm before running.".into()
            });
        }
        lines.join("\n")
    } else if review.is_object() {
        tech_detail =
            Some(serde_json::to_string_pretty(&review).unwrap_or_else(|_| row.review.clone()));
        let mut parts = Vec::new();
        if let Some(op) = review["operation"]
            .as_str()
            .or_else(|| review["action"].as_str())
        {
            parts.push(op.to_owned());
        }
        if let Some(path) = review["path"]
            .as_str()
            .or_else(|| review["target"].as_str())
        {
            parts.push(path.to_owned());
        }
        if parts.is_empty() {
            if zh {
                "此操作需要你确认后才会继续，可在下方展开查看技术详情。".into()
            } else {
                "This action needs your confirmation before continuing. Expand below for technical details.".into()
            }
        } else {
            parts.join(" · ")
        }
    } else {
        row.review.clone()
    };
    let title = if is_group {
        let action = match (zh, group["action"] == "group_create") {
            (true, true) => "创建群聊",
            (true, false) => "发送群消息",
            (false, true) => "Create group",
            (false, false) => "Post to group",
        };
        format!(
            "{action}   ·   {}",
            group["title"].as_str().unwrap_or_default()
        )
    } else if cleanup && zh {
        "移入废纸篓".into()
    } else if write && zh {
        "写入文件".into()
    } else {
        row.title.clone()
    };
    let key = (ws.to_owned(), row.id.clone());
    let fields = use_context::<RuntimeFields>();
    let busy = computed(move || {
        fields.is_some_and(|f| f.live.with(|s| s.submitting_approvals.contains(&key)))
    });
    for decision in &row.actions {
        if can_remember && decision == "allow_always" {
            continue;
        }
        let label = match decision.as_str() {
            "allow_once" if is_group && zh => "仅此一次",
            "allow_once" => strings.approve_once,
            "allow_always" => strings.approve_always,
            "confirm" => strings.confirm_obligation,
            "deny" | "revoke" => strings.deny_action,
            _ => continue,
        };
        let label = match (cleanup, zh, decision.as_str()) {
            (true, true, "allow_once") => format!("移入废纸篓（约 {total}）"),
            (true, true, "deny") => "暂不清理".into(),
            (true, false, "allow_once") => format!("Move to Trash (~{total})"),
            (true, false, "deny") => "Not now".into(),
            _ => label.to_owned(),
        };
        let (b, row, action, id) = (b.clone(), row.clone(), decision.clone(), ws.to_owned());
        let click = move || {
            if busy.get_untracked() {
                return;
            }
            let action = if can_remember && action == "allow_once" && remember.get_untracked() {
                "allow_always".to_owned()
            } else {
                action.clone()
            };
            let (b, row, action, id) = (b.clone(), row.clone(), action.clone(), id.clone());
            spawn(async move {
                let path = if row.upload && action == "allow_once" {
                    let Ok(Some(paths)) =
                        pick_paths(nsh_core::file_dialog::OpenDialog::files()).await
                    else {
                        return;
                    };
                    paths.first().and_then(|p| p.to_str()).map(str::to_owned)
                } else {
                    None
                };
                b.send_worker_command(AppCommand::ResolveApproval {
                    id,
                    row,
                    action,
                    path,
                });
            });
        };
        let p_btn = theme.get().palette();
        let is_primary = matches!(decision.as_str(), "allow_once" | "confirm");
        let spinner_fg = if is_primary {
            p_btn.keycap_fg
        } else {
            p_btn.graphite_soft
        };
        let builder = if is_primary {
            PeerButton::primary(theme, label)
        } else {
            PeerButton::secondary(theme, label)
        };
        actions = actions.child(
            builder
                .disabled_when(move || busy.get())
                .busy_when(move || busy.get())
                .on_press(click)
                .build()
                .child(delayed_spinner(move || busy.get(), 12.5, spinner_fg)),
        );
    }
    let p = theme.get().palette();
    let tech_open = signal(false);
    view().child(
        raised_section_card(theme)
            .w_full()
            .flex_col()
            .p(px(12.))
            .gap(px(6.))
            .child(
                text(if row.obligation {
                    strings.obligation_heading
                } else {
                    strings.approval_heading
                })
                .text_size(px(FONT_SIZE_META))
                .text_color(p.graphite_soft),
            )
            .child(
                text(title)
                    .text_size(px(FONT_SIZE_BODY))
                    .text_color(p.graphite_base),
            )
            .child(
                text(summary)
                    .text_size(px(FONT_SIZE_META))
                    .text_color(p.graphite_soft),
            )
            .when_some(tech_detail, |card, raw_detail| {
                let header = ghost_button(
                    theme,
                    if zh {
                        "查看技术详情"
                    } else {
                        "Technical details"
                    },
                    Some(PeerIconName::ChevronRight),
                    move || tech_open.update(|v| *v = !*v),
                );
                card.child(peer_collapse_with_header(
                    move || tech_open.get(),
                    header,
                    move || {
                        view()
                            .w_full()
                            .p(px(8.0))
                            .rounded(px(8.0))
                            .bg(p.paper_sunken)
                            .child(
                                text(raw_detail.clone())
                                    .font_family(FONT_STACK_MONO)
                                    .text_size(px(FONT_SIZE_MICRO))
                                    .text_color(p.graphite_soft),
                            )
                    },
                ))
            })
            .when(can_remember, |card| {
                card.child(crate::ui::controls::frost_checkbox(
                    theme,
                    remember,
                    if zh {
                        "以后此目录直接允许写入"
                    } else {
                        "Remember write access to this folder"
                    },
                ))
            })
            .child(actions),
    )
}
