use super::*;
use crate::ui::icons::{PeerIconName as Icon, peer_icon};
use nsh_core::geometry::px;
use serde_json::Value;
fn identity(m: &Value) -> &'static str {
    let id = m["id"].as_str().unwrap_or_default();
    let explicit = m["senderRole"] == "user";
    match m["role"].as_str() {
        Some("assistant") => "assistant",
        Some("user")
            if m["senderKind"] == "task_brief"
                || (!explicit
                    && (id.starts_with("brief-")
                        || m["content"]
                            .as_str()
                            .unwrap_or_default()
                            .starts_with("Delegated Task:"))) =>
        {
            "brief"
        }
        Some("user")
            if m["senderRole"] == "parent_bot"
                || m["senderKind"] == "parent_steer"
                || (m["senderRole"].is_null() && id.starts_with("agent-answer-")) =>
        {
            "steer"
        }
        Some("user") => "user",
        _ => "system",
    }
}
pub(super) fn engine(kind: &str, manifest: Option<&str>) -> String {
    if kind.is_empty() && manifest.is_none() {
        return String::new();
    }
    if kind == "peer" && manifest.is_none_or(|id| id == "peer") {
        "Peer Core".into()
    } else {
        crate::ui::icons::runtime_brand_label(manifest.unwrap_or(kind))
    }
}
pub(super) fn avatar(theme: Signal<FrostTheme>, host: &super::timeline::Host, size: f32) -> View {
    use crate::ui::cat_avatar::{AvatarCornerMarker, CatMood, bot_avatar_view};
    let p = theme.get().palette();
    bot_avatar_view(
        host.avatar,
        None,
        size,
        6.,
        theme.get().is_dark(),
        CatMood::Idle,
        None,
        None,
        AvatarCornerMarker::None,
        p.paper_raised,
        p,
    )
}
fn assignment(raw: &str) -> (String, String) {
    let mut body = vec![];
    if let Some(envelope) = raw
        .trim()
        .strip_prefix("Continue from the stored Matter files.")
    {
        let brief = serde_json::from_str::<Value>(envelope.trim())
            .ok()
            .and_then(|v| v["brief"].as_str().map(str::to_owned))
            .filter(|v| !v.contains(".peer-agent") && !v.contains("absolutePath"))
            .unwrap_or_default();
        return (brief, String::new());
    }
    let mut badge = "";
    let mut tail = false;
    let mut fixes = false;
    for line in raw.lines().map(str::trim) {
        let line = line
            .trim_start_matches("Delegated Task:")
            .trim_start_matches("Objective:")
            .trim();
        if line.contains("deliveryContract=") {
            badge = if line.contains("research_report") {
                "调研报告"
            } else if line.contains("conditional_fix") {
                "按需修复"
            } else if line.contains("code_patch") {
                "代码补丁"
            } else {
                badge
            };
            continue;
        }
        if line.starts_with("Authoritative specification:")
            || line.contains("Continue in this same run and worktree.")
        {
            tail = true;
            continue;
        }
        if line == "Success Criteria:" {
            tail = false;
            fixes = false;
            body.push("验收要点".to_owned());
            continue;
        }
        if line == "mustFix:" {
            fixes = true;
            continue;
        }
        if line.is_empty()
            || line.starts_with("Turn budget:")
            || line == "Carry out the Matter goal."
            || line.contains(".peer-agent")
            || line.contains("absolutePath")
        {
            continue;
        }
        if let Some(envelope) = line.strip_prefix("Continue from the stored Matter files.") {
            if let Ok(v) = serde_json::from_str::<Value>(envelope.trim())
                && let Some(brief) = v["brief"].as_str()
            {
                body.push(assignment(brief).0)
            }
            continue;
        }
        if tail && !(fixes && line.starts_with("- ")) {
            continue;
        }
        let clean = if line.starts_with("- [") {
            line.split_once("] ").map_or(line, |(_, v)| v)
        } else {
            line
        };
        let clean = clean.trim_start_matches("- ").trim();
        if !body.iter().any(|v| v.contains(clean)) {
            body.push(if fixes || line.starts_with("- ") {
                format!("- {clean}")
            } else {
                clean.to_owned()
            })
        }
    }
    (body.join("\n"), badge.to_owned())
}

