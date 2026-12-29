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
        theme::{
            CURVE, CURVE_PILL, FONT_SIZE_META, FONT_SIZE_MICRO, FrostTheme, RADIUS_PILL, RADIUS_ROW,
        },
    },
};

#[derive(Clone, Copy)]
pub(crate) struct EditorComposition(pub Signal<bool>);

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
        .unwrap_or_default();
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

    let model_label =
        if engine.is_some_and(|e| e.kind == "acp" && e.admitted && e.models.is_empty()) {
            if strings.locale.is_zh() {
                "引擎自动选模".into()
            } else {
                "Automatic model selection".into()
            }
        } else {
            engine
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
                })
        };

    let raw_efforts = engine
        .map(|e| e.efforts_for_model(active_model_id))
        .unwrap_or_default();
    let effort_segments = unique_effort_segments(&raw_efforts, strings);
    let effort_raw = binding
        .and_then(|b| b.effort.as_deref())
        .filter(|e| *e != "default" && effort_segments.iter().any(|(wire, _)| wire == e))
        .unwrap_or("");
    let unavailable = catalog.loaded
        && kind == "peer"
        && effort_raw.is_empty()
        && binding
            .and_then(|b| b.effort.as_deref())
            .is_some_and(|s| !matches!(s, "" | "default" | "off" | "auto"))
        && active_model_id
            .is_some_and(|id| engine.is_some_and(|e| e.models.iter().any(|m| m.matches_key(id))));
    let effort_label = if unavailable {
        if strings.locale.is_zh() {
            "请重选档位".into()
        } else {
            "Reselect effort".into()
        }
    } else if effort_raw.is_empty() {
        String::new()
    } else {
        strings.effort_display_label(effort_raw)
    };

    (kind, manifest, model_label, effort_label)
}

