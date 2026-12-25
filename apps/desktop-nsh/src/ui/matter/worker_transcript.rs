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

fn delivery_contract_badge(contract: Option<&str>) -> &'static str {
    match contract.map(str::trim) {
        Some("research_report") => "调研报告",
        Some("conditional_fix") => "按需修复",
        Some("code_patch") => "代码补丁",
        _ => "",
    }
}

fn is_placeholder_brief(s: &str) -> bool {
    let t = s.trim();
    t.is_empty()
        || t == "请查看任务书详情"
        || t == "Carry out the Matter goal."
        || t.eq_ignore_ascii_case("see matter detail")
}

/// Resolves the real specification text and delivery badge for the top
/// "派发任务 · 第 N 轮" card. Prefers the Matter's authoritative sanitized
/// `spec_markdown` over the 7-char agent bootstrap prompt, falling back to
/// `goal`/`done_means`/`title` and never rendering `"请查看任务书详情"`.
pub(super) fn resolve_brief_spec_and_badge(
    raw: &str,
    ctx: Option<&super::worker_stream::DispatchSpecContext>,
) -> (String, String) {
    let (parsed_body, parsed_badge) = assignment(raw);
    let badge = if !parsed_badge.is_empty() {
        parsed_badge
    } else {
        delivery_contract_badge(ctx.and_then(|c| c.delivery_contract.as_deref())).to_owned()
    };

    let authoritative = ctx
        .filter(|c| !c.spec_markdown.trim().is_empty())
        .map(|c| {
            let cleaned = peer_state_kernel::sanitize_spec_markdown_for_display(
                &c.spec_markdown,
                &c.title,
                &c.goal,
            );
            if !cleaned.trim().is_empty() {
                cleaned
            } else {
                c.spec_markdown.trim().to_owned()
            }
        })
        .unwrap_or_default();

    let extra = (!is_placeholder_brief(&parsed_body)).then_some(parsed_body.trim());

    let content = if !authoritative.is_empty() {
        match extra {
            Some(ex) if !authoritative.contains(ex) && ex.chars().count() > 2 => {
                format!("{authoritative}\n\n---\n\n{ex}")
            }
            _ => authoritative,
        }
    } else if let Some(ex) = extra {
        ex.to_owned()
    } else if let Some(c) = ctx {
        let mut parts = Vec::new();
        if !c.goal.trim().is_empty() {
            parts.push(c.goal.trim().to_owned());
        }
        if !c.done_means.trim().is_empty() {
            parts.push(format!("完成标准：{}", c.done_means.trim()));
        }
        if parts.is_empty() && !c.title.trim().is_empty() {
            parts.push(c.title.trim().to_owned());
        }
        parts.join("\n\n")
    } else {
        String::new()
    };

    (content, badge)
}

/// Returns `true` only when the specification genuinely overflows a compact
/// 2–3 line summary (> 3 non-empty lines or > 140 characters). Short specs
/// render inline with NO collapse/expand toggle button.
pub(super) fn spec_is_collapsible(content: &str) -> bool {
    let non_empty_lines = content.lines().filter(|l| !l.trim().is_empty()).count();
    non_empty_lines > 3 || content.chars().count() > 140
}

/// Compact 2–3 line preview rendered while a long specification card is collapsed.
pub(super) fn spec_collapsed_preview(content: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut total_chars = 0usize;
    let mut truncated = false;
    for line in content.lines() {
        let cleaned = line.trim().trim_start_matches('#').trim();
        if cleaned.is_empty() || cleaned == "---" {
            continue;
        }
        if lines.len() >= 2 || total_chars >= 120 {
            truncated = true;
            break;
        }
        let budget = 128usize.saturating_sub(total_chars).max(24);
        let piece: String = cleaned.chars().take(budget).collect();
        if piece.chars().count() < cleaned.chars().count() {
            truncated = true;
        }
        total_chars += piece.chars().count();
        lines.push(piece);
    }
    let mut preview = lines.join("\n");
    if truncated && !preview.ends_with('…') {
        preview.push('…');
    }
    preview
}