pub(super) fn row(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    m: &Value,
    label: Signal<String>,
    epoch: u64,
    brand: &(String, Option<String>),
    host: &super::timeline::Host,
) -> View {
    let p = theme.get().palette();
    let role = identity(m);
    let raw = m["content"].as_str().unwrap_or_default();
    let time = crate::state::worker_transcript::source_time(m)
        .map(|raw| crate::local_time::display(&raw))
        .unwrap_or_default();
    let small = |s: String| text(s).text_size(px(11.)).text_color(p.graphite_soft);
    let mut body = view().w_full().min_w_0().flex_col().gap(px(5.));
    if role == "user" {
        return body
            .items_end()
            .child(small(if time.is_empty() {
                "你".into()
            } else {
                format!("你 · {time}")
            }))
            .child(
                view()
                    .min_w_0()
                    .max_w(px(550.))
                    .rounded(px(crate::ui::theme::RADIUS_PANEL))
                    .bg(p.control_hover)
                    .px(px(14.))
                    .py(px(9.))
                    .child(super::prose(theme, strings, raw)),
            );
    }
    if role == "system" {
        return body
            .child(small("系统记录".into()))
            .child(super::prose(theme, strings, raw));
    }
    let mut head = view()
        .w_full()
        .min_w_0()
        .flex_row()
        .items_center()
        .gap(px(7.));
    if role != "assistant" {
        let brief = role == "brief";
        let (mut content, badge) = assignment(raw);
        if content.is_empty() {
            content = "请查看任务书详情".into()
        }
        let open = signal(false);
        head = head
            .child(avatar(theme, host, if brief { 20. } else { 22. }))
            .child(
                text(host.name.clone())
                    .text_size(px(12.))
                    .text_color(p.graphite_base)
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(
                view()
                    .rounded(px(crate::ui::theme::RADIUS_CHIP))
                    .px(px(6.))
                    .py(px(2.))
                    .bg(p.state_info.opacity(0.09))
                    .child(
                        text(if brief {
                            format!("派发任务 · 第 {} 轮", epoch + 1)
                        } else if m["senderKind"] == "review_reply" {
                            "审阅回复".into()
                        } else {
                            "补充指引".into()
                        })
                        .text_size(px(11.))
                        .text_color(p.state_info),
                    ),
            )
            .child(view().flex_1().min_w_0().child(small(badge).truncate()));
        body = body
            .rounded(px(crate::ui::theme::RADIUS_SHEET))
            .bg(if brief {
                p.paper_sunken
            } else {
                p.paper_raised
            })
            .px(px(14.))
            .py(px(9.));
        if brief {
            let short = content.lines().take(2).collect::<Vec<_>>().join(" · ");
            return body
                .child(
                    crate::ui::controls::peer_pressable(theme, "展开完整规格", move || {
                        open.update(|v| *v = !*v)
                    })
                    .w_full()
                    .rounded(px(crate::ui::theme::RADIUS_SM))
                    .child(
                        head.child(
                            text(move || {
                                if open.get() {
                                    "收起规格"
                                } else {
                                    "展开完整规格"
                                }
                            })
                            .text_color(p.graphite_soft)
                            .text_size(px(11.)),
                        )
                        .child(dynamic(move || {
                            peer_icon(
                                if open.get() {
                                    Icon::ChevronUp
                                } else {
                                    Icon::ChevronDown
                                },
                                12.,
                                p.graphite_soft,
                            )
                        })),
                    ),
                )
                .child(dynamic(move || {
                    if open.get() {
                        super::prose(theme, strings, &content)
                    } else {
                        view().w_full().min_w_0().child(
                            text(short.clone())
                                .truncate()
                                .text_size(px(13.))
                                .text_color(p.graphite_base),
                        )
                    }
                }));
        }
        return body
            .child(head.child(small(time.to_owned())))
            .child(super::prose(theme, strings, &content));
    }
    body = body.child(
        head.child(crate::ui::icons::executor_brand_icon(
            &brand.0,
            brand.1.as_deref(),
            22.,
            theme.get().is_dark(),
        ))
        .child(
            text("子 Agent")
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.graphite_base)
                .text_size(px(13.)),
        )
        .child(view().flex_1().min_w_0().child(identity_view(theme, label)))
        .child(small(time.to_owned())),
    );
    let mut msg = super::worker_tool::message(m);
    msg.timestamp_label = time.to_owned();
    let quote = use_context::<super::worker_stream::QuoteKey>()
        .expect("mounted worker")
        .0;
    body = body.child(crate::ui::conversation::reply_bubble::reply_content(
        theme,
        strings,
        "子 Agent",
        &msg,
        false,
        None,
        None,
        use_context::<crate::ui::airspace::OverlayAirspaceCoordinator>().unwrap_or_default(),
        crate::ui::action_feedback::link(crate::state::RuntimeBridge::global()),
        None,
        std::rc::Rc::new(move |r| super::matter_composer::quote(quote.clone(), r.excerpt)()),
        None,
    ));
    if m["interrupted"] == true || m["streamFailure"].is_object() {
        let error = &m["streamFailure"];
        let explicit_code = error["causeCode"]
            .as_str()
            .or_else(|| error["code"].as_str())
            .filter(|s| !s.trim().is_empty());
        let fallback_code = if let Some(code) = explicit_code {
            Some(code)
        } else {
            let run_state = use_context::<super::worker_stream::RunStatus>()
                .map(|s| s.0)
                .unwrap_or_default();
            match run_state.as_str() {
                "unknown" | "awaiting_outcome" => Some("execution_outcome_unknown"),
                "cancelled" | "canceled" => Some("cancelled"),
                _ => Some("interrupted"),
            }
        };
        let stage_already_shows_failure = use_context::<super::worker_stream::StageHasFailure>()
            .is_some_and(|s| s.0)
            && m["live"] != true;
        if let Some(code) = fallback_code
            && !stage_already_shows_failure
        {
            body = body.child(failure_view(
                theme,
                strings,
                code,
                error["diagnosticId"].as_str().unwrap_or_default(),
            ));
        }
    }
    body
}
#[test]
fn identities_use_only_the_worker_record() {
    for (role, kind, id, name) in [
        ("assistant", "", "a", "assistant"),
        ("user", "task_brief", "b", "brief"),
        ("user", "parent_steer", "c", "steer"),
        ("user", "", "d", "user"),
    ] {
        assert_eq!(
            identity(&serde_json::json!({"role":role,"senderKind":kind,"id":id})),
            name
        );
    }
}

