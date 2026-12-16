use super::*;
use peer_store::ConversationStore;

/// Accept committed assistant reply IDs from both Peer Core (`reply-*`)
/// and external engines (`{turn_id}-reply`).
pub(super) fn is_committed_reply_id(reply_id: &str) -> bool {
    reply_id.starts_with("reply-") || reply_id.ends_with("-reply")
}

/// Strip terminal `NO_REPLY` quiet markers and return the visible trimmed reply text, if any.
pub(super) fn visible_reply_content(raw: &str) -> Option<String> {
    let parsed = crate::quiet_reply::parse_quiet_reply(raw);
    let visible = parsed.leading_text.trim();
    (!visible.is_empty()).then(|| visible.to_owned())
}

pub(super) fn read_committed_message(
    store: &ConversationStore,
    conversation_id: &str,
    message_id: &str,
) -> Result<Option<Value>> {
    match store.read_committed_message(conversation_id, message_id) {
        Ok(snapshot) => Ok(snapshot.history.messages.into_iter().next()),
        Err(peer_store::StoreError::NotFound) => Ok(None),
        Err(_) => Err(MatterStoreError::Unavailable.into()),
    }
}

fn wake_matches_candidate(thread: &str, event: &Value, candidate: &Value) -> bool {
    if !candidate.is_object() {
        return false;
    }
    let wake_candidate = &event["payload"]["candidateReview"]["candidate"];
    if wake_candidate.is_object() {
        return wake_candidate == candidate;
    }
    let payload = &event["payload"];
    let Some(session) = payload["sessionId"]
        .as_str()
        .or_else(|| event["sessionId"].as_str())
    else {
        return false;
    };
    let Some(revision) = payload["resultRevision"].as_str() else {
        return false;
    };
    let epoch = payload["followUpEpoch"].as_u64().unwrap_or_default();
    candidate["matterId"].as_str() == Some(thread)
        && candidate["runId"].as_str() == Some(session)
        && candidate["followUpEpoch"].as_u64().unwrap_or_default() == epoch
        && candidate["resultRevision"].as_str() == Some(revision)
}

fn matter_changes_matches_delivery(
    matter_changes: &[Value],
    thread: &str,
    activity_id: &str,
) -> bool {
    matter_changes.iter().any(|change| {
        change["matterId"].as_str() == Some(thread)
            && (change["status"].as_str() == Some("delivered")
                || change["lifecycleState"].as_str() == Some("done"))
            && change["activityId"]
                .as_str()
                .is_none_or(|id| id == activity_id)
    })
}

fn latest_delivered_activity_id(read: &MatterRead<'_>, id: &str) -> Result<Option<String>> {
    let mut through = i64::MAX as u64;
    loop {
        let page = read.activities_before(id, through, 100)?;
        if let Some(activity) = page.iter().find(|activity| activity.kind == "delivered") {
            return Ok(Some(activity.activity_id.clone()));
        }
        let Some(oldest) = page.last().map(|activity| activity.seq) else {
            return Ok(None);
        };
        if page.len() < 100 || oldest <= 1 {
            return Ok(None);
        }
        through = oldest - 1;
    }
}

fn delivery_reply_timestamp<'a>(reply_at: &'a str, card_at: Option<&'a str>) -> &'a str {
    match card_at {
        Some(card_at) => match (crate::parse_iso_ms(reply_at), crate::parse_iso_ms(card_at)) {
            (Some(reply_ms), Some(card_ms)) if reply_ms < card_ms => card_at,
            (Some(_), Some(_)) => reply_at,
            _ if reply_at < card_at => card_at,
            _ => reply_at,
        },
        None => reply_at,
    }
}

