//! A mounted Run owns one serialized history + stream reader. Unmount revokes it.
use super::*;
use crate::{
    rpc::{MatterRunItem, worker_conversation::RunKey},
    state::{RuntimeBridge, worker_transcript::Transcript},
    ui::{controls::icon_button, icons::PeerIconName as Icon},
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

/// Authoritative Matter specification context passed into the mounted sub-worker
/// transcript so the top "派发任务" card always shows the real `spec.md` rather than
/// the internal short bootstrap hint.
#[derive(Clone, Debug, Default)]
pub(super) struct DispatchSpecContext {
    pub number: u32,
    pub spec_markdown: String,
    pub goal: String,
    pub done_means: String,
    pub delivery_contract: Option<String>,
    pub title: String,
}

#[cfg(test)]
#[derive(Clone, Default)]
pub(crate) struct WorkerMountProbe {
    pub task_workspace_root_mounts: Arc<std::sync::atomic::AtomicUsize>,
    pub scroll_view_mounts: Arc<std::sync::atomic::AtomicUsize>,
    pub spec_card_mounts: Arc<std::sync::atomic::AtomicUsize>,
    pub bubble_content_mounts: Arc<std::sync::atomic::AtomicUsize>,
}

#[cfg(test)]
#[derive(Clone, Copy)]
pub(crate) struct TestTranscriptOverride(pub Signal<Transcript>);

fn stable_turn_key(v: &Value, index: usize) -> String {
    if v["role"] == "assistant"
        && let Some(tid) = v["turnId"].as_str().filter(|s| !s.is_empty())
    {
        return format!("turn:{tid}");
    }
    if let Some(id) = v["id"].as_str().filter(|s| !s.is_empty()) {
        return id.to_owned();
    }
    index.to_string()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WorkerLoopGate {
    Proceed,
    WaitCleared,
    FailCleared,
}

fn worker_loop_gate(
    ready: bool,
    connected: bool,
    reconnecting: bool,
    owner: &(u64, String),
) -> WorkerLoopGate {
    if !connected {
        if !ready || reconnecting {
            WorkerLoopGate::WaitCleared
        } else {
            WorkerLoopGate::FailCleared
        }
    } else if owner.1.is_empty() {
        if ready {
            WorkerLoopGate::FailCleared
        } else {
            WorkerLoopGate::WaitCleared
        }
    } else {
        WorkerLoopGate::Proceed
    }
}

fn can_commit_worker_response(
    connected: bool,
    expected_owner: &(u64, String),
    current_owner: &(u64, String),
) -> bool {
    connected && current_owner == expected_owner && !current_owner.1.is_empty()
}

fn should_use_tail_only(
    first: &Result<String, tokio::sync::broadcast::error::RecvError>,
    drained: &[String],
    has_live_stream: bool,
) -> bool {
    let force_full = match first {
        Ok(id) => id.is_empty(),
        Err(_) => true,
    } || drained.iter().any(String::is_empty);
    !force_full && has_live_stream
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DrainOutcome {
    Continue { only_tail: bool },
    Closed,
}

fn drain_coalesced_updates(
    first: &Result<String, tokio::sync::broadcast::error::RecvError>,
    events: &mut tokio::sync::broadcast::Receiver<String>,
    has_live_stream: bool,
) -> DrainOutcome {
    let mut drained = Vec::new();
    let mut saw_lagged = false;
    loop {
        match events.try_recv() {
            Ok(next_id) => drained.push(next_id),
            Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {
                saw_lagged = true;
            }
            Err(tokio::sync::broadcast::error::TryRecvError::Empty) => break,
            Err(tokio::sync::broadcast::error::TryRecvError::Closed) => {
                return DrainOutcome::Closed;
            }
        }
    }
    DrainOutcome::Continue {
        only_tail: !saw_lagged && should_use_tail_only(first, &drained, has_live_stream),
    }
}

/// Retry only the mounted run's serialized reader. Closing the run drops
/// the receiver, so a stale control cannot refresh a replacement session.
#[derive(Clone)]
pub(super) struct SessionReload {
    reader: tokio::sync::mpsc::Sender<bool>,
    pub reading: Signal<bool>,
}

impl SessionReload {
    pub(super) fn mount() -> (Self, tokio::sync::mpsc::Receiver<bool>) {
        let (reader, inbox) = tokio::sync::mpsc::channel(1);
        let reload = Self {
            reader,
            reading: signal(false),
        };
        provide_context(reload.clone());
        (reload, inbox)
    }

    pub fn enqueue_refresh(&self) -> bool {
        self.reader.try_send(false).is_ok()
    }
}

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
    #[cfg(test)]
    let test_override = use_context::<TestTranscriptOverride>();
    #[cfg(test)]
    let transcript = test_override.map_or_else(|| signal(bridge.worker_cached(&key)), |o| o.0);
    #[cfg(not(test))]
    let transcript = signal(bridge.worker_cached(&key));
    let live_warning = signal(None::<String>);
    let (reload, mut rx) = SessionReload::mount();
    let SessionReload {
        reader: tx,
        reading,
    } = reload;
    let (stop, mut stopped) = tokio::sync::oneshot::channel::<()>();
    cleanup(move || {
        let _ = stop.send(());
    });
    let skip_network = {
        #[cfg(test)]
        {
            test_override.is_some()
        }
        #[cfg(not(test))]
        {
            false
        }
    };
    if skip_network {
        // Test harness drives `transcript` signal directly through `Transcript::apply`.
    } else if bridge.is_embedded_capture() && run.session_id == "r28-run" {
        let (s, page, tail) = super::fixture::worker_with_tail();
        session.set(s);
        transcript.update(|t| t.apply(page, tail, false));
    } else {
        let _job = spawn(async move {
            let mut before = None;
            let mut only_tail = false;
            let mut cid = key.expected.clone();
            let mut last_owner: Option<(u64, String)> = None;
            // Only the initial read and user-initiated reloads replace the
            // refresh affordance. A background resync must not steal focus.
            let _ = reading.try_set(true);
            loop {
                let (ready, connected, reconnecting, owner) = bridge.worker_connection_state(&key);
                match worker_loop_gate(ready, connected, reconnecting, &owner) {
                    gate @ (WorkerLoopGate::WaitCleared | WorkerLoopGate::FailCleared) => {
                        let mut cleared = Transcript::default();
                        if gate == WorkerLoopGate::FailCleared {
                            cleared.read.head = crate::state::reads::Read::Failed;
                        }
                        cid = key.expected.clone();
                        before = None;
                        // Re-entry below always resets the tail before using it.
                        last_owner = None;
                        let _ = session.try_set(Value::Null);
                        let _ = live_warning.try_set(None);
                        if !transcript.try_set(cleared) {
                            return;
                        }
                    }
                    WorkerLoopGate::Proceed => {
                        let mut next = match transcript.try_get() {
                            Some(t) => t,
                            None => return,
                        };
                        if last_owner.as_ref() != Some(&owner) {
                            next = bridge.worker_cached(&key);
                            cid = key.expected.clone();
                            only_tail = false;
                            before = None;
                            let _ = session.try_set(Value::Null);
                            let _ = live_warning.try_set(None);
                            last_owner = Some(owner.clone());
                        }
                        if next.rows.is_empty() && next.live.is_none() {
                            let cached = bridge.worker_cached(&key);
                            if !cached.rows.is_empty() || cached.live.is_some() {
                                next = cached;
                            }
                        }
                        // Fast incremental tail-only refresh once session identity is verified:
                        // avoids calling `project.bot.getSession` on every tool/stream delta.
                        let fast_tail_cid = (only_tail
                            && before.is_none()
                            && session.try_get().is_some_and(|s| !s.is_null()))
                        .then(|| cid.clone())
                        .flatten();
                        if next.read.failed() {
                            next.read.head = crate::state::reads::Read::Idle;
                            next.read.older = crate::state::reads::Read::Idle;
                            if !transcript.try_set(next.clone()) {
                                return;
                            }
                        }
                        if let Some(verified_cid) = fast_tail_cid {
                            let tail_res = tokio::select! {
                                _ = &mut stopped => return,
                                v = bridge.worker_tail_only(key.clone(), verified_cid) => v,
                            };
                            let (_, now_connected, _, now_owner) =
                                bridge.worker_connection_state(&key);
                            if !can_commit_worker_response(now_connected, &owner, &now_owner) {
                                only_tail = false;
                                before = None;
                                continue;
                            }
                            match tail_res {
                                Ok(tail) => {
                                    let finished = tail["isStreaming"] != true;
                                    let preserve = tail.is_null() && next.live.is_some();
                                    next.apply(Value::Null, tail, preserve);
                                    if !next.rows.is_empty() || next.live.is_some() {
                                        let _ = live_warning.try_set(None);
                                    }
                                    if finished {
                                        if !transcript.try_set(next) {
                                            return;
                                        }
                                        only_tail = false;
                                        continue;
                                    }
                                }
                                Err(_) => {
                                    // Fall back once to full `worker_window` verification instead
                                    // of silently swallowing a tail failure or identity mismatch.
                                    only_tail = false;
                                    before = None;
                                    continue;
                                }
                            }
                        } else {
                            let result = tokio::select! {
                                _ = &mut stopped => return,
                                v = bridge.worker_window(key.clone(), before.clone(), only_tail) => v,
                            };
                            let (_, now_connected, _, now_owner) =
                                bridge.worker_connection_state(&key);
                            if !can_commit_worker_response(now_connected, &owner, &now_owner) {
                                only_tail = false;
                                before = None;
                                continue;
                            }
                            match result {
                                Ok((s, page, tail, warn)) => {
                                    cid = serde_json::from_value::<
                                        peer_contract::responses::WorkerSessionView,
                                    >(s.clone())
                                    .ok()
                                    .and_then(|w| key.verified_session(&w));
                                    if !session.try_set(s) {
                                        return;
                                    }
                                    let finished =
                                        only_tail && warn.is_none() && tail["isStreaming"] != true;
                                    let preserve =
                                        tail.is_null() && warn.is_some() && next.live.is_some();
                                    next.apply(page, tail, before.is_some() || preserve);
                                    if !only_tail && warn.is_none() {
                                        next.read = crate::state::reads::Window::ready()
                                    }
                                    if warn.is_none() {
                                        bridge.cache_worker(&key, &owner.1, &next)
                                    }
                                    let has_content = !next.rows.is_empty() || next.live.is_some();
                                    // Stale-while-revalidate: once any message/stream content is visible,
                                    // suppress & auto-clear top warning banners to eliminate vertical jitter.
                                    let _ =
                                        live_warning.try_set(if has_content { None } else { warn });
                                    if finished {
                                        if !transcript.try_set(next) {
                                            return;
                                        }
                                        only_tail = false;
                                        continue;
                                    }
                                }
                                Err(_) => {
                                    if before.is_some() {
                                        next.read.older = crate::state::reads::Read::Failed
                                    } else {
                                        next.read.head = crate::state::reads::Read::Failed
                                    }
                                    if next.rows.is_empty() && next.live.is_none() {
                                        let _ = session.try_set(Value::Null);
                                        let _ = live_warning.try_set(None);
                                    } else {
                                        // Keep already-loaded history cleanly visible without flashing banners.
                                        let _ = live_warning.try_set(None);
                                    }
                                }
                            }
                        }
                        if !transcript.try_set(next) {
                            return;
                        }
                        before = None;
                    }
                }
                if reading.try_get() == Some(true) {
                    reading.try_set(false);
                }
                loop {
                    tokio::select! {
                    _=&mut stopped=>return,
                    cmd = rx.recv() => match cmd {
                        Some(older) => {
                            only_tail = false;
                            if older {
                                before = transcript.try_get().and_then(|v| v.cursor);
                                if before.is_none() { continue; }
                            } else if !reading.try_set(true) {
                                return;
                            }
                            break;
                        }
                        None => return,
                    },
                    // Retain the 3s fallback while connected and active until Core proves
                    // four-engine terminal/lifecycle stream event completeness (R2).
                    _=nsh_core::element::timer(std::time::Duration::from_secs(3)), if bridge.snapshot().connected && session.try_get().is_some_and(|s|matches!(s["status"].as_str(),Some("running"|"executing"|"starting"|"queued")))=>{only_tail=false;break},
                    event=events.recv()=>match event{
                    Ok(id) if !id.is_empty()&&Some(&id)!=cid.as_ref()=>continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed)=>return,
                    other=>{
                        // Coalesce burst stream notifications while explicitly detecting
                        // TryRecvError::Lagged / Closed and never dropping full-resync `""`.
                        let has_live = transcript.try_get().is_some_and(|t| t.live.is_some());
                        match drain_coalesced_updates(&other, &mut events, has_live) {
                            DrainOutcome::Closed => return,
                            DrainOutcome::Continue { only_tail: tail } => {
                                only_tail = tail;
                                break;
                            }
                        }
                    }
                    }
                    }
                }
            }
        });
    }
    let spec_ctx = DispatchSpecContext {
        number: detail.number,
        spec_markdown: detail.spec_markdown.clone(),
        goal: detail.goal.clone(),
        done_means: detail.done_means.join("\n"),
        delivery_contract: if run.is_read_only {
            Some("research_report".into())
        } else {
            None
        },
        title: detail.title.clone(),
    };
    let label = use_context::<WorkerLabel>().expect("worker label").0;
    let brand = (run.executor_kind.clone(), run.manifest_id.clone());
    let host = std::rc::Rc::new(super::timeline::Host::new(detail));
    let title = detail.title.clone();
    let turns = computed(move || {
        let mut turns = transcript.with(Transcript::turns);
        if transcript.with(|t| t.read.confirmed && t.rows.is_empty())
            && session.with(|s| !s.is_null())
        {
            let brief = session.with(|s| {
                s["title"]
                    .as_str()
                    .filter(|t| !t.is_empty())
                    .unwrap_or(&title)
                    .to_owned()
            });
            turns.insert(
                0,
                Arc::new(serde_json::json!({"role":"user","senderKind":"task_brief","id":"dispatch","content":brief})),
            );
        }
        turns
    });
    let quote = super::matter_composer::worker_key(
        &detail.workspace_id,
        super::matter_composer::key(detail, Some(run)),
    );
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
    let retry_warn = tx.clone();
    #[cfg(test)]
    if let Some(probe) = use_context::<WorkerMountProbe>() {
        probe
            .scroll_view_mounts
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    let feed = list(
        move || turns.with(|t| t.len()),
        move |pos: Position| {
            provide_context(inspector);
            provide_context(QuoteKey(quote.clone()));
            provide_context(spec_ctx.clone());
            let host = host.clone();
            let brand = brand.clone();
            let row = computed(move || turns.with(|t| t.get(pos.index()).cloned()));
            crate::ui::composer::aligned_with_dock(super::worker_transcript::row_reactive(
                theme, strings, row, label, epoch, &brand, host,
            ))
            .py(px(5.))
        },
    )
    .key_at(move |i| {
        turns.with(|t| {
            t.get(i)
                .map(|v| stable_turn_key(v, i))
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

    let live_fields = use_context::<crate::ui::runtime_fields::RuntimeFields>();
    let phase = computed(move || {
        transcript
            .with(|t| {
                crate::ui::first_read::Phase::from_window(&t.read, !turns.with(Vec::is_empty))
            })
            .for_selection(live_fields)
    });
    let alpha = crate::ui::motion::first_content(phase);
    let feedback = crate::ui::first_read::feedback(
        theme,
        strings.locale.is_zh(),
        phase,
        0.,
        "worker-history-retry",
        move || {
            let older =
                transcript.with_untracked(|t| t.read.older == crate::state::reads::Read::Failed);
            let _ = retry.try_send(older);
        },
    );
    view()
        .flex_1()
        .min_h_0()
        .relative()
        .child(dynamic(move || {
            let has_visible = turns.with(|t| !t.is_empty());
            if has_visible {
                return view();
            }
            let retry_warn = retry_warn.clone();
            live_warning.get().map_or_else(view, |_warn| {
                let zh = strings.locale.is_zh();
                let p = theme.get().palette();
                crate::ui::composer::aligned_with_dock(
                    view()
                        .w_full()
                        .px(px(10.))
                        .py(px(5.))
                        .rounded(px(crate::ui::theme::RADIUS_CHIP))
                        .bg(p.state_warn_soft)
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            text(if zh {
                                "正在同步执行记录…"
                            } else {
                                "Syncing execution history…"
                            })
                            .text_size(px(11.5))
                            .text_color(p.graphite_base),
                        )
                        .child(crate::ui::controls::ghost_button(
                            theme,
                            if zh { "重试" } else { "Retry" },
                            Some(Icon::Refresh),
                            move || {
                                let _ = retry_warn.try_send(false);
                            },
                        )),
                )
                .test_id("worker-live-warning")
                .py(px(6.))
            })
        }))
        .child(feed.flex_1().min_h_0().w_full().bind_opacity(&alpha))
        .child(feedback)
        .child(dynamic(move || {
            if away.get() {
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

#[derive(Clone, Copy)]
pub(super) struct WorkerLabel(pub Signal<String>);

pub(super) fn identity_labels(
    run: &MatterRunItem,
    key: &RunKey,
    session: &Value,
    strings: UiStrings,
) -> (String, String) {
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
    let header = [Some(brand), model]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    // History identifies the effort actually admitted, even after a future choice.
    let transcript = if let Some(v) = effort {
        format!("{} · {}", header, strings.effort_display_label(&v))
    } else {
        header.clone()
    };
    (header, transcript)
}

#[cfg(test)]
pub(super) fn identity(
    run: &MatterRunItem,
    key: &RunKey,
    session: &Value,
    strings: UiStrings,
) -> String {
    identity_labels(run, key, session, strings).1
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
        identity_labels(&run, &key, &s, strings).0,
        "Peer Core · gpt-6.3-astra"
    );
    assert_eq!(
        identity(&run, &key, &s, strings),
        "Peer Core · gpt-6.3-astra · 高"
    );
    s["followUpEpoch"] = serde_json::json!(3);
    assert_eq!(identity(&run, &key, &s, strings), "Peer Core");
}

#[test]
fn history_error_exposes_only_scoped_reload_on_first_render() {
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
        // Unconnected RuntimeBridge immediately returns `Err("尚未连接")` once shell is ready!
        let bridge = RuntimeBridge::new_isolated();
        bridge.update_snapshot(|s| s.ready = true);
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
    app.wait_for("暂时无法读取会话").unwrap();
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
    app.wait_for_gone("尚未连接", std::time::Duration::from_millis(100))
        .unwrap();
}

#[cfg(test)]
mod first_read_tests;
