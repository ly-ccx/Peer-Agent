//! Unified Engine + Model + Reasoning Effort capsule (`UnifiedRuntimeModelCapsule.tsx` 1:1).
//!
//! Strict invariants:
//! - ZERO hardcoded model lists or reasoning effort enums: every engine, model,
//!   and effort tier is read dynamically from `RuntimeCatalogState` hydrated by Peer Core;
//! - Resting state is a borderless neutral pill (`control_fill`) showing engine SVG
//!   (Peer Core uses Peer native mark), active model label, and effort short label;
//! - Expanded state opens a single unified popover (left engine list, right dynamic
//!   models, bottom borderless segmented effort strip) and links to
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
    rpc::{
        RuntimeBinding, RuntimeCatalogState, RuntimeEngineOption, looks_like_uuid,
        normalize_and_dedup_efforts,
    },
    ui::{
        airspace::{OVERLAY_RUNTIME_CAPSULE, OverlayAirspaceCoordinator},
        controls::segmented_with_palette,
        i18n::UiStrings,
        icons::{
            PeerIconName, executor_brand_icon, llm_provider_brand_icon, peer_icon,
            runtime_brand_label,
        },
        surface_effects::{Panel, popover},
        theme::{FONT_SIZE_META, FONT_SIZE_MICRO, FrostTheme, RADIUS_PILL, RADIUS_ROW},
    },
};

/// Deduplicates normalized effort tokens by both semantic bucket AND rendered localized label,
/// returning `(wire_token, localized_label)` pairs with guaranteed zero duplicate labels.
pub fn unique_effort_segments(raw_efforts: &[String], strings: UiStrings) -> Vec<(String, String)> {
    let normalized = normalize_and_dedup_efforts(raw_efforts);
    let mut out: Vec<(String, String)> = Vec::with_capacity(normalized.len());
    let mut seen_labels: std::collections::HashSet<String> = std::collections::HashSet::new();
    for wire in normalized {
        let label = strings.effort_display_label(&wire);
        if label.trim().is_empty() {
            continue;
        }
        if seen_labels.insert(label.clone()) {
            out.push((wire, label));
        }
    }
    out
}

