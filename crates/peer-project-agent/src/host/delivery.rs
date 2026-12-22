//! Delivery responsibilities accompany the inbox cursor. Report/settlement failures can back off
//! independently of mailbox consumption, and a restart can reconcile against canonical history.

use super::*;
use crate::{
    WorkSessionSummary,
    inbox::{DeliveryStage, PendingDelivery},
    reply::reports_result_revision,
    wake_envelope::{is_result_delivery_event, wake_event_session_id},
};
use std::collections::BTreeMap;

const MAX_DELIVERY_EVENTS_PER_WAKE: usize = 24;

#[derive(Default)]
pub(super) struct DeliveryReconciliation {
    pub due: Vec<WorkSessionSummary>,
    pub settled: usize,
}

impl NativeProjectHost {
    pub(super) fn is_card_repair(
        &self,
        session: &WorkSessionSummary,
    ) -> Result<bool, ProjectError> {
        if session.follow_up_epoch.unwrap_or_default() == 0 {
            return Ok(false);
        }
        let plan = self.supervisor.read_projection_plan(&session.plan_id)?;
        Ok(SessionSupervisor::is_handoff_repair_epoch(&plan))
    }

    pub(super) fn has_due_delivery(&self, workspace_id: &str, now_ms: i64) -> bool {
        self.inbox
            .read_cursor_document(workspace_id)
            .pending_deliveries
            .values()
            .any(|delivery| delivery.is_due(now_ms))
    }

    /// Discover stranded revisions at startup/maintenance, and admit current completion events
    /// before committing the inbox cursor. A report already in canonical history is settled without
    /// another model call. Digest items discharge the wake only after their own durable enqueue.
    pub(super) fn reconcile_deliveries(
        &self,
        workspace_id: &str,
        conversation_id: &str,
        now_ms: i64,
        discover_all: bool,
        events: &[Value],
    ) -> Result<DeliveryReconciliation, ProjectError> {
        let epoch = self
            .lease_epoch(workspace_id)
            .ok_or_else(|| ProjectError::code("LEASE_REQUIRED"))?;
        let owns_lease = || self.holds_lease_generation(workspace_id, &epoch);
        let sessions = self
            .supervisor
            .pending_result_sessions(workspace_id, conversation_id);
        let previous = self
            .inbox
            .read_cursor_document(workspace_id)
            .pending_deliveries;
        let sessions: Vec<_> = sessions
            .into_iter()
            .filter(|session| {
                discover_all
                    || previous.contains_key(&session.session_id)
                    || events
                        .iter()
                        .any(|event| matches_completion(event, session))
            })
            .collect();

        if sessions.is_empty() && previous.is_empty() {
            return Ok(DeliveryReconciliation::default());
        }

        let mut settled = 0;
        let mut next = BTreeMap::new();
        let mut due = Vec::new();
        if !sessions.is_empty() {
            let profile = self
                .profiles
                .read(workspace_id)
                .filter(BotProfile::is_active)
                .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
            let fg = foreground::Foreground::open(self, &profile)?;
            if conversation_id != fg.logical {
                return Err(ProjectError::code("UPGRADE_REQUIRED"));
            }
            let mut reported = std::collections::HashSet::new();
            let mut before = None;
            loop {
                let page = fg
                    .kernel
                    .read_logical_timeline_page(workspace_id, conversation_id, before, 256)
                    .map_err(foreground::error)?;
                for item in page.messages {
                    let row = &item["payload"]["message"];
                    if row["kind"] == "agent_reply" {
                        for session in &sessions {
                            if reports_result_revision(
                                row,
                                &session.session_id,
                                &session.updated_at,
                            ) {
                                reported.insert(session.session_id.clone());
                            }
                        }
                    }
                }
                if !page.has_more || reported.len() == sessions.len() {
                    break;
                }
                before = Some(
                    page.next_before_seq
                        .filter(|v| Some(*v) != before)
                        .ok_or_else(|| ProjectError::code("HistoricalSourceUnavailable"))?,
                );
            }
            let digest = self.digests.pending_messages(workspace_id);
            for session in sessions {
                let sid = &session.session_id;
                let revision = &session.updated_at;
                let status = if reported.contains(sid) {
                    DeliveryStage::Settlement
                } else if digest
                    .iter()
                    .any(|msg| reports_result_revision(msg, sid, revision))
                {
                    DeliveryStage::Digest
                } else {
                    DeliveryStage::Wake
                };
                let mut delivery = previous
                    .get(sid)
                    .filter(|row| row.revision == *revision && row.stage == status)
                    .cloned()
                    .unwrap_or_else(|| PendingDelivery::new(revision));
                delivery.stage = status;
                match status {
                    DeliveryStage::Digest => delivery.next_attempt_ms = None,
                    DeliveryStage::Settlement if delivery.is_due(now_ms) => {
                        match self.supervisor.settle_reported_revision(
                            workspace_id,
                            sid,
                            revision,
                            owns_lease(),
                        ) {
                            Ok(decision) if decision.accepted_by.is_some() => {
                                settled += 1;
                                continue;
                            }
                            Ok(_) => delivery.next_attempt_ms = None,
                            Err(error) if error.code == "session_state_changed" => continue,
                            Err(error) if error.code == "LEASE_REQUIRED" => return Err(error),
                            Err(error) => delivery.record_failure(now_ms, error.code),
                        }
                    }
                    // Never turn a card repair into a parent Bot report, including
                    // when maintenance rediscovers the result after a restart.
                    DeliveryStage::Wake if self.is_card_repair(&session)? => continue,
                    DeliveryStage::Wake if delivery.is_due(now_ms) => {
                        due.push((delivery.next_attempt_ms, session.clone()));
                    }
                    _ => {}
                }
                next.insert(sid.clone(), delivery);
            }
        }

        if next != previous {
            if !owns_lease() {
                return Err(ProjectError::code("LEASE_REQUIRED"));
            }
            self.inbox.update_cursor_document(workspace_id, |doc| {
                // Maintenance and the foreground path can both reconcile. Preserve another
                // pass's transitions or attempt counter if it won the cursor lock first.
                doc.pending_deliveries.retain(|id, current| {
                    next.contains_key(id) || previous.get(id) != Some(current)
                });
                for (id, delivery) in next {
                    if doc.pending_deliveries.get(&id) == previous.get(&id) {
                        doc.pending_deliveries.insert(id, delivery);
                    }
                }
            })?;
        }
        due.sort_by_key(|(next, session)| (*next, session.session_id.clone()));
        Ok(DeliveryReconciliation {
            due: due
                .into_iter()
                .take(MAX_DELIVERY_EVENTS_PER_WAKE)
                .map(|(_, session)| session)
                .collect(),
            settled,
        })
    }

