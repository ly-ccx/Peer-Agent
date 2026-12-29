use super::worker_brief::{preview, visible};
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

pub(super) fn is_placeholder_brief(s: &str) -> bool {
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
        .map(|c| visible(&c.spec_markdown, ctx))
        .unwrap_or_default();
    let extra = visible(&parsed_body, None);
    let extra = ctx.map_or(extra.as_str(), |c| {
        // Use the envelope only to identify a title. Never take display text
        // from it, or promote a surviving objective after a filtered title.
        let plain_title = raw
            .trim_start()
            .lines()
            .next()
            .and_then(|line| line.strip_prefix("Delegated Task:"))
            .is_some_and(|name| Some(name.trim()) == extra.lines().next());
        super::worker_brief::without_title(&extra, c, plain_title)
    });
    let content = if !authoritative.is_empty() {
        // Both fragments have passed their display filters. A substring is
        // not a repeated brief (e.g. "删除" within "禁止删除").
        if !extra.is_empty() && authoritative != extra {
            format!("{authoritative}\n\n---\n\n{extra}")
        } else {
            authoritative
        }
    } else if !extra.is_empty() {
        extra.to_owned()
    } else if let Some(c) = ctx {
        let mut parts = Vec::new();
        let goal = visible(&c.goal, None);
        let done = visible(&c.done_means, None);
        if !goal.is_empty() {
            parts.push(goal);
        }
        if !done.is_empty() {
            parts.push(format!("完成标准：{done}"));
        }
        if parts.is_empty() {
            parts.push(visible(&c.title, None));
        }
        parts.join("\n\n")
    } else {
        String::new()
    };
    (content, badge)
}

fn reply_times(m: &Value, content: &str) -> (String, String) {
    let time = crate::state::worker_transcript::source_time(m)
        .map(|raw| crate::local_time::display(&raw))
        .unwrap_or_default();
    if content.trim().is_empty() {
        (time, String::new())
    } else {
        (String::new(), time)
    }
}

