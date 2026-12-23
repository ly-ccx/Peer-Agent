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
                    Ok((s, page, tail)) => {
                        cid = key.verified(&s);
                        if !session.try_set(s) {
                            return;
                        }
                        let finished = only_tail && tail["isStreaming"] != true;
                        next.apply(page, tail, before.is_some());
                        if finished {
                            if !transcript.try_set(next) {
                                return;
                            }
                            only_tail = false;
                            continue;
                        }
                    }
                    Err(e) => {
                        next.error = Some(e.into());
                        let _ = session.try_set(Value::Null);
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
    view()
        .flex_1()
        .min_h_0()
        .relative()
        .child(feed.flex_1().min_h_0().w_full())
        .child(dynamic(move || {
            let retry = retry.clone();
            if transcript.with(|t| t.error.is_some()) {
                let zh = strings.locale.is_zh();
                let p = theme.get().palette();
                view()
                    .p(px(12.))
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
                    .child(crate::ui::controls::secondary_button(
                        theme,
                        if zh { "重试" } else { "Retry" },
                        Some(Icon::Refresh),
                        move || {
                            let _ = retry.try_send(false);
                        },
                    ))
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
    let verified = key.verified(session).is_some()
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
    let manifest = identity_field(&[&live["manifestId"], &live["runRuntimeKind"]], false);
    let kind = manifest.as_deref().unwrap_or(&run.executor_kind);
    let brand =
        super::worker_transcript::engine(kind, manifest.as_deref().or(run.manifest_id.as_deref()));
    let model =
        identity_field(&[&live["model"], &worker["modelId"]], false).or_else(|| run.model.clone());
    let effort = identity_field(
        &[
            &live["effort"],
            &live["reasoningEffort"],
            &worker["reasoningEffort"],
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