    pub(super) fn finish_delivery_attempt(
        &self,
        workspace_id: &str,
        attempts: &[WorkSessionSummary],
        now_ms: i64,
        outcome: &AgentTurnOutcome,
        through_seq: Option<u64>,
    ) -> Result<(), ProjectError> {
        if !self.holds_lease(workspace_id) {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        self.inbox.update_cursor_document(workspace_id, |doc| {
            if outcome.failure_hold.is_none() && !matches!(outcome.end, TurnEndKind::UserStopped) {
                for session in attempts {
                    if let Some(item) = doc.pending_deliveries.get_mut(&session.session_id)
                        && item.stage == DeliveryStage::Wake
                        && item.revision == session.updated_at
                        && item.is_due(now_ms)
                    {
                        let reason = match &outcome.end {
                            TurnEndKind::Failed { code } => code,
                            _ => "result_delivery_missing",
                        };
                        item.record_failure(now_ms, reason);
                    }
                }
            }
            if let Some(seq) = through_seq {
                doc.cursor.seq = doc.cursor.seq.max(seq);
            }
        })?;
        Ok(())
    }
}

fn matches_completion(event: &Value, session: &WorkSessionSummary) -> bool {
    (is_result_delivery_event(event) || event["kind"] == "stalled")
        && wake_event_session_id(event) == Some(&session.session_id)
        && event["payload"]["followUpEpoch"]
            .as_u64()
            .is_none_or(|epoch| epoch == session.follow_up_epoch.unwrap_or(0))
}

pub(super) fn delivery_event(session: &WorkSessionSummary, events: &[Value]) -> Value {
    let original = events.iter().find(|event| {
        is_result_delivery_event(event)
            && matches_completion(event, session)
            && event["at"] == session.updated_at
    });
    let mut event = original.cloned().unwrap_or_else(|| {
        json!({
            "eventId": format!("delivery:{}:{}", session.session_id, session.updated_at),
            "kind": "report_available",
            "workspaceId": session.workspace_id,
            "sessionId": session.session_id,
            "at": session.updated_at,
            "payload": {
                "planId": session.plan_id,
                "status": "completed",
                "followUpEpoch": session.follow_up_epoch.unwrap_or(0)
            },
        })
    });
    event["payload"]["deliveryRevision"] = json!(session.updated_at);
    event
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        provider::{ReplyOrigin, TurnExecutionState, commit_composed_reply},
        test_model::{
            AutoAllowPermission, mock_model, spawn_readme_at_anchor, sse_text, sse_tool_call,
            start_mock_server,
        },
    };
    use peer_store::DirectoryLock;
    use std::time::Duration;

