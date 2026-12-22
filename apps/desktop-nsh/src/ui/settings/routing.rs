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
        airspace::OverlayAirspaceCoordinator,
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

    let live = use_context::<crate::ui::runtime_fields::RuntimeFields>()
        .map(|f| f.routing)
        .unwrap_or_else(|| signal(routing.clone()));
    let active_slot = signal(Option::<String>::None);
    let runtime_anchor = signal(nsh_core::element::element_ref());
    let popover_open = signal(false);

    let mut roles_card = settings_section_card(
        theme,
        if zh {
            "Agent 协作角色"
        } else {
            "Role-Based Routing"
        },
        Some(
            if zh {
                "点击右侧的模型可单独调整角色设置。"
            } else {
                "Choose a model and reasoning effort for each role."
            }
            .to_owned(),
        ),
    );

    for role in &routing.roles {
        let rid = role.role_id.clone();
        let role_id = rid.clone();
        let binding = computed(move || {
            live.with(|r| {
                r.roles
                    .iter()
                    .find(|row| row.role_id == role_id)
                    .map(|row| row.binding.clone())
            })
        });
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
            unified_runtime_capsule_trigger(
                theme,
                strings,
                cat_row,
                binding,
                runtime_anchor,
                popover_open,
                airspace,
                false,
                Some((active_slot, rid)),
            ),
        ));
    }
    let primary_binding = computed(move || live.with(|r| Some(r.primary.clone())));
    let fallback_binding = computed(move || live.with(|r| r.fallback.clone()));
    let cat_primary = catalog.clone();
    let cat_fallback = catalog.clone();
    let cat_pop = catalog;

    let picker_motion = crate::ui::motion::Presence::popover(move || {
        popover_open.get() && active_slot.get().is_some()
    });
    let popover_layer = when(
        move || picker_motion.mounted.get(),
        move || {
            let slot_id = active_slot.get().unwrap_or_else(|| "primary".to_owned());
            let active_id = slot_id.clone();
            let current_binding = computed(move || {
                live.with(|r| match active_id.as_str() {
                    "primary" => Some(r.primary.clone()),
                    "fallback" => r.fallback.clone(),
                    _ => r
                        .roles
                        .iter()
                        .find(|r| r.role_id == active_id)
                        .map(|r| r.binding.clone()),
                })
            });
            let cb = Rc::clone(&on_update_slot);
            let slot_commit = slot_id;
            unified_runtime_popover_overlay(
                picker_motion,
                theme,
                strings,
                cat_pop.clone(),
                current_binding,
                runtime_anchor,
                popover_open,
                airspace,
                Rc::new(move |next_binding| {
                    cb(slot_commit.clone(), next_binding);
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
                        "为主对话、备选方案和各个角色选择执行引擎、模型与思考力度。"
                    } else {
                        "Choose an engine, model and reasoning effort for each role."
                    })
                    .text_size(px(FONT_SIZE_META))
                    .text_color(p.graphite_soft),
                ),
        )
        .child(
            settings_section_card(
                theme,
                if zh { "默认模型与备选模型" } else { "Primary & Fallback" },
                Some(
                    if zh {
                        "主模型受限或不可用时，自动尝试备选模型。"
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
                unified_runtime_capsule_trigger(
                        theme,
                        strings,
                        cat_primary,
                        primary_binding,
                        runtime_anchor,
                        popover_open,
                        airspace,
                        false,
                    Some((active_slot,"primary".into())),),
            ))
            .child(settings_row(
                theme,
                if zh { "备选模型" } else { "Fallback engine" },
                Some(
                    if zh {
                        "主模型限流或网络异常时自动回退"
                    } else {
                        "Automatic failover when primary hits quota limits"
                    }
                    .to_owned(),
                ),
                unified_runtime_capsule_trigger(
                        theme,
                        strings,
                        cat_fallback,
                        fallback_binding,
                        runtime_anchor,
                        popover_open,
                        airspace,
                        false,
                    Some((active_slot,"fallback".into())),),
            )),
        )
        .child(roles_card)
        .child(popover_layer)
}