/// Resolves the resting capsule display tuple `(brand_kind, brand_manifest, model_label, effort_label)`.
/// Strictly NEVER returns a raw UUID as `model_label`.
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
        .or_else(|| {
            engine.and_then(|e| {
                e.models
                    .iter()
                    .find(|m| m.is_default)
                    .or_else(|| e.models.first())
                    .map(|m| m.id.as_str())
            })
        });

    let model_label = engine
        .and_then(|e| e.display_model_label(active_model_id))
        .or_else(|| {
            active_model_id
                .filter(|mid| !looks_like_uuid(mid))
                .map(str::to_owned)
        })
        .unwrap_or_else(|| {
            engine
                .map(|e| e.display_name.clone())
                .unwrap_or_else(|| runtime_brand_label(&kind))
        });

    let raw_efforts = engine
        .map(|e| e.efforts_for_model(active_model_id))
        .unwrap_or_default();
    let effort_segments = unique_effort_segments(&raw_efforts, strings);
    let effort_raw = binding
        .and_then(|b| b.effort.as_deref())
        .filter(|e| !e.trim().is_empty())
        .or_else(|| effort_segments.first().map(|(wire, _)| wire.as_str()))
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
/// bottom borderless reasoning-effort segmented control) anchored cleanly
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
        .unwrap_or_else(|| "peer".to_owned());
    let browsing_engine_id = signal(initial_engine_id);

    let active_model_initial = current_binding
        .as_ref()
        .and_then(|b| b.model.clone())
        .unwrap_or_default();
    let active_effort_initial = current_binding
        .as_ref()
        .and_then(|b| b.effort.clone())
        .unwrap_or_default();
    let active_model_sig = signal(active_model_initial);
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
                .w(px(452.0))
                .child(dynamic(move || {
                    let p = crate::ui::surface_effects::panel_palette(
                        theme.get(),
                        crate::ui::surface_effects::Panel::Composer,
                    );
                    let dark = theme.get().is_dark();
                    let active_eid = browsing_engine_id.get();
                    let active_engine: Option<&RuntimeEngineOption> = catalog
                        .engines
                        .iter()
                        .find(|e| e.id == active_eid)
                        .or_else(|| catalog.engines.first());

                    let engines = &catalog.engines;
                    let mut left_col = view()
                        .w(px(146.0))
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
                        let default_mid = eng
                            .models
                            .iter()
                            .find(|m| m.is_default)
                            .or_else(|| eng.models.first())
                            .map(|m| m.id.clone())
                            .unwrap_or_default();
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
                                .on_press(move || {
                                    browsing_engine_id.set(eid.clone());
                                    if !default_mid.is_empty() {
                                        active_model_sig.set(default_mid.clone());
                                    }
                                    selected_effort_idx.set(0);
                                })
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

                    let current_model_id = active_model_sig.get();
                    let effective_model_for_engine: Option<String> =
                        active_engine.and_then(|eng| {
                            eng.models
                                .iter()
                                .find(|m| m.matches_key(&current_model_id))
                                .or_else(|| eng.models.iter().find(|m| m.is_default))
                                .or_else(|| eng.models.first())
                                .map(|m| m.id.clone())
                        });

                    let mut effort_segments: Vec<(String, String)> = Vec::new();
                    if let Some(eng) = active_engine {
                        let raw_efforts =
                            eng.efforts_for_model(effective_model_for_engine.as_deref());
                        effort_segments = unique_effort_segments(&raw_efforts, strings);

                        if eng.models.is_empty() {
                            right_col = right_col.child(
                                text(strings.runtime_no_models)
                                    .px(px(8.0))
                                    .py(px(12.0))
                                    .text_size(px(FONT_SIZE_META))
                                    .text_color(p.graphite_mute),
                            );
                        } else {
                            let is_peer = eng.kind.eq_ignore_ascii_case("peer");
                            for model in &eng.models {
                                let is_selected = effective_model_for_engine.as_deref()
                                    == Some(model.id.as_str());
                                let hover_bg = p.menu_item_hover;
                                let commit_cb = Rc::clone(&on_commit);
                                let model_id_click = model.id.clone();
                                let safe_label = if looks_like_uuid(&model.label) {
                                    model
                                        .model_slug
                                        .clone()
                                        .or_else(|| model.provider_label.clone())
                                        .unwrap_or_else(|| eng.display_name.clone())
                                } else {
                                    model.label.clone()
                                };
                                let model_efforts =
                                    unique_effort_segments(&model.supported_efforts, strings);
                                let chosen_effort = model.default_effort.clone().or_else(|| {
                                    model_efforts.first().map(|(wire, _)| wire.clone())
                                });
                                let next_binding = RuntimeBinding {
                                    kind: eng.kind.clone(),
                                    instance_id: eng.instance_id.clone(),
                                    model: Some(model.id.clone()),
                                    effort: chosen_effort,
                                    acp_product_id: eng.acp_product_id.clone(),
                                }
                                .sanitized_for_rpc();

                                let subtitle_prov = model.provider_label.clone().filter(|prov| {
                                    !prov.is_empty() && !safe_label.contains(prov.as_str())
                                });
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
                                        .gap(px(7.0))
                                        .cursor_pointer()
                                        .on_press(move || {
                                            active_model_sig.set(model_id_click.clone());
                                            commit_cb(next_binding.clone());
                                            popover_open.set(false);
                                            airspace.set_open(OVERLAY_RUNTIME_CAPSULE, false);
                                        })
                                        .label(safe_label.clone())
                                        .when(is_peer, |r| {
                                            r.child(llm_provider_brand_icon(
                                                None,
                                                model.provider_label.as_deref(),
                                                None,
                                                None,
                                                model.model_slug.as_deref(),
                                                14.0,
                                                dark,
                                            ))
                                        })
                                        .child(
                                            view()
                                                .flex_col()
                                                .min_w_0()
                                                .flex_1()
                                                .child(
                                                    text(safe_label)
                                                        .text_size(px(FONT_SIZE_META))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .truncate()
                                                        .text_color(p.graphite_base),
                                                )
                                                .when_some(subtitle_prov, |c, prov| {
                                                    c.child(
                                                        text(prov)
                                                            .text_size(px(FONT_SIZE_MICRO))
                                                            .truncate()
                                                            .text_color(p.graphite_mute),
                                                    )
                                                }),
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

                    // Sync initial effort segment index cleanly across aliases (e.g. "auto" == "default").
                    let active_effort_label = if active_effort_initial.is_empty() {
                        String::new()
                    } else {
                        strings.effort_display_label(&active_effort_initial)
                    };
                    if let Some(pos) = effort_segments.iter().position(|(wire, lbl)| {
                        wire == &active_effort_initial
                            || (!active_effort_label.is_empty() && lbl == &active_effort_label)
                    }) && selected_effort_idx.get_untracked() != pos
                    {
                        selected_effort_idx.set(pos);
                    } else if selected_effort_idx.get_untracked() >= effort_segments.len() {
                        selected_effort_idx.set(0);
                    }

                    let effort_bar = if let Some(eng) = active_engine
                        && !effort_segments.is_empty()
                    {
                        let opts: Vec<(usize, String)> = effort_segments
                            .iter()
                            .enumerate()
                            .map(|(i, (_, lbl))| (i, lbl.clone()))
                            .collect();
                        let wires: Vec<String> = effort_segments
                            .iter()
                            .map(|(wire, _)| wire.clone())
                            .collect();
                        let eng_clone = eng.clone();
                        let model_for_commit = effective_model_for_engine.clone();
                        let commit_effort = Rc::clone(&on_commit);

                        // Render borderless segmented effort control with direct on_change
                        let effort_seg = segmented_with_palette(
                            theme,
                            |t| {
                                crate::ui::surface_effects::panel_palette(
                                    t,
                                    crate::ui::surface_effects::Panel::Composer,
                                )
                            },
                            selected_effort_idx,
                            opts,
                            Rc::new(move |idx: usize| {
                                if let Some(eff) = wires.get(idx) {
                                    let binding = RuntimeBinding {
                                        kind: eng_clone.kind.clone(),
                                        instance_id: eng_clone.instance_id.clone(),
                                        model: model_for_commit.clone().or_else(|| {
                                            eng_clone.models.first().map(|m| m.id.clone())
                                        }),
                                        effort: Some(eff.clone()),
                                        acp_product_id: eng_clone.acp_product_id.clone(),
                                    }
                                    .sanitized_for_rpc();
                                    commit_effort(binding);
                                }
                            }),
                        );

                        view()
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
                                    .whitespace_nowrap()
                                    .text_color(p.graphite_soft),
                            )
                            .child(effort_seg)
                    } else {
                        view()
                    };

                    popover(theme, Panel::Composer)
                        .w_full()
                        .flex_col()
                        .child(
                            view()
                                .w_full()
                                .max_h(px(280.0))
                                .flex_row()
                                .child(left_col)
                                .child(scroll().flex_1().child(right_col)),
                        )
                        .child(effort_bar)
                })),
        )
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::RuntimeModelOption;
    use crate::ui::i18n::Locale;
    use std::collections::HashSet;

    #[test]
    fn unique_effort_segments_deduplicates_aliases_and_orders_canonically() {
        let raw: Vec<String> = [
            "off", "none", "minimal", "low", "medium", "default", "auto", "high", "xhigh", "max",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        for locale in [Locale::ZhCn, Locale::En] {
            let strings = UiStrings::for_locale(locale);
            let segs = unique_effort_segments(&raw, strings);
            let labels: Vec<&str> = segs.iter().map(|(_, l)| l.as_str()).collect();
            let unique: HashSet<&str> = labels.iter().copied().collect();
            assert_eq!(
                labels.len(),
                unique.len(),
                "effort labels must have zero duplicates for {locale:?}: {labels:?}"
            );
            if locale.is_zh() {
                assert_eq!(labels, vec!["自动", "关闭", "低", "中", "高", "极高"]);
            } else {
                assert_eq!(labels, vec!["Auto", "Off", "Low", "Medium", "High", "Max"]);
            }
        }
    }

    #[test]
    fn capsule_summary_never_exposes_raw_uuid_even_if_binding_holds_uuid() {
        let uuid = "7dae505d-d00a-4dc7-8c06-0f06b06d7537";
        let catalog = RuntimeCatalogState {
            loaded: true,
            engines: vec![RuntimeEngineOption {
                id: "peer".to_owned(),
                kind: "peer".to_owned(),
                display_name: "Peer Core".to_owned(),
                instance_id: None,
                acp_product_id: None,
                admitted: true,
                models: vec![RuntimeModelOption {
                    id: "grp-deepseek::deepseek-chat".to_owned(),
                    entry_id: Some(uuid.to_owned()),
                    label: "deepseek-chat".to_owned(),
                    provider_label: Some("DeepSeek".to_owned()),
                    model_slug: Some("deepseek-chat".to_owned()),
                    supported_efforts: vec!["off".to_owned(), "high".to_owned()],
                    default_effort: Some("high".to_owned()),
                    is_default: true,
                }],
                supported_efforts: vec!["off".to_owned(), "high".to_owned()],
            }],
        };
        let binding = RuntimeBinding {
            kind: "peer".to_owned(),
            model: Some(uuid.to_owned()),
            effort: Some("high".to_owned()),
            ..Default::default()
        };
        let (_, _, label, effort) = resolve_capsule_summary(
            &catalog,
            Some(&binding),
            UiStrings::for_locale(Locale::ZhCn),
        );
        assert_eq!(label, "deepseek-chat");
        assert!(!looks_like_uuid(&label));
        assert_eq!(effort, "高");

        // Even with an empty/unhydrated catalog, an unknown UUID must never leak onto the pill!
        let empty_cat = RuntimeCatalogState::default();
        let (_, _, fallback_label, _) = resolve_capsule_summary(
            &empty_cat,
            Some(&binding),
            UiStrings::for_locale(Locale::ZhCn),
        );
        assert!(!looks_like_uuid(&fallback_label));
        assert_eq!(fallback_label, "Peer Core");
    }
}
