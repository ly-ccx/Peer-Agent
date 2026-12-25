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
    binding: Memo<Option<RuntimeBinding>>,
    anchor: Signal<nsh_core::element::ElementRef>,
    popover_open: Signal<bool>,
    airspace: OverlayAirspaceCoordinator,
    compact: bool,
    slot: Option<(Signal<Option<String>>, String)>,
) -> View {
    let live = use_context::<crate::ui::runtime_fields::RuntimeFields>();
    let button = if slot.is_some() {
        nsh_core::element::element_ref()
    } else {
        anchor.get_untracked()
    };
    view()
        .min_w_0()
        .element_ref(&button)
        .child(dynamic(move || {
            let slot = slot.clone();
            let routing = slot.is_some();
            let selected = slot
                .as_ref()
                .is_none_or(|(current, id)| current.get().as_ref() == Some(id));
            let binding = binding.get();
            let catalog = live
                .map(|f| f.catalog.get())
                .unwrap_or_else(|| catalog.clone());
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

            let _ = (hover_bg, ring);
            let is_form = !dark && use_context::<crate::ui::controls::RosterForm>().is_some();
            let has_slot = slot.is_some();
            crate::ui::controls::peer_pressable(theme, aria, move || {
                if let Some((active, id)) = &slot {
                    anchor.set(button);
                    active.set(Some(id.clone()));
                }
                let next = !popover_open.get_untracked();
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
            .bg(if selected && popover_open.get() {
                p.control_active
            } else if is_form || routing {
                p.control_composer
            } else {
                p.control_fill
            })
            .flex_row()
            .items_center()
            .gap(px(5.0))
            .min_w_0()
            .test_id("runtime-capsule")
            .child(executor_brand_icon(&kind, manifest.as_deref(), 14.0, dark))
            .when(routing, |r| {
                r.child(
                    text(
                        catalog
                            .engine_for_binding(binding.as_ref())
                            .map(|e| e.display_name.clone())
                            .unwrap_or_else(|| kind.clone()),
                    )
                    .text_size(px(FONT_SIZE_MICRO))
                    .text_color(p.graphite_soft)
                    .max_w(px(90.))
                    .truncate(),
                )
                .child(view().w(px(0.5)).h(px(12.)).bg(p.hairline))
            })
            .child(
                text(model_label)
                    .when(routing, |t| t.flex_1())
                    .text_size(px(FONT_SIZE_META))
                    .font_weight(FontWeight::MEDIUM)
                    .truncate()
                    .text_color(p.graphite_base),
            )
            .when(!effort_label.is_empty(), |r| {
                r.child(
                    text(format!("· {effort_label}"))
                        .text_size(px(FONT_SIZE_MICRO))
                        .whitespace_nowrap()
                        .text_color(p.graphite_soft),
                )
            })
            .when(
                binding.as_ref().is_some_and(|b| {
                    b.fast_mode == Some(true)
                        && catalog.engine_for_binding(Some(b)).is_some_and(|e| {
                            e.models.iter().any(|m| {
                                m.supports_fast_mode
                                    && b.model.as_deref().is_some_and(|id| m.matches_key(id))
                            })
                        })
                }),
                |v| {
                    v.child(
                        peer_icon(PeerIconName::Bolt, 14., p.graphite_base)
                            .test_id("fast-indicator"),
                    )
                },
            )
            .child(peer_icon(
                if selected && popover_open.get() {
                    PeerIconName::ChevronUp
                } else {
                    PeerIconName::ChevronDown
                },
                12.0,
                p.graphite_soft,
            ))
        }))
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
    let live = use_context::<crate::ui::runtime_fields::RuntimeFields>();
    let catalog = live.map(|f| f.catalog.get_untracked()).unwrap_or(catalog);
    let current_binding = choice.get_untracked();
    let initial_engine_id = catalog
        .engine_for_binding(current_binding.as_ref())
        .map(|e| e.id.clone())
        .unwrap_or_else(|| "peer".to_owned());
    let browsing_engine_id = signal(initial_engine_id);

    let active_model_initial = current_binding
        .as_ref()
        .and_then(|b| b.model.clone())
        .unwrap_or_default();
    let active_model_sig = signal(active_model_initial);
    let selected_effort_idx = signal(0usize);

    let dismiss = move || {
        popover_open.set(false);
        airspace.set_open(OVERLAY_RUNTIME_CAPSULE, false);
    };
    let catalog_for_choice = catalog.clone();
    // Track confirmed and optimistic model changes, including rollback.
    effect(move || {
        if let Some(binding) = choice.get()
            && let Some(engine) = catalog_for_choice.engine_for_binding(Some(&binding))
        {
            if browsing_engine_id.get_untracked() != engine.id {
                browsing_engine_id.set(engine.id.clone());
            }
            let model = binding.model.unwrap_or_default();
            if active_model_sig.get_untracked() != model {
                active_model_sig.set(model);
            }
        }
    });
    // Anchored NSH overlays can create a separate AppKit panel outside the
    // window. Keep the picker in the root and measure in scrolled page space.
    let trigger = signal(None);
    let height = signal(336_f32);
    effect(move || {
        let _viewport = nsh_core::element::window();
        let button = anchor.get();
        let _measure = spawn(async move {
            let _ = trigger.try_set(button.measure().await);
        });
    });
    overlay().w_full().h_full().pointer_events(move||presence.pointer()).accessibility_elements_hidden(move||!presence.interactive.get())
        .on_cancel(dismiss)
        .child(
            crate::ui::controls::PeerOverlayBackdrop::transparent(dismiss)
                .interactive_when(move || presence.interactive.get())
                .build(),
        )
        .child(
            presence.bind(view().absolute())
                .w(move ||px(480_f32.min(nsh_core::element::window().width.0-20.)))
                .on_layout(move |b:&nsh_core::Bounds<nsh_core::Points>|height.set(b.size.height.0))
                .left(move || {
                    let max = (nsh_core::element::window().width.0-490.).max(10.);
                    px(trigger.get().map_or(max,|m|(m.page.x.0+m.frame.size.width.0-480.).clamp(10.,max)))
                })
                .top(move || {
                    let limit=(nsh_core::element::window().height.0-height.get()-10.).max(10.);
                    px(trigger.get().map_or(limit,|m|{
                        let below=m.page.y.0+m.frame.size.height.0+6.;
                        let above=m.page.y.0-height.get()-6.;
                        if below<=limit {below.max(10.)} else {above.clamp(10.,limit)}
                    }))
                })
                .child(dynamic(move || {
                    let p = crate::ui::surface_effects::panel_palette(
                        theme.get(),
                        crate::ui::surface_effects::Panel::Composer,
                    );
                    let dark = theme.get().is_dark();
                    let catalog=live.map(|f|f.catalog.get()).unwrap_or_else(||catalog.clone());
                    let active_eid = browsing_engine_id.get();
                    let active_engine: Option<&RuntimeEngineOption> = catalog
                        .engines
                        .iter()
                        .find(|e| e.id == active_eid)
                        .or_else(|| catalog.engines.first());

                    let engines = &catalog.engines;
                    let heading = |title: &'static str| {
                        text(title).px(px(16.)).pt(px(12.)).pb(px(7.))
                            .text_size(px(FONT_SIZE_MICRO))
                            .font_weight(FontWeight::MEDIUM).text_color(p.graphite_fade)
                    };
                    let rows = || view().w_full().px(px(8.)).pb(px(8.)).flex_col().gap(px(3.));
                    let mut left_col = rows();
                    for eng in engines {
                        let eid = eng.id.clone();
                        let kind=eng.kind.clone();
                        let instance=eng.instance_id.clone();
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
                            crate::ui::controls::PeerSelectableRow::new(
                                theme,
                                crate::ui::controls::RowSurface::Paper,
                                eng.display_name.clone(),
                            )
                            .selected(selected)
                            .radius(RADIUS_ROW)
                            .on_press(move || {
                                if let Some(previous) = choice.get_untracked().filter(|binding| {
                                    binding.kind == kind && binding.instance_id == instance
                                }) {
                                    active_model_sig.set(previous.model.unwrap_or_default());
                                } else if !default_mid.is_empty() {
                                    active_model_sig.set(default_mid.clone());
                                }
                                browsing_engine_id.set(eid.clone());
                            })
                            .build()
                            .px(px(8.0))
                            .py(px(6.0))
                            .when(selected, |r| r.bg(p.control_fill))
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

                    let mut right_col = rows();
                    let engine=active_engine.cloned();
                    let selected_model=computed(move||{
                        let current=active_model_sig.get();
                        engine.as_ref().and_then(|eng|{
                            eng.models.iter().find(|m|m.matches_key(&current))
                            .or_else(||eng.models.iter().find(|m|m.is_default))
                            .or_else(||eng.models.first()).map(|m|m.id.clone())
                        })
                    });
                    if let Some(eng)=active_engine {
                        if eng.models.is_empty() && eng.admitted && eng.kind=="acp" {
 let commit=on_commit.clone();
 let next=RuntimeBinding{kind:eng.kind.clone(),instance_id:eng.instance_id.clone(),acp_product_id:eng.acp_product_id.clone(),model:None,effort:None,fast_mode:None}.sanitized_for_rpc();
 let label=if strings.locale.is_zh(){"引擎自动选模"}else{"Automatic model selection"};
 right_col=right_col.child(crate::ui::controls::PeerSelectableRow::new(theme,crate::ui::controls::RowSurface::OptionStrip,label).radius(RADIUS_ROW).on_press(move||commit(next.clone())).build().p(px(8.)).child(text(label).text_size(px(FONT_SIZE_META)).text_color(p.graphite_base)));
 } else if eng.models.is_empty() {
                            right_col = right_col.child(
                                text(match (eng.diagnostic.as_deref(),strings.locale.is_zh()){
                                    (Some("runtime_account_unverified"),true)=>"请在设置的执行引擎中配置此账号，再检查可用模型。",
                                    (Some("runtime_account_unverified"),false)=>"Configure this account in the engine settings, then check for models.",
                                    (Some(_),true)=>"未能获取模型，请在设置中检查此引擎。",
                                    (Some(_),false)=>"Could not load models. Check this engine in Settings.",
                                    _=>strings.runtime_no_models,
                                })
                                    .px(px(8.0))
                                    .py(px(12.0))
                                    .text_size(px(FONT_SIZE_META))
                                    .text_color(p.graphite_mute),
                            );
                        } else {
                            let is_peer = eng.kind.eq_ignore_ascii_case("peer");
                            let current=selected_model.get_untracked();
                            let mut visible:Vec<_>=eng.models.iter().collect();
                            if let Some(i)=visible.iter().position(|m|current.as_ref()==Some(&m.id)) && i>=5 {
                                let chosen=visible.remove(i);
                                visible.insert(0,chosen);
                            }
                            for model in visible {
                                let mid=model.id.clone();
                                let is_selected = computed(move||selected_model.with(|id|id.as_ref()==Some(&mid)));
                                let hover_bg = p.menu_item_hover;
                                let commit_cb = Rc::clone(&on_commit);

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
                                let next_binding = RuntimeBinding {fast_mode: None,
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
                                    crate::ui::controls::PeerSelectableRow::new(
                                        theme,
                                        crate::ui::controls::RowSurface::Paper,
                                        safe_label.clone(),
                                    )
                                    .selected_when(move || is_selected.get())
                                    .radius(RADIUS_ROW)
                                    .on_press(move || commit_cb(next_binding.clone()))
                                    .build()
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
                                    .child(when(move || is_selected.get(), move || peer_icon(
                                        PeerIconName::Check,
                                        13.0,
                                        p.graphite_base,
                                    ))),
                                );
                            }
                        }
                    }

                    // Follow confirmations and rollbacks without recreating either list.
                    let effort_engine=active_engine.cloned();
                    let on_commit=on_commit.clone();
                    let effort_bar=dynamic(move||{
                    let effective_model_for_engine=selected_model.get();
                    let active_engine=effort_engine.as_ref();
                    let effort_segments=active_engine.filter(|eng|!eng.models.is_empty()).map(|eng|unique_effort_segments(&eng.efforts_for_model(effective_model_for_engine.as_deref()),strings)).unwrap_or_default();
                    let model=active_engine.and_then(|e|e.models.iter().find(|m|Some(&m.id)==effective_model_for_engine.as_ref()));
                    let supports_fast=model.is_some_and(|m|m.supports_fast_mode);
                    let mut footer=view().w_full().px(px(12.)).py(px(10.)).bg(p.control_fill.opacity(0.45)).flex_row().items_center().gap(px(8.));
                    let segments=effort_segments.clone();
                    effect(move || {
                        let value=choice.get().and_then(|b| b.effort).unwrap_or_default();
                        let label=strings.effort_display_label(&value);
                        let pos=segments.iter().position(|(wire,lbl)| wire==&value || (!value.is_empty() && lbl==&label)).unwrap_or_default();
                        selected_effort_idx.set(pos);
                    });

                    if let Some(eng) = active_engine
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
                                    let binding = RuntimeBinding {fast_mode: choice.get_untracked().and_then(|b|b.fast_mode).filter(|_|supports_fast),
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

                        if effort_segments.len()<5 {
                            footer=footer.child(text(strings.runtime_effort_heading).text_size(px(FONT_SIZE_MICRO)).font_weight(FontWeight::MEDIUM).whitespace_nowrap().text_color(p.graphite_soft));
                        }
                        footer=footer.child(effort_seg);
                    }
                    if let (Some(eng),Some(model))=(active_engine, model.filter(|m|m.supports_fast_mode)) {
                        let current=choice.get().filter(|b|b.kind==eng.kind && b.instance_id.as_ref().is_none_or(|id|Some(id)==eng.instance_id.as_ref()) && b.model.as_deref().is_some_and(|id|model.matches_key(id)));
                        let enabled=current.as_ref().is_some_and(|b| b.fast_mode==Some(true));
                        let next=RuntimeBinding{
                            kind:eng.kind.clone(),instance_id:eng.instance_id.clone(),model:Some(model.id.clone()),
                            effort:current.and_then(|b|b.effort).or_else(||model.default_effort.clone()),
                            acp_product_id:eng.acp_product_id.clone(),fast_mode:Some(!enabled)
                        }.sanitized_for_rpc();
                        let commit=on_commit.clone();
                        let label=if strings.locale.is_zh(){"快速"}else{"Fast"};
                        let (_bg, _fg) = if enabled {
                            (p.keycap_bg, p.keycap_fg)
                        } else {
                            (p.control_fill, p.graphite_soft)
                        };
                        footer = footer.child(view().flex_1()).child(
                            if enabled {
                                crate::ui::controls::PeerButton::primary(theme, label)
                            } else {
                                crate::ui::controls::PeerButton::secondary(theme, label)
                            }
                            .height(28.0)
                            .padding_x(10.0)
                            .radius(RADIUS_PILL)
                            .icon_leading(PeerIconName::Bolt, 14.0)
                            .selected_when(move || enabled)
                            .on_press(move || commit(next.clone()))
                            .build()
                            .test_id("fast-mode")
                            .project_checked(enabled),
                        );
                    }
                    if supports_fast || !effort_segments.is_empty(){footer}else{view()}
                    });

                    popover(theme, Panel::Composer)
                        .w_full()
                        .flex_col()
                        .child(
                            view()
                                .w_full()
                                .max_h(px(280.0))
                                .flex_row()
                                .items_stretch()
                                .child(view().w(px(174.)).flex_shrink_0().flex_col()
                                    .child(heading(strings.runtime_engines_heading))
                                    .child(scroll().w_full().max_h(px(237.)).child(left_col)))
                                .child(view().w(px(0.5)).flex_shrink_0().bg(p.hairline))
                                .child(view().flex_1().min_w_0().flex_col()
                                    .child(heading(strings.runtime_models_heading).test_id("runtime-picker-models"))
                                    .child(scroll().w_full().max_h(px(237.)).child(right_col))),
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
        let theme = signal(FrostTheme::Paper);
        let strings = UiStrings::for_locale(Locale::En);
        let open = signal(true);
        let presence = crate::ui::motion::Presence::popover(move || open.get());
        let airspace = OverlayAirspaceCoordinator::new();
        let anchor = signal(nsh_core::element::element_ref());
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
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            })
            .collect();
        let catalog = RuntimeCatalogState {
            loaded: true,
            engines,
        };
        let picked = signal(Some(RuntimeBinding {
            kind: "peer".into(),
            model: Some("ordinary".into()),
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
                    format!("{} mode {}", b.kind, b.fast_mode.unwrap_or(false))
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
}
