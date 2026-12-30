use crate::{
    state::{AppCommand, RuntimeBridge, approvals::Submission, delivery::APPROVAL_UNCONFIRMED},
    ui::{
        controls::{PeerButton, peer_collapse, secondary_button},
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
    // Busy/feedback changes stay inside the mounted controls. Rebuilding the
    // scroll container would also reset disclosure, selection and focus.
    let rows = computed(move || {
        fields.and_then(|f| {
            f.live.with(|s| {
                s.conversations.get(&ws).map(|c| {
                    (
                        ws.clone(),
                        c.pending
                            .iter()
                            .map(|r| (r.id.clone(), r.obligation, r.mounted))
                            .collect::<Vec<_>>(),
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
        let (ws, _, group) = rows.get()?;
        let rows = fields?
            .live
            .with_untracked(|s| s.conversations.get(&ws).map(|c| c.pending.clone()))?;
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

fn looks_like_json_payload(raw: &str) -> bool {
    let trimmed = raw.trim();
    (trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']'))
        || serde_json::from_str::<serde_json::Value>(trimmed)
            .is_ok_and(|v| v.is_object() || v.is_array())
}

pub(crate) fn format_obligation_copy(
    row: &crate::state::approvals::Pending,
    zh: bool,
) -> (String, String) {
    let readable: Vec<&str> = row
        .obligation_titles
        .iter()
        .map(String::as_str)
        .filter(|s| !s.trim().is_empty() && !looks_like_json_payload(s))
        .collect();
    if readable.len() == 1 {
        let item_title = readable[0];
        let body = if zh {
            format!("「{item_title}」在执行中途中断，确认工作区现场无误后即可继续后续对话。")
        } else {
            format!(
                "\"{item_title}\" was interrupted mid-run. Confirm the workspace looks right to continue."
            )
        };
        return (item_title.to_owned(), body);
    }
    if readable.len() > 1 {
        let preview: Vec<&str> = readable.iter().copied().take(3).collect();
        let joined = if zh {
            preview.join("、")
        } else {
            preview.join(", ")
        };
        let suffix = if readable.len() > 3 {
            if zh {
                format!(" 等 {} 项", readable.len())
            } else {
                format!(" and {} more", readable.len() - 3)
            }
        } else {
            String::new()
        };
        let title = if zh {
            format!("{} 项操作中断待确认", readable.len())
        } else {
            format!("{} interrupted actions", readable.len())
        };
        let body = if zh {
            format!(
                "以下操作在执行中途中断：{joined}{suffix}。确认工作区现场无误后即可继续后续对话。"
            )
        } else {
            format!(
                "These actions were interrupted mid-run: {joined}{suffix}. Confirm the workspace looks right to continue."
            )
        };
        return (title, body);
    }
    let fallback_title = (!row.title.trim().is_empty() && !looks_like_json_payload(&row.title))
        .then(|| row.title.trim().to_owned());
    match fallback_title {
        Some(t) => {
            let body = if zh {
                format!("「{t}」在执行中途中断，确认工作区现场无误后即可继续后续对话。")
            } else {
                format!(
                    "\"{t}\" was interrupted mid-run. Confirm the workspace looks right to continue."
                )
            };
            (t, body)
        }
        None => (
            if zh {
                "中断操作待确认".into()
            } else {
                "Interrupted action".into()
            },
            if zh {
                "上次操作在执行中途中断，确认工作区现场无误后即可继续后续对话。".into()
            } else {
                "A previous action was interrupted mid-run. Confirm the workspace looks right to continue."
                    .into()
            },
        ),
    }
}

pub(crate) fn approval_card(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    b: &Arc<RuntimeBridge>,
    ws: &str,
    row: &crate::state::approvals::Pending,
) -> nsh_core::element::View {
    let mut actions = view()
        .flex_row()
        .flex_wrap()
        .max_w_full()
        .flex_grow(1.)
        .justify_end()
        .gap(px(6.));
    let zh = strings.locale.is_zh();
    let review = if row.obligation {
        serde_json::Value::Null
    } else {
        serde_json::from_str::<serde_json::Value>(&row.review).unwrap_or_default()
    };
    let plan = &review["fileReview"];
    let cleanup = !row.obligation && plan["method"] == "trash";
    let write = !row.obligation && plan["method"] == "write";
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
    let is_group = !row.obligation && group["version"] == 1;
    let mut tech_detail: Option<String> = None;
    // ACP may mediate a command under a file capability. Describe the requested
    // operation, never infer an edit or an execution result from its grant category.
    let args = &review["arguments"];
    let command = args["type"] == "acpCommand";
    let (title, mut summary) = if row.obligation {
        format_obligation_copy(row, zh)
    } else {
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
                    tech_detail = Some(
                        serde_json::to_string_pretty(args).unwrap_or_else(|_| args.to_string()),
                    );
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
            if command {
                tech_detail = Some(format!(
                    "{}\n{}",
                    row.title,
                    tech_detail.take().unwrap_or_default()
                ));
                let folder = args["cwd"]
                    .as_str()
                    .and_then(|s| std::path::Path::new(s).file_name())
                    .and_then(|s| s.to_str())
                    .filter(|s| {
                        !s.is_empty() && s.len() <= 120 && !s.chars().any(char::is_control)
                    });
                parts.push(match (zh, folder) {
                    (true, Some(dir)) => format!("工作目录为 {dir}。请在技术详情中核对完整命令。"),
                    (false, Some(dir)) => {
                        format!("Working folder is {dir}. Review the full command in the details.")
                    }
                    (true, None) => "允许前请在技术详情中核对完整命令。".into(),
                    (false, None) => {
                        "Review the full command in the details before allowing it.".into()
                    }
                });
            } else if let Some(op) = review["operation"]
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
        } else if review.is_array() || looks_like_json_payload(&row.review) {
            tech_detail =
                Some(serde_json::to_string_pretty(&review).unwrap_or_else(|_| row.review.clone()));
            if zh {
                "此操作需要你确认后才会继续，可在下方展开查看技术详情。".into()
            } else {
                "This action needs your confirmation before continuing. Expand below for technical details.".into()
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
        } else if command {
            if zh { "运行命令" } else { "Run a command" }.into()
        } else if row.title == "local.file.edit"
            && !cleanup
            && !write
            && args["type"] != "acpAccess"
        {
            if zh { "编辑文件" } else { "Edit a file" }.into()
        } else if cleanup && zh {
            "移入废纸篓".into()
        } else if write && zh {
            "写入文件".into()
        } else {
            row.title.clone()
        };
        (title, summary)
    };
    if !row.obligation
        && let Some(scope) = row
            .rule_scope_label
            .as_deref()
            .filter(|s| !s.is_empty() && !looks_like_json_payload(s))
    {
        if !summary.is_empty() {
            summary.push('\n');
        }
        summary.push_str(&if zh {
            format!("长期允许范围：{scope}")
        } else {
            format!("Remembered scope: {scope}")
        });
    }
    // A timeline may still hold a cloned card. Only the currently mounted
    // row drives controls and feedback, including while a picker is open.
    let key = (ws.to_owned(), row.id.clone(), row.obligation, row.mounted);
    let fields = use_context::<RuntimeFields>();
    let submission = computed(move || {
        fields.and_then(|f| {
            f.live.with(|s| {
                let c = s.conversations.get(&key.0)?;
                c.pending
                    .iter()
                    .find(|r| r.id == key.1 && r.obligation == key.2 && r.mounted == key.3)
                    .map(|r| r.submission.clone())
            })
        })
    });
    let busy = computed(move || submission.get().is_some_and(|state| state.busy()));
    let disabled = computed(move || !submission.get().is_some_and(|state| state.enabled()));
    let selected = signal(None::<usize>);
    for (index, decision) in row.actions.iter().enumerate() {
        if can_remember && decision == "allow_always" {
            continue;
        }
        let label = match decision.as_str() {
            "allow_once" if is_group && zh => "仅此一次",
            "allow_once" => strings.approve_once,
            "allow_always" => strings.approve_always,
            "confirm" => strings.confirm_obligation,
            "revoke" => strings.dismiss_obligation,
            "deny" => strings.deny_action,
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
            let Some(state) = submission.get_untracked() else {
                return;
            };
            if !state.enabled() {
                return;
            }
            let action = if can_remember && action == "allow_once" && remember.get_untracked() {
                "allow_always".to_owned()
            } else {
                action.clone()
            };
            let (b, mut row, action, id) = (b.clone(), row.clone(), action.clone(), id.clone());
            selected.set(Some(index));
            row.submission = state;
            spawn(async move {
                let path = if row.upload && action == "allow_once" {
                    let Ok(Some(path)) = file_dialog().open_file().await else {
                        return;
                    };
                    path.to_str().map(str::to_owned)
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
        let is_primary = matches!(decision.as_str(), "allow_once" | "confirm");
        actions = actions.child(
            if is_primary {
                PeerButton::primary(theme, label)
            } else {
                PeerButton::secondary(theme, label)
            }
            .disabled_when(move || disabled.get())
            .busy_when(move || busy.get() && selected.get() == Some(index))
            .on_press(click)
            .build(),
        );
    }
    let p = theme.get().palette();
    let tech_open = signal(false);
    let footer = view()
        .w_full()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(8.))
        .when(tech_detail.is_some(), |footer| {
            footer.child(dynamic(move || {
                let opened = tech_open.get();
                let label = match (zh, opened) {
                    (true, false) => "查看技术详情",
                    (true, true) => "收起技术详情",
                    (false, false) => "Technical details",
                    (false, true) => "Hide technical details",
                };
                PeerButton::ghost(theme, label)
                    .height(28.)
                    .padding_x(0.)
                    .icon_leading(
                        if opened {
                            PeerIconName::ChevronDown
                        } else {
                            PeerIconName::ChevronRight
                        },
                        13.,
                    )
                    .expanded_when(move || Some(tech_open.get()))
                    .on_press(move || tech_open.update(|v| *v = !*v))
                    .build()
            }))
        })
        .child(actions);
    view().w_full().child(
        crate::ui::surface_effects::sheet(theme)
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
                card.child(peer_collapse(
                    move || tech_open.get(),
                    move || {
                        view()
                            .w_full()
                            .p(px(8.0))
                            .rounded(px(crate::ui::theme::RADIUS_CHIP))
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
            .child(dynamic(move || {
                let message = match submission.get()? {
                    Submission::Unconfirmed | Submission::Detached => if zh {
                        APPROVAL_UNCONFIRMED.0
                    } else {
                        APPROVAL_UNCONFIRMED.1
                    }
                    .to_owned(),
                    Submission::Denied => strings.denied_label.to_owned(),
                    Submission::Rejected(reason) | Submission::Stale(reason) => reason,
                    _ => return None,
                };
                Some(
                    text(message)
                        .text_size(px(FONT_SIZE_META))
                        .text_color(p.graphite_base),
                )
            }))
            .child(footer),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::approvals::decode_obligation_grant;
    use serde_json::json;

    #[test]
    fn obligation_card_never_renders_raw_json_or_internal_jargon_for_owner_payload() {
        let wire_grant = json!({
            "grantId": "c61c300b-54b6-4924-8503-8c70fc83e812",
            "status": "pending",
            "principal": {
                "workspaceId": "2aa592a1-9726-40eb-9bb7-6c0ce6830049",
                "parentConversationId": "89009eb5-db6a-4cfe-a9ad-0f2336ea096c"
            },
            "items": [{
                "sessionId": "9c9c024f-bee0-4650-bf16-532c4f02becd",
                "actions": ["acknowledge_unknown"],
                "operationId": "plan-matter-430ee99d-9586-4f19-9e27-7ad9b2e200de",
                "title": "核验会话历史和提供商解码修复",
                "displayTitle": "核验会话历史和提供商解码修复",
                "gaps": ["no_recorder_tuple", "dispatch_registration_absent"],
                "evidenceRevision": "e710433e837422c75a38b67a5084dde0530b6707f6d3693b5958b5473016faa0",
                "controlRevision": 0,
                "claimRevision": 0
            }]
        });
        let row = decode_obligation_grant(
            &wire_grant,
            "2aa592a1-9726-40eb-9bb7-6c0ce6830049",
            "89009eb5-db6a-4cfe-a9ad-0f2336ea096c",
        )
        .expect("structured grant decodes cleanly");
        assert!(row.review.is_empty(), "must never serialize raw items JSON");

        let strings_zh = UiStrings::for_locale(crate::ui::i18n::Locale::ZhCn);
        let (title_zh, body_zh) = format_obligation_copy(&row, true);
        let rendered_zh = format!(
            "{}\n{}\n{}\n{}\n{}",
            strings_zh.obligation_heading,
            title_zh,
            body_zh,
            strings_zh.confirm_obligation,
            strings_zh.dismiss_obligation
        );
        assert!(rendered_zh.contains("上次操作中途中断，待你确认"));
        assert!(rendered_zh.contains("核验会话历史和提供商解码修复"));
        assert!(rendered_zh.contains("确认并继续"));
        assert!(rendered_zh.contains("暂不处理"));

        let forbidden = [
            "义务确认授权",
            "确认授权",
            "{\"",
            "[{\"",
            "sessionId",
            "operationId",
            "evidenceRevision",
            "controlRevision",
            "claimRevision",
            "no_recorder_tuple",
            "dispatch_registration_absent",
            "acknowledge_unknown",
        ];
        for needle in forbidden {
            assert!(
                !rendered_zh.contains(needle),
                "obligation card leaked forbidden internal token `{needle}`: {rendered_zh}"
            );
        }

        let strings_en = UiStrings::for_locale(crate::ui::i18n::Locale::En);
        let (title_en, body_en) = format_obligation_copy(&row, false);
        let rendered_en = format!(
            "{}\n{}\n{}\n{}\n{}",
            strings_en.obligation_heading,
            title_en,
            body_en,
            strings_en.confirm_obligation,
            strings_en.dismiss_obligation
        );
        for needle in forbidden {
            assert!(
                !rendered_en.contains(needle),
                "english obligation card leaked forbidden token `{needle}`: {rendered_en}"
            );
        }
    }
}

#[cfg(test)]
mod layout_tests;