/// Roster rows and their edit trigger both represent a fixed saved selection.
/// A catalog may supply a label, never a replacement instance, model or effort.
pub(crate) fn roster_summary(
    catalog: &RuntimeCatalogState,
    binding: Option<&RuntimeBinding>,
    strings: UiStrings,
) -> (String, Option<String>, String, String) {
    let unknown = if strings.locale.is_zh() {
        "尚未确认"
    } else {
        "Unconfirmed"
    };
    let engine = binding.and_then(|b| catalog.roster_engine(b.instance_id.as_deref()?));
    let model = match binding {
        None => unknown.into(),
        Some(b) => match b.model.as_deref() {
            None => unknown.into(),
            Some("auto") => {
                if strings.locale.is_zh() {
                    "引擎自动选模".into()
                } else {
                    "Automatic model selection".into()
                }
            }
            Some(id) => engine
                .and_then(|e| {
                    e.models
                        .iter()
                        .find(|m| m.id == id || m.entry_id.as_deref() == Some(id))
                })
                .map(|m| m.label.clone())
                .filter(|label| !looks_like_uuid(label))
                .or_else(|| {
                    id.rsplit("::")
                        .next()
                        .filter(|s| !s.is_empty() && !looks_like_uuid(s))
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| unknown.into()),
        },
    };
    let effort = binding
        .and_then(|b| b.effort.as_deref())
        .map(|e| strings.effort_display_label(e))
        .unwrap_or_default();
    (
        engine.map_or("acp", |e| e.kind.as_str()).into(),
        engine.and_then(|e| e.acp_product_id.clone()),
        model,
        effort,
    )
}

/// Renders the borderless resting runtime+model+effort trigger button and its
/// floating unified popover when open.
#[allow(clippy::too_many_arguments)]
pub fn unified_runtime_capsule_trigger(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    catalog: RuntimeCatalogState,
    binding: Memo<Option<RuntimeBinding>>,
    anchor: Signal<nsh_core::element::ElementRef>,
    popover_open: Signal<bool>,
    airspace: OverlayAirspaceCoordinator,
    compact: bool,
    slot: Option<(Signal<Option<String>>, String)>,
) -> View {
    #[cfg(test)]
    if let Some(probe) = use_context::<crate::ui::runtime_fields::MountProbe>() {
        probe
            .runtime_capsule_mounts
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    let live = use_context::<crate::ui::runtime_fields::RuntimeFields>();
    let composing = use_context::<EditorComposition>();
    let button = if slot.is_some() {
        nsh_core::element::element_ref()
    } else {
        anchor.get_untracked()
    };
    let has_slot = slot.is_some();
    let routing = has_slot;
    let is_form = use_context::<crate::ui::controls::RosterForm>().is_some();
    let slot_for_press = slot.clone();
    let slot_for_selected = slot;
    let selected_memo = computed(move || {
        slot_for_selected
            .as_ref()
            .is_none_or(|(current, id)| current.get().as_ref() == Some(id))
    });
    let summary_memo = computed(move || {
        let binding_val = binding.get();
        let cat = live
            .map(|f| f.catalog.get())
            .unwrap_or_else(|| catalog.clone());
        if is_form {
            let (kind, manifest, model, effort) =
                roster_summary(&cat, binding_val.as_ref(), strings);
            return (kind, manifest, model, effort, String::new(), false);
        }
        let (kind, manifest, model_label, effort_label) =
            resolve_capsule_summary(&cat, binding_val.as_ref(), strings);
        let routing_engine_name = cat
            .engine_for_binding(binding_val.as_ref())
            .map(|e| e.display_name.clone())
            .unwrap_or_else(|| kind.clone());
        let fast = binding_val.as_ref().is_some_and(|b| {
            b.fast_mode == Some(true)
                && cat.engine_for_binding(Some(b)).is_some_and(|e| {
                    e.models.iter().any(|m| {
                        m.supports_fast_mode
                            && b.model.as_deref().is_some_and(|id| m.matches_key(id))
                    })
                })
        });
        (
            kind,
            manifest,
            model_label,
            effort_label,
            routing_engine_name,
            fast,
        )
    });

    // Mount the trigger button ONCE (`runtime_capsule_mounts == 1`, stable `element_ref`)
    // so opening/closing the popover or streaming never remounts the capsule (r45f Fix 14 & 15).
    let trigger_btn =
        crate::ui::controls::peer_pressable(theme, strings.runtime_models_heading, move || {
            if composing.is_some_and(|c| c.0.get_untracked()) {
                return;
            }
            if let Some((active, id)) = &slot_for_press {
                anchor.set(button);
                active.set(Some(id.clone()));
            }
            let next = !popover_open.get_untracked();
            if next {
                button.focus_back_origin();
            }
            popover_open.set(next);
            airspace.set_open(OVERLAY_RUNTIME_CAPSULE, next);
        })
        .when(has_slot, |v| v.w(px(284.)).justify_between())
        .when(routing, |v| v.w_full())
        .h(px(if has_slot { 34. } else { 30. }))
        .px(px(if compact { 8.0 } else { 10.0 }))
        .rounded(px(if has_slot { RADIUS_ROW } else { RADIUS_PILL }))
        .border_curve(if has_slot { CURVE } else { CURVE_PILL })
        .element_ref(&button)
        .bg(move || {
            let t = theme.get();
            let p = t.palette();
            let dark = t.is_dark();
            if selected_memo.get() && popover_open.get() {
                p.control_active
            } else if (!dark && is_form) || routing {
                p.control_composer
            } else {
                p.control_fill
            }
        })
        .label(move || {
            summary_memo.with(|(_, _, model_label, effort_label, _, _)| {
                if effort_label.is_empty() {
                    model_label.clone()
                } else {
                    format!("{model_label} · {effort_label}")
                }
            })
        })
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .min_w_0()
        .test_id("runtime-capsule")
        .child(dynamic(move || {
            let dark = theme.get().is_dark();
            let (kind, manifest, _, _, _, _) = summary_memo.get();
            executor_brand_icon(&kind, manifest.as_deref(), 14.0, dark)
        }))
        .when(routing, |r| {
            r.child(
                text(move || summary_memo.with(|(_, _, _, _, name, _)| name.clone()))
                    .text_size(px(FONT_SIZE_MICRO))
                    .text_color(move || theme.get().palette().graphite_soft)
                    .max_w(px(90.))
                    .truncate(),
            )
            .child(
                view()
                    .w(px(0.5))
                    .h(px(12.))
                    .bg(move || theme.get().palette().hairline),
            )
        })
        .child(
            text(move || summary_memo.with(|(_, _, model_label, _, _, _)| model_label.clone()))
                .when(routing, |t| t.flex_1())
                .text_size(px(FONT_SIZE_META))
                .font_weight(FontWeight::MEDIUM)
                .truncate()
                .text_color(move || theme.get().palette().graphite_base),
        )
        .child(when(
            move || summary_memo.with(|(_, _, _, effort_label, _, _)| !effort_label.is_empty()),
            move || {
                text(move || {
                    summary_memo.with(|(_, _, _, effort_label, _, _)| format!("· {effort_label}"))
                })
                .text_size(px(FONT_SIZE_MICRO))
                .whitespace_nowrap()
                .text_color(move || theme.get().palette().graphite_soft)
                .into_element()
            },
        ))
        .child(when(
            move || summary_memo.with(|(_, _, _, _, _, fast)| *fast),
            move || {
                peer_icon(PeerIconName::Bolt, 14., theme.get().palette().graphite_base)
                    .test_id("fast-indicator")
                    .into_element()
            },
        ))
        .child(dynamic(move || {
            let p = theme.get().palette();
            peer_icon(
                if selected_memo.get() && popover_open.get() {
                    PeerIconName::ChevronUp
                } else {
                    PeerIconName::ChevronDown
                },
                12.0,
                p.graphite_soft,
            )
        }));

    view().min_w_0().child(trigger_btn)
}

/// Renders the unified single floating popover (left engines, right dynamic models,
/// bottom borderless reasoning-effort segmented control) anchored cleanly
/// next to its measured trigger, flipping above it when needed.
#[allow(clippy::too_many_arguments)]
pub fn unified_runtime_popover_overlay(
    presence: crate::ui::motion::Presence,
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    catalog: RuntimeCatalogState,
    choice: Memo<Option<RuntimeBinding>>,
    anchor: Signal<nsh_core::element::ElementRef>,
    popover_open: Signal<bool>,
    airspace: OverlayAirspaceCoordinator,
    on_commit: Rc<dyn Fn(RuntimeBinding)>,
) -> AnyElement {
    #[cfg(test)]
    if let Some(probe) = use_context::<crate::ui::runtime_fields::MountProbe>() {
        probe
            .picker_popover_mounts
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    let live = use_context::<crate::ui::runtime_fields::RuntimeFields>();
    let roster = use_context::<crate::ui::controls::RosterForm>().is_some();
    let fallback_catalog = catalog.clone();
    let catalog_memo = computed(move || {
        let mut cat = live
            .map(|f| f.catalog.get())
            .unwrap_or_else(|| fallback_catalog.clone());
        if roster {
            if let Some(instances) = cat.roster_instances.take() {
                cat.engines = instances;
            }
        } else {
            cat.engines = crate::rpc::runtime::dedup_runtime_engines(cat.engines);
        }
        cat
    });
    let initial_catalog = catalog_memo.get_untracked();
    let current_binding = choice.get_untracked();
    let selected_engine = move |cat: &RuntimeCatalogState, binding: Option<&RuntimeBinding>| {
        if roster {
            binding
                .and_then(|b| cat.roster_engine(b.instance_id.as_deref()?))
                .map(|e| e.id.clone())
        } else {
            cat.engine_for_binding(binding).map(|e| e.id.clone())
        }
    };
    let initial_engine_id =
        selected_engine(&initial_catalog, current_binding.as_ref()).unwrap_or_default();
    let browsing_engine_id = signal(initial_engine_id);

    let active_model_initial = current_binding
        .as_ref()
        .and_then(|b| b.model.clone())
        .unwrap_or_default();
    let active_model_sig = signal(active_model_initial);
    let selected_effort_idx = signal(0usize);

    // Track confirmed and optimistic model changes, including rollback.
    effect(move || {
        if let Some(binding) = choice.get()
            && let Some(id) =
                catalog_memo.with_untracked(|cat| selected_engine(cat, Some(&binding)))
        {
            if browsing_engine_id.get_untracked() != id {
                browsing_engine_id.set(id);
            }
            let model = binding.model.unwrap_or_default();
            if active_model_sig.get_untracked() != model {
                active_model_sig.set(model);
            }
        }
    });
    // Fine-grained reactive slices inside ONE static `popover` + TWO static `scroll`
    // containers (`picker_popover_mounts == 1` across streaming & engine switches, r45f Fix 14).
    let active_engine_memo: Memo<Option<RuntimeEngineOption>> = computed(move || {
        let active_eid = browsing_engine_id.get();
        catalog_memo.with(|cat| cat.engines.iter().find(|e| e.id == active_eid).cloned())
    });
    let selected_model = computed(move || {
        let current = active_model_sig.get();
        active_engine_memo.with(|opt| {
            opt.as_ref().and_then(|eng| {
                if roster {
                    return eng
                        .models
                        .iter()
                        .find(|m| m.id == current || m.entry_id.as_deref() == Some(&current))
                        .map(|m| m.id.clone());
                }
                eng.models
                    .iter()
                    .find(|m| m.matches_key(&current))
                    .or_else(|| {
                        eng.models
                            .iter()
                            .find(|m| current.is_empty() && m.is_default)
                    })
                    .map(|m| m.id.clone())
            })
        })
    });

    let heading = move |title: &'static str| {
        text(title)
            .px(px(16.))
            .pt(px(12.))
            .pb(px(7.))
            .text_size(px(FONT_SIZE_MICRO))
            .font_weight(FontWeight::MEDIUM)
            .text_color(move || {
                crate::ui::surface_effects::panel_palette(
                    theme.get(),
                    crate::ui::surface_effects::Panel::Composer,
                )
                .graphite_fade
            })
    };

    // Left engine column: rebuilds ONLY when the deduplicated engine list changes,
    // NEVER when `browsing_engine_id` or streaming state changes.
    let left_col_view = dynamic(move || {
        let p = crate::ui::surface_effects::panel_palette(
            theme.get(),
            crate::ui::surface_effects::Panel::Composer,
        );
        let dark = theme.get().is_dark();
        let engines = catalog_memo.with(|c| c.engines.clone());
        let mut left_col = view().w_full().px(px(8.)).pb(px(8.)).flex_col().gap(px(3.));
        for eng in &engines {
            let label = if roster
                && engines
                    .iter()
                    .any(|e| e.id != eng.id && e.display_name == eng.display_name)
            {
                format!("{} · {}", eng.display_name, eng.id)
            } else {
                eng.display_name.clone()
            };
            let eid = eng.id.clone();
            let eid_sel = eid.clone();
            let eid_bg = eid.clone();
            let eid_wt = eid.clone();
            let kind = eng.kind.clone();
            let instance = eng.instance_id.clone();
            let default_mid = eng
                .models
                .iter()
                .find(|m| m.is_default)
                .or_else(|| eng.models.first())
                .map(|m| m.id.clone())
                .unwrap_or_default();
            let hover_bg = p.menu_item_hover;
            left_col = left_col.child(
                crate::ui::controls::PeerSelectableRow::new(
                    theme,
                    crate::ui::controls::RowSurface::Paper,
                    label.clone(),
                )
                .selected_when(move || browsing_engine_id.with(|cur| cur == &eid_sel))
                .radius(RADIUS_ROW)
                .on_press(move || {
                    if let Some(previous) = choice
                        .get_untracked()
                        .filter(|binding| binding.kind == kind && binding.instance_id == instance)
                    {
                        active_model_sig.set(previous.model.unwrap_or_default());
                    } else if roster {
                        active_model_sig.set(String::new());
                    } else if !default_mid.is_empty() {
                        active_model_sig.set(default_mid.clone());
                    }
                    browsing_engine_id.set(eid.clone());
                })
                .build()
                .cursor_pointer()
                .px(px(8.0))
                .py(px(6.0))
                .bg(move || {
                    if browsing_engine_id.with(|cur| cur == &eid_bg) {
                        p.control_fill
                    } else {
                        p.paper_raised.opacity(0.0)
                    }
                })
                .hover(move |s| s.bg(hover_bg))
                .flex_row()
                .items_center()
                .gap(px(7.0))
                .test_id(&format!("runtime-engine-{}", eng.id))
                .child(executor_brand_icon(
                    &eng.kind,
                    eng.acp_product_id.as_deref(),
                    14.0,
                    dark,
                ))
                .child(
                    text(label)
                        .text_size(px(FONT_SIZE_META))
                        .style_with(move |s| {
                            if browsing_engine_id.with(|cur| cur == &eid_wt) {
                                s.font_weight(FontWeight::SEMIBOLD)
                            } else {
                                s.font_weight(FontWeight::NORMAL)
                            }
                        })
                        .truncate()
                        .flex_1()
                        .text_color(p.graphite_base),
                ),
            );
        }
        left_col
    });

    // Right model column: updates only inside the stable right scroll container
    // when the browsed engine changes (never tears down outer popover or glass).
    let on_commit_models = Rc::clone(&on_commit);
    let right_col_view = dynamic(move || {
        let p = crate::ui::surface_effects::panel_palette(
            theme.get(),
            crate::ui::surface_effects::Panel::Composer,
        );
        let dark = theme.get().is_dark();
        let active_engine = active_engine_memo.get();
        let mut right_col = view().w_full().px(px(8.)).pb(px(8.)).flex_col().gap(px(3.));
        if let Some(eng) = active_engine.as_ref() {
            if eng.models.is_empty() && eng.admitted && eng.kind == "acp" {
                let commit = Rc::clone(&on_commit_models);
                let next = RuntimeBinding {
                    kind: eng.kind.clone(),
                    instance_id: eng.instance_id.clone(),
                    acp_product_id: eng.acp_product_id.clone(),
                    model: roster.then(|| "auto".to_owned()),
                    effort: None,
                    fast_mode: None,
                }
                .sanitized_for_rpc();
                let label = if strings.locale.is_zh() {
                    "引擎自动选模"
                } else {
                    "Automatic model selection"
                };
                right_col = right_col.child(
                    crate::ui::controls::PeerSelectableRow::new(
                        theme,
                        crate::ui::controls::RowSurface::OptionStrip,
                        label,
                    )
                    .radius(RADIUS_ROW)
                    .on_press(move || commit(next.clone()))
                    .build()
                    .cursor_pointer()
                    .p(px(8.))
                    .child(
                        text(label)
                            .text_size(px(FONT_SIZE_META))
                            .text_color(p.graphite_base),
                    ),
                );
            } else if eng.models.is_empty() {
                right_col = right_col.child(
                    text(match (eng.diagnostic.as_deref(), strings.locale.is_zh()) {
                        (Some("runtime_account_unverified"), true) => {
                            "请在设置的执行引擎中配置此账号，再检查可用模型。"
                        }
                        (Some("runtime_account_unverified"), false) => {
                            "Configure this account in the engine settings, then check for models."
                        }
                        (Some(_), true) => "未能获取模型，请在设置中检查此引擎。",
                        (Some(_), false) => "Could not load models. Check this engine in Settings.",
                        _ => strings.runtime_no_models,
                    })
                    .px(px(8.0))
                    .py(px(12.0))
                    .text_size(px(FONT_SIZE_META))
                    .text_color(p.graphite_mute),
                );
            } else {
                let is_peer = eng.kind.eq_ignore_ascii_case("peer");
                let current = selected_model.get_untracked();
                let mut visible: Vec<_> = eng.models.iter().collect();
                if let Some(i) = visible.iter().position(|m| current.as_ref() == Some(&m.id))
                    && i >= 5
                {
                    let chosen = visible.remove(i);
                    visible.insert(0, chosen);
                }
                for model in visible {
                    let mid = model.id.clone();
                    let engine_id = eng.id.clone();
                    let is_selected = computed(move || {
                        let current = choice.get();
                        catalog_memo.with(|cat| {
                            cat.engine_for_binding(current.as_ref())
                                .is_some_and(|e| e.id == engine_id)
                        }) && selected_model.with(|id| id.as_ref() == Some(&mid))
                    });
                    let hover_bg = p.menu_item_hover;
                    let commit_cb = Rc::clone(&on_commit_models);

                    let safe_label = if looks_like_uuid(&model.label) {
                        model
                            .model_slug
                            .clone()
                            .or_else(|| model.provider_label.clone())
                            .unwrap_or_else(|| eng.display_name.clone())
                    } else {
                        model.label.clone()
                    };
                    let model_efforts = unique_effort_segments(&model.supported_efforts, strings);
                    let chosen_effort = model
                        .default_effort
                        .clone()
                        .or_else(|| model_efforts.first().map(|(wire, _)| wire.clone()));
                    let next_binding = RuntimeBinding {
                        fast_mode: None,
                        kind: eng.kind.clone(),
                        instance_id: eng.instance_id.clone(),
                        model: Some(model.id.clone()),
                        effort: chosen_effort,
                        acp_product_id: eng.acp_product_id.clone(),
                    }
                    .sanitized_for_rpc();

                    let subtitle_prov = model
                        .provider_label
                        .clone()
                        .filter(|prov| !prov.is_empty() && !safe_label.contains(prov.as_str()));
                    right_col = right_col.child(
                        crate::ui::controls::PeerSelectableRow::new(
                            theme,
                            crate::ui::controls::RowSurface::Paper,
                            safe_label.clone(),
                        )
                        .selected_when(move || is_selected.get())
                        .radius(RADIUS_ROW)
                        .on_press(move || {
                            if !is_selected.get_untracked() {
                                commit_cb(next_binding.clone())
                            }
                        })
                        .build()
                        .cursor_pointer()
                        .when(subtitle_prov.is_none(), |r| r.h(px(27.)).flex_shrink_0())
                        .px(px(8.0))
                        .py(px(6.0))
                        .bg(move || {
                            if is_selected.get() {
                                p.control_fill
                            } else {
                                p.paper_raised.opacity(0.0)
                            }
                        })
                        .hover(move |s| s.bg(hover_bg))
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(7.0))
                        .test_id(&format!("runtime-model-{}", model.id))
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
                        .child(when(
                            move || is_selected.get(),
                            move || peer_icon(PeerIconName::Check, 13.0, p.graphite_base),
                        )),
                    );
                }
            }
        }
        right_col
    });

    // Follow confirmations and rollbacks without recreating either list or outer popover.
    let on_commit_effort = Rc::clone(&on_commit);
    let effort_bar = dynamic(move || {
        let p = crate::ui::surface_effects::panel_palette(
            theme.get(),
            crate::ui::surface_effects::Panel::Composer,
        );
        let active_engine = active_engine_memo.get();
        let effective_model_for_engine = selected_model.get();
        let active_ref = active_engine.as_ref();
        let effort_segments = active_ref
            .filter(|eng| {
                !eng.models.is_empty() && (!roster || effective_model_for_engine.is_some())
            })
            .map(|eng| {
                if roster {
                    return eng
                        .models
                        .iter()
                        .find(|m| Some(&m.id) == effective_model_for_engine.as_ref())
                        .map(|m| unique_effort_segments(&m.supported_efforts, strings))
                        .unwrap_or_default();
                }
                unique_effort_segments(
                    &eng.efforts_for_model(effective_model_for_engine.as_deref()),
                    strings,
                )
            })
            .unwrap_or_default();
        let model = active_ref.and_then(|e| {
            e.models
                .iter()
                .find(|m| Some(&m.id) == effective_model_for_engine.as_ref())
        });
        let supports_fast = model.is_some_and(|m| m.supports_fast_mode);
        // Browsing another engine can expose the same model key. Carry a
        // paid option only for the binding that the user actually selected.
        let current = choice.get().filter(|b| {
            active_ref.is_some_and(|eng| {
                b.kind == eng.kind
                    && b.instance_id
                        .as_ref()
                        .is_none_or(|id| Some(id) == eng.instance_id.as_ref())
                    && b.acp_product_id
                        .as_ref()
                        .is_none_or(|id| Some(id) == eng.acp_product_id.as_ref())
            }) && model.is_some_and(|m| b.model.as_deref().is_some_and(|id| m.matches_key(id)))
        });
        let current_fast = current
            .as_ref()
            .and_then(|b| b.fast_mode)
            .filter(|_| supports_fast);
        let mut footer = view()
            .test_id("runtime-effort-bar")
            .w_full()
            .flex_wrap()
            .px(px(12.))
            .py(px(10.))
            .bg(p.control_fill.opacity(0.45))
            .cursor(nsh_core::Cursor::Default)
            .flex_row()
            .items_center()
            .gap(px(8.));
        let segments = effort_segments.clone();
        effect(move || {
            let value = choice.get().and_then(|b| b.effort).unwrap_or_default();
            let label = strings.effort_display_label(&value);
            let pos = segments
                .iter()
                .position(|(wire, lbl)| wire == &value || (!value.is_empty() && lbl == &label))
                .unwrap_or(
                    if roster || !matches!(value.as_str(), "" | "default" | "auto") {
                        usize::MAX
                    } else {
                        0
                    },
                );
            selected_effort_idx.set(pos);
        });

        if let Some(eng) = active_ref
            && !effort_segments.is_empty()
        {
            let eng_clone = eng.clone();
            let model_for_commit = effective_model_for_engine.clone();
            let commit_effort = Rc::clone(&on_commit_effort);

            let effort_seg = effort_control(
                theme,
                selected_effort_idx,
                &effort_segments,
                Rc::new(move |eff| {
                    let binding = RuntimeBinding {
                        fast_mode: current_fast,
                        kind: eng_clone.kind.clone(),
                        instance_id: eng_clone.instance_id.clone(),
                        model: model_for_commit.clone().or_else(|| {
                            if roster {
                                None
                            } else {
                                eng_clone.models.first().map(|m| m.id.clone())
                            }
                        }),
                        effort: Some(eff.clone()),
                        acp_product_id: eng_clone.acp_product_id.clone(),
                    }
                    .sanitized_for_rpc();
                    if choice.get_untracked().as_ref() != Some(&binding) {
                        commit_effort(binding);
                    }
                }),
            )
            .test_id("runtime-effort-segmented");

            if effort_segments.len() < 5 {
                footer = footer.child(
                    text(strings.runtime_effort_heading)
                        .text_size(px(FONT_SIZE_MICRO))
                        .font_weight(FontWeight::MEDIUM)
                        .whitespace_nowrap()
                        .text_color(p.graphite_soft),
                );
            }
            footer = footer.child(effort_seg);
        }
        if !roster
            && let (Some(eng), Some(model)) = (active_ref, model.filter(|m| m.supports_fast_mode))
        {
            let enabled = current_fast == Some(true);
            let next = RuntimeBinding {
                kind: eng.kind.clone(),
                instance_id: eng.instance_id.clone(),
                model: Some(model.id.clone()),
                effort: current
                    .and_then(|b| b.effort)
                    .or_else(|| model.default_effort.clone()),
                acp_product_id: eng.acp_product_id.clone(),
                fast_mode: Some(!enabled),
            }
            .sanitized_for_rpc();
            let commit = Rc::clone(&on_commit_effort);
            let label = if strings.locale.is_zh() {
                "快速"
            } else {
                "Fast"
            };
            footer = footer.child(
                view()
                    .flex_1()
                    .min_w(px(74.))
                    .flex_row()
                    .justify_end()
                    .child(
                        if enabled {
                            crate::ui::controls::PeerButton::primary(theme, label)
                        } else {
                            crate::ui::controls::PeerButton::secondary(theme, label)
                        }
                        .height(28.0)
                        .padding_x(10.0)
                        .radius(RADIUS_PILL)
                        .icon_leading(PeerIconName::Bolt, 14.0)
                        .tooltip(match (strings.locale.is_zh(), enabled) {
                            (true, false) => "开启快速模式，可能增加费用或额度消耗",
                            (true, true) => "关闭快速模式",
                            (false, false) => "Enable Fast mode. Extra charges or usage may apply.",
                            (false, true) => "Turn off Fast mode",
                        })
                        .selected_when(move || enabled)
                        .on_press(move || commit(next.clone()))
                        .build()
                        .cursor_pointer()
                        .test_id("fast-mode")
                        .project_checked(enabled),
                    ),
            );
        }
        if supports_fast || !effort_segments.is_empty() {
            footer
        } else {
            view()
        }
    });

    runtime_panel(
        presence,
        anchor,
        popover_open,
        airspace,
        (480., 336.),
        move |popup, width, list_height| {
            popover(theme, Panel::Composer)
                .test_id("runtime-picker-popover")
                .element_ref(&popup)
                .cursor(nsh_core::Cursor::Default)
                .w_full()
                .flex_col()
                .child(
                    view()
                        .w_full()
                        .max_h(move || px(list_height.get() + 43.))
                        .flex_row()
                        .items_stretch()
                        .child(
                            view()
                                .w(move || px((width.get() * 0.4).min(174.)))
                                .flex_shrink_0()
                                .flex_col()
                                .child(heading(strings.runtime_engines_heading))
                                .child(
                                    scroll()
                                        .w_full()
                                        .max_h(move || px(list_height.get()))
                                        .child(left_col_view),
                                ),
                        )
                        .child(view().w(px(0.5)).flex_shrink_0().bg(move || {
                            crate::ui::surface_effects::panel_palette(
                                theme.get(),
                                crate::ui::surface_effects::Panel::Composer,
                            )
                            .hairline
                        }))
                        .child(
                            view()
                                .flex_1()
                                .min_w_0()
                                .flex_col()
                                .child(
                                    heading(strings.runtime_models_heading)
                                        .test_id("runtime-picker-models"),
                                )
                                .child(
                                    scroll()
                                        .w_full()
                                        .max_h(move || px(list_height.get()))
                                        .child(right_col_view),
                                ),
                        ),
                )
                .child(effort_bar)
        },
    )
}

pub(crate) fn effort_control(
    theme: Signal<FrostTheme>,
    selected_effort_idx: Signal<usize>,
    effort_segments: &[(String, String)],
    commit: Rc<dyn Fn(String)>,
) -> View {
    let opts: Vec<(usize, String)> = effort_segments
        .iter()
        .enumerate()
        .map(|(i, (_, lbl))| (i, lbl.clone()))
        .collect();
    let wires: Vec<String> = effort_segments
        .iter()
        .map(|(wire, _)| wire.clone())
        .collect();
    segmented_with_palette(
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
                commit(eff.clone());
            }
        }),
    )
    .flex_shrink_0()
    .flex_wrap()
}