impl MatterService {
    /// Bridge the main Bot's final natural-language review reply into the target
    /// parent chat immediately after the `matter_delivery` light card has landed.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn publish_delivery_reply(
        &self,
        scope: &str,
        parent: &str,
        thread: &str,
        events: &[Value],
        matter_changes: &[Value],
        reply_id: &str,
    ) -> Result<()> {
        if events.is_empty() || !is_committed_reply_id(reply_id) {
            return Ok(());
        }
        let review_wakes: Vec<&Value> = events
            .iter()
            .filter(|event| {
                event["targetConversationId"] == thread && is_candidate_review_wake(event)
            })
            .collect();
        if review_wakes.is_empty() {
            return Ok(());
        }
        let Some((doc, activity_id)) = self.read(scope, |read| {
            let Some(read) = read else {
                return Ok(None);
            };
            let doc = match read.get(thread) {
                Ok(doc) => doc,
                Err(MatterStoreError::NotFound) => return Ok(None),
                Err(error) => return Err(error.into()),
            };
            if doc["status"] != "delivered" {
                return Ok(None);
            }
            let Some(activity_id) = latest_delivered_activity_id(read, thread)? else {
                return Ok(None);
            };
            let saved_candidate = &doc["candidateReview"]["candidate"];
            let candidate_matches = review_wakes
                .iter()
                .any(|event| wake_matches_candidate(thread, event, saved_candidate));
            let receipt_matches =
                matter_changes_matches_delivery(matter_changes, thread, &activity_id);
            if !candidate_matches && !receipt_matches {
                return Ok(None);
            }
            Ok(Some((doc, activity_id)))
        })?
        else {
            return Ok(());
        };
        let target = doc["delivery"]["targetConversationId"]
            .as_str()
            .filter(|target| *target != thread)
            .unwrap_or(parent);
        let store = ConversationStore::new(&self.home);
        if !self.delivery_target_owned(scope, parent, target, &store)? {
            return Ok(());
        }
        let card_id = format!("matter-delivery-{activity_id}");
        let Some(card) = read_committed_message(&store, target, &card_id)? else {
            return Ok(());
        };
        if card["card"] != "matter_delivery"
            || card["matterId"] != thread
            || card["activityId"] != activity_id
        {
            return Ok(());
        }
        let Some(reply) = read_committed_message(&store, thread, reply_id)? else {
            return Ok(());
        };
        let Some(reply_at) = reply["createdAt"].as_str() else {
            return Ok(());
        };
        if reply["role"] != "assistant" || reply["kind"] != "agent_reply" {
            return Ok(());
        }
        let Some(raw_content) = reply["content"].as_str() else {
            return Ok(());
        };
        let Some(visible) = visible_reply_content(raw_content) else {
            return Ok(());
        };
        let at = delivery_reply_timestamp(reply_at, card["createdAt"].as_str());
        let id = crate::sha256_json(&json!([thread, activity_id]));
        let message = json!({
            "id": format!("matter-delivery-reply-{id}"),
            "role": "assistant",
            "kind": "agent_reply",
            "content": visible,
            "createdAt": at,
        });
        store
            .append_message_idempotent(target, &message, at, None)
            .map_err(|_| MatterStoreError::Unavailable)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peer_protocol::runtime_harness::RuntimeBinding;
    use peer_store::NewProjectConversation;

    struct Fixture {
        _home: tempfile::TempDir,
        _workspace: tempfile::TempDir,
        host: crate::NativeProjectHost,
        service: MatterService,
        scope: String,
        main: String,
    }

    impl Fixture {
        fn new() -> Self {
            let home = tempfile::tempdir().unwrap();
            let workspace = tempfile::tempdir().unwrap();
            let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
            let (entry, profile) = host
                .bind_workspace(workspace.path(), Some("DeliveryReply"))
                .unwrap();
            let scope = entry.workspace_id;
            let main = profile.agent_conversation_id.unwrap();
            let service = MatterService::new(home.path());
            Self {
                _home: home,
                _workspace: workspace,
                host,
                service,
                scope,
                main,
            }
        }

        fn seed_candidate(&self, op: &str, session: &str, at: &str) -> (String, Value, Vec<Value>) {
            let created = self
                .service
                .create_user(
                    &self.scope,
                    op,
                    parse(json!({
                        "title": format!("Matter {op}"),
                        "goal": "Bridge delivery reply",
                        "doneMeans": "Delivery card and reply match",
                    }))
                    .unwrap(),
                )
                .unwrap();
            let matter_id = created.receipt["matterId"].as_str().unwrap().to_owned();
            let activity = created.receipt["activityId"].as_str().unwrap().to_owned();
            let run = json!({
                "sessionId": session,
                "state": "settled",
                "hostStatus": "result_ready",
                "executionMode": "write",
                "role": "worker",
                "briefRevision": 1,
                "followUpEpoch": 0,
                "candidateVerifierOutcome": "passed",
                "resultRevision": at,
            });
            let candidate = json!({
                "matterId": matter_id,
                "runId": session,
                "followUpEpoch": 0,
                "resultRevision": at,
                "briefRevision": 1,
            });
            self.service
                .store
                .write(&self.scope, |tx| -> Result<()> {
                    let mut doc = tx.get(&matter_id)?;
                    let versions = current_versions(&doc);
                    doc["activeRunId"] = json!(session);
                    doc["candidateReview"] = json!({
                        "phase": "reviewing",
                        "candidate": candidate,
                    });
                    tx.replace(&matter_id, versions, &doc)?;
                    tx.link_run(&matter_id, session, 0, &run)?;
                    tx.enqueue(
                        &matter_id,
                        &activity,
                        "wake_matter_thread",
                        &json!({
                            "sessionId": session,
                            "wakeKind":"session_ended",
                            "status": "result_ready",
                            "followUpEpoch": 0,
                            "resultRevision": at,
                        }),
                    )?;
                    Ok(())
                })
                .unwrap();
            self.host
                .ensure_matter_thread(&self.scope, &matter_id)
                .unwrap();
            let mut events = self.service.wake_events(&self.scope).unwrap();
            events.retain(|e| e["targetConversationId"] == matter_id);
            for event in &mut events {
                event["payload"]["candidateReview"] = json!({
                    "candidate": candidate,
                    "matterRevision": 1,
                });
            }
            (matter_id, candidate, events)
        }

        fn deliver_matter(
            &self,
            matter_id: &str,
            op_id: &str,
            delivered_at: &str,
            target_conversation: Option<&str>,
            preserve_candidate_review: bool,
        ) -> String {
            let mut delivered_activity = String::new();
            self.service
                .store
                .write(&self.scope, |tx| -> Result<()> {
                    let mut doc = tx.get(matter_id)?;
                    let versions = current_versions(&doc);
                    let op = Operation {
                        scope: &self.scope,
                        id: op_id,
                        actor: Actor::MainBot(matter_id),
                        memory_refs: &[],
                    };
                    doc["status"] = json!("delivered");
                    if preserve_candidate_review {
                        doc["candidateReview"]["phase"] = json!("delivered");
                    } else {
                        doc["candidateReview"] = json!({"phase": "delivered"});
                    }
                    let mut delivery = json!({
                        "summary": "Delivered summary",
                        "deliveredAt": delivered_at,
                    });
                    if let Some(target) = target_conversation {
                        delivery["targetConversationId"] = json!(target);
                    }
                    let activity = MatterService::record_delivery(
                        &op,
                        tx,
                        &mut doc,
                        "Delivered summary",
                        delivery,
                    )?;
                    delivered_activity = activity.activity_id;
                    bump(&mut doc, true);
                    tx.replace(matter_id, versions, &doc)?;
                    Ok(())
                })
                .unwrap();
            delivered_activity
        }

        fn append_thread_reply(&self, matter_id: &str, reply_id: &str, content: &str, at: &str) {
            self.host
                .conversations()
                .append_message_idempotent(
                    matter_id,
                    &json!({
                        "id": reply_id,
                        "role": "assistant",
                        "kind": "agent_reply",
                        "content": content,
                        "createdAt": at,
                    }),
                    at,
                    None,
                )
                .unwrap();
        }

        fn messages(&self, conversation_id: &str) -> Vec<Value> {
            self.host
                .conversations()
                .read_execution_history(conversation_id)
                .map(|s| s.history.messages)
                .unwrap_or_default()
        }
    }

    #[test]
    fn swallowed_retry_is_fenced_by_decisions_replies_and_successors() {
        let f = Fixture::new();
        let at = "2026-12-13T11:00:00.000Z";
        for case in [
            "revision_requested",
            "accepted",
            "awaiting_confirmation",
            "reply",
            "superseded",
            "quiet",
            "fallback",
            "old",
            "empty",
        ] {
            let (id, _, events) = f.seed_candidate(case, case, at);
            for ms in [0, 15000, 75000] {
                f.service
                    .record_turn_failure(&f.scope, &events, ms, "model_timeout", Some(case))
                    .unwrap();
            }
            let mut request = f.service.get(&f.scope, &id, &Default::default()).unwrap()["runs"][0]
                ["exhaustedWake"]
                .clone();
            let outbox = request["outboxId"].as_i64().unwrap();
            request["manualRetries"] = json!(1);
            f.service.store.write(&f.scope, |tx| -> Result<()> {
                assert!(tx.retry_terminal_wake(&id, outbox, 0, 80000)?);
                assert!(tx.set_intent_state(outbox, "pending", "settled")?);
                let mut doc = tx.get(&id)?;
                let versions = current_versions(&doc);
                doc["candidateReview"]["phase"] = json!(match case {
                    "revision_requested" | "accepted" | "awaiting_confirmation" => case,
                    _ => "review_failed"
                });
                if case == "superseded" {
                    doc["activeRunId"] = json!("new");
                    tx.link_run(&id, "new", 0, &json!({
                        "sessionId":"new","role":"worker","executionMode":"write","followUpEpoch":0,
                        "state":"settled","hostStatus":"failed","failureCode":"coordination_binding_invalid","briefRevision":1
                    }))?;
                }
                tx.replace(&id, versions, &doc)?;
                Ok(())
            }).unwrap();
            if matches!(case, "reply" | "quiet" | "fallback" | "old" | "empty") {
                let time = if case == "old" {
                    "2026-12-01T00:00:00.000Z"
                } else {
                    at
                };
                f.host.conversations().append_message_idempotent(&id,&json!({
                    "id":if case=="fallback"{"reply-wake-fallback-test"}else{"reply-test"},
                    "kind":"agent_reply","role":"assistant","turnId":"prior","createdAt":time,
                    "content":match case{"quiet"=>"NO_REPLY","empty"=>"","reply"=>"[任务](matter:uuid) **完成**",_=>"A reply"},
                    "meta":{"matterWakeEventIds":[events[0]["eventId"]]}
                }),time,None).unwrap();
            }
            let detail = f.service.get(&f.scope, &id, &Default::default()).unwrap();
            let state = &detail["runs"][0]["finalizationState"];
            assert_eq!(
                state["kind"] == "completed",
                case == "reply",
                "{case}: {state}"
            );
            if case == "reply" {
                assert_eq!(state["summary"], "任务 完成");
            }
            if case == "superseded" {
                assert_eq!(state["kind"], "superseded");
                assert_eq!(state["bySessionId"], "new");
            }
            if matches!(
                case,
                "reply"
                    | "superseded"
                    | "revision_requested"
                    | "accepted"
                    | "awaiting_confirmation"
            ) {
                assert!(
                    f.service
                        .retry_finalization(&f.scope, &id, &request)
                        .unwrap()
                        .replay,
                    "{case}"
                );
            }
        }
    }

    #[test]
    fn finalization_cards_and_stale_requests_respect_the_original_result() {
        let f = Fixture::new();
        let at = "2026-12-13T11:00:00.000Z";
        for case in ["card", "cancelled", "superseded", "late", "accepted"] {
            let (id, _, events) = f.seed_candidate(case, case, at);
            for ms in [0, 15000, 75000] {
                f.service
                    .record_turn_failure(&f.scope, &events, ms, "model_timeout", Some(case))
                    .unwrap();
            }
            let detail = f.service.get(&f.scope, &id, &Default::default()).unwrap();
            let wake = &detail["runs"][0]["exhaustedWake"];
            assert_eq!(wake["canRetry"], true, "{detail}");
            match case {
                "card" => {
                    f.host.conversations().append_message_idempotent(&id,&json!({
                        "id":"turn-card","role":"assistant","kind":"system_card","turnId":case,
                        "turnKind":"wake","card":"agent_unavailable","actions":["retry"],
                        "content":"model_timeout","createdAt":at
                    }),at,None).unwrap();
                    assert_eq!(f.host.retry_turn(&f.scope, case).unwrap()["claimed"], true);
                }
                "late" => {
                    f.host.conversations().append_message_idempotent(&id,&json!({
                        "id":"reply-late","role":"assistant","kind":"agent_reply","content":"done",
                        "meta":{"matterWakeEventIds":[events[0]["eventId"]]},"createdAt":at
                    }),at,None).unwrap();
                }
                "cancelled" => {
                    f.service
                        .cancel(
                            &f.scope,
                            "cancel-op",
                            &id,
                            current_versions(&detail["matter"]),
                            "stop",
                        )
                        .unwrap();
                }
                _ => f
                    .service
                    .store
                    .write(&f.scope, |tx| -> Result<()> {
                        let mut run = tx.run(&id, case, 0)?;
                        if case == "accepted" {
                            run["acceptance"] = json!({"acceptedAt":at});
                            tx.link_run(&id, case, 0, &run)?;
                        } else {
                            run["followUpEpoch"] = json!(1);
                            run["resultRevision"] = json!("new-version");
                            tx.link_run(&id, case, 1, &run)?;
                        }
                        Ok(())
                    })
                    .unwrap(),
            }
            assert!(
                f.service
                    .retry_finalization(&f.scope, &id, wake)
                    .unwrap()
                    .replay,
                "{case}"
            );
        }
    }

    #[test]
    fn bridges_peer_core_and_external_engine_replies_idempotently_with_non_earlier_timestamp() {
        let fx = Fixture::new();

        // 1. Peer Core `reply-*` format + idempotency + timestamp clamped to >= card createdAt.
        let (m1, _, events1) = fx.seed_candidate("core", "sess-core", "2026-12-14T01:00:00.000Z");
        let act1 = fx.deliver_matter(&m1, "deliver-core", "2026-12-14T01:05:00.000Z", None, true);
        fx.service
            .pump(fx.host.supervisor(), &fx.scope, &fx.main)
            .unwrap();
        // Reply timestamp intentionally earlier than card createdAt to verify clamping.
        fx.append_thread_reply(
            &m1,
            "reply-core-1",
            "核心逻辑已验收通过，可按需合入。",
            "2026-12-14T01:04:00.000Z",
        );
        for _ in 0..3 {
            fx.service
                .publish_delivery_reply(&fx.scope, &fx.main, &m1, &events1, &[], "reply-core-1")
                .unwrap();
        }
        let expected_id_1 = format!(
            "matter-delivery-reply-{}",
            crate::sha256_json(&json!([m1, act1]))
        );
        let msgs = fx.messages(&fx.main);
        let card_pos = msgs
            .iter()
            .position(|m| m["id"] == format!("matter-delivery-{act1}"))
            .expect("delivery card must exist");
        let reply_rows: Vec<(usize, &Value)> = msgs
            .iter()
            .enumerate()
            .filter(|(_, m)| m["id"] == expected_id_1)
            .collect();
        assert_eq!(reply_rows.len(), 1, "replays must be strictly idempotent");
        assert!(reply_rows[0].0 > card_pos);
        assert_eq!(reply_rows[0].1["role"], "assistant");
        assert_eq!(reply_rows[0].1["kind"], "agent_reply");
        assert_eq!(
            reply_rows[0].1["content"],
            "核心逻辑已验收通过，可按需合入。"
        );
        assert_eq!(
            reply_rows[0].1["createdAt"], "2026-12-14T01:05:00.000Z",
            "reply timestamp must not be earlier than the delivery card"
        );

        // 2. External engine `{turn_id}-reply` format + `matter_changes` receipt match without saved candidate.
        let (m2, _, events2) = fx.seed_candidate("ext", "sess-ext", "2026-12-14T01:10:00.000Z");
        let act2 = fx.deliver_matter(&m2, "deliver-ext", "2026-12-14T01:11:00.000Z", None, false);
        fx.service
            .pump(fx.host.supervisor(), &fx.scope, &fx.main)
            .unwrap();
        fx.append_thread_reply(
            &m2,
            "turn-acp-42-reply",
            "外部引擎验收完成，全部检查通过。",
            "2026-12-14T01:12:00.000Z",
        );
        // Without saved candidate and without matter_changes, fence skips.
        fx.service
            .publish_delivery_reply(&fx.scope, &fx.main, &m2, &events2, &[], "turn-acp-42-reply")
            .unwrap();
        let expected_id_2 = format!(
            "matter-delivery-reply-{}",
            crate::sha256_json(&json!([m2, act2]))
        );
        assert!(
            !fx.messages(&fx.main)
                .iter()
                .any(|m| m["id"] == expected_id_2)
        );
        // With matching matter_changes delivery receipt, fence admits and bridges once.
        let changes = [json!({
            "matterId": m2,
            "activityId": act2,
            "status": "delivered",
            "lifecycleState": "done",
        })];
        // Invalid reply_id format must be ignored.
        fx.service
            .publish_delivery_reply(&fx.scope, &fx.main, &m2, &events2, &changes, "turn-acp-42")
            .unwrap();
        assert!(
            !fx.messages(&fx.main)
                .iter()
                .any(|m| m["id"] == expected_id_2)
        );
        for _ in 0..2 {
            fx.service
                .publish_delivery_reply(
                    &fx.scope,
                    &fx.main,
                    &m2,
                    &events2,
                    &changes,
                    "turn-acp-42-reply",
                )
                .unwrap();
        }
        let ext_rows: Vec<_> = fx
            .messages(&fx.main)
            .into_iter()
            .filter(|m| m["id"] == expected_id_2)
            .collect();
        assert_eq!(ext_rows.len(), 1);
        assert_eq!(ext_rows[0]["content"], "外部引擎验收完成，全部检查通过。");
        assert_eq!(ext_rows[0]["createdAt"], "2026-12-14T01:12:00.000Z");
    }

    #[test]
    fn skips_quiet_and_blank_replies_and_strips_trailing_no_reply_marker() {
        let fx = Fixture::new();

        for (case, content) in [
            ("pure-no-reply", "NO_REPLY"),
            ("formatted-no-reply", "**NO_REPLY**."),
            ("blank-only", "   \n\t  "),
        ] {
            let (matter_id, _, events) =
                fx.seed_candidate(case, &format!("sess-{case}"), "2026-12-14T02:00:00.000Z");
            let act = fx.deliver_matter(
                &matter_id,
                &format!("deliver-{case}"),
                "2026-12-14T02:01:00.000Z",
                None,
                true,
            );
            fx.service
                .pump(fx.host.supervisor(), &fx.scope, &fx.main)
                .unwrap();
            let reply_id = format!("turn-{case}-reply");
            fx.append_thread_reply(&matter_id, &reply_id, content, "2026-12-14T02:02:00.000Z");
            fx.service
                .publish_delivery_reply(&fx.scope, &fx.main, &matter_id, &events, &[], &reply_id)
                .unwrap();
            let bridged_id = format!(
                "matter-delivery-reply-{}",
                crate::sha256_json(&json!([matter_id, act]))
            );
            assert!(
                !fx.messages(&fx.main).iter().any(|m| m["id"] == bridged_id),
                "case {case} should stay silent"
            );
        }

        // Leading visible text followed by NO_REPLY keeps only the visible trimmed prefix.
        let (matter_id, _, events) =
            fx.seed_candidate("prefix", "sess-prefix", "2026-12-14T02:10:00.000Z");
        let act = fx.deliver_matter(
            &matter_id,
            "deliver-prefix",
            "2026-12-14T02:11:00.000Z",
            None,
            true,
        );
        fx.service
            .pump(fx.host.supervisor(), &fx.scope, &fx.main)
            .unwrap();
        fx.append_thread_reply(
            &matter_id,
            "turn-prefix-reply",
            "  已完成交付，请留意边界回测。\n**NO_REPLY**.  ",
            "2026-12-14T02:12:00.000Z",
        );
        fx.service
            .publish_delivery_reply(
                &fx.scope,
                &fx.main,
                &matter_id,
                &events,
                &[],
                "turn-prefix-reply",
            )
            .unwrap();
        let bridged_id = format!(
            "matter-delivery-reply-{}",
            crate::sha256_json(&json!([matter_id, act]))
        );
        let bridged = fx
            .messages(&fx.main)
            .into_iter()
            .find(|m| m["id"] == bridged_id)
            .expect("visible prefix before NO_REPLY should be bridged");
        assert_eq!(bridged["content"], "已完成交付，请留意边界回测。");
    }

    #[test]
    fn never_bridges_undelivered_or_cardless_matters() {
        let fx = Fixture::new();

        // 1. awaiting_confirmation (status != delivered)
        let (m_await, _, events_await) =
            fx.seed_candidate("await", "sess-await", "2026-12-14T03:00:00.000Z");
        fx.service
            .store
            .write(&fx.scope, |tx| -> Result<()> {
                let mut doc = tx.get(&m_await)?;
                let versions = current_versions(&doc);
                doc["candidateReview"]["phase"] = json!("awaiting_confirmation");
                tx.replace(&m_await, versions, &doc)?;
                Ok(())
            })
            .unwrap();
        fx.append_thread_reply(
            &m_await,
            "reply-await",
            "Waiting for confirmation.",
            "2026-12-14T03:01:00.000Z",
        );
        fx.service
            .publish_delivery_reply(
                &fx.scope,
                &fx.main,
                &m_await,
                &events_await,
                &[],
                "reply-await",
            )
            .unwrap();

        // 2. needs_you
        let (m_needs, _, events_needs) =
            fx.seed_candidate("needs", "sess-needs", "2026-12-14T03:05:00.000Z");
        fx.service
            .matter_post(
                &fx.scope,
                &json!({
                    "matterId": m_needs,
                    "operationId": "op-needs-you",
                    "kind": "needs_you",
                    "body": "Need user decision before delivery.",
                    "options": ["Proceed", "Revise"],
                    "recommended": "option-1",
                }),
                "parent_bot",
            )
            .unwrap();
        fx.append_thread_reply(
            &m_needs,
            "reply-needs",
            "Please pick an option.",
            "2026-12-14T03:06:00.000Z",
        );
        fx.service
            .publish_delivery_reply(
                &fx.scope,
                &fx.main,
                &m_needs,
                &events_needs,
                &[],
                "reply-needs",
            )
            .unwrap();

        // 3. revision_request
        let (m_rev, _, events_rev) =
            fx.seed_candidate("rev", "sess-rev", "2026-12-14T03:10:00.000Z");
        fx.service
            .matter_post(
                &fx.scope,
                &json!({
                    "matterId": m_rev,
                    "operationId": "op-revision",
                    "kind": "revision_request",
                    "body": "Please add missing unit tests.",
                    "mustFix": ["Add tests"],
                }),
                "parent_bot",
            )
            .unwrap();
        fx.append_thread_reply(
            &m_rev,
            "reply-rev",
            "Sent back for revision.",
            "2026-12-14T03:11:00.000Z",
        );
        fx.service
            .publish_delivery_reply(&fx.scope, &fx.main, &m_rev, &events_rev, &[], "reply-rev")
            .unwrap();

        // 4. Delivered in MatterStore, but pump has NOT emitted `matter-delivery-*` card yet.
        let (m_nocard, _, events_nocard) =
            fx.seed_candidate("nocard", "sess-nocard", "2026-12-14T03:15:00.000Z");
        let act_nocard = fx.deliver_matter(
            &m_nocard,
            "deliver-nocard",
            "2026-12-14T03:16:00.000Z",
            None,
            true,
        );
        fx.append_thread_reply(
            &m_nocard,
            "reply-nocard",
            "Delivered but card not emitted yet.",
            "2026-12-14T03:17:00.000Z",
        );
        fx.service
            .publish_delivery_reply(
                &fx.scope,
                &fx.main,
                &m_nocard,
                &events_nocard,
                &[],
                "reply-nocard",
            )
            .unwrap();

        assert!(
            !fx.messages(&fx.main).iter().any(|m| {
                m["id"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("matter-delivery-reply-"))
            }),
            "undelivered or cardless matters must never bridge replies"
        );

        // Once pump emits the delivery card, the same reply bridges cleanly right after it.
        fx.service
            .pump(fx.host.supervisor(), &fx.scope, &fx.main)
            .unwrap();
        fx.service
            .publish_delivery_reply(
                &fx.scope,
                &fx.main,
                &m_nocard,
                &events_nocard,
                &[],
                "reply-nocard",
            )
            .unwrap();
        let expected_id = format!(
            "matter-delivery-reply-{}",
            crate::sha256_json(&json!([m_nocard, act_nocard]))
        );
        assert_eq!(
            fx.messages(&fx.main)
                .iter()
                .filter(|m| m["id"] == expected_id)
                .count(),
            1
        );
    }

    #[test]
    fn routes_delivery_reply_only_to_handoff_conversation_without_leaking_to_main() {
        let fx = Fixture::new();
        let handoff = "handoff-delivery-reply";
        fx.host
            .conversations()
            .create_direct_conversation(
                &NewProjectConversation {
                    id: Some(handoff),
                    title: "Handoff chat",
                    workspace_id: &fx.scope,
                    workspace_path: None,
                    role: "project_agent",
                    mode: "project_agent",
                    parent_conversation_id: None,
                    created_at: "2026-12-14T04:00:00.000Z",
                },
                &fx.main,
                &RuntimeBinding::default(),
                None,
            )
            .unwrap();

        let (matter_id, _, events) =
            fx.seed_candidate("handoff", "sess-handoff", "2026-12-14T04:01:00.000Z");
        let act = fx.deliver_matter(
            &matter_id,
            "deliver-handoff",
            "2026-12-14T04:02:00.000Z",
            Some(handoff),
            true,
        );
        fx.service
            .pump(fx.host.supervisor(), &fx.scope, &fx.main)
            .unwrap();
        fx.append_thread_reply(
            &matter_id,
            "turn-handoff-reply",
            "已在 handoff 会话完成验收交付。",
            "2026-12-14T04:03:00.000Z",
        );
        fx.service
            .publish_delivery_reply(
                &fx.scope,
                &fx.main,
                &matter_id,
                &events,
                &[],
                "turn-handoff-reply",
            )
            .unwrap();

        let handoff_msgs = fx.messages(handoff);
        let expected_card_id = format!("matter-delivery-{act}");
        let expected_reply_id = format!(
            "matter-delivery-reply-{}",
            crate::sha256_json(&json!([matter_id, act]))
        );
        let card_idx = handoff_msgs
            .iter()
            .position(|m| m["id"] == expected_card_id)
            .expect("handoff must receive delivery card");
        let reply_idx = handoff_msgs
            .iter()
            .position(|m| m["id"] == expected_reply_id)
            .expect("handoff must receive bridged reply");
        assert_eq!(reply_idx, card_idx + 1);
        assert_eq!(
            handoff_msgs[reply_idx]["content"],
            "已在 handoff 会话完成验收交付。"
        );

        let main_msgs = fx.messages(&fx.main);
        assert!(
            !main_msgs.iter().any(|m| {
                m["id"] == expected_card_id
                    || m["id"] == expected_reply_id
                    || m["content"] == "已在 handoff 会话完成验收交付。"
            }),
            "handoff delivery card and reply must never leak to main"
        );
    }

    #[test]
    fn failure_reply_also_accepts_external_reply_ids_and_respects_quiet_marker() {
        let fx = Fixture::new();
        let (matter_id, _, _) =
            fx.seed_candidate("fail-ext", "sess-fail-ext", "2026-12-14T05:00:00.000Z");
        let key = crate::sha256_json(&json!([fx.scope, matter_id, "sess-fail-ext", 0u64]));
        let at = "2026-12-14T05:01:00.000Z";
        fx.host
            .conversations()
            .append_message_idempotent(
                &fx.main,
                &json!({
                    "id": format!("matter-run-failure-{key}"),
                    "kind": "system_card",
                    "role": "assistant",
                    "card": "matter_run_failure",
                    "content": "",
                    "createdAt": at,
                    "cards": [{"kind": "matter_run_failure", "matterId": matter_id}],
                }),
                at,
                None,
            )
            .unwrap();
        let events = [json!({
            "eventId": "ev-fail-ext",
            "kind": "session_ended",
            "sessionId": "sess-fail-ext",
            "targetConversationId": matter_id,
            "matterOutboxId": 99,
            "payload": {"status": "failed", "followUpEpoch": 0},
        })];

        // Quiet NO_REPLY from external engine must not publish a failure reply.
        fx.append_thread_reply(&matter_id, "turn-fail-quiet-reply", "**NO_REPLY**.", at);
        fx.service
            .publish_failure_reply(
                &fx.scope,
                &fx.main,
                &matter_id,
                &events,
                "turn-fail-quiet-reply",
            )
            .unwrap();
        assert!(!fx.messages(&fx.main).iter().any(|m| {
            m["id"]
                .as_str()
                .is_some_and(|id| id.starts_with("matter-failure-reply-"))
        }));

        // External `*-reply` with prefix + NO_REPLY publishes only the visible prefix.
        fx.append_thread_reply(
            &matter_id,
            "turn-fail-visible-reply",
            "执行失败，请检查工作区权限。\nNO_REPLY",
            "2026-12-14T05:02:00.000Z",
        );
        fx.service
            .publish_failure_reply(
                &fx.scope,
                &fx.main,
                &matter_id,
                &events,
                "turn-fail-visible-reply",
            )
            .unwrap();
        let bridged: Vec<_> = fx
            .messages(&fx.main)
            .into_iter()
            .filter(|m| {
                m["id"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("matter-failure-reply-"))
            })
            .collect();
        assert_eq!(bridged.len(), 1);
        assert_eq!(bridged[0]["content"], "执行失败，请检查工作区权限。");
    }
    #[test]
    fn post_decision_handoff_verification_result_is_not_delivery() {
        use crate::quiet_feed::{QuietFeedProjector, project_quiet_feed};
        let fx = Fixture::new();
        let scope = &fx.scope;
        let tail = "handoff-active";
        fx.host
            .conversations()
            .create_direct_conversation(
                &NewProjectConversation {
                    id: Some(tail),
                    title: "Active",
                    workspace_id: scope,
                    workspace_path: None,
                    role: "project_agent",
                    mode: "project_agent",
                    parent_conversation_id: None,
                    created_at: &now(),
                },
                &fx.main,
                &RuntimeBinding::default(),
                None,
            )
            .unwrap();
        let mut profile = fx.host.profiles().read(scope).unwrap();
        profile.active_conversation_id = Some(tail.into());
        fx.host.profiles().save(profile).unwrap();
        let service = &fx.service;
        let (id, _, events) = fx.seed_candidate("review", "session", "2026-12-14T04:00:00.000Z");
        let rev = service
            .store
            .write(scope, |tx| -> Result<_> {
                let mut doc = tx.get(&id)?;
                doc["candidateReview"] = Value::Null;
                tx.replace(&id, current_versions(&doc), &doc)?;
                let mut run = tx.run(&id, "session", 0)?;
                run["hostStatus"] = json!("verification_failed");
                tx.link_run(&id, "session", 0, &run)?;
                Ok(doc["revision"].clone())
            })
            .unwrap();
        let gate=service.gate_command("project.matter.ask_gate",&json!({
            "version":1,"workspaceId":scope,"operationId":"ask","matterId":id,"revision":rev,
            "contextMd":"Which version?","questions":[{"questionId":"q","prompt":"Version?",
            "options":[{"id":"app","label":"Peer","recommended":true},{"id":"code","label":"Code"}]}]
        }),Some("turn-ask")).unwrap()["gate"].clone();
        service.settle_wakes(scope, &events).unwrap();
        let pump = |s: &MatterService| s.pump(fx.host.supervisor(), scope, tail).unwrap();
        pump(service);
        assert_eq!(fx.messages(tail).len(), 1);
        assert_eq!(fx.messages(tail)[0]["card"], "decision_gate");
        service.owner_gate("project.matter.answer_gate",&json!({
            "version":1,"workspaceId":scope,"operationId":"decide","matterId":id,
            "gateId":gate["gateId"],"expectedVersion":gate["version"],"expectedMatterVersion":gate["expectedMatterVersion"],
            "answers":[{"questionId":"q","optionId":"app"}]
        })).unwrap();
        let answers = service.wake_events(scope).unwrap();
        assert_eq!(answers[0]["payload"]["priorRun"]["followUpEpoch"], 0);
        service.matter_post(scope,&json!({"matterId":id,"operationId":"revise","kind":"revision_request","body":"Review original revisions"}),"parent_bot").unwrap();
        service.settle_wakes(scope, &answers).unwrap();
        let at = now();
        let events = service
            .read(scope, |r| Ok(r.unwrap().list_matter_events(&id, 0, 50)?))
            .unwrap();
        let request = events
            .iter()
            .find(|e| e.kind == "revision_request")
            .unwrap();
        let body: Value = serde_json::from_str(&request.payload_json).unwrap();
        assert_eq!(
            body["decisionReceipt"]["receiptId"],
            answers[0]["payload"]["receiptId"]
        );
        let plan = json!({
            "planId":"review-two","title":"Review","createdAt":at,"updatedAt":at,
            "workerResultRevision":"review-two-verification","workerResultAt":at,
            "status":"completed","runner":{"status":"completed"},"tasks":[],
            "delegationOrigin":{"workspaceId":scope,"matterId":id,"matterBriefRevision":1,
                "matterExecutionMode":"write","sessionId":"session","followUpEpoch":1,
                "phase":"completed","parentConversationId":tail,"independentVerifier":"blocked"},
            "verificationReport":null,
            "verificationV2":{"deterministic_gate":{"state":"blocked","codes":["no_code_changes"]}}
        });
        let running = json!({"role":"worker","executionMode":"write","sessionId":"session",
            "followUpEpoch":1,"briefRevision":1,"state":"running","hostStatus":"running","planId":"review-two"});
        service
            .store
            .write(scope, |tx| -> Result<()> {
                tx.link_run(&id, "session", 1, &running)?;
                Ok(())
            })
            .unwrap();
        fx.host.supervisor().save_plan_json(&plan).unwrap();
        pump(service);
        let lifecycle =
            crate::session_projection::decide_lifecycle(&plan, false, false, None, None);
        assert_eq!(lifecycle.follow_up.reason, "verification_failed");
        let wake = service.wake_events(scope).unwrap();
        assert_eq!(wake.len(), 1, "{wake:?}");
        assert_eq!(wake[0]["payload"]["status"], "result_ready");
        assert_eq!(wake[0]["payload"]["failureStage"], "verification");
        let reply_at = now();
        fx.host.conversations().append_message_idempotent(&id,&json!({"id":"reply-second","turnId":"turn-second","kind":"agent_reply","role":"assistant","content":"Two reports are invalid.\n\nReview the originals.","createdAt":reply_at,"meta":{"matterWakeEventIds":[wake[0]["eventId"]]}}),&reply_at,None).unwrap();
        service.settle_wakes(scope, &wake).unwrap();
        pump(service);
        let restarted = MatterService::new(fx._home.path());
        pump(&restarted);
        pump(&restarted);
        let rows = fx.messages(tail);
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(fx.messages(&fx.main).is_empty());
        let card = &rows[1]["cards"][0];
        assert_eq!(card["kind"], "matter_verification");
        assert_eq!(card["replyMessageId"], "reply-second");
        assert_eq!(card["noCodeChanges"], true);
        assert!(
            card["summary"]
                .as_str()
                .unwrap()
                .contains("Review the originals")
        );
        let detail = restarted.get(scope, &id, &DetailPage::default()).unwrap();
        assert_ne!(detail["matter"]["status"], "delivered");
        assert_eq!(detail["runs"][0]["hostStatus"], "verification_failed");
        assert_eq!(detail["runs"][0]["finalizationState"]["kind"], "completed");
        let feed = project_quiet_feed(
            QuietFeedProjector {
                data_home: fx._home.path(),
                host: &fx.host,
                workspace_id: scope,
            },
            &Default::default(),
            true,
        );
        let items = json!(feed.items);
        assert!(
            items
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["payload"]["replyMessageId"] == "reply-second"
                    && i["payload"]["verificationReceiptId"] == card["cardId"]),
            "{items}"
        );
    }

    #[test]
    fn legacy_verification_silent_crash_replay_late_reply_and_foreign_origin() {
        for foreign in [false, true] {
            let fx = Fixture::new();
            let home = fx._home.path();
            let scope = &fx.scope;
            let other = tempfile::tempdir().unwrap();
            let (_, bot) = fx.host.bind_workspace(other.path(), Some("Other")).unwrap();
            let other_main = bot.agent_conversation_id.unwrap();
            let origin = if foreign { &other_main } else { &fx.main };
            let (id, _, events) =
                fx.seed_candidate("legacy", "session", "2026-12-14T04:00:00.000Z");
            let plans = home.join("goal-plans");
            std::fs::create_dir_all(&plans).unwrap();
            std::fs::write(plans.join("legacy.json"), json!({
                "planId":"legacy","delegationOrigin":{"workspaceId":scope,"sessionId":"session",
                "followUpEpoch":0,"matterId":id,"matterBriefRevision":1,"parentConversationId":origin}
            }).to_string()).unwrap();
            let service = &fx.service;
            service
                .store
                .write(scope, |tx| -> Result<()> {
                    let mut doc = tx.get(&id)?;
                    doc["candidateReview"] = Value::Null;
                    tx.replace(&id, current_versions(&doc), &doc)?;
                    let mut run = tx.run(&id, "session", 0)?;
                    run["hostStatus"] = json!("verification_failed");
                    run["planId"] = json!("legacy");
                    tx.link_run(&id, "session", 0, &run)?;
                    Ok(())
                })
                .unwrap();
            let append = |key: &str, content: &str| {
                let at = now();
                let row = json!({"id":key,"turnId":key,"kind":"agent_reply","role":"assistant",
                    "content":content,"createdAt":at,"meta":{"matterWakeEventIds":[events[0]["eventId"]]}});
                fx.host
                    .conversations()
                    .append_message_idempotent(&id, &row, &at, None)
                    .unwrap();
            };
            append("reply-quiet", "NO_REPLY");
            service.settle_wakes(scope, &events).unwrap();
            let intent = service
                .read(scope, |r| {
                    Ok(r.unwrap().verification_notifications(0, 1)?)
                })
                .unwrap()
                .remove(0);
            // Deliberately lose the acknowledgement after appending the card.
            let change = service
                .publish_verification(scope, &intent, &mut Value::Null)
                .unwrap();
            assert_eq!(change.is_some(), !foreign);
            let restarted = MatterService::new(home);
            restarted
                .publish_verification_notices(scope, &mut vec![])
                .unwrap();
            assert!(fx.messages(&other_main).is_empty());
            let rows = fx.messages(&fx.main);
            if foreign {
                assert!(rows.is_empty());
                continue;
            }
            assert_eq!(rows.len(), 1);
            let card = &rows[0]["cards"][0];
            assert!(card["summary"].is_null() && card["replyMessageId"].is_null());
            append("reply-late", "Review the original commits.");
            let link = restarted
                .read(scope, |r| {
                    let r = r.unwrap();
                    Ok(finalization::verification_reply(home, r, &r.get(&id)?))
                })
                .unwrap()
                .unwrap();
            assert_eq!(link["verificationReceiptId"], card["cardId"]);
            assert_eq!(link["replyMessageId"], "reply-late", "{link}");
            assert_eq!(fx.messages(&fx.main).len(), 1);
        }
    }
}
