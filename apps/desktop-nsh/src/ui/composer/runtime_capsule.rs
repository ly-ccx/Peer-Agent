//! Unified Engine + Model + Reasoning Effort capsule (`UnifiedRuntimeModelCapsule.tsx` 1:1).
//!
//! Strict invariants:
//! - ZERO hardcoded model lists or reasoning effort enums: every engine, model,
//!   and effort tier is read dynamically from `RuntimeCatalogState` hydrated by Peer Core;
//! - Resting state is a borderless neutral pill (`control_fill`) showing engine SVG
//!   (Peer Core uses Peer native mark), active model label, and effort short label;
//! - Expanded state opens a single unified popover (left engine list, right dynamic
//!   models, bottom borderless solid-fill segmented effort strip) and links to
//!   `OverlayAirspaceCoordinator` so inline WebViews suspend while open;
//! - Selecting immediately switches in place (`project.conversation.setRuntime`) with
//!   zero lock icons and zero conversation-splitting modal dialogs.

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{
    element::{AnyElement, View, overlay, scroll},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::{RuntimeBinding, RuntimeCatalogState, RuntimeEngineOption},
    ui::{
        airspace::{OVERLAY_RUNTIME_CAPSULE, OverlayAirspaceCoordinator},
        controls::{popover_card, segmented_control},
        i18n::UiStrings,
        icons::{PeerIconName, executor_brand_icon, peer_icon, runtime_brand_label},
        theme::{FONT_SIZE_META, FONT_SIZE_MICRO, FrostTheme, RADIUS_PILL, RADIUS_ROW},
    },
};

/// Resolves the resting capsule display tuple `(brand_kind, brand_manifest, model_label, effort_label)`.
pub fn resolve_capsule_summary(
    catalog: &RuntimeCatalogState,
    binding: Option<&RuntimeBinding>,
    strings: UiStrings,
) -> (String, Option<String>, String, String) {
    let engine = catalog.engine_for_binding(binding);
    let kind = binding
        .map(|b| b.kind.clone())
        .filter(|k| !k.trim().is_empty())
        .or_else(|| engine.map(|e| e.kind.clone()))
        .unwrap_or_else(|| "peer".to_owned());
    let manifest = binding
        .and_then(|b| b.acp_product_id.clone())
        .or_else(|| engine.and_then(|e| e.acp_product_id.clone()));

    let active_model_id = binding
        .and_then(|b| b.model.as_deref())
        .filter(|m| !m.trim().is_empty())
        .or_else(|| engine.and_then(|e| e.models.first().map(|m| m.id.as_str())));

    let model_label = active_model_id
        .and_then(|mid| {
            engine.and_then(|e| {
                e.models
                    .iter()
                    .find(|m| m.id == mid)
                    .map(|m| m.label.clone())
            })
        })
        .or_else(|| active_model_id.map(str::to_owned))
        .unwrap_or_else(|| {
            engine
                .map(|e| e.display_name.clone())
                .unwrap_or_else(|| runtime_brand_label(&kind))
        });

    let efforts = engine
        .map(|e| e.efforts_for_model(active_model_id))
        .unwrap_or_default();
    let effort_raw = binding
        .and_then(|b| b.effort.as_deref())
        .filter(|e| !e.trim().is_empty())
        .or_else(|| efforts.first().map(String::as_str))
        .unwrap_or("");
    let effort_label = if effort_raw.is_empty() {
        String::new()
    } else {
        strings.effort_display_label(effort_raw)
    };

    (kind, manifest, model_label, effort_label)
}

/// Renders the borderless resting runtime+model+effort trigger button and its
/// floating unified popover when open.
#[allow(clippy::too_many_arguments)]
pub fn unified_runtime_capsule_trigger(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    catalog: RuntimeCatalogState,
    binding: Option<RuntimeBinding>,
    popover_open: Signal<bool>,
    airspace: OverlayAirspaceCoordinator,
    compact: bool,
) -> View {
    let p = theme.get().palette();
    let dark = theme.get().is_dark();
    let (kind, manifest, model_label, effort_label) =
        resolve_capsule_summary(&catalog, binding.as_ref(), strings);
    let hover_bg = p.control_hover;
    let ring = p.focus_ring;
    let aria = if effort_label.is_empty() {
        model_label.clone()
    } else {
        format!("{model_label} · {effort_label}")
    };

    view()
        .h(px(30.0))
        .px(px(if compact { 8.0 } else { 10.0 }))
        .rounded(px(RADIUS_PILL))
        .bg(p.control_fill)
        .hover(move |s| s.bg(hover_bg))
        .focus_visible(move |s| {
            s.outline(px(2.0))
                .outline_offset(px(1.0))
                .outline_color(ring)
        })
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .min_w_0()
        .cursor_pointer()
        .on_press(move || {
            let next = !popover_open.get_untracked();
            popover_open.set(next);
            airspace.set_open(OVERLAY_RUNTIME_CAPSULE, next);
        })
        .label(aria)
        .child(executor_brand_icon(&kind, manifest.as_deref(), 14.0, dark))
        .child(
            text(model_label)
                .text_size(px(FONT_SIZE_META))
                .font_weight(FontWeight::MEDIUM)
                .truncate()
                .text_color(p.graphite_base),
        )
        .when(!effort_label.is_empty() && !compact, |r| {
            r.child(
                text(effort_label)
                    .text_size(px(FONT_SIZE_MICRO))
                    .whitespace_nowrap()
                    .text_color(p.graphite_soft),
            )
        })
        .child(peer_icon(
            if popover_open.get() {
                PeerIconName::ChevronUp
            } else {
                PeerIconName::ChevronDown
            },
            12.0,
            p.graphite_soft,
        ))
}