/// Shared in-window geometry, focus restoration and dismissal for the Bot
/// picker and the Worker's effort-only popover.
pub(crate) fn runtime_panel(
    presence: crate::ui::motion::Presence,
    anchor: Signal<nsh_core::element::ElementRef>,
    popover_open: Signal<bool>,
    airspace: OverlayAirspaceCoordinator,
    size: (f32, f32),
    content: impl FnOnce(nsh_core::element::ElementRef, Signal<f32>, Memo<f32>) -> View,
) -> AnyElement {
    let popup = nsh_core::element::element_ref();
    let dismiss = move || {
        if !popover_open.get_untracked() {
            return;
        }
        popover_open.set(false);
        airspace.set_open(OVERLAY_RUNTIME_CAPSULE, false);
        // A pointer-opened menu returns to the previous editor. Keyboard
        // navigation returns to the trigger, without overriding a new focus.
        anchor.get_untracked().focus_back(popup);
    };
    // Anchored NSH overlays can create a separate AppKit panel outside the
    // window. Keep the picker in the root and measure in scrolled page space.
    let trigger = signal(None);
    let height = signal(size.1);
    let width = signal(size.0);
    // The window size can arrive before the new layout. Follow the actual
    // trigger through ancestor movement, scrolling and zoom in the same
    // layout commit, for exactly the lifetime of the mounted picker.
    nsh_core::element::watch_measure(
        move || anchor.get_untracked().node(),
        move |m, viewport| {
            if m.page.y.0 < viewport.height.0
                && m.page.x.0 < viewport.width.0
                && m.page.y.0 + m.frame.size.height.0 > 0.
                && m.page.x.0 + m.frame.size.width.0 > 0.
            {
                trigger.set(Some(*m));
            } else if popover_open.get_untracked() {
                dismiss();
            }
        },
    );

    // Constrain column scroll viewports before choosing a side. Neither list
    // is allowed to resize the native editor or its dock.
    let list_height = computed(move || {
        let h = nsh_core::element::window().height.0;
        let space = trigger.get().map_or(h, |m| {
            m.page.y.0.max(h - m.page.y.0 - m.frame.size.height.0)
        });
        (space - 116.).clamp(32., 237.)
    });
    let static_popover = content(popup, width, list_height);
    overlay()
        .w_full()
        .h_full()
        .pointer_events(move || presence.pointer())
        .accessibility_elements_hidden(move || !presence.interactive.get())
        .on_cancel(dismiss)
        .child(
            crate::ui::controls::PeerOverlayBackdrop::transparent(dismiss)
                .interactive_when(move || presence.interactive.get())
                .build(),
        )
        .child(
            presence
                .bind(view().absolute())
                .w(move || px((nsh_core::element::window().width.0 - 20.).clamp(1., size.0)))
                .on_layout(move |b: &nsh_core::Bounds<nsh_core::Points>| {
                    if height.get_untracked() != b.size.height.0 {
                        height.set(b.size.height.0)
                    }
                    if width.get_untracked() != b.size.width.0 {
                        width.set(b.size.width.0)
                    }
                })
                .left(move || {
                    let max = (nsh_core::element::window().width.0 - width.get() - 10.).max(10.);
                    px(trigger.get().map_or(max, |m| {
                        (m.page.x.0 + m.frame.size.width.0 - width.get()).clamp(10., max)
                    }))
                })
                .top(move || {
                    let h = height.get();
                    let limit = (nsh_core::element::window().height.0 - h - 10.).max(10.);
                    px(trigger.get().map_or(limit, |m| {
                        let below = m.page.y.0 + m.frame.size.height.0 + 6.;
                        let above = m.page.y.0 - h - 6.;
                        if above < 10. && below <= limit {
                            below.max(10.)
                        } else {
                            above.clamp(10., limit)
                        }
                    }))
                })
                .child(static_popover),
        )
        .into_element()
}