    #[tokio::test]
    async fn reports_survive_settlement_write_failure_and_reconcile_without_a_second_reply() {
        let home = tempfile::tempdir().unwrap();
        crate::test_model::seed_injected_model(home.path());
        let workspace = tempfile::tempdir().unwrap();
        std::fs::write(workspace.path().join("readme.md"), "fixture").unwrap();
        let host = NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host
            .bind_workspace(workspace.path(), Some("Settlement"))
            .unwrap();
        let ws = entry.workspace_id;
        let conv = host.logical_main(&profile).unwrap();
        host.ensure_lease(&ws).unwrap();
        use peer_store::matter::v10 as db;
        host.submit_user_input(&ws, "auto-input", "Check the project readme.", None)
            .unwrap();
        let mut fg = foreground::Foreground::open(&host, &profile).unwrap();
        let fence = fg.fence(&host, &ws).unwrap();
        let mut claim = fg
            .kernel
            .claim_next_due_input(
                db::Operation {
                    fence,
                    key: "claim",
                },
                &conv,
                fence.now + 120000,
            )
            .unwrap()
            .unwrap();
        let turn = "settlement-write";
        fg.kernel
            .transition_attempt(
                db::Operation {
                    fence,
                    key: "start",
                },
                &claim.attempt_id,
                claim.version,
                db::Transition::Running(turn),
            )
            .unwrap();
        claim.version += 1;
        let logical = crate::runner::logical::LogicalTurn::for_input(
            home.path(),
            &crate::runner::LogicalInputTurn {
                fence,
                bot: &fg.bot,
                logical: &conv,
                claim: &claim,
                turn,
                worker_selection: json!({}),
            },
            fg.head.generation,
        )
        .unwrap();
        let child = spawn_readme_at_anchor(
            &host,
            &ws,
            &conv,
            workspace.path(),
            false,
            claim.input_ref.clone(),
            &claim.input_id,
        );
        host.supervisor.promote_queued(&ws, true).unwrap();
        let server = start_mock_server(vec![
            Box::new(|_| sse_tool_call("read", "read_file", &json!({"path": "readme.md"}))),
            Box::new(|_| sse_text("The README contains fixture.")),
        ]);
        host.run_promoted_session(
            &ws,
            &child.session_id,
            &mock_model(&server.endpoint),
            None,
            &mut AutoAllowPermission,
            5,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        let result = host.supervisor.read_report(&ws, &child.session_id).unwrap();
        assert_eq!(result.verdict_outcome, "passed");
        let mut state = TurnExecutionState {
            workspace_id: ws.clone(),
            conversation_id: conv.clone(),
            turn_id: turn.into(),
            logical: Some(logical),
            kind: "user".to_owned(),
            holds_lease: true,
            current_input_anchors: child.anchor_message_ids.clone(),
            valid_user_message_ids: child.anchor_message_ids.iter().cloned().collect(),
            read_result_revisions: [(child.session_id.clone(), result.summary.updated_at.clone())]
                .into(),
            ..Default::default()
        };
        let index_lock = DirectoryLock::acquire(
            &home.path().join("goal-plans/index.jsonl"),
            Duration::from_secs(1),
            None,
        )
        .unwrap();
        let reply = commit_composed_reply(
            &json!({"text": "The README contains fixture."}),
            home.path(),
            &host.supervisor,
            &mut state,
            "settlement-write",
            ReplyOrigin::Natural,
        )
        .map_err(|failure| failure.err)
        .unwrap();
        assert_eq!(reply["ok"], true);
        assert!(host.supervisor.read_plan(&child.plan_id).unwrap()["resultAcceptance"].is_null());
        fg.kernel
            .finish_foreground_reply(
                db::ForegroundExecution {
                    fence,
                    bot: &fg.bot,
                    logical: &conv,
                    generation: fg.head.generation,
                    attempt: &claim.attempt_id,
                    turn,
                    lease_generation: claim.lease_generation,
                },
                &json!({"kind":"agent_turn","id":turn,"turnId":turn}),
                &[],
            )
            .unwrap();
        let fence = fg.fence(&host, &ws).unwrap();
        while fg
            .kernel
            .commit_next_timeline_item(fence, &conv)
            .unwrap()
            .is_some()
        {}
        let read = || {
            fg.kernel
                .read_logical_timeline_page(&ws, &conv, None, 256)
                .unwrap()
                .messages
                .into_iter()
                .map(|i| i["payload"]["message"].clone())
                .collect::<Vec<_>>()
        };
        let history = read();
        assert!(history.iter().any(|msg| reports_result_revision(
            msg,
            &child.session_id,
            &result.summary.updated_at
        )));
        drop(index_lock);

        let recovered = host
            .run_background_maintenance(
                &ws,
                "2026-11-26T08:00:00.000Z",
                None,
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(recovered.settled_deliveries, 1);
        assert_eq!(
            host.supervisor.read_plan(&child.plan_id).unwrap()["resultAcceptance"]["acceptedBy"],
            "policy"
        );
        let after = read();
        assert_eq!(after, history);
    }

    #[tokio::test]
    async fn card_repair_consumes_failures_and_skips_recovery_only_for_its_epoch() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let host = NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host
            .bind_workspace(workspace.path(), Some("Repair"))
            .unwrap();
        let ws = entry.workspace_id;
        let conv = host.logical_main(&profile).unwrap();
        host.ensure_lease(&ws).unwrap();
        let mut plan = json!({
            "planId": "plan-repair", "conversationId": "child", "title": "Repair",
            "status": "failed", "updatedAt": now_iso(),
            "handoffRepair": {"targetTip": "target", "followUpEpoch": 1},
            "delegationOrigin": {"phase": "failed", "sessionId": "child", "followUpEpoch": 1,
                "parentConversationId": conv, "workspaceId": ws}
        });
        host.supervisor.save_plan_json(&plan).unwrap();
        host.inbox
            .append(
                &ws,
                &[json!({
                    "eventId":"failed-repair","kind":"session_ended","sessionId":"child",
                    "payload":{"followUpEpoch":1,"status":"failed"}
                })],
            )
            .unwrap();
        let turn = host
            .maybe_run_wake_turn(
                &ws,
                workspace.path(),
                &conv,
                (None, None),
                Value::Null,
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(turn.is_none());
        assert!(!host.inbox.has_pending(&ws));

        plan["status"] = json!("completed");
        plan["delegationOrigin"]["phase"] = json!("completed");
        host.supervisor.save_plan_json(&plan).unwrap();
        let recover = || {
            host.reconcile_deliveries(&ws, &conv, 1_000, true, &[])
                .unwrap()
                .due
        };
        assert!(recover().is_empty());
        assert!(
            host.inbox
                .read_cursor_document(&ws)
                .pending_deliveries
                .is_empty()
        );

        plan["delegationOrigin"]["followUpEpoch"] = json!(2);
        host.supervisor.save_plan_json(&plan).unwrap();
        let due = recover();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].follow_up_epoch, Some(2));
    }