#[test]
fn strips_assignment_boilerplate_and_preserves_criteria() {
    let (body, badge) = assignment(
        "Delegated Task: 盘点\nObjective:\ndeliveryContract=\"research_report\"\nCarry out the Matter goal.\nAuthoritative specification: /private/spec.md\nmustFix:\n- 核对时间\n- 核对时间\nSuccess Criteria:\n- [manual] 只读",
    );
    assert_eq!(badge, "调研报告");
    assert_eq!(body, "盘点\n- 核对时间\n验收要点\n- 只读");
}

pub(super) fn identity_view(theme: Signal<FrostTheme>, label: Signal<String>) -> impl IntoElement {
    dynamic(move || {
        let value = label.get();
        view().min_w_0().label(value.clone()).child(
            text(value)
                .truncate()
                .text_size(px(11.))
                .text_color(theme.get().palette().graphite_soft),
        )
    })
}
pub(super) fn failure_view(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    code: &str,
    diag: &str,
) -> View {
    let info = crate::state::failure::present(code, diag, true, strings.locale.is_zh());
    let key = code.trim().to_ascii_lowercase();
    let tone = if info.unknown {
        crate::ui::theme::StatusTone::Warning
    } else if matches!(key.as_str(), "cancelled" | "canceled" | "interrupted") {
        crate::ui::theme::StatusTone::Idle
    } else {
        crate::ui::theme::StatusTone::Error
    };
    let expanded = signal(false);
    let p = theme.get().palette();
    view()
        .flex_col()
        .gap(px(6.))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .child(crate::ui::controls::status_dot(tone, 7., None, p))
                .child(
                    view().flex_1().min_w_0().child(
                        text(info.title)
                            .text_size(px(12.))
                            .text_color(p.graphite_base),
                    ),
                )
                .child(dynamic(move || {
                    crate::ui::controls::secondary_button(
                        theme,
                        if expanded.get() {
                            strings.failure_hide_reason
                        } else {
                            strings.failure_view_reason
                        },
                        None,
                        move || expanded.update(|v| *v = !*v),
                    )
                })),
        )
        .child(when(
            move || expanded.get(),
            move || {
                crate::ui::conversation::cards::failure_details(theme, strings, &info)
                    .into_element()
            },
        ))
}
