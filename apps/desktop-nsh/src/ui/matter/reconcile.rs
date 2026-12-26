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

/// Derive truthful inline banner text from Core's `MatterPresentationV1`
/// single source of truth so read-only tasks never claim unconfirmed writes.
pub(crate) fn alert_text(item: &crate::rpc::MatterProjectionItem, zh: bool) -> String {
    let number = item.number.map(|n| format!("#{n} ")).unwrap_or_default();
    let reason = item
        .presentation
        .as_ref()
        .and_then(|p| p.detail_line.as_ref())
        .map(|t| if zh { t.zh.trim() } else { t.en.trim() })
        .filter(|s| !s.is_empty())
        .unwrap_or(if zh {
            "执行中途中断，待你核对后交由主 Bot 继续处理。"
        } else {
            "Interrupted mid-run. Review and hand back to the bot."
        });
    format!("{number}{reason}")
}

/// Derive the alert from the live, authorized slot. Historical notices remain
/// in the timeline but must never resurrect a resolved action on refresh.
pub(crate) fn alert(theme: Signal<FrostTheme>, workspace: String, zh: bool) -> impl IntoElement {
    let fields = use_context::<RuntimeFields>();
    let projection = fields.map(|f| f.projection(&workspace));
    dynamic(move || {
        if fields.is_some_and(|f| f.live.with(|s| s.host_activating)) {
            return None;
        }
        projection?.with(|snapshot| {
            let snapshot = snapshot.as_ref()?;
            let item = snapshot.items.iter().find(|item| {
                !item.archived && snapshot.actions.iter().any(|a| {
                    a.offered() && a.kind=="reconcile"
                    && item.action_ids.contains(&a.action_id)
                    && matches!(&a.subject, peer_contract::projection::ActionSubject::Matter {matter_id} if matter_id==&item.matter_id)
                })
            })?;
            let line = alert_text(item, zh);
            let palette = theme.get().palette();
            Some(view().w_full().flex_row().items_center().gap(px(8.)).px(px(12.)).py(px(7.))
                .child(text(line).flex_1().text_color(palette.graphite_base))
                .child(button(theme,item.matter_id.clone())))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::{LocalizedText, MatterPresentationV1, MatterProjectionItem};

    #[test]
    fn readonly_reconcile_alert_never_claims_unconfirmed_writes() {
        let ro_item = MatterProjectionItem {
            matter_id: "m-78".into(),
            number: Some(78),
            presentation: Some(MatterPresentationV1 {
                detail_line: Some(LocalizedText::new(
                    "只读任务执行中断，未写入工作区文件，核对后可交由主 Bot 继续处理。",
                    "Read-only task was interrupted with no workspace writes. Review to hand back to the bot.",
                )),
                ..Default::default()
            }),
            ..Default::default()
        };
        let zh_text = alert_text(&ro_item, true);
        assert!(zh_text.starts_with("#78 "));
        assert!(!zh_text.contains("写入结果尚未确认"));
        assert!(!zh_text.contains("保留改动"));

        let fallback_item = MatterProjectionItem {
            matter_id: "m-fallback".into(),
            number: Some(79),
            ..Default::default()
        };
        let fallback = alert_text(&fallback_item, true);
        assert!(!fallback.contains("写入结果尚未确认"));
        assert!(!fallback.contains("保留改动"));

        let worktree_item = MatterProjectionItem {
            matter_id: "m-80".into(),
            number: Some(80),
            presentation: Some(MatterPresentationV1 {
                detail_line: Some(LocalizedText::new(
                    "执行中断，隔离工作区保留了未合入改动，请核对后交由主 Bot 继续处理。",
                    "Interrupted. Unmerged changes remain in the isolated worktree. Review and hand back to the bot.",
                )),
                ..Default::default()
            }),
            ..Default::default()
        };
        let wt_text = alert_text(&worktree_item, true);
        assert!(wt_text.contains("#80 "));
        assert!(wt_text.contains("隔离工作区保留了未合入改动"));
    }
}
