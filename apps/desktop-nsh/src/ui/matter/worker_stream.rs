//! A mounted Run owns one serialized history + stream reader. Unmount revokes it.
use super::*;
use crate::{
    rpc::{MatterRunItem, worker_conversation::RunKey},
    state::{RuntimeBridge, worker_transcript::Transcript},
    ui::{
        controls::icon_button,
        icons::{PeerIconName as Icon, peer_icon},
    },
};
use nsh_core::{
    element::{element_ref, list},
    geometry::px,
};
use serde_json::Value;
use std::sync::Arc;
#[derive(Clone)]
pub(super) struct QuoteKey(pub String);
#[derive(Clone)]
pub(super) struct RunStatus(pub String);
#[derive(Clone, Copy)]
pub(super) struct StageHasFailure(pub bool);
pub(super) fn live(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    detail: &crate::rpc::MatterDetailSnapshot,
    run: &MatterRunItem,
    session: Signal<Value>,
    inspector: crate::ui::conversation::quiet_rail::Inspector,
    messages: Signal<Vec<crate::rpc::ConversationMessage>>,
) -> View {
    let key = RunKey {
        ws: detail.workspace_id.clone(),
        session: run.session_id.clone(),
        epoch: run.follow_up_epoch,
        expected: run.worker_conversation_id.clone(),
    };
    let bridge = use_context::<Arc<RuntimeBridge>>().unwrap_or_else(RuntimeBridge::global);
    let mut events = bridge.stream_updates.subscribe();
    let transcript = signal(Transcript::default());
    let live_warning = signal(None::<String>);
    let (tx, mut rx) = tokio::sync::mpsc::channel::<bool>(1);
    let (stop, mut stopped) = tokio::sync::oneshot::channel::<()>();
    cleanup(move || {
        let _ = stop.send(());
    });
    if bridge.is_embedded_capture() && run.session_id == "r28-run" {
        let (s, page, tail) = super::fixture::worker_with_tail();
        session.set(s);
        transcript.update(|t| t.apply(page, tail, false));
    } else {
        let _job = spawn(async move {
            let mut before = None;
            let mut only_tail = false;
            let mut cid = key.expected.clone();
            loop {
                let result = tokio::select! {_=&mut stopped=>return,v=bridge.worker_window(key.clone(),before.clone(),only_tail)=>v};
                let mut next = match transcript.try_get() {
                    Some(t) => t,
                    None => return,
                };
                match result {
                    Ok((s, page, tail, warn)) => {
                        cid =
                            serde_json::from_value::<peer_contract::responses::WorkerSessionView>(
                                s.clone(),
                            )
                            .ok()
                            .and_then(|w| key.verified_session(&w));
                        if !session.try_set(s) {
                            return;
                        }
                        let finished = only_tail && warn.is_none() && tail["isStreaming"] != true;
                        next.apply(page, tail, before.is_some());
                        let _ = live_warning.try_set(warn);
                        if finished {
                            if !transcript.try_set(next) {
                                return;
                            }
                            only_tail = false;
                            continue;
                        }
                    }
                    Err(e) => {
                        if next.rows.is_empty() && next.live.is_none() {
                            next.error = Some(e);
                            let _ = session.try_set(Value::Null);
                            let _ = live_warning.try_set(None);
                        } else {
                            // Keep already-loaded history visible on transient refresh errors.
                            let _ = live_warning.try_set(Some(e));
                        }
                    }
                }
                if !transcript.try_set(next) {
                    return;
                }
                before = None;
                loop {
                    tokio::select! {
                    _=&mut stopped=>return,
                    cmd=rx.recv()=>match cmd{Some(older)=>{only_tail=false;if older{before=transcript.try_get().and_then(|v|v.cursor);if before.is_none(){continue}}break},None=>return},
                    event=events.recv()=>match event{
                    Ok(id) if !id.is_empty()&&Some(&id)!=cid.as_ref()=>continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed)=>return,
                    other=>{only_tail=other.is_ok() && transcript.try_get().is_some_and(|t|t.live.is_some());break}
                    }
                    }
                }
            }
        });
    }
    let label = use_context::<WorkerLabel>().expect("worker label").0;
    let brand = (run.executor_kind.clone(), run.manifest_id.clone());
    let host = std::rc::Rc::new(super::timeline::Host::new(detail));
    let turns = computed(move || transcript.with(Transcript::turns));
    let quote = super::matter_composer::key(detail, Some(run));
    effect(move || {
        messages.set(turns.with(|rows| {
            rows.iter()
                .filter(|m| m["role"] == "assistant")
                .map(|m| super::worker_tool::message(m))
                .collect()
        }));
    });
    let epoch = run.follow_up_epoch;
    let list_ref = element_ref();
    let away = signal(false);
    let retry = tx.clone();
    let feed = list(
        move || turns.with(|t| t.len()),
        move |pos: Position| {
            provide_context(inspector);
            provide_context(QuoteKey(quote.clone()));
            let host = host.clone();

            let brand = brand.clone();
            let row = computed(move || turns.with(|t| t.get(pos.index()).cloned()));
            view()
                .w_full()
                .items_center()
                .px(px(24.))
                .py(px(5.))
                .child(dynamic(move || {
                    row.get().map_or_else(view, |m| {
                        view().w_full().min_w_0().max_w(px(720.)).child(
                            super::worker_transcript::row(
                                theme, strings, &m, label, epoch, &brand, &host,
                            ),
                        )
                    })
                }))
        },
    )
    .key_at(move |i| {
        turns.with(|t| {
            t.get(i)
                .map(|v| v["id"].to_string())
                .unwrap_or_else(|| i.to_string())
        })
    })
    .element_ref(&list_ref)
    .estimated_item_size(px(108.))
    .alignment(ListAlignment::Bottom)
    .follow_end(px(48.))
    .on_load_more_at_start(move || {
        if transcript.with_untracked(|t| t.cursor.is_some()) {
            let _ = tx.try_send(true);
        }
    })
    .on_scroll(move |ev: &ScrollEvent| {
        let up = ev.content_size.height.0 - ev.size.height.0 - ev.offset.y.0 > 48.;
        if away.get_untracked() != up {
            away.set(up);
        }
    });
    let show_reason = signal(false);
    let copy_bridge = use_context::<Arc<RuntimeBridge>>().unwrap_or_else(RuntimeBridge::global);
    view()
        .flex_1()
        .min_h_0()
        .relative()
        .child(dynamic(move || {
            live_warning.get().map_or_else(view, |warn| {
                let zh = strings.locale.is_zh();
                let p = theme.get().palette();
                let safe = sanitize_error_reason(&warn);
                view()
                    .test_id("worker-live-warning")
                    .w_full()
                    .px(px(24.))
                    .py(px(6.))
                    .items_center()
                    .child(
                        view()
                            .w_full()
                            .max_w(px(720.))
                            .px(px(10.))
                            .py(px(5.))
                            .rounded(px(crate::ui::theme::RADIUS_CHIP))
                            .bg(p.state_warn_soft)
                            .child(
                                text(if zh {
                                    format!("实时连接暂不可用，已展示历史记录：{safe}")
                                } else {
                                    format!("Live stream unavailable; showing history: {safe}")
                                })
                                .text_size(px(11.5))
                                .text_color(p.graphite_base),
                            ),
                    )
            })
        }))
        .child(feed.flex_1().min_h_0().w_full())
        .child(dynamic(move || {
            let retry = retry.clone();
            if let Some(reason) = transcript.with(|t| t.error.clone()) {
                let zh = strings.locale.is_zh();
                let p = theme.get().palette();
                let safe_reason = sanitize_error_reason(&reason);
                view()
                    .w_full()
                    .items_center()
                    .px(px(24.))
                    .py(px(14.))
                    .child(
                        view()
                            .w_full()
                            .max_w(px(720.))
                            .flex_col()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                text(if zh {
                                    "历史记录暂时没拉下来，点击重试即可恢复查看。"
                                } else {
                                    "History couldn't load right now. Retry to resume reading."
                                })
                                .text_size(px(12.))
                                .text_color(p.graphite_soft),
                            )
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .justify_center()
                                    .gap(px(8.))
                                    .child(
                                        view().flex_shrink_0().child(
                                            crate::ui::controls::secondary_button(
                                                theme,
                                                if zh { "重试" } else { "Retry" },
                                                Some(Icon::Refresh),
                                                move || {
                                                    let _ = retry.try_send(false);
                                                },
                                            )
                                            .test_id("worker-history-retry"),
                                        ),
                                    )
                                    .child(
                                        crate::ui::controls::peer_pressable(
                                            theme,
                                            if zh { "查看原因" } else { "View reason" },
                                            move || show_reason.update(|v| *v = !*v),
                                        )
                                        .test_id("worker-history-reason-toggle")
                                        .h(px(28.))
                                        .px(px(8.))
                                        .rounded(px(crate::ui::theme::RADIUS_CHIP))
                                        .flex_row()
                                        .items_center()
                                        .gap(px(4.))
                                        .child(
                                            text(move || match (zh, show_reason.get()) {
                                                (true, true) => "收起原因",
                                                (true, false) => "查看原因",
                                                (false, true) => "Hide reason",
                                                (false, false) => "View reason",
                                            })
                                            .text_size(px(12.))
                                            .text_color(p.graphite_soft),
                                        )
                                        .child(dynamic(
                                            move || {
                                                peer_icon(
                                                    if show_reason.get() {
                                                        Icon::ChevronUp
                                                    } else {
                                                        Icon::ChevronDown
                                                    },
                                                    11.,
                                                    p.graphite_soft,
                                                )
                                            },
                                        )),
                                    ),
                            )
                            .child(when(move || show_reason.get(), {
                                let copy_bridge = copy_bridge.clone();
                                move || {
                                    let reason_copy = safe_reason.clone();
                                    let copy_payload = safe_reason.clone();
                                    let copy_b = copy_bridge.clone();
                                    let copied = signal(false);
                                    view()
                                    .test_id("worker-history-reason-detail")
                                    .w_full()
                                    .max_w(px(640.))
                                    .px(px(12.))
                                    .py(px(8.))
                                    .flex_col()
                                    .gap(px(6.))
                                    .rounded(px(crate::ui::theme::RADIUS_CHIP))
                                    .bg(p.paper_sunken)
                                    .child(
                                        text(reason_copy)
                                            .text_size(px(11.5))
                                            .text_color(p.graphite_soft),
                                    )
                                    .child(
                                        view().flex_row().justify_end().child(
                                            crate::ui::controls::ghost_button(
                                                theme,
                                                if copied.get() {
                                                    if zh { "已复制" } else { "Copied" }
                                                } else if zh {
                                                    "复制诊断"
                                                } else {
                                                    "Copy diagnostic"
                                                },
                                                Some(if copied.get() {
                                                    Icon::Check
                                                } else {
                                                    Icon::Copy
                                                }),
                                                move || {
                                                    crate::ui::action_feedback::copy_with_feedback(
                                                        copy_b.clone(),
                                                        copy_payload.clone(),
                                                        Some(copied),
                                                    );
                                                },
                                            )
                                            .test_id("worker-history-reason-copy"),
                                        ),
                                    )
                                    .into_element()
                                }
                            })),
                    )
            } else if away.get() {
                view()
                    .absolute()
                    .right(px(16.))
                    .bottom(px(8.))
                    .child(icon_button(
                        theme,
                        Icon::ArrowDown,
                        14.,
                        30.,
                        "回到底部",
                        || false,
                        move || list_ref.scroll_to_end(true),
                    ))
            } else {
                view()
            }
        }))
}