    #[test]
    fn wake_retries_are_bounded_persist_across_reads_and_leave_inbox_free() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let host = NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host
            .bind_workspace(workspace.path(), Some("Retries"))
            .unwrap();
        let ws = entry.workspace_id;
        let conv = host.logical_main(&profile).unwrap();
        host.ensure_lease(&ws).unwrap();
        let plan = json!({
            "planId": "plan-pending", "conversationId": "child", "title": "Pending",
            "status": "completed", "updatedAt": "2026-11-26T00:00:00.000Z",
            "delegationOrigin": {"phase": "completed", "sessionId": "child",
                "parentConversationId": conv, "workspaceId": ws, "readOnly": true}
        });
        host.supervisor.save_plan_json(&plan).unwrap();
        let mut matter = plan.clone();
        matter["planId"] = json!("plan-matter");
        matter["conversationId"] = json!("matter-child");
        matter["delegationOrigin"]["sessionId"] = json!("matter-child");
        matter["delegationOrigin"]["matterId"] = json!("owned-matter");
        assert_eq!(
            host.supervisor.save_plan_json(&matter).unwrap_err().code,
            "worker_preparation_conflict"
        );
        let missing = AgentTurnOutcome {
            turn_id: "wake-placeholder".into(),
            end: TurnEndKind::Yielded,
            spawned_session_ids: Vec::new(),
            messaged_session_ids: Vec::new(),
            coordination_event_ids: Vec::new(),
            matter_changes: Vec::new(),
            tool_calls: 16,
            evidenced_results: Vec::new(),
            question: None,
            failure_hold: None,
            failure_card_in_thread: false,
            delivery_commit_failed: false,
            halt_foreground: false,
        };
        let now = 1_000;
        let attempts = host
            .reconcile_deliveries(&ws, &conv, now, true, &[])
            .unwrap()
            .due;
        assert_eq!(attempts.len(), 1);
        assert_eq!(attempts[0].session_id, "child");
        assert!(
            !host
                .inbox
                .read_cursor_document(&ws)
                .pending_deliveries
                .contains_key("matter-child")
        );
        host.inbox
            .append(
                &ws,
                &[json!({"eventId": "unrelated", "kind": "worker_question"})],
            )
            .unwrap();
        let batch = host.inbox.take_batch(&ws, now, true);
        host.finish_delivery_attempt(&ws, &attempts, now, &missing, Some(batch.through_seq))
            .unwrap();
        assert!(!host.inbox.has_pending(&ws));
        assert!(!host.has_due_delivery(&ws, now + 14_999));
        assert!(host.has_due_delivery(&ws, now + 15_000));