pub type DirectCommit =
    Rc<dyn Fn(RuntimeBinding, Option<peer_contract::params::ProviderSelection>)>;

/// The menu can stay open across a directory refresh. Bind the initial entry,
/// never a newer entry with the same display name, slug, or id.
pub fn direct_commit(cb: DirectCommit) -> Rc<dyn Fn(RuntimeBinding)> {
    let origin = use_context::<crate::ui::runtime_fields::RuntimeFields>()
        .map(|fields| {
            fields.live.with_untracked(|s| {
                let mut entries = Vec::new();
                for group in &s.providers {
                    for row in &group.model_entries {
                        if let Some(stamp) = s.edits.conditions.get(&row.id) {
                            entries.push((
                                format!("{}::{}", group.group_id, row.model),
                                peer_contract::params::ProviderSelection {
                                    group_id: group.group_id.clone(),
                                    id: row.id.clone(),
                                    expected: stamp.complete.clone(),
                                },
                            ));
                        }
                    }
                }
                entries
            })
        })
        .unwrap_or_default();
    Rc::new(move |binding| {
        let selection = binding.model.as_ref().and_then(|key| {
            let mut rows = origin
                .iter()
                .filter(|(canonical, sel)| canonical == key || &sel.id == key);
            let (_, first) = rows.next()?;
            rows.next().is_none().then(|| first.clone())
        });
        cb(binding, selection);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::RuntimeModelOption;
    use crate::ui::i18n::Locale;
    use std::collections::HashSet;

    #[test]
    fn dynamic_efforts_keep_the_wire_value() {
        let raw = ["ultra".to_owned(), "persistent".to_owned()];
        for (locale, labels) in [
            (Locale::ZhCn, ["超高", "持续"]),
            (Locale::En, ["Ultra", "Persistent"]),
        ] {
            let segments = unique_effort_segments(&raw, UiStrings::for_locale(locale));
            assert_eq!(
                segments,
                vec![
                    (raw[0].clone(), labels[0].into()),
                    (raw[1].clone(), labels[1].into())
                ]
            );
        }
    }

    #[test]
    fn unique_effort_segments_deduplicates_aliases_and_orders_canonically() {
        let raw: Vec<String> = [
            "off",
            "none",
            "minimal",
            "low",
            "medium",
            "default",
            "auto",
            "high",
            "max",
            "very_high",
            "extra_high",
            "xhigh",
            "max",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        for locale in [Locale::ZhCn, Locale::En] {
            let strings = UiStrings::for_locale(locale);
            let segs = unique_effort_segments(&raw, strings);
            let labels: Vec<&str> = segs.iter().map(|(_, l)| l.as_str()).collect();
            assert_eq!(
                segs.iter()
                    .map(|(wire, _)| wire.as_str())
                    .collect::<Vec<_>>(),
                ["default", "off", "low", "medium", "high", "xhigh", "max"]
            );
            let unique: HashSet<&str> = labels.iter().copied().collect();
            assert_eq!(
                labels.len(),
                unique.len(),
                "effort labels must have zero duplicates for {locale:?}: {labels:?}"
            );
            if locale.is_zh() {
                assert_eq!(
                    labels,
                    vec!["自动", "关闭", "低", "中", "高", "极高", "最高"]
                );
            } else {
                assert_eq!(
                    labels,
                    vec!["Auto", "Off", "Low", "Medium", "High", "XHigh", "Max"]
                );
            }
        }
    }

    #[test]
    fn capsule_summary_never_exposes_raw_uuid_even_if_binding_holds_uuid() {
        let uuid = "7dae505d-d00a-4dc7-8c06-0f06b06d7537";
        let catalog = RuntimeCatalogState {
            roster_instances: None,
            loaded: true,
            engines: vec![RuntimeEngineOption {
                diagnostic: None,
                id: "peer".to_owned(),
                kind: "peer".to_owned(),
                display_name: "Peer Core".to_owned(),
                instance_id: None,
                acp_product_id: None,
                admitted: true,
                models: vec![RuntimeModelOption {
                    supports_fast_mode: false,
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
        let mut retired = binding.clone();
        retired.effort = Some("persistent".into());
        for (locale, expected) in [
            (Locale::ZhCn, "请重选档位"),
            (Locale::En, "Reselect effort"),
        ] {
            assert_eq!(
                resolve_capsule_summary(&catalog, Some(&retired), UiStrings::for_locale(locale)).3,
                expected
            );
            assert_eq!(retired.effort.as_deref(), Some("persistent"));
        }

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
    #[component]
    fn FastPicker() -> impl IntoElement {
        let engines = ["peer", "codex", "acp"]
            .into_iter()
            .map(|name| RuntimeEngineOption {
                id: name.into(),
                kind: name.into(),
                display_name: format!("engine-{name}"),
                admitted: true,
                instance_id: (name != "peer").then(|| format!("instance-{name}")),
                acp_product_id: (name == "acp").then(|| "opencode".into()),
                models: ["supported", "ordinary"]
                    .into_iter()
                    .map(|id| RuntimeModelOption {
                        id: id.into(),
                        label: id.into(),
                        supports_fast_mode: id == "supported",
                        is_default: id == "supported",
                        supported_efforts: vec!["medium".into(), "high".into()],
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            })
            .collect();
        picker_fixture(Locale::En, engines, "ordinary")
    }

    fn picker_fixture(
        locale: Locale,
        engines: Vec<RuntimeEngineOption>,
        initial: &str,
    ) -> impl IntoElement {
        let theme = signal(FrostTheme::Paper);
        let strings = UiStrings::for_locale(locale);
        let open = signal(true);
        let presence = crate::ui::motion::Presence::popover(move || open.get());
        let airspace = OverlayAirspaceCoordinator::new();
        let anchor = signal(nsh_core::element::element_ref());
        let catalog = RuntimeCatalogState {
            roster_instances: None,
            loaded: true,
            engines,
        };
        let initial_is_ordinary = initial == "ordinary";
        let picked = signal(Some(RuntimeBinding {
            kind: "peer".into(),
            model: Some(initial.into()),
            ..Default::default()
        }));
        let binding = computed(move || picked.get());
        view()
            .w_full()
            .h_full()
            .child(unified_runtime_capsule_trigger(
                theme,
                strings,
                catalog.clone(),
                binding,
                anchor,
                open,
                airspace,
                false,
                None,
            ))
            .child(text(move || {
                picked.with(|p| {
                    let b = p.as_ref().unwrap();
                    if initial_is_ordinary {
                        return format!("{} mode {}", b.kind, b.fast_mode.unwrap_or(false));
                    }
                    format!(
                        "{} mode {} / {} / {}",
                        b.kind,
                        b.fast_mode.unwrap_or(false),
                        b.model.as_deref().unwrap_or_default(),
                        b.effort.as_deref().unwrap_or_default()
                    )
                })
            }))
            .child(unified_runtime_popover_overlay(
                presence,
                theme,
                strings,
                catalog,
                binding,
                anchor,
                open,
                airspace,
                Rc::new(move |b| picked.set(Some(b))),
            ))
    }

    fn same_slug_picker(locale: Locale) -> impl IntoElement {
        let api = vec!["low", "medium", "high", "xhigh", "max"];
        let mut subscription = api.clone();
        subscription.extend(["ultra", "persistent"]);
        let models = [
            ("api", "OpenAI", api),
            ("subscription", "Custom", subscription),
        ]
        .into_iter()
        .map(|(key, label, values)| RuntimeModelOption {
            id: format!("{key}::shared"),
            label: "Shared".into(),
            provider_label: Some(label.into()),
            model_slug: Some("shared".into()),
            supports_fast_mode: true,
            is_default: key == "api",
            supported_efforts: values.into_iter().map(str::to_owned).collect(),
            default_effort: Some("medium".into()),
            ..Default::default()
        })
        .collect();
        picker_fixture(
            locale,
            vec![RuntimeEngineOption {
                id: "peer".into(),
                kind: "peer".into(),
                display_name: "Peer Core".into(),
                admitted: true,
                models,
                ..Default::default()
            }],
            "api::shared",
        )
    }

    #[component]
    fn ApiPickerZh() -> impl IntoElement {
        same_slug_picker(Locale::ZhCn)
    }

    #[component]
    fn ApiPickerEn() -> impl IntoElement {
        same_slug_picker(Locale::En)
    }

    #[test]
    fn same_slug_picker_preserves_wires_and_keeps_fast_opt_in_per_channel() {
        for locale in [Locale::ZhCn, Locale::En] {
            let root = if locale.is_zh() {
                nsh_testing::windowed_root::<ApiPickerZh>()
            } else {
                nsh_testing::windowed_root::<ApiPickerEn>()
            };
            let mut config = nsh_engine::EngineConfig::new(root);
            config.clock = nsh_engine::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
            let mut app = nsh_testing::Headless::start(config).unwrap();
            let fast = if locale.is_zh() { "快速" } else { "Fast" };
            let label = |wire| UiStrings::for_locale(locale).effort_display_label(wire);
            app.wait_for(fast).unwrap();
            for channel in ["api", "subscription", "api"] {
                app.press(&format!("id:runtime-model-{channel}::shared"))
                    .unwrap();
                app.wait_for(fast).unwrap();
                let sub = channel == "subscription";
                for wire in [
                    "low",
                    "medium",
                    "high",
                    "xhigh",
                    "max",
                    "ultra",
                    "persistent",
                ] {
                    assert_eq!(
                        app.shows(&label(wire)),
                        sub || !matches!(wire, "ultra" | "persistent"),
                        "{locale:?} {channel} {wire}"
                    );
                }
                let nodes = app.screen().layout_nodes();
                let rect = |id| {
                    nodes
                        .iter()
                        .find(|n| n.test_id.as_deref() == Some(id))
                        .unwrap()
                        .bounds
                };
                let bar = rect("runtime-effort-bar");
                let segments = rect("runtime-effort-segmented");
                let toggle = rect("fast-mode");
                assert!(
                    toggle.right().0 <= bar.right().0 + 0.5
                        && toggle.bottom().0 <= bar.bottom().0 + 0.5
                        && segments.right().0 <= bar.right().0 + 0.5
                        && (segments.right().0 <= toggle.left().0 + 0.5
                            || segments.bottom().0 <= toggle.top().0 + 0.5),
                    "{locale:?} {channel} bar={bar:?} track={segments:?} fast={toggle:?}"
                );
                app.press(&label("xhigh")).unwrap();
                app.wait_for(&format!("peer mode false / {channel}::shared / xhigh"))
                    .unwrap();
                app.press(fast).unwrap();
                app.wait_for(&format!("peer mode true / {channel}::shared / xhigh"))
                    .unwrap();
                app.press(&label("max")).unwrap();
                app.wait_for(&format!("peer mode true / {channel}::shared / max"))
                    .unwrap();
                if sub {
                    app.press(&label("persistent")).unwrap();
                    app.wait_for("peer mode true / subscription::shared / persistent")
                        .unwrap();
                }
            }
        }
    }

    #[test]
    fn effort_on_another_engine_does_not_inherit_fast() {
        let mut config = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<FastPicker>());
        config.clock = nsh_engine::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let mut app = nsh_testing::Headless::start(config).unwrap();
        app.wait_for("engine-peer").unwrap();
        app.press("supported").unwrap();
        app.press("Fast").unwrap();
        app.wait_for("peer mode true").unwrap();
        app.press("engine-codex").unwrap();
        app.press("High").unwrap();
        app.wait_for("codex mode false").unwrap();
    }

    #[test]
    fn fast_picker_follows_capabilities_and_resets_for_ordinary_model() {
        let mut config = nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<FastPicker>());
        config.clock = nsh_engine::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
        let mut app = nsh_testing::Headless::start(config).unwrap();
        app.wait_for("engine-peer").unwrap();
        for kind in ["peer", "codex", "acp"] {
            app.press(&format!("engine-{kind}")).unwrap();
            app.press("supported").unwrap();
            app.wait_for("Fast").unwrap();
            app.press("Fast").unwrap();
            app.wait_for(&format!("{kind} mode true")).unwrap();
            assert!(
                app.screen()
                    .layout_nodes()
                    .iter()
                    .any(|n| n.test_id.as_deref() == Some("fast-indicator")),
                "{kind} missing indicator"
            );
            app.press("Fast").unwrap();
            app.wait_for(&format!("{kind} mode false")).unwrap();
            app.press("Fast").unwrap();
            app.press("ordinary").unwrap();
            app.wait_for(&format!("{kind} mode false")).unwrap();
            assert!(!app.shows("Fast"));
        }
    }

    #[test]
    fn r45f_runtime_picker_zero_flicker_pointer_cursor_and_engine_dedup() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        // 1. Engine deduplication across `decode_runtime_catalog_with_llm` AND `decode_runtime_directory`:
        //    duplicate `grok_build` instances (`nsh-engine-*` + `grok-build-default`) collapse to strictly 1!
        let instances: peer_contract::wire::Instances = serde_json::from_value(serde_json::json!({
            "instances": [
                {
                    "instanceId": "nsh-engine-1797936423850010000",
                    "kind": "acp",
                    "manifestId": "grok_build",
                    "displayName": "Grok Build",
                    "enabled": true,
                    "admitted": false
                },
                {
                    "instanceId": "grok-build-default",
                    "kind": "acp",
                    "manifestId": "grok-build",
                    "displayName": "Grok Build",
                    "enabled": true,
                    "admitted": true
                },
                {
                    "instanceId": "codex-default",
                    "kind": "codex",
                    "manifestId": "codex",
                    "displayName": "Codex",
                    "enabled": true,
                    "admitted": true
                }
            ],
            "discoveredInstances": []
        }))
        .unwrap();
        let catalog = crate::rpc::decode_runtime_catalog_with_llm(
            None,
            Some(&instances),
            None,
            &[],
            None,
            None,
        );
        let grok_count = catalog
            .engines
            .iter()
            .filter(|e| e.display_name == "Grok Build")
            .count();
        assert_eq!(
            grok_count, 1,
            "Grok Build must appear strictly ONCE in runtime catalog: {:?}",
            catalog.engines
        );
        let dir_state =
            crate::rpc::settings::decode_runtime_directory(Some(&instances), None, Some(&[]), None);
        let dir_grok_count = dir_state
            .entries
            .iter()
            .filter(|e| e.display_name == "Grok Build")
            .count();
        assert_eq!(
            dir_grok_count, 1,
            "Grok Build must appear strictly ONCE in settings runtime directory"
        );

        // 2. Headless UI gate: keep picker open across 15 streaming delta/status ticks +
        //    3 engine switches -> hard assert `picker_popover_mounts == 1`, pointer cursors
        //    on effort buttons/engine rows/model rows, default cursor on popover root, and
        //    composer editor occluded while picker is open so I-beam never bleeds through!
        let probe = crate::ui::runtime_fields::MountProbe::default();
        let probe_ctx = probe.clone();
        let ticks = Arc::new(AtomicUsize::new(0));
        let ticks_ctx = Arc::clone(&ticks);

        static SHARED_PROBE: std::sync::Mutex<Option<crate::ui::runtime_fields::MountProbe>> =
            std::sync::Mutex::new(None);
        static SHARED_TICKS: std::sync::Mutex<Option<Arc<AtomicUsize>>> =
            std::sync::Mutex::new(None);
        *SHARED_PROBE.lock().unwrap() = Some(probe_ctx);
        *SHARED_TICKS.lock().unwrap() = Some(ticks_ctx);

        #[component]
        fn PickerFlickerHarness() -> impl IntoElement {
            let probe = SHARED_PROBE.lock().unwrap().clone().unwrap_or_default();
            let ticks_arc = SHARED_TICKS.lock().unwrap().clone().unwrap_or_default();
            provide_context(probe);
            let theme = signal(FrostTheme::Paper);
            let strings = UiStrings::for_locale(Locale::ZhCn);
            let airspace = OverlayAirspaceCoordinator::new();
            airspace.set_open(OVERLAY_RUNTIME_CAPSULE, true);

            let mut snap = crate::state::RuntimeSnapshot {
                ready: true,
                connected: true,
                locale: "zh-CN".into(),
                ..Default::default()
            };
            snap.runtime_catalog = RuntimeCatalogState {
                roster_instances: None,
                loaded: true,
                engines: vec![
                    RuntimeEngineOption {
                        diagnostic: None,
                        id: "peer".into(),
                        kind: "peer".into(),
                        display_name: "Peer Core".into(),
                        instance_id: Some("peer-default".into()),
                        acp_product_id: None,
                        admitted: true,
                        models: vec![RuntimeModelOption {
                            supports_fast_mode: false,
                            id: "peer-m1".into(),
                            entry_id: None,
                            label: "Gemini Neon".into(),
                            provider_label: None,
                            model_slug: Some("gemini-neon".into()),
                            supported_efforts: vec![
                                "low".into(),
                                "medium".into(),
                                "high".into(),
                                "xhigh".into(),
                            ],
                            default_effort: Some("high".into()),
                            is_default: true,
                        }],
                        supported_efforts: vec![
                            "low".into(),
                            "medium".into(),
                            "high".into(),
                            "xhigh".into(),
                        ],
                    },
                    RuntimeEngineOption {
                        diagnostic: None,
                        id: "codex".into(),
                        kind: "codex".into(),
                        display_name: "Codex".into(),
                        instance_id: Some("codex-default".into()),
                        acp_product_id: None,
                        admitted: true,
                        models: vec![RuntimeModelOption {
                            supports_fast_mode: true,
                            id: "gpt-6.3-astra".into(),
                            entry_id: None,
                            label: "gpt-6.3-astra".into(),
                            provider_label: None,
                            model_slug: Some("gpt-6.3-astra".into()),
                            supported_efforts: vec!["low".into(), "medium".into(), "high".into()],
                            default_effort: Some("medium".into()),
                            is_default: true,
                        }],
                        supported_efforts: vec!["low".into(), "medium".into(), "high".into()],
                    },
                    RuntimeEngineOption {
                        diagnostic: None,
                        id: "grok-1".into(),
                        kind: "acp".into(),
                        display_name: "Grok Build".into(),
                        instance_id: Some("nsh-engine-1".into()),
                        acp_product_id: Some("grok_build".into()),
                        admitted: false,
                        models: vec![],
                        supported_efforts: vec![],
                    },
                    RuntimeEngineOption {
                        diagnostic: None,
                        id: "grok-2".into(),
                        kind: "acp".into(),
                        display_name: "Grok Build".into(),
                        instance_id: Some("grok-build-default".into()),
                        acp_product_id: Some("grok-build".into()),
                        admitted: true,
                        models: vec![],
                        supported_efforts: vec![],
                    },
                ],
            };
            let binding = Some(RuntimeBinding {
                kind: "peer".into(),
                instance_id: Some("peer-default".into()),
                model: Some("peer-m1".into()),
                effort: Some("high".into()),
                ..Default::default()
            });
            let mut bot = crate::rpc::BotListItem {
                workspace_id: "ws-1".into(),
                bot_id: "bot-1".into(),
                name: Some("大皮".into()),
                logical_conversation_id: "conv-1".into(),
                active_runtime_binding: binding.clone(),
                ..Default::default()
            };
            bot.profile.registration_id = Some("picker-registration".into());
            snap.bots.push(bot);
            snap.access_revisions.insert("ws-1".into(), 1);
            snap.access_policies.insert(
                "ws-1".into(),
                crate::rpc::WorkspaceAccessLevel::AskBeforeLocal,
            );
            snap.conversations.insert(
                "ws-1".into(),
                crate::state::ConversationThreadState {
                    logical_conversation_id: "conv-1".into(),
                    active_runtime: binding.clone(),
                    ..Default::default()
                },
            );
            assert!(snap.capture_input_source("ws-1").is_some());
            let fields = crate::ui::runtime_fields::RuntimeFields::new(&snap);
            let frame = signal(snap.clone());
            provide_context(fields);

            let open = signal(true);
            let picked = signal(binding);
            let draft = signal("正在输入草稿".to_owned());
            let quote = signal(None);
            let attachments = signal(Vec::new());
            let generating = signal(true);
            let editor = element_ref();
            let stream_tick = signal(0usize);

            let snap_tick = snap.clone();
            let tick_task = set_interval(std::time::Duration::from_millis(10), move || {
                let cur = stream_tick.get_untracked();
                if cur >= 15 {
                    return;
                }
                let next = cur + 1;
                stream_tick.set(next);
                ticks_arc.store(next, Ordering::SeqCst);
                let mut s = snap_tick.clone();
                s.generation = next as u64;
                s.conversations.get_mut("ws-1").unwrap().messages =
                    vec![crate::rpc::ConversationMessage {
                        id: "m-stream".into(),
                        role: crate::rpc::ConversationRole::Assistant,
                        content: format!("streaming delta #{next}"),
                        streaming: true,
                        ..Default::default()
                    }]
                    .into();
                fields.publish(frame, s);
            });
            cleanup(move || tick_task.cancel());

            let _ = (picked,);
            view().w(px(900.0)).h(px(640.0)).flex_col().child(
                crate::ui::composer::bot_composer_view(crate::ui::composer::ComposerViewProps {
                    theme,
                    strings,
                    workspace_id: "ws-1".into(),
                    conversation_id: "conv-1".into(),
                    bot_name: "大皮".into(),
                    draft,
                    quote,
                    attachments,
                    prediction_from_core: None,
                    generating,
                    editor,
                    narrow_three_pane: false,
                    access_level: crate::rpc::WorkspaceAccessLevel::AskBeforeLocal,
                    git_overview: None,
                    runtime_catalog: snap.runtime_catalog.clone(),
                    active_runtime: picked.get_untracked(),
                    runtime_popover_open: open,
                    airspace,
                    callbacks: crate::ui::composer::ComposerCallbacks {
                        on_send: Rc::new(|_| true),
                        on_stop: Rc::new(|| {}),
                        on_locate_quote: Rc::new(|_| {}),
                        on_switch_runtime: Rc::new(move |b, _| picked.set(Some(b))),
                        on_set_access: Rc::new(|_| {}),
                        on_set_git_base: Rc::new(|_, _| {}),
                        on_request_prediction: Rc::new(|_| {}),
                        on_cancel_prediction: Rc::new(|_| {}),
                    },
                }),
            )
        }

        let mut cfg =
            nsh_engine::EngineConfig::new(nsh_testing::windowed_root::<PickerFlickerHarness>());
        cfg.environment.os = nsh_core::platform::Os::MacOs;
        cfg.viewport = nsh_core::geometry::size(px(900.0), px(640.0));
        let mut app = nsh_testing::Headless::start(cfg).unwrap();
        let mut styles = std::collections::HashMap::new();
        let has_picker_node = |app: &mut nsh_testing::Headless| {
            app.screen()
                .layout_nodes()
                .iter()
                .any(|n| n.test_id.as_deref() == Some("runtime-picker-popover"))
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while std::time::Instant::now() < deadline {
            while let Some(b) = app.next_batch(std::time::Duration::from_millis(40)) {
                for item in b.items {
                    if let nsh_core::MountItem::ViewStyle { id, style } = item {
                        styles.insert(id, style);
                    }
                }
            }
            if has_picker_node(&mut app) {
                break;
            }
        }
        assert!(
            has_picker_node(&mut app),
            "runtime-picker-popover must be mounted"
        );

        // Duplicate Grok Build inside popover left list must collapse to strictly 1!
        let grok_nodes = app
            .screen()
            .layout_nodes()
            .into_iter()
            .filter(|n| n.text.as_ref().is_some_and(|t| t.text.text == "Grok Build"))
            .count();
        assert_eq!(grok_count, 1);
        assert_eq!(
            grok_nodes, 1,
            "Grok Build must render strictly ONCE inside picker"
        );

        // Verify composer editor is occluded (no native NSTextView I-beam bleed-through while picker open!)
        assert!(
            app.screen()
                .layout_nodes()
                .iter()
                .any(|n| n.test_id.as_deref() == Some("message-editor-occluded-mirror")),
            "draft mirror should be mounted while native NSTextView is occluded behind open picker"
        );

        // Verify pointer cursor on effort buttons, engine rows, model rows, and default cursor on popover!
        let nodes = app.screen().layout_nodes();
        let cursor_of = |id: u32| -> nsh_core::Cursor {
            styles
                .get(&id)
                .map(|s| s.cursor)
                .unwrap_or(nsh_core::Cursor::Auto)
        };
        let pop_node = nodes
            .iter()
            .find(|n| n.test_id.as_deref() == Some("runtime-picker-popover"))
            .expect("popover node");
        assert_eq!(
            cursor_of(pop_node.id),
            nsh_core::Cursor::Default,
            "popover root must carry Cursor::Default"
        );
        let eng_node = nodes
            .iter()
            .find(|n| n.test_id.as_deref() == Some("runtime-engine-codex"))
            .expect("codex engine row");
        assert_eq!(
            cursor_of(eng_node.id),
            nsh_core::Cursor::Pointer,
            "engine row must carry PointingHand cursor"
        );
        let model_node = nodes
            .iter()
            .find(|n| n.test_id.as_deref() == Some("runtime-model-peer-m1"))
            .expect("model row");
        assert_eq!(
            cursor_of(model_node.id),
            nsh_core::Cursor::Pointer,
            "model row must carry PointingHand cursor"
        );
        // Check effort buttons inside segmented control (`低`, `中`, `高`, `极高`) carry PointingHand!
        for label in ["低", "中", "高", "极高"] {
            let text_node = nodes
                .iter()
                .find(|n| n.text.as_ref().is_some_and(|t| t.text.text == label))
                .unwrap_or_else(|| panic!("effort button {label} must exist"));
            let mut cur = Some(text_node.id);
            let mut found_pointer = false;
            while let Some(vid) = cur {
                if cursor_of(vid) == nsh_core::Cursor::Pointer {
                    found_pointer = true;
                    break;
                }
                cur = nodes
                    .iter()
                    .find(|n| n.id == vid)
                    .map(|n| n.parent)
                    .filter(|p| *p != 0 && *p != vid);
            }
            assert!(
                found_pointer,
                "effort button {label} must have an ancestor button carrying PointingHand cursor"
            );
        }

        // Wait for all 15 background streaming delta ticks while picker stays open,
        // then perform 3 engine switches inside the picker!
        let tick_deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while ticks.load(Ordering::SeqCst) < 15 && std::time::Instant::now() < tick_deadline {
            app.wait(std::time::Duration::from_millis(20)).unwrap();
        }
        assert_eq!(ticks.load(Ordering::SeqCst), 15);
        app.press("id:runtime-engine-codex").unwrap();
        app.wait(std::time::Duration::from_millis(20)).unwrap();
        app.press("id:runtime-engine-peer").unwrap();
        app.wait(std::time::Duration::from_millis(20)).unwrap();
        app.press("id:runtime-engine-codex").unwrap();
        app.wait(std::time::Duration::from_millis(20)).unwrap();

        assert_eq!(
            probe.picker_popover_mounts.load(Ordering::SeqCst),
            1,
            "picker_popover_mounts MUST remain strictly 1 across 15 streaming ticks + 3 engine switches!"
        );
        assert_eq!(
            probe.runtime_capsule_mounts.load(Ordering::SeqCst),
            1,
            "runtime_capsule_mounts MUST remain strictly 1!"
        );
    }
}