pub(super) fn sanitize_error_reason(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "未知原因".into();
    }
    let clipped: String = trimmed.chars().take(320).collect();
    if clipped.contains('/') || clipped.contains('\\') || clipped.contains("Bearer ") {
        return "会话读取失败（已脱敏）".into();
    }
    clipped
}

#[derive(Clone, Copy)]
pub(super) struct WorkerLabel(pub Signal<String>);

pub(super) fn identity(
    run: &MatterRunItem,
    key: &RunKey,
    session: &Value,
    strings: UiStrings,
) -> String {
    use crate::rpc::matter::identity_field;
    let live = &session["runtimeIdentity"];
    let verified =
        serde_json::from_value::<peer_contract::responses::WorkerSessionView>(session.clone())
            .ok()
            .and_then(|w| key.verified_session(&w))
            .is_some()
            && run
                .attempt_id
                .as_deref()
                .is_none_or(|attempt| live["attemptId"] == attempt)
            && run
                .plan_id
                .as_deref()
                .is_none_or(|plan| live["runId"].is_null() || live["runId"] == plan);
    let (live, worker) = if verified {
        (live, &session["origin"]["modelSelection"]["worker"])
    } else {
        (&Value::Null, &Value::Null)
    };
    let manifest = identity_field(
        &[live["manifestId"].as_str(), live["runRuntimeKind"].as_str()],
        false,
    );
    let kind = manifest.as_deref().unwrap_or(&run.executor_kind);
    let brand =
        super::worker_transcript::engine(kind, manifest.as_deref().or(run.manifest_id.as_deref()));
    let model = identity_field(&[live["model"].as_str(), worker["modelId"].as_str()], false)
        .or_else(|| run.model.clone());
    let effort = identity_field(
        &[
            live["effort"].as_str(),
            live["reasoningEffort"].as_str(),
            worker["reasoningEffort"].as_str(),
        ],
        true,
    )
    .or_else(|| run.effort.clone())
    .filter(|s| !s.trim().is_empty());
    [
        Some(brand),
        model,
        effort.map(|v| strings.effort_display_label(&v)),
    ]
    .into_iter()
    .flatten()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" · ")
}