        let from_disk = ProjectInbox::new(home.path()).read_cursor_document(&ws);
        assert_eq!(from_disk.pending_deliveries["child"].attempts, 1);
        let held = AgentTurnOutcome {
            failure_hold: Some(FailureHoldSignal::AuthRejected),
            ..missing.clone()
        };
        host.finish_delivery_attempt(&ws, &attempts, now + 15_000, &held, None)
            .unwrap();
        assert_eq!(host.inbox.read_cursor_document(&ws), from_disk);
        host.finish_delivery_attempt(&ws, &attempts, now + 15_000, &missing, None)
            .unwrap();
        assert!(!host.has_due_delivery(&ws, now + 74_999));
        assert!(host.has_due_delivery(&ws, now + 75_000));
        host.finish_delivery_attempt(&ws, &attempts, now + 75_000, &missing, None)
            .unwrap();
        let exhausted = host
            .inbox
            .read_cursor_document(&ws)
            .pending_deliveries
            .remove("child")
            .unwrap();
        assert_eq!(exhausted.attempts, 3);
        assert_eq!(
            exhausted.last_error.as_deref(),
            Some("result_delivery_missing")
        );
        assert!(!host.has_due_delivery(&ws, i64::MAX));
        assert!(
            host.reconcile_deliveries(&ws, &conv, i64::MAX, true, &[])
                .unwrap()
                .due
                .is_empty()
        );
        let mut revised = plan;
        revised["updatedAt"] = json!("2026-11-26T00:01:00.000Z");
        host.supervisor.save_plan_json(&revised).unwrap();
        assert_eq!(
            host.reconcile_deliveries(&ws, &conv, now, true, &[])
                .unwrap()
                .due
                .len(),
            1
        );
        assert_eq!(
            host.inbox.read_cursor_document(&ws).pending_deliveries["child"].attempts,
            0
        );
    }
}
