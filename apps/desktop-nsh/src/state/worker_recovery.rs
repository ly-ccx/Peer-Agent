//! Bind the click to the version actually displayed, across list, detail and chat.
use super::*;
use peer_contract::{projection::ActionSubject, responses::ProjectionActionParams};

pub(crate) fn offered(s: &RuntimeSnapshot, mid: &str) -> Option<ProjectionActionParams> {
    let action_id = format!("reconcile-{mid}");
    let (ws, p) = s.projections.iter().find(|(_, p)| {
        p.items
            .iter()
            .any(|i| i.matter_id == mid && !i.archived && i.action_ids.contains(&action_id))
    })?;
    let action = p.actions.iter().find(|a| {
        a.offered()
            && a.kind == "reconcile"
            && a.action_id == action_id
            && matches!(&a.subject,ActionSubject::Matter{matter_id} if matter_id==mid)
    })?;
    let bot = s.bots.iter().find(|b| {
        b.workspace_id == *ws && b.effective_conversation_id() == p.logical_conversation_id
    })?;
    Some(ProjectionActionParams {
        workspace_id: ws.clone(),
        bot_id: bot.effective_bot_id().into(),
        logical_conversation_id: p.logical_conversation_id.clone(),
        operation_id: format!("desktop-{action_id}-{}", action.version),
        action_id,
        expected_version: action.version,
        confirmed: Some(true),
        attempt_id: None,
        retry_input: None,
        answers: None,
    })
}

impl RuntimeBridge {
    pub(crate) async fn reconcile_worker(&self, req: ProjectionActionParams) -> bool {
        use crate::ui::controls::feedback::NoticeTone;
        let ws = req.workspace_id.clone();
        let mid = req.action_id.trim_start_matches("reconcile-").to_owned();
        let before = self.snapshot();
        let result = if let Some((rpc, worker)) = self.read_client.get() {
            let rpc = rpc.clone();
            worker
                .spawn(async move {
                    tokio::time::timeout(
                        std::time::Duration::from_secs(10),
                        rpc.call::<peer_contract::registry::ProjectBotReconcileEffectUnknown>(&req),
                    )
                    .await
                    .ok()?
                    .ok()
                })
                .await
                .ok()
                .flatten()
        } else {
            None
        };
        if result.is_none()
            && let Some(page) = before.projections.get(&ws)
        {
            self.invalidate_actions(&ws, page);
        }
        let has_isolated_changes = self.snapshot().projections.get(&ws).is_some_and(|p| {
            p.items
                .iter()
                .find(|i| i.matter_id == mid)
                .and_then(|i| i.presentation.as_ref())
                .and_then(|pr| pr.detail_line.as_ref())
                .is_some_and(|t| {
                    t.zh.contains("隔离工作区")
                        || t.zh.contains("隔离目录")
                        || t.en.to_ascii_lowercase().contains("worktree")
                })
        });
        let success = result
            .as_ref()
            .is_some_and(|v| v.status.as_deref() == Some("committed"));
        if let Some(projection) = result.and_then(|v| v.projection) {
            self.baseline(&ws, projection.into());
        }
        self.send_worker_command(AppCommand::LoadMatterDetail {
            workspace_id: ws,
            matter_id: mid,
        });
        if success {
            if has_isolated_changes {
                self.push_notice_localized(
                    NoticeTone::Success,
                    "已交由主 Bot 继续核查，隔离工作区改动已保留。",
                    "Sent to the bot for review. Isolated worktree changes are preserved.",
                );
            } else {
                self.push_notice_localized(
                    NoticeTone::Success,
                    "已交由主 Bot 继续核查。",
                    "Sent to the bot for review.",
                );
            }
        } else {
            self.push_notice_localized(
                NoticeTone::Warning,
                "未确认核对结果，请刷新任务书后重试。",
                "Review is unconfirmed. Refresh the task and try again.",
            );
        }
        success
    }
}

#[test]
fn reconciliation_uses_the_visible_subject_and_its_revision_only() {
    use crate::rpc::{BotListItem, MatterProjectionItem, ProjectionSnapshot};
    let mut s = RuntimeSnapshot::default();
    s.bots.push(BotListItem {
        workspace_id: "w".into(),
        logical_conversation_id: "l".into(),
        ..Default::default()
    });
    let mut p = ProjectionSnapshot::default();
    p.wire.logical_conversation_id = "l".into();
    p.items.push(MatterProjectionItem {
        matter_id: "m".into(),
        action_ids: vec!["reconcile-m".into()],
        ..Default::default()
    });
    p.wire.actions.push(serde_json::from_value(serde_json::json!({
        "kind":"reconcile","version":7,"actionId":"reconcile-m","enabled":true,
        "subject":{"matterId":"m"},"display":{"zh":"核对","en":"Review"},"target":"m","priority":1
    })).unwrap());
    s.projections.insert("w".into(), p);
    let q = offered(&s, "m").unwrap();
    assert_eq!(q.expected_version, 7);
    assert_eq!(q.confirmed, Some(true));
    assert_eq!(q.workspace_id, "w");
    assert!(offered(&s, "other").is_none());
    s.projections.get_mut("w").unwrap().items[0].archived = true;
    assert!(offered(&s, "m").is_none());
    s.projections.get_mut("w").unwrap().items[0].archived = false;
    s.projections.get_mut("w").unwrap().wire.actions.clear();
    assert!(offered(&s, "m").is_none());
}