#[test]
fn verified_identity_ignores_other_epochs() {
    let run = MatterRunItem {
        executor_kind: "peer".into(),
        session_id: "s".into(),
        worker_conversation_id: Some("c".into()),
        follow_up_epoch: 2,
        ..Default::default()
    };
    let key = run.review_key("w");
    let strings = UiStrings::for_locale(crate::ui::i18n::Locale::ZhCn);
    let mut s = serde_json::json!({"workspaceId":"w","sessionId":"s","conversationId":"c","followUpEpoch":2,"runtimeIdentity":{"model":"gpt-6.3-astra","effort":"high"}});
    assert_eq!(
        identity(&run, &key, &s, strings),
        "Peer Core · gpt-6.3-astra · 高"
    );
    s["followUpEpoch"] = serde_json::json!(3);
    assert_eq!(identity(&run, &key, &s, strings), "Peer Core");
}

#[test]
fn r44_error_layout_is_centered_and_reason_toggle_works() {
    assert_eq!(
        sanitize_error_reason("实时会话身份不匹配（streamId）"),
        "实时会话身份不匹配（streamId）"
    );
    let long_decode = "无法读取执行信息 getSession（Peer Core protocol error: failed decoding 'project.bot.getSession' response: invalid type: map, expected a string at line 1 column 142）";
    assert_eq!(sanitize_error_reason(long_decode), long_decode);
    assert_eq!(
        sanitize_error_reason("failed reading /Users/secret/file.db"),
        "会话读取失败（已脱敏）"
    );
    #[component]
    fn Harness() -> impl IntoElement {
        let theme = signal(FrostTheme::Paper);
        let strings = UiStrings::for_locale(crate::ui::i18n::Locale::ZhCn);
        let detail = crate::rpc::MatterDetailSnapshot {
            workspace_id: "ws-err".into(),
            matter_id: "m-err".into(),
            number: 71,
            title: "排查变更对比".into(),
            ..Default::default()
        };
        let run = MatterRunItem {
            run_id: "r-err".into(),
            session_id: "s-err".into(),
            executor_kind: "codex".into(),
            state: "completed".into(),
            host_status: Some("completed".into()),
            ..Default::default()
        };
        let session = signal(Value::Null);
        let inspector = crate::ui::conversation::quiet_rail::Inspector::new(signal(false));
        let messages = signal(Vec::new());
        let identity = signal("Codex".to_owned());
        provide_context(WorkerLabel(identity));
        provide_context(RunStatus("completed".to_owned()));
        provide_context(StageHasFailure(false));
        // Unconnected RuntimeBridge immediately returns `Err("尚未连接")`!
        let bridge = RuntimeBridge::new_isolated();
        provide_context(bridge);
        view().w_full().h_full().flex_col().child(live(
            theme, strings, &detail, &run, session, inspector, messages,
        ))
    }
    let root = nsh_testing::windowed_root::<Harness>();
    let mut cfg = nsh_engine::EngineConfig::new(root);
    cfg.viewport = nsh_core::geometry::size(px(1016.0), px(860.0));
    let mut app = nsh_testing::Headless::start(cfg).unwrap();
    app.set_viewport(nsh_core::geometry::size(px(1016.0), px(860.0)))
        .unwrap();
    app.wait_for("历史记录暂时没拉下来，点击重试即可恢复查看。")
        .unwrap();
    app.wait(std::time::Duration::from_millis(60)).unwrap();
    let retry_node = app
        .screen()
        .layout_nodes()
        .into_iter()
        .find(|n| n.test_id.as_deref() == Some("worker-history-retry"))
        .expect("retry button must be mounted");
    let center_x = retry_node.bounds.origin.x.0 + retry_node.bounds.size.width.0 * 0.5;
    assert!(
        (center_x - 508.0).abs() < 120.0,
        "retry button must stay centered near reading column center (~508pt), got x={} w={} (center={center_x})",
        retry_node.bounds.origin.x.0,
        retry_node.bounds.size.width.0
    );
    assert!(
        app.screen()
            .layout_nodes()
            .iter()
            .all(|n| n.test_id.as_deref() != Some("worker-history-reason-detail")),
        "reason detail must be collapsed by default"
    );
    app.press("id:worker-history-reason-toggle").unwrap();
    app.wait_for("id:worker-history-reason-detail").unwrap();
}