/// Renders the unified single floating popover (left engines, right dynamic models,
/// bottom borderless solid-fill reasoning-effort segmented control) anchored cleanly
/// above the bottom-right composer toolbar.
#[allow(clippy::too_many_arguments)]
pub fn unified_runtime_popover_overlay(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    catalog: RuntimeCatalogState,
    current_binding: Option<RuntimeBinding>,
    popover_open: Signal<bool>,
    airspace: OverlayAirspaceCoordinator,
    on_commit: Rc<dyn Fn(RuntimeBinding)>,
) -> AnyElement {
    let initial_engine_id = catalog
        .engine_for_binding(current_binding.as_ref())
        .map(|e| e.id.clone())
        .unwrap_or_else(|| "local:peer".to_owned());
    let browsing_engine_id = signal(initial_engine_id);

    let active_model_initial = current_binding
        .as_ref()
        .and_then(|b| b.model.clone())
        .unwrap_or_default();
    let active_effort_initial = current_binding
        .as_ref()
        .and_then(|b| b.effort.clone())
        .unwrap_or_default();

    let selected_effort_idx = signal(0usize);

    overlay()
        .w_full()
        .h_full()
        .child(view().absolute().inset_0().on_press(move || {
            popover_open.set(false);
            airspace.set_open(OVERLAY_RUNTIME_CAPSULE, false);
        }))
        .child(
            view()
                .absolute()
                .bottom(px(88.0))
                .right(px(36.0))
                .w(px(396.0))
                .child(dynamic(move || {
                    let p = theme.get().palette();
                    let dark = theme.get().is_dark();
                    let active_eid = browsing_engine_id.get();
                    let active_engine: Option<&RuntimeEngineOption> = catalog
                        .engines
                        .iter()
                        .find(|e| e.id == active_eid)
                        .or_else(|| catalog.engines.first());

                    let engines = &catalog.engines;
                    let mut left_col = view()
                        .w(px(142.0))
                        .p(px(8.0))
                        .bg(p.paper_sunken)
                        .flex_col()
                        .gap(px(3.0))
                        .child(
                            text(strings.runtime_engines_heading)
                                .px(px(8.0))
                                .py(px(4.0))
                                .text_size(px(FONT_SIZE_MICRO))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.graphite_fade),
                        );

                    for eng in engines {
                        let eid = eng.id.clone();
                        let selected = eid == active_eid;
                        let hover_bg = p.menu_item_hover;
                        left_col = left_col.child(
                            view()
                                .w_full()
                                .px(px(8.0))
                                .py(px(6.0))
                                .rounded(px(RADIUS_ROW))
                                .bg(if selected {
                                    p.paper_raised
                                } else {
                                    p.paper_sunken.opacity(0.0)
                                })
                                .hover(move |s| s.bg(hover_bg))
                                .flex_row()
                                .items_center()
                                .gap(px(7.0))
                                .cursor_pointer()
                                .on_press(move || browsing_engine_id.set(eid.clone()))
                                .label(eng.display_name.clone())
                                .child(executor_brand_icon(
                                    &eng.kind,
                                    eng.acp_product_id.as_deref(),
                                    14.0,
                                    dark,
                                ))
                                .child(
                                    text(eng.display_name.clone())
                                        .text_size(px(FONT_SIZE_META))
                                        .font_weight(if selected {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::NORMAL
                                        })
                                        .truncate()
                                        .flex_1()
                                        .text_color(p.graphite_base),
                                ),
                        );
                    }

                    let mut right_col = view()
                        .flex_1()
                        .min_w_0()
                        .p(px(8.0))
                        .flex_col()
                        .gap(px(3.0))
                        .child(
                            text(strings.runtime_models_heading)
                                .px(px(8.0))
                                .py(px(4.0))
                                .text_size(px(FONT_SIZE_MICRO))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.graphite_fade),
                        );

                    let mut dynamic_efforts: Vec<String> = Vec::new();
                    if let Some(eng) = active_engine {
                        dynamic_efforts = eng.efforts_for_model(
                            (!active_model_initial.is_empty())
                                .then_some(active_model_initial.as_str()),
                        );
                        if eng.models.is_empty() {
                            right_col = right_col.child(
                                text(strings.runtime_no_models)
                                    .px(px(8.0))
                                    .py(px(12.0))
                                    .text_size(px(FONT_SIZE_META))
                                    .text_color(p.graphite_mute),
                            );
                        } else {
                            for model in &eng.models {
                                let is_selected = model.id == active_model_initial;
                                let hover_bg = p.menu_item_hover;
                                let commit_cb = Rc::clone(&on_commit);
                                let next_binding = RuntimeBinding {
                                    kind: eng.kind.clone(),
                                    instance_id: eng.instance_id.clone(),
                                    model: Some(model.id.clone()),
                                    effort: model
                                        .default_effort
                                        .clone()
                                        .or_else(|| eng.supported_efforts.first().cloned()),
                                    acp_product_id: eng.acp_product_id.clone(),
                                };
                                right_col = right_col.child(
                                    view()
                                        .w_full()
                                        .px(px(8.0))
                                        .py(px(7.0))
                                        .rounded(px(RADIUS_ROW))
                                        .bg(if is_selected {
                                            p.control_fill
                                        } else {
                                            p.paper_raised.opacity(0.0)
                                        })
                                        .hover(move |s| s.bg(hover_bg))
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(6.0))
                                        .cursor_pointer()
                                        .on_press(move || {
                                            commit_cb(next_binding.clone());
                                            popover_open.set(false);
                                            airspace.set_open(OVERLAY_RUNTIME_CAPSULE, false);
                                        })
                                        .label(model.label.clone())
                                        .child(
                                            view()
                                                .flex_col()
                                                .min_w_0()
                                                .flex_1()
                                                .child(
                                                    text(model.label.clone())
                                                        .text_size(px(FONT_SIZE_META))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .truncate()
                                                        .text_color(p.graphite_base),
                                                )
                                                .when_some(
                                                    model.provider_label.clone(),
                                                    |c, prov| {
                                                        c.child(
                                                            text(prov)
                                                                .text_size(px(FONT_SIZE_MICRO))
                                                                .text_color(p.graphite_mute),
                                                        )
                                                    },
                                                ),
                                        )
                                        .when(is_selected, |r| {
                                            r.child(peer_icon(
                                                PeerIconName::Check,
                                                13.0,
                                                p.graphite_base,
                                            ))
                                        }),
                                );
                            }
                        }
                    }

                    // Sync initial effort segment index cleanly without hardcoding effort levels
                    if let Some(pos) = dynamic_efforts
                        .iter()
                        .position(|e| e == &active_effort_initial)
                        && selected_effort_idx.get_untracked() != pos
                    {
                        selected_effort_idx.set(pos);
                    }

                    let effort_bar = if let Some(eng) = active_engine
                        && !dynamic_efforts.is_empty()
                    {
                        let opts: Vec<(usize, String)> = dynamic_efforts
                            .iter()
                            .enumerate()
                            .map(|(i, raw)| (i, strings.effort_display_label(raw)))
                            .collect();
                        let eng_clone = eng.clone();
                        let model_cur = active_model_initial.clone();
                        let efforts_clone = dynamic_efforts.clone();
                        let commit_effort = Rc::clone(&on_commit);

                        // Render borderless solid-fill segmented effort control
                        let mut strip = view()
                            .w_full()
                            .px(px(12.0))
                            .py(px(10.0))
                            .bg(p.paper_sunken)
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .child(
                                text(strings.runtime_effort_heading)
                                    .text_size(px(FONT_SIZE_MICRO))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.graphite_soft),
                            );

                        let effort_seg = segmented_control(theme, selected_effort_idx, opts);
                        strip = strip.child(
                            view()
                                .on_press(move || {
                                    let idx = selected_effort_idx.get_untracked();
                                    if let Some(eff) = efforts_clone.get(idx) {
                                        commit_effort(RuntimeBinding {
                                            kind: eng_clone.kind.clone(),
                                            instance_id: eng_clone.instance_id.clone(),
                                            model: (!model_cur.is_empty())
                                                .then_some(model_cur.clone())
                                                .or_else(|| {
                                                    eng_clone.models.first().map(|m| m.id.clone())
                                                }),
                                            effort: Some(eff.clone()),
                                            acp_product_id: eng_clone.acp_product_id.clone(),
                                        });
                                    }
                                })
                                .child(effort_seg),
                        );
                        strip
                    } else {
                        view()
                    };

                    popover_card(theme)
                        .w_full()
                        .flex_col()
                        .child(
                            view()
                                .w_full()
                                .max_h(px(230.0))
                                .flex_row()
                                .child(left_col)
                                .child(scroll().flex_1().child(right_col)),
                        )
                        .child(effort_bar)
                })),
        )
        .into_element()
}