/// Fine-grained reactive row mounted ONCE per stable turn key (`Fix 8 Layer 2`):
/// - `"brief"` spec card mounts strictly once (`spec_card_mounts == 1`) with real spec text,
///   neutral ADR 174 pill, and disclosure for omitted sections or measured overflow.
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
    host: std::rc::Rc<super::timeline::Host>,
) -> View {
    let Some(initial) = row_memo.get_untracked() else {
        return view();
    };
    let role = identity(&initial);
    if role != "assistant" {
        return non_assistant_row(theme, strings, &initial, epoch, host);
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

    // Text and timestamp placement always use the same version of this row.
    // Step-only changes leave this memo equal, including the very first tool.
    let prose_memo = computed(move || {
        row_memo.with(|r| {
            let m = r.as_ref()?;
            let msg = super::worker_tool::message(m);
            let times = reply_times(m, &msg.content);
            Some((msg.id, msg.content, msg.streaming, times))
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

    let pending_history = computed(move || {
        row_memo.with(|row| row.as_ref().is_some_and(|m| m["pendingHistory"] == true))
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
            text(move || {
                prose_memo.with(|p| {
                    p.as_ref()
                        .map(|(_, _, _, (head, _))| head.clone())
                        .unwrap_or_default()
                })
            })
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
            let Some((id, content, streaming, (_, ts))) = prose_memo.get() else {
                return view();
            };
            if content.trim().is_empty() {
                return view();
            }
            #[cfg(test)]
            if let Some(probe) = use_context::<super::WorkerMountProbe>() {
                probe
                    .bubble_content_mounts
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            let only_prose = crate::rpc::ConversationMessage {
                id,
                role: crate::rpc::ConversationRole::Assistant,
                content,
                streaming,
                timestamp_label: ts,
                ..Default::default()
            };
            let qk = quote_for_prose.clone();
            let p_now = theme.get().palette();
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
            if !pending_history.get() {
                return view();
            }
            let note = if strings.locale.is_zh() {
                "已保留本次输出，尚未确认写入会话。"
            } else {
                "Output is visible here. Saving to the conversation is unconfirmed."
            };
            view().child(
                text(note)
                    .text_color(theme.get().palette().graphite_soft)
                    .text_size(px(crate::ui::theme::FONT_SIZE_MICRO)),
            )
        }))
        .child(dynamic(move || {
            let Some((code, diag)) = failure_memo.get() else {
                return view();
            };
            failure_view(theme, strings, &code, &diag)
        }))
}

fn non_assistant_row(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    m: &Value,
    epoch: u64,
    host: std::rc::Rc<super::timeline::Host>,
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
    let header = move || {
        view()
            .w_full()
            .min_w_0()
            .flex_row()
            .items_center()
            .gap(px(7.))
    };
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
    let review = m["senderKind"] == "review_reply";
    let head = move || {
        header()
            .child(avatar(theme, &host, if brief { 20. } else { 22. }))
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
                        } else if review {
                            "审阅回复".into()
                        } else {
                            "补充指引".into()
                        })
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.graphite_soft),
                    ),
            )
            .child(
                view().flex_1().min_w_0().child(
                    text(badge.clone())
                        .text_size(px(11.))
                        .text_color(p.graphite_soft)
                        .truncate(),
                ),
            )
    };
    const INSET: f32 = 14.;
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
        .px(px(INSET))
        .py(px(9.));
    if !brief {
        return body
            .child(head().child(small(time)))
            .child(super::prose(theme, strings, &content));
    }

    let goal = spec_ctx
        .as_ref()
        .map(|c| visible(&c.goal, None))
        .unwrap_or_default();
    let (summary, omitted) = preview(&content, &goal);
    let overflow = signal(omitted);
    let open = signal(false);
    // One or two source lines may still wrap. Measure a bounded, non-interactive
    // third line independently of disclosure so widening can restore inline mode.
    if !omitted && !content.is_empty() {
        let measure = crate::ui::conversation::markdown::sanitize_visible_prose(&content);
        body = body.relative().child(
            view()
                .absolute()
                .left(px(INSET))
                .right(px(INSET))
                .top(px(0.))
                .h(px(0.))
                .overflow_hidden()
                .pointer_events(nsh_core::PointerEvents::None)
                .accessibility_elements_hidden(true)
                .child(
                    text(measure)
                        .w_full()
                        .flex_shrink_0()
                        .number_of_lines(3)
                        .text_size(px(12.5))
                        .line_height(px(18.))
                        .on_layout(move |b: &nsh_core::Bounds<nsh_core::Points>| {
                            let wraps = b.size.height.0 > 36.5;
                            if wraps != overflow.get_untracked() {
                                overflow.set(wraps);
                            }
                        }),
                ),
        );
    }
    body.child(dynamic(move || {
        let header = head();
        if !overflow.get() {
            return header;
        }
        let caption = move || {
            if open.get() {
                "收起规格"
            } else {
                "展开规格"
            }
        };
        crate::ui::controls::peer_pressable(theme, "展开规格", move || {
            open.update(|v| *v = !*v)
        })
        .label(move || caption().to_owned())
        .test_id("worker-brief-spec-toggle")
        .w_full()
        .rounded(px(crate::ui::theme::RADIUS_SM))
        .child(
            header
                .child(text(caption).text_color(p.graphite_soft).text_size(px(11.)))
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
        )
    }))
    .child(dynamic(move || {
        let base = view().w_full().min_w_0();
        if !overflow.get() {
            base.test_id("worker-brief-spec-inline")
                .child(super::prose(theme, strings, &content))
        } else if open.get() {
            base.test_id("worker-brief-spec-expanded")
                .child(super::prose(theme, strings, &content))
        } else {
            base.test_id("worker-brief-spec-collapsed").child(
                text(summary.clone())
                    .w_full()
                    .number_of_lines(2)
                    .text_size(px(12.5))
                    .line_height(px(18.))
                    .text_color(p.graphite_soft),
            )
        }
    }))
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
        number: 0,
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
    let (preview, omitted) = preview(&resolved, &ctx_long.goal);
    assert!(omitted);
    assert!(preview.ends_with('…'));
    assert!(preview.len() < resolved.len());

    // Short spec must NOT be collapsible (no fake expand/collapse button).
    let ctx_short = super::worker_stream::DispatchSpecContext {
        number: 0,
        spec_markdown: "核对版本号是否为 v0.2.0-rc.1。".into(),
        goal: "核对版本号".into(),
        done_means: String::new(),
        delivery_contract: Some("research_report".into()),
        title: "核对版本号".into(),
    };
    let (short_text, short_badge) = resolve_brief_spec_and_badge("", Some(&ctx_short));
    assert_eq!(short_badge, "调研报告");
    assert_eq!(short_text, "核对版本号是否为 v0.2.0-rc.1。");
    assert!(!super::worker_brief::preview(&short_text, &ctx_short.goal).1);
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

#[test]
fn r46_worker_preview_checks_object_number_and_keeps_meaningful_digits() {
    use super::worker_stream::DispatchSpecContext;
    for (first, expected) in [
        ("# #92 修正排序", "目标：保留原顺序"),
        ("## #92 修正排序", "目标：保留原顺序"),
        ("# 修正排序", "目标：保留原顺序"),
        ("# #93 修正排序", "#93 修正排序"),
        ("# 92 修正排序", "92 修正排序"),
        ("# #92 修正排序及索引", "#92 修正排序及索引"),
        ("2026 年数据", "2026 年数据"),
    ] {
        let ctx = DispatchSpecContext {
            number: 92,
            title: "修正排序".into(),
            spec_markdown: format!(
                "\n{first}\r\n\n## 目标\n\n- [ ] 保留原顺序\n\n## 验收\n1. 核对两端\n2. 保留末段"
            ),
            ..Default::default()
        };
        let (full, _) =
            resolve_brief_spec_and_badge("Delegated Task: 修正排序\nObjective:", Some(&ctx));
        let (summary, folded) = preview(&full, "");
        assert!(
            folded && summary.starts_with(expected),
            "{first} -> {summary}"
        );
        assert!(full.ends_with("2. 保留末段") && !summary.contains("保留末段"));
        assert!(summary.contains("保留原顺序"));
    }
    let ctx = DispatchSpecContext {
        number: 7,
        title: "92 修正排序".into(),
        ..Default::default()
    };
    assert_eq!(visible("# #7 92 修正排序\n改稿", Some(&ctx)), "改稿");
    assert_eq!(
        visible("# #92 修正排序\n改稿", Some(&ctx)),
        "# #92 修正排序\n改稿"
    );
}

#[test]
fn r46_worker_preview_skips_fences_without_losing_expansion_or_graphemes() {
    let long = "长正文👩🏽‍💻e\u{301}".repeat(140);
    let md = format!("## 目标\n````md\n# 伪标题\n```\n忽略\n````\n\n1) {long}\n~~~\n忽略\n~~~");
    let full = visible(&md, None);
    assert_eq!(full, md);
    assert_eq!(preview(&full, ""), (format!("目标：{long}…"), true));
    assert_eq!(preview(&long, "").0, long); // NSH wraps at the measured width.
    assert_eq!(preview("核验。", ""), ("核验。".into(), false));
    assert_eq!(preview("## 目标\n\n## 验收", "复核读位").0, "复核读位…");
    assert!(!preview("```\n不作摘要", "").0.contains("不作摘要"));
}

#[test]
fn r46_worker_filtered_spec_never_revives_bootstrap_or_raw_template() {
    let mut ctx = super::worker_stream::DispatchSpecContext {
        number: 8, title: "标题".into(), goal: "核对恢复".into(),
        spec_markdown: "deliveryContract: code_patch\nWrite report.md in clear, concise Markdown.\ncommit_task_changes\n\n# #8 标题".into(),
        ..Default::default()
    };
    let raw = "Delegated Task: 标题\nObjective:\nCarry out the Matter goal.\nAuthoritative specification: /private/spec.md\nprivate notes";
    assert_eq!(resolve_brief_spec_and_badge(raw, Some(&ctx)).0, "核对恢复");
    ctx.goal = "absolutePath=/private/spec.md".into();
    ctx.done_means = "验收完成".into();
    assert_eq!(
        resolve_brief_spec_and_badge(
            "Continue from the stored Matter files. {\"brief\":\".peer-agent\"}",
            Some(&ctx)
        )
        .0,
        "完成标准：验收完成"
    );
    ctx.done_means.clear();
    assert_eq!(
        resolve_brief_spec_and_badge("请查看任务书详情", Some(&ctx)).0,
        "标题"
    );
    assert_eq!(preview("WAITING_FOR_USER", "").0, "等待你确认");
}

#[test]
fn r46_worker_time_moves_once_per_turn_from_process_to_visible_prose() {
    use serde_json::json;
    let mut t = crate::state::worker_transcript::Transcript::default();
    let stamp = "2026-12-25T12:20:00Z";
    let formatted = crate::local_time::display(stamp);
    assert!(!formatted.is_empty());
    let steps = json!({"id":"a","turnId":"t","role":"assistant","createdAt":stamp,"segments":[
        {"type":"thinking","content":"公开说明"}, {"type":"tool-call","tool":"read_file","toolCallId":"1"}]});
    t.apply(json!({"window":[steps]}), Value::Null, false);
    let times = |row: &Value| reply_times(row, &super::worker_tool::message(row).content);
    assert_eq!(times(&t.turns()[0]), (formatted.clone(), String::new()));
    let next = json!({"id":"b","turnId":"t","role":"assistant","live":true,"createdAt":"2026-12-25T12:24:00Z",
        "segments":[{"type":"text","content":"第一段"},{"type":"text","content":"第二段"}]});
    t.apply(json!({"window":[steps,next]}), Value::Null, false);
    let turns = t.turns();
    assert_eq!(turns.len(), 1);
    let msg = super::worker_tool::message(&turns[0]);
    assert_eq!(msg.content, "第一段\n\n第二段");
    assert_eq!(times(&turns[0]), (String::new(), formatted.clone()));
    assert_eq!(reply_times(&steps, " \n"), (formatted, String::new()));
    for row in [json!({}), json!({"createdAt":"invalid"})] {
        assert_eq!(reply_times(&row, "正文"), (String::new(), String::new()));
    }
}

#[test]
fn r46_worker_compares_whole_visible_fragments_and_object_titles() {
    use super::worker_stream::DispatchSpecContext;
    let mut ctx = DispatchSpecContext {
        number: 92,
        title: "核对".into(),
        spec_markdown: "## #92 核对\n禁止删除".into(),
        ..Default::default()
    };
    let resolve = |ctx: &DispatchSpecContext, raw| resolve_brief_spec_and_badge(raw, Some(ctx)).0;
    assert_eq!(
        resolve(&ctx, "Delegated Task: 核对\nObjective:\n删除"),
        "禁止删除\n\n---\n\n删除"
    );
    assert_eq!(resolve(&ctx, "禁止删除"), "禁止删除");
    assert_eq!(resolve(&ctx, "核对"), "禁止删除\n\n---\n\n核对");
    assert_eq!(resolve(&ctx, "Delegated Task: 核对"), "禁止删除");
    assert_eq!(
        resolve(&ctx, "Delegated Task: #93 核对"),
        "禁止删除\n\n---\n\n#93 核对"
    );
    assert_eq!(
        resolve(&ctx, "Delegated Task: absolutePath\nObjective:\n核对"),
        "禁止删除\n\n---\n\n核对"
    );
    ctx.spec_markdown.clear();
    let envelope =
        r###"Continue from the stored Matter files. {"brief":"## #92 核对\n核对\n末段"}"###;
    assert_eq!(resolve(&ctx, envelope), "核对\n末段");
    ctx.number = 0;
    assert_eq!(resolve(&ctx, envelope), "## #92 核对\n核对\n末段");
    ctx.title.clear();
    assert_eq!(resolve(&ctx, "## 核对\n保留"), "## 核对\n保留");
}

#[test]
fn r46_worker_preview_keeps_years_and_compares_complete_points() {
    let word = "e\u{301}👩🏽‍💻".repeat(128);
    for prefix in ["2026. ", "2026) ", "0092. ", "42. "] {
        let point = format!("{prefix}{word}");
        let full = visible(&format!("## 目标\n{point}\n\n~~~rs\nlet x = 1;\n~~~"), None);
        assert_eq!(preview(&full, ""), (format!("目标：{point}…"), true));
        assert!(full.ends_with("~~~rs\nlet x = 1;\n~~~"));
    }
    assert_eq!(preview("2026. 短稿", ""), ("2026. 短稿".into(), false));
    assert_eq!(preview("1) 核对", ""), ("核对".into(), false));
    assert_eq!(preview("禁止删除\n## 目标", "删除").0, "禁止删除\n删除…");
    assert_eq!(
        preview("## 目标\n禁止删除\n## 验收", "禁止删除").0,
        "目标：禁止删除"
    );
}

#[test]
fn r46_worker_title_and_fragment_changes_do_not_bypass_display_filters() {
    let ctx = super::worker_stream::DispatchSpecContext {
        number: 92,
        title: "核对".into(),
        goal: "允许回退".into(),
        spec_markdown: "DeLiVeRyCoNtRaCt: INTERNAL_A\n## #92 核对\n.peer-agent INTERNAL_B".into(),
        ..Default::default()
    };
    for raw in [
        "Delegated Task: 核对\nAuthoritative specification: spec.md\nINTERNAL_C",
        "Continue from the stored Matter files. {\"brief\":\"absolutePath INTERNAL_D\"}",
        "请查看任务书详情",
    ] {
        let full = resolve_brief_spec_and_badge(raw, Some(&ctx)).0;
        assert_eq!(full, "允许回退");
        assert_eq!(preview(&full, ""), (full.clone(), false));
    }
}
