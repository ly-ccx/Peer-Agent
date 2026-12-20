//! Settings Center `routing` panel.
//!
//! Primary model, fallback model, and role assignments ALL strictly reuse the Wave 2
//! unified 3-in-1 Engine + Model + Reasoning Effort selector (`unified_runtime_capsule_trigger`
//! and `unified_runtime_popover_overlay`), driven 100% dynamically by Peer Core's
//! `RuntimeCatalogState` with zero split dropdowns and zero hardcoded models/efforts.

#![forbid(unsafe_code)]

use std::rc::Rc;

use nsh_core::{element::View, geometry::px, prelude::*};

use crate::{
    rpc::{ModelRoutingState, RuntimeBinding, RuntimeCatalogState},
    ui::{
        airspace::{OVERLAY_RUNTIME_CAPSULE, OverlayAirspaceCoordinator},
        composer::runtime_capsule::{
            unified_runtime_capsule_trigger, unified_runtime_popover_overlay,
        },
        controls::{settings_row, settings_section_card},
        i18n::{Locale, UiStrings},
        theme::{FONT_SIZE_DISPLAY, FONT_SIZE_META, FrostTheme},
    },
};

/// Renders the Model Routing (`routing`) page reusing the unified 3-in-1 runtime selector.
#[allow(clippy::too_many_arguments)]
pub fn routing_settings_view(
    theme: Signal<FrostTheme>,
    locale: Locale,
    routing: ModelRoutingState,
    catalog: RuntimeCatalogState,
    airspace: OverlayAirspaceCoordinator,
    on_update_slot: Rc<dyn Fn(String, RuntimeBinding)>,
) -> View {
    let zh = locale.is_zh();
    let strings = UiStrings::for_locale(locale);
    let p = theme.get().palette();

    let active_slot = signal(Option::<String>::None);
    let popover_open = signal(false);

    let mut roles_card = settings_section_card(
        theme,
        if zh { "角色分工与专项路由" } else { "Role-Based Routing" },
        Some(
            if zh {
                "每个角色统一使用「引擎 + 模型 + 思考力度」三合一选择器，全部档位由本机 Core 动态探测驱动。"
            } else {
                "Every role uses the unified Engine + Model + Effort selector hydrated dynamically by Core."
            }
            .to_owned(),
        ),
    );

    for role in &routing.roles {
        let rid = role.role_id.clone();
        let binding = role.binding.clone();
        let trigger_open = signal(false);
        let label = if zh {
            role.label_zh.clone()
        } else {
            role.label_en.clone()
        };
        let desc = if zh {
            role.description_zh.clone()
        } else {
            role.description_en.clone()
        };
        let cat_row = catalog.clone();

        roles_card = roles_card.child(settings_row(
            theme,
            label,
            Some(desc),
            view()
                .on_press(move || {
                    active_slot.set(Some(rid.clone()));
                    popover_open.set(true);
                    airspace.set_open(OVERLAY_RUNTIME_CAPSULE, true);
                })
                .child(unified_runtime_capsule_trigger(
                    theme,
                    strings,
                    cat_row,
                    Some(binding),
                    trigger_open,
                    airspace,
                    false,
                )),
        ));
    }

    let primary_open = signal(false);
    let fallback_open = signal(false);
    let primary_binding = routing.primary.clone();
    let fallback_binding = routing.fallback.clone();
    let cat_primary = catalog.clone();
    let cat_fallback = catalog.clone();
    let cat_pop = catalog;
    let routing_for_pop = routing;

    let popover_layer = when(
        move || popover_open.get() && active_slot.get().is_some(),
        move || {
            let slot_id = active_slot.get().unwrap_or_else(|| "primary".to_owned());
            let current_binding = if slot_id == "primary" {
                Some(routing_for_pop.primary.clone())
            } else if slot_id == "fallback" {
                routing_for_pop.fallback.clone()
            } else {
                routing_for_pop
                    .roles
                    .iter()
                    .find(|r| r.role_id == slot_id)
                    .map(|r| r.binding.clone())
            };
            let cb = Rc::clone(&on_update_slot);
            let slot_commit = slot_id;
            unified_runtime_popover_overlay(
                theme,
                strings,
                cat_pop.clone(),
                current_binding,
                popover_open,
                airspace,
                Rc::new(move |next_binding| {
                    cb(slot_commit.clone(), next_binding);
                    active_slot.set(None);
                }),
            )
        },
    );

    view()
        .w_full()
        .flex_col()
        .gap(px(24.0))
        .child(
            view()
                .flex_col()
                .gap(px(4.0))
                .child(
                    text(if zh {
                        "引擎与模型分工"
                    } else {
                        "Engine & Model Routing"
                    })
                    .text_size(px(FONT_SIZE_DISPLAY))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.graphite_base),
                )
                .child(
                    text(if zh {
                        "为主对话、备选回退及各协作角色分配执行引擎、模型与思考力度（零硬编码模型目录）。"
                    } else {
                        "Assign primary, fallback, and role-specific runtimes using dynamic Core catalogs."
                    })
                    .text_size(px(FONT_SIZE_META))
                    .text_color(p.graphite_soft),
                ),
        )
        .child(
            settings_section_card(
                theme,
                if zh { "主模型与备选回退" } else { "Primary & Fallback" },
                Some(
                    if zh {
                        "当主渠道限流或不可用时，按备选回退配置平滑接管。"
                    } else {
                        "Smoothly falls back when the primary channel is rate-limited or unavailable."
                    }
                    .to_owned(),
                ),
            )
            .child(settings_row(
                theme,
                if zh { "全局默认主模型" } else { "Global primary" },
                Some(
                    if zh {
                        "新机器人与未单独指定引擎的对话默认采用此配置"
                    } else {
                        "Used by default for new bots and conversations"
                    }
                    .to_owned(),
                ),
                view()
                    .on_press(move || {
                        active_slot.set(Some("primary".to_owned()));
                        popover_open.set(true);
                        airspace.set_open(OVERLAY_RUNTIME_CAPSULE, true);
                    })
                    .child(unified_runtime_capsule_trigger(
                        theme,
                        strings,
                        cat_primary,
                        Some(primary_binding),
                        primary_open,
                        airspace,
                        false,
                    )),
            ))
            .child(settings_row(
                theme,
                if zh { "备选回退模型" } else { "Fallback engine" },
                Some(
                    if zh {
                        "主模型限流或网络异常时自动回退"
                    } else {
                        "Automatic failover when primary hits quota limits"
                    }
                    .to_owned(),
                ),
                view()
                    .on_press(move || {
                        active_slot.set(Some("fallback".to_owned()));
                        popover_open.set(true);
                        airspace.set_open(OVERLAY_RUNTIME_CAPSULE, true);
                    })
                    .child(unified_runtime_capsule_trigger(
                        theme,
                        strings,
                        cat_fallback,
                        fallback_binding,
                        fallback_open,
                        airspace,
                        false,
                    )),
            )),
        )
        .child(roles_card)
        .child(popover_layer)
}
