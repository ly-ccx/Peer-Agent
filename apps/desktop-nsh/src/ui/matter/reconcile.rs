use super::*;
use crate::{
    state::{RuntimeBridge, worker_recovery},
    ui::{
        controls::{PeerAsyncAction, PeerButtonVariant, async_button},
        icons::PeerIconName,
        runtime_fields::RuntimeFields,
    },
};
use std::sync::Arc;

pub(crate) fn button(theme: Signal<FrostTheme>, mid: String) -> impl IntoElement {
    let fields = use_context::<RuntimeFields>();
    let bridge = use_context::<Arc<RuntimeBridge>>().unwrap_or_else(RuntimeBridge::global);
    let action = PeerAsyncAction::new();
    dynamic(move || {
        let fields = fields?;
        let (req, zh) = fields.live.with(|s| {
            Some((
                worker_recovery::offered(s, &mid)?,
                s.locale.starts_with("zh"),
            ))
        })?;
        let action = action.clone();
        let bridge = bridge.clone();
        Some(
            async_button(
                theme,
                PeerButtonVariant::Secondary,
                action.clone(),
                if zh {
                    "核对执行效果"
                } else {
                    "Review effects"
                },
                Some(PeerIconName::Refresh),
                move |op| {
                    let bridge = bridge.clone();
                    let req = req.clone();
                    let action = action.clone();
                    let _job = spawn(async move {
                        if bridge.reconcile_worker(req).await {
                            action.settle_success(op, None);
                        } else {
                            action.settle_error(
                                op,
                                if zh { "请重试" } else { "Try again" }.into(),
                                true,
                                false,
                            );
                        }
                    });
                },
            )
            .test_id("matter-reconcile-effects"),
        )
    })
}

/// Derive the alert from the live, authorized slot. Historical notices remain
/// in the timeline but must never resurrect a resolved action on refresh.
pub(crate) fn alert(theme: Signal<FrostTheme>, workspace: String, zh: bool) -> impl IntoElement {
    let projection = use_context::<RuntimeFields>().map(|fields| fields.projection(&workspace));
    dynamic(move || {
        projection?.with(|snapshot| {
            let snapshot = snapshot.as_ref()?;
            let item = snapshot.items.iter().find(|item| {
                !item.archived && snapshot.actions.iter().any(|a| {
                    a.enabled && a.kind=="reconcile"
                    && item.action_ids.contains(&a.action_id)
                    && matches!(&a.subject, peer_contract::projection::ActionSubject::Matter {matter_id} if matter_id==&item.matter_id)
                })
            })?;
            let number = item.number.map(|n| format!("#{n} ")).unwrap_or_default();
            let reason = if zh {
                "执行中断，写入结果尚未确认。保留改动并交由主 Bot 继续核查。"
            } else {
                "Unconfirmed changes after interruption. Keep them and ask the bot to review."
            };
            let palette = theme.get().palette();
            Some(view().w_full().flex_row().items_center().gap(px(8.)).px(px(12.)).py(px(7.))
                .child(text(format!("{number}{reason}")).flex_1().text_color(palette.graphite_base))
                .child(button(theme,item.matter_id.clone())))
        })
    })
}
