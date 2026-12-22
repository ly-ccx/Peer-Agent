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
pub(super) fn live(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    ws: String,
    run: &MatterRunItem,
    session: Signal<Value>,
) -> View {
    let key = RunKey {
        ws,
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
        let (s, page) = super::fixture::worker();
        session.set(s);
        transcript.update(|t| t.apply(page, Value::Null, false));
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
    let model = run.model.clone().unwrap_or_default();
    let brand = (run.executor_kind.clone(), run.manifest_id.clone());
    let reading_width = (crate::ui::columns::current().window.get() * 0.64).clamp(740., 1080.);
    let epoch = run.follow_up_epoch;
    let list_ref = element_ref();
    let away = signal(false);
    let retry = tx.clone();
    let feed = list(
        move || transcript.with(|t| t.rows.len() + usize::from(t.live.is_some())),
        move |pos: Position| {
            let model = model.clone();
            let brand = brand.clone();
            let row = computed(move || transcript.with(|t| t.get(pos.index()).cloned()));
            view()
                .w_full()
                .items_center()
                .px(px(24.))
                .py(px(8.))
                .child(dynamic(move || {
                    row.get().map_or_else(view, |m| {
                        view().w_full().max_w(px(reading_width)).child(
                            super::worker_transcript::row(
                                theme, strings, &m, &model, epoch, &brand,
                            ),
                        )
                    })
                }))
        },
    )
    .key_at(move |i| {
        transcript.with(|t| {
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
            if let Some(error) = transcript.with(|t| t.error.clone()) {
                crate::ui::controls::secondary_button(
                    theme,
                    format!("{error} · 重试"),
                    Some(Icon::Refresh),
                    move || {
                        let _ = retry.try_send(false);
                    },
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
