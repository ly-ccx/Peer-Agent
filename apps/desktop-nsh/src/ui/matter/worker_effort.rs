//! One future preference per verified worker. A click never writes the
//! current execution identity, the Bot binding, the roster or the draft.
use super::*;
use crate::{
    rpc::{RuntimeBinding, RuntimeCatalogState, worker_conversation::RunKey},
    state::RuntimeBridge,
    ui::{
        airspace::{OVERLAY_RUNTIME_CAPSULE, OverlayAirspaceCoordinator},
        composer::runtime_capsule::{
            effort_control, roster_summary, runtime_panel, unique_effort_segments,
        },
        controls::peer_pressable,
        icons::{PeerIconName, executor_brand_icon, peer_icon},
        motion::Presence,
        runtime_fields::RuntimeFields,
        surface_effects::{Panel, popover},
        theme::{CURVE_PILL, FONT_SIZE_META, FONT_SIZE_MICRO, RADIUS_PILL},
    },
};
use nsh_core::{
    element::{cleanup, element_ref},
    geometry::px,
};
use peer_contract::{
    responses::WorkerSessionView,
    worker_delivery::{SetWorkerEffortRequest, WorkerEffortView},
};
use serde_json::Value;
use std::{rc::Rc, sync::Arc};

#[derive(Clone, PartialEq)]
struct Options {
    fact: WorkerEffortView,
    kind: String,
    manifest: Option<String>,
    model: String,
    label: String,
    segments: Vec<(String, String)>,
}

fn projected(
    key: &RunKey,
    session: &Value,
    receipt: Option<WorkerEffortView>,
) -> Option<WorkerEffortView> {
    let view = serde_json::from_value::<WorkerSessionView>(session.clone()).ok()?;
    key.verified_session(&view)?;
    let mut fact = view.worker_effort?;
    if let Some(saved) = receipt.filter(|r| same_binding(&fact, r) && r.revision > fact.revision) {
        fact.revision = saved.revision;
        fact.next_effort = saved.next_effort;
    }
    Some(fact)
}

fn same_binding(a: &WorkerEffortView, b: &WorkerEffortView) -> bool {
    a.key == b.key && a.instance_id == b.instance_id && a.model_id == b.model_id
}

fn options(catalog: &RuntimeCatalogState, fact: WorkerEffortView, strings: UiStrings) -> Options {
    let engine = catalog.roster_engine(&fact.instance_id);
    let mut segments = Vec::new();
    if let Some(e) = engine.filter(|e| e.admitted) {
        // Never infer a Worker's choices from the first or default sibling model.
        let mut found = e.models.iter().filter(|m| m.matches_key(&fact.model_id));
        let model = found.next();
        let raw = if let Some(m) = model
            && found.next().is_none()
        {
            &m.supported_efforts
        } else if e.models.is_empty() && !e.kind.eq_ignore_ascii_case("peer") {
            &e.supported_efforts
        } else {
            &[] as &[String]
        };
        segments = unique_effort_segments(raw, strings);
    }
    let binding = RuntimeBinding {
        kind: engine.map_or("acp", |e| e.kind.as_str()).to_owned(),
        instance_id: Some(fact.instance_id.clone()),
        acp_product_id: None,
        model: Some(fact.model_id.clone()),
        effort: fact
            .next_effort
            .clone()
            .or_else(|| fact.current_effort.clone()),
        fast_mode: None,
    };
    let (kind, manifest, model, mut label) = roster_summary(catalog, Some(&binding), strings);
    if label.is_empty() && !segments.is_empty() {
        label = strings.effort_display_label("")
    }
    if fact.next_effort.is_some() && fact.next_effort != fact.current_effort {
        label = if strings.locale.is_zh() {
            format!("下轮 {label}")
        } else {
            format!("Next · {label}")
        };
    }
    Options {
        fact,
        kind,
        manifest,
        model,
        label,
        segments,
    }
}