/// Fine-grained reactive row mounted ONCE per stable turn key (`Fix 8 Layer 2`):
/// - `"brief"` spec card mounts strictly once (`spec_card_mounts == 1`) with real spec text,
///   neutral ADR 174 pill, and collapse button ONLY when `spec_is_collapsible` is true.
/// - `"assistant"` row splits visible prose (`prose_memo`) from step count (`rail_memo`) so
///   tool progression (`1 步 -> 20 步`) updates ONLY the quiet rail without remounting the
///   prose `TextView` (`bubble_content_remounts == 0`) or scrolling container.
pub(super) fn row_reactive(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    row_memo: Memo<Option<std::sync::Arc<Value>>>,
    label: Signal<String>,
    epoch: u64,
    brand: &(String, Option<String>),
    host: &super::timeline::Host,
) -> View {
    let Some(initial) = row_memo.get_untracked() else {
        return view();
    };
    let role = identity(&initial);
    if role != "assistant" {
        return row(theme, strings, &initial, label, epoch, brand, host);
    }

    let p = theme.get().palette();
    let quote_key = use_context::<super::worker_stream::QuoteKey>()
        .expect("mounted worker")
        .0;
    let airspace =
        use_context::<crate::ui::airspace::OverlayAirspaceCoordinator>().unwrap_or_default();
    let run_status_ctx = use_context::<super::worker_stream::RunStatus>()
        .map(|s| s.0)
        .unwrap_or_default();
    let stage_has_failure_ctx =
        use_context::<super::worker_stream::StageHasFailure>().is_some_and(|s| s.0);

    let time_memo = computed(move || {
        row_memo.with(|r| {
            r.as_ref()
                .and_then(|m| crate::state::worker_transcript::source_time(m))
                .map(|raw| crate::local_time::display(&raw))
                .unwrap_or_default()
        })
    });

    // Only depends on visible prose text + message identity (NOT quiet_steps!),
    // guaranteeing 0 prose TextView remounts during tool step progression.
    let prose_memo = computed(move || {
        row_memo.with(|r| {
            let m = r.as_ref()?;
            let mut msg = super::worker_tool::message(m);
            let time = crate::state::worker_transcript::source_time(m)
                .map(|raw| crate::local_time::display(&raw))
                .unwrap_or_default();
            msg.timestamp_label = time;
            Some((
                msg.id,
                msg.content,
                msg.streaming,
                msg.timestamp_label,
                msg.quiet_steps.is_empty(),
            ))
        })
    });

    // Only updates the quiet orchestration rail pill (`● N 步 · 查看过程记录 >`).
    let rail_memo = computed(move || {
        row_memo.with(|r| {
            let m = r.as_ref()?;
            let msg = super::worker_tool::message(m);
            (!msg.quiet_steps.is_empty()).then_some(msg)
        })
    });

    let failure_memo = computed(move || {
        row_memo.with(|r| {
            let m = r.as_ref()?;
            if m["interrupted"] != true && !m["streamFailure"].is_object() {
                return None;
            }
            if stage_has_failure_ctx && m["live"] != true {
                return None;
            }
            let error = &m["streamFailure"];
            let code = error["causeCode"]
                .as_str()
                .or_else(|| error["code"].as_str())
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| match run_status_ctx.as_str() {
                    "unknown" | "awaiting_outcome" => "execution_outcome_unknown".into(),
                    "cancelled" | "canceled" => "cancelled".into(),
                    _ => "interrupted".into(),
                });
            let diag = error["diagnosticId"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            Some((code, diag))
        })
    });

    let head = view()
        .w_full()
        .min_w_0()
        .flex_row()
        .items_center()
        .gap(px(7.))
        .child(crate::ui::icons::executor_brand_icon(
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
        .child(
            text(move || time_memo.get())
                .text_size(px(11.))
                .text_color(p.graphite_soft),
        );

    let quote_for_prose = quote_key.clone();
    view()
        .w_full()
        .min_w_0()
        .flex_col()
        .gap(px(5.))
        .child(head)
        .child(dynamic(move || {
            let Some((id, content, streaming, ts, no_steps)) = prose_memo.get() else {
                return view();
            };
            let is_empty_prose = content.trim().is_empty();
            if is_empty_prose && !streaming {
                return view();
            }
            if is_empty_prose && !no_steps {
                return view();
            }
            #[cfg(test)]
            if !is_empty_prose && let Some(probe) = use_context::<super::WorkerMountProbe>() {
                probe
                    .bubble_content_mounts
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            let mut msg = crate::rpc::ConversationMessage {
                id,
                role: crate::rpc::ConversationRole::Assistant,
                content,
                streaming,
                timestamp_label: ts,
                ..Default::default()
            };
            if !no_steps {
                // Keep `preparing_reply` suppressed when quiet steps are present.
                msg.quiet_steps.push(crate::rpc::QuietStepItem::default());
            }
            let qk = quote_for_prose.clone();
            let mut only_prose = msg;
            // Rail renders in its own fine-grained slot below so prose never remounts on steps.
            only_prose.quiet_steps.clear();
            let p_now = theme.get().palette();
            if is_empty_prose {
                return view();
            }
            let wide = crate::ui::conversation::markdown::contains_wide_markdown_blocks(
                &only_prose.content,
            );
            let mut bubble = view()
                .test_id(&format!("worker-bubble-prose-{}", only_prose.id))
                .self_start()
                .max_w(percentage(1.0))
                .min_w_0()
                .px(px(14.0))
                .py(px(10.0))
                .rounded(px(crate::ui::theme::RADIUS_SHEET))
                .bg(crate::ui::conversation::reply_bubble::bot_bubble_bg(
                    theme.get(),
                ))
                .flex_col()
                .gap(px(6.0));
            if wide {
                bubble = bubble.w_full();
            }
            bubble = bubble.child(crate::ui::conversation::markdown::rich_markdown_view(
                theme,
                strings,
                &only_prose.content,
                only_prose.streaming,
                airspace,
                crate::ui::action_feedback::link(crate::state::RuntimeBridge::global()),
                None,
            ));
            let copy_text = only_prose.content.clone();
            let quote_ref = crate::rpc::QuoteReference {
                message_id: only_prose.id.clone(),
                sender_name: "子 Agent".to_owned(),
                excerpt: crate::ui::conversation::markdown::sanitize_visible_prose(
                    &only_prose.content,
                )
                .chars()
                .take(120)
                .collect(),
            };
            let ts_label = only_prose.timestamp_label.clone();
            view()
                .w_full()
                .flex_col()
                .items_start()
                .gap(px(6.0))
                .child(bubble)
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(4.0))
                        .px(px(2.0))
                        .child(crate::ui::conversation::actions::copy_button(
                            theme,
                            strings,
                            copy_text,
                            strings.action_copy,
                        ))
                        .child(crate::ui::conversation::actions::quote_button(
                            theme,
                            strings,
                            quote_ref,
                            std::rc::Rc::new(move |r| {
                                super::matter_composer::quote(qk.clone(), r.excerpt)()
                            }),
                        ))
                        .when(!ts_label.is_empty(), |r| {
                            r.child(
                                text(ts_label)
                                    .pl(px(4.0))
                                    .text_size(px(crate::ui::theme::FONT_SIZE_MICRO))
                                    .text_color(p_now.graphite_fade),
                            )
                        }),
                )
        }))
        .child(dynamic(move || {
            let Some(msg) = rail_memo.get() else {
                return view();
            };
            crate::ui::conversation::quiet_rail::quiet_orchestration_rail(
                theme, strings, &msg, None,
            )
        }))
        .child(dynamic(move || {
            let Some((code, diag)) = failure_memo.get() else {
                return view();
            };
            failure_view(theme, strings, &code, &diag)
        }))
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
        let spec_ctx = use_context::<super::worker_stream::DispatchSpecContext>();
        let (content, badge) = if brief {
            #[cfg(test)]
            if let Some(probe) = use_context::<super::WorkerMountProbe>() {
                probe
                    .spec_card_mounts
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            resolve_brief_spec_and_badge(raw, spec_ctx.as_ref())
        } else {
            assignment(raw)
        };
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
                    .test_id(if brief {
                        "worker-brief-round-pill"
                    } else {
                        "worker-steer-pill"
                    })
                    .rounded(px(crate::ui::theme::RADIUS_CHIP))
                    .px(px(6.))
                    .py(px(2.))
                    .bg(p.control_fill)
                    .child(
                        text(if brief {
                            format!("派发任务 · 第 {} 轮", epoch + 1)
                        } else if m["senderKind"] == "review_reply" {
                            "审阅回复".into()
                        } else {
                            "补充指引".into()
                        })
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.graphite_soft),
                    ),
            )
            .child(view().flex_1().min_w_0().child(small(badge).truncate()));
        body = body
            .test_id(if brief {
                "worker-brief-spec-card"
            } else {
                "worker-steer-card"
            })
            .rounded(px(crate::ui::theme::RADIUS_SHEET))
            .bg(if brief {
                p.paper_sunken
            } else {
                p.paper_raised
            })
            .px(px(14.))
            .py(px(9.));
        if brief {
            if spec_is_collapsible(&content) {
                let preview = spec_collapsed_preview(&content);
                return body
                    .child(
                        crate::ui::controls::peer_pressable(theme, "展开规格", move || {
                            open.update(|v| *v = !*v)
                        })
                        .test_id("worker-brief-spec-toggle")
                        .w_full()
                        .rounded(px(crate::ui::theme::RADIUS_SM))
                        .child(
                            head.child(
                                text(move || {
                                    if open.get() {
                                        "收起规格"
                                    } else {
                                        "展开规格"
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
                            view()
                                .test_id("worker-brief-spec-expanded")
                                .w_full()
                                .min_w_0()
                                .child(super::prose(theme, strings, &content))
                        } else {
                            view()
                                .test_id("worker-brief-spec-collapsed")
                                .w_full()
                                .min_w_0()
                                .child(
                                    text(preview.clone())
                                        .text_size(px(12.5))
                                        .text_color(p.graphite_soft),
                                )
                        }
                    }));
            }
            // Short spec fits cleanly inline: render full content directly with NO fake toggle button.
            return body.child(head).child(
                view()
                    .test_id("worker-brief-spec-inline")
                    .w_full()
                    .min_w_0()
                    .child(super::prose(theme, strings, &content)),
            );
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

#[test]
fn r45f_spec_card_uses_real_spec_hides_toggle_when_short_and_collapses_when_long() {
    let ctx_long = super::worker_stream::DispatchSpecContext {
        spec_markdown: "# 承接 #86 修复失败消息排序和移除\n\n\
## 目标\n恢复聊天时间线按时间顺序展示，失败消息不再占据底部且允许用户安全移除。\n\n\
## 排查范围\n- 检查 timeline_outbox 与前端消息合并顺序\n- 检查删除失败草稿按钮和本地状态清理\n\n\
## 验收标准\n- 失败消息停留在原发送时间位置\n- 支持一键移除且刷新不复现"
            .into(),
        goal: "承接 #86 未启动的聊天时间线修复".into(),
        done_means: "修复完成并验证通过".into(),
        delivery_contract: Some("code_patch".into()),
        title: "承接 #86 修复失败消息排序和移除".into(),
    };
    let (resolved, badge) = resolve_brief_spec_and_badge(
        "deliveryContract=\"code_patch\"\nCarry out the Matter goal.\nAuthoritative specification: /Users/alice/.peer-agent/spec.md",
        Some(&ctx_long),
    );
    assert_eq!(badge, "代码补丁");
    assert!(resolved.contains("恢复聊天时间线按时间顺序展示"));
    assert!(!resolved.contains("请查看任务书详情"));
    assert!(spec_is_collapsible(&resolved));
    let preview = spec_collapsed_preview(&resolved);
    assert!(preview.ends_with('…'));
    assert!(preview.len() < resolved.len());

    // Short spec must NOT be collapsible (no fake expand/collapse button).
    let ctx_short = super::worker_stream::DispatchSpecContext {
        spec_markdown: "核对版本号是否为 v0.2.0-rc.1。".into(),
        goal: "核对版本号".into(),
        done_means: String::new(),
        delivery_contract: Some("research_report".into()),
        title: "核对版本号".into(),
    };
    let (short_text, short_badge) = resolve_brief_spec_and_badge("", Some(&ctx_short));
    assert_eq!(short_badge, "调研报告");
    assert_eq!(short_text, "核对版本号是否为 v0.2.0-rc.1。");
    assert!(!spec_is_collapsible(&short_text));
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
