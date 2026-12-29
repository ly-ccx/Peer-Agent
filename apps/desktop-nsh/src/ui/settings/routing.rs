//! New Bot defaults in the shared engine page header.
use std::rc::Rc;

use nsh_core::{
    element::{View, overlay},
    geometry::px,
    prelude::*,
};

use crate::{
    rpc::{ModelRoutingState, RuntimeBinding, RuntimeCatalogState},
    ui::{
        airspace::OverlayAirspaceCoordinator,
        composer::runtime_capsule::{
            unified_runtime_capsule_trigger, unified_runtime_popover_overlay,
        },
        controls::popover_card,
        i18n::{Locale, UiStrings},
        icons::{PeerIconName, executor_brand_icon, peer_icon},
        theme::FrostTheme,
    },
};

#[allow(clippy::too_many_arguments)]
pub fn new_bot_defaults(
    theme: Signal<FrostTheme>,
    locale: Locale,
    routing: ModelRoutingState,
    catalog: RuntimeCatalogState,
    airspace: OverlayAirspaceCoordinator,
    on_update_slot: Rc<dyn Fn(String, RuntimeBinding)>,
) -> View {
    let zh = locale.is_zh();
    let strings = UiStrings::for_locale(locale);

    let live = use_context::<crate::ui::runtime_fields::RuntimeFields>()
        .map(|f| f.routing)
        .unwrap_or_else(|| signal(routing.clone()));
    let active_slot = signal(Option::<String>::None);
    let runtime_anchor = signal(nsh_core::element::element_ref());
    let popover_open = signal(false);

    let primary_binding = computed(move || live.with(|r| Some(r.primary.clone())));
    let fallback_binding = computed(move || live.with(|r| r.fallback.clone()));
    let cat_primary = catalog.clone();
    let cat_fallback = catalog.clone();
    let cat_pop = catalog.clone();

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
                    _ => None,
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

    let open = signal(
        crate::ui::surface_effects::capture()
            && std::env::var("PEER_NSH_CAPTURE_SUITE")
                .is_ok_and(|s| s == "r39-settings-engines-plan-a-popover"),
    );
    let button = nsh_core::element::element_ref();
    let bounds = signal(None);
    effect(move || {
        let _viewport = nsh_core::element::window();
        if open.get() {
            let _measure = spawn(async move {
                let _ = bounds.try_set(button.measure().await);
            });
        }
    });
    let label = if zh { "默认与备选" } else { "Defaults" };
    let trigger =
        crate::ui::controls::peer_pressable(theme, label, move || open.set(!open.get_untracked()))
            .element_ref(&button)
            .test_id("engine-defaults-trigger")
            .flex_row()
            .items_center()
            .gap(px(7.))
            .px(px(11.))
            .h(px(30.))
            .rounded(px(crate::ui::theme::RADIUS_CHIP))
            .bg(move || {
                let p = theme.get().palette();
                if open.get() {
                    p.paper_raised
                } else {
                    p.control_fill
                }
            })
            .child(
                text(label)
                    .text_size(px(11.5))
                    .text_color(move || theme.get().palette().graphite_soft),
            )
            .child(
                view()
                    .w(px(0.5))
                    .h(px(11.))
                    .bg(move || theme.get().palette().hairline),
            )
            .child(dynamic(move || {
                let p = theme.get().palette();
                let (kind, manifest, model, _) =
                    crate::ui::composer::runtime_capsule::resolve_capsule_summary(
                        &catalog,
                        primary_binding.get().as_ref(),
                        strings,
                    );
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(5.))
                    .child(executor_brand_icon(
                        &kind,
                        manifest.as_deref(),
                        15.,
                        theme.get().is_dark(),
                    ))
                    .child(
                        text(model)
                            .max_w(px(200.))
                            .truncate()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.graphite_base),
                    )
                    .child(peer_icon(
                        if open.get() {
                            PeerIconName::ChevronUp
                        } else {
                            PeerIconName::ChevronDown
                        },
                        12.,
                        p.graphite_soft,
                    ))
            }));
    let presence = crate::ui::motion::Presence::popover(move || open.get());
    let layer = when(
        move || presence.mounted.get(),
        move || {
            let dismiss = move || open.set(false);
            let row =
                |name: &'static str, hint: &'static str, slot: &'static str, catalog, binding| {
                    view()
                        .w_full()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .py(px(8.))
                        .child(
                            view()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    text(name)
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(move || theme.get().palette().graphite_base),
                                )
                                .child(
                                    text(hint)
                                        .text_size(px(11.))
                                        .text_color(move || theme.get().palette().graphite_soft),
                                ),
                        )
                        .child(unified_runtime_capsule_trigger(
                            theme,
                            strings,
                            catalog,
                            binding,
                            runtime_anchor,
                            popover_open,
                            airspace,
                            false,
                            Some((active_slot, slot.into())),
                        ))
                };
            overlay()
                .w_full()
                .h_full()
                .on_cancel(dismiss)
                .pointer_events(move || presence.pointer())
                .child(
                    crate::ui::controls::PeerOverlayBackdrop::transparent(dismiss)
                        .interactive_when(move || presence.interactive.get())
                        .build(),
                )
                .child(
                    presence
                        .bind(view().absolute())
                        .top(move || {
                            px(bounds
                                .get()
                                .map_or(68., |m| m.page.y.0 + m.frame.size.height.0 + 8.))
                        })
                        .left(move || {
                            let max = (nsh_core::element::window().width.0 - 450.).max(10.);
                            px(bounds.get().map_or(max, |m| {
                                (m.page.x.0 + m.frame.size.width.0 + 76. - 440.).clamp(10., max)
                            }))
                        })
                        .child(
                            popover_card(theme)
                                .test_id("engine-defaults-panel")
                                .rounded(px(crate::ui::theme::RADIUS_SHEET))
                                .w(px(440.))
                                .p(px(16.))
                                .flex_col()
                                .child(
                                    view()
                                        .w_full()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .mb(px(12.))
                                        .child(
                                            text(if zh {
                                                "默认与限流备选"
                                            } else {
                                                "Default and fallback"
                                            })
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(move || {
                                                theme.get().palette().graphite_base
                                            }),
                                        )
                                        .child(
                                            text(if zh {
                                                "改即自动保存"
                                            } else {
                                                "Saved automatically"
                                            })
                                            .text_size(px(11.))
                                            .text_color(move || {
                                                theme.get().palette().graphite_soft
                                            }),
                                        ),
                                )
                                .child(row(
                                    if zh { "新建 Bot 默认" } else { "New Bots" },
                                    if zh {
                                        "不影响已有 Bot"
                                    } else {
                                        "New Bots only"
                                    },
                                    "primary",
                                    cat_primary.clone(),
                                    primary_binding,
                                ))
                                .child(row(
                                    if zh { "限流自动备选" } else { "Fallback" },
                                    if zh {
                                        "超额时自动兜底"
                                    } else {
                                        "On rate limit"
                                    },
                                    "fallback",
                                    cat_fallback.clone(),
                                    fallback_binding,
                                )),
                        ),
                )
        },
    );
    trigger.child(layer).child(popover_layer)
}