type Save = Rc<
    dyn Fn(
        SetWorkerEffortRequest,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<WorkerEffortView, String>>>,
    >,
>;

#[derive(Clone, Copy)]
pub(super) struct Availability {
    pub visible: Memo<bool>,
    pub editable: Memo<bool>,
    pub saving: Signal<bool>,
}

pub(super) fn picker(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    key: RunKey,
    session: Signal<Value>,
    state: Availability,
    bridge: Arc<RuntimeBridge>,
) -> View {
    let catalog = use_context::<RuntimeFields>()
        .map(|f| f.catalog)
        .unwrap_or_else(|| signal(bridge.snapshot().runtime_catalog));
    let save: Save = Rc::new(move |req| {
        let bridge = bridge.clone();
        Box::pin(async move { bridge.set_worker_effort(req).await })
    });
    render(theme, strings, key, session, state, catalog, save)
}

fn render(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    key: RunKey,
    session: Signal<Value>,
    state: Availability,
    catalog: Signal<RuntimeCatalogState>,
    save: Save,
) -> View {
    let zh = strings.locale.is_zh();
    let receipt = signal(None::<WorkerEffortView>);
    let pending = state.saving;
    let composer = Owner::current();
    let enabled = computed(move || state.visible.get() && state.editable.get());
    let failed = signal(false);
    let open = signal(false);
    let anchor = signal(element_ref());
    let airspace = use_context::<OverlayAirspaceCoordinator>().unwrap_or_default();
    let identity = key.clone();
    let source = computed(move || session.with(|s| projected(&identity, s, receipt.get())));
    let info = computed(move || {
        source
            .get()
            .map(|f| catalog.with(|c| options(c, f, strings)))
    });
    let offered = signal(None::<Options>);
    let presence = Presence::popover(move || open.get());
    let close = move || {
        open.set(false);
        airspace.set_open(OVERLAY_RUNTIME_CAPSULE, false);
    };
    cleanup(move || {
        if open.try_get() == Some(true) {
            airspace.set_open(OVERLAY_RUNTIME_CAPSULE, false)
        }
    });
    effect(move || {
        if open.get() && (!enabled.get() || offered.get() != info.get()) {
            close()
        }
    });
    let fallback = use_context::<super::worker_stream::WorkerLabel>();
    let trigger = dynamic(move || {
        if !state.visible.get() {
            return view();
        }
        let Some(o) = info.get() else {
            return view().min_w_0().when_some(fallback, |v, f| {
                v.child(super::worker_transcript::identity_view(theme, f.0))
            });
        };
        let can_switch = o.segments.len() > 1;
        let button = if can_switch {
            peer_pressable(theme, strings.runtime_effort_heading, move || {
                if pending.get_untracked() || !enabled.get_untracked() {
                    return;
                }
                if open.get_untracked() {
                    close();
                    return;
                }
                failed.set(false);
                offered.set(info.get_untracked());
                anchor.get_untracked().focus_back_origin();
                open.set(true);
                airspace.set_open(OVERLAY_RUNTIME_CAPSULE, true);
            })
            .element_ref(&anchor.get_untracked())
            .test_id("worker-effort-trigger")
            .disabled(move || pending.get() || !enabled.get())
            .h(px(30.))
            .px(px(9.))
            .rounded(px(RADIUS_PILL))
            .border_curve(CURVE_PILL)
            .bg(move || {
                let p = theme.get().palette();
                if open.get() {
                    p.control_active
                } else {
                    p.control_fill
                }
            })
        } else {
            view().test_id("worker-effort-readonly")
        };
        let lbl = o.label;
        let model = o.model;
        button
            .min_w_0()
            .max_w(px(235.))
            .flex_row()
            .items_center()
            .gap(px(5.))
            .label(format!(
                "{} · {} · {}",
                strings.runtime_effort_heading, model, lbl
            ))
            .child(executor_brand_icon(
                &o.kind,
                o.manifest.as_deref(),
                14.,
                theme.get().is_dark(),
            ))
            .child(
                text(model)
                    .text_size(px(FONT_SIZE_META))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || theme.get().palette().graphite_base)
                    .truncate(),
            )
            .child(
                text(move || {
                    if pending.get() {
                        return if zh {
                            "保存中…".into()
                        } else {
                            "Saving…".into()
                        };
                    }
                    if failed.get() {
                        return if zh {
                            "未确认，重试".into()
                        } else {
                            "Retry save".into()
                        };
                    }
                    if lbl.is_empty() {
                        String::new()
                    } else {
                        format!("· {lbl}")
                    }
                })
                .text_size(px(FONT_SIZE_MICRO))
                .whitespace_nowrap()
                .text_color(move || theme.get().palette().graphite_soft),
            )
            .when(can_switch, |v| {
                v.child(peer_icon(
                    PeerIconName::ChevronDown,
                    12.,
                    theme.get().palette().graphite_soft,
                ))
            })
    });
    let menu = dynamic(move || {
        if !presence.mounted.get() {
            return view();
        }
        // A quick reopen during the exit animation must replace the menu's captured revision.
        let Some(choice) = offered.get() else {
            return view();
        };
        let width = if zh && choice.segments.len() <= 4 {
            186.
        } else {
            260.
        };
        let key = key.clone();
        let save = save.clone();
        view().child(runtime_panel(
            presence,
            anchor,
            open,
            airspace,
            strings.runtime_effort_heading,
            (width, 78.),
            move |popup, _, _| {
                let fact = choice.fact;
                let active = fact.next_effort.as_ref().or(fact.current_effort.as_ref());
                let selected = signal(
                    choice
                        .segments
                        .iter()
                        .position(|(wire, _)| Some(wire) == active)
                        .unwrap_or(usize::MAX),
                );
                let commit = Rc::new(move |effort: String| {
                    if !open.get_untracked()
                        || !enabled.get_untracked()
                        || pending.get_untracked()
                        || source.get_untracked().as_ref() != Some(&fact)
                    {
                        return;
                    }
                    close();
                    anchor.get_untracked().focus_back(popup);
                    if fact.next_effort.as_ref().or(fact.current_effort.as_ref()) == Some(&effort) {
                        return;
                    }
                    pending.set(true);
                    let req = SetWorkerEffortRequest {
                        workspace_id: key.ws.clone(),
                        session_id: key.session.clone(),
                        follow_up_epoch: key.epoch,
                        expected_key: fact.key.clone(),
                        expected_revision: fact.revision,
                        effort: effort.clone(),
                    };
                    let future = save(req);
                    let expected = fact.clone();
                    let submit = async move {
                        let result = future.await;
                        if !pending.try_set(false) {
                            return;
                        }
                        if source
                            .get_untracked()
                            .as_ref()
                            .is_none_or(|f| !same_binding(f, &expected))
                        {
                            return;
                        }
                        match result {
                            Ok(saved)
                                if same_binding(&expected, &saved)
                                    && saved.revision == expected.revision.saturating_add(1)
                                    && saved.next_effort.as_ref() == Some(&effort) =>
                            {
                                receipt.set(Some(saved));
                                failed.set(false)
                            }
                            _ => failed.set(true),
                        }
                    };
                    // Closing the popover disposes its owner before a slow
                    // receipt arrives. Keep the save with this editor only.
                    let _job = composer.run(|| spawn(submit));
                });
                popover(theme, Panel::Composer)
                    .test_id("worker-effort-menu")
                    .element_ref(&popup)
                    .p(px(10.))
                    .gap(px(8.))
                    .flex_col()
                    .child(
                        text(format!(
                            "{} · {}",
                            strings.runtime_effort_heading,
                            if zh { "下轮生效" } else { "Next turn" }
                        ))
                        .text_color(move || theme.get().palette().graphite_soft)
                        .text_size(px(FONT_SIZE_META)),
                    )
                    .child(effort_control(theme, selected, &choice.segments, commit))
            },
        ))
    });
    view()
        .min_w_0()
        .flex_row()
        .items_center()
        .child(trigger)
        .child(menu)
}

#[cfg(test)]
mod tests;
