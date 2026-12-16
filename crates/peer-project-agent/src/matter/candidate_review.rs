use super::*;
#[cfg(test)]
use crate::SessionSupervisor;
use peer_protocol::project_matter::MatterReviewPhase as Phase;
use std::sync::LazyLock;
#[cfg(test)]
use std::{collections::HashMap, path::PathBuf, sync::Mutex};

#[cfg(test)]
type ActiveReviewKey = (PathBuf, String, String);
#[cfg(test)]
static ACTIVE_REVIEWS: LazyLock<Mutex<HashMap<ActiveReviewKey, String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// The durable phase is paired with a host-owned live guard. A daemon restart
/// cannot make a persisted in-flight phase look like an active turn.
#[cfg(test)]
pub(crate) struct ReviewWakeGuard(Vec<ActiveReviewKey>);

#[cfg(test)]
impl Drop for ReviewWakeGuard {
    fn drop(&mut self) {
        if let Ok(mut active) = ACTIVE_REVIEWS.lock() {
            for key in &self.0 {
                active.remove(key);
            }
        }
    }
}

fn identity(doc: &Value, run: &Value) -> Option<Value> {
    let revision = run["resultRevision"].as_str()?;
    let session = run["sessionId"].as_str()?;
    if run["state"] != "settled"
        || !matches!(
            run["hostStatus"].as_str(),
            Some("result_ready" | "accepted")
        )
        || run["briefRevision"] != doc["briefRevision"]
        || doc["reopenedAt"].as_str().is_some_and(|at| {
            run["startedAt"]
                .as_str()
                .is_none_or(|started| started <= at)
        })
    {
        return None;
    }
    Some(json!({
        "matterId":doc["matterId"], "runId":session,
        "followUpEpoch":run["followUpEpoch"].as_u64().unwrap_or_default(),
        "resultRevision":revision,"briefRevision":doc["briefRevision"],
    }))
}

fn safe_line(line: &str) -> bool {
    ![
        "file://",
        "/Users/",
        "/home/",
        "/private/",
        "/tmp/",
        "/var/",
        "leaseToken",
        "fencing_token",
    ]
    .into_iter()
    .any(|fragment| line.contains(fragment))
        && !line.contains("/.peer-agent")
        && !line.contains("/.gemini")
        && !line.split_whitespace().any(|word| {
            let word = word.trim_start_matches(['`', '"', '\'', '(', '[']);
            word.starts_with('/')
                || word.starts_with("~/")
                || word.as_bytes().get(1..3).is_some_and(|s| s == b":\\")
        })
}

fn plain_excerpt(line: &str) -> String {
    static PREFIX: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"^(?:(?:#{1,6}|>|-|\*)\s+)+").unwrap());
    static LINK: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"!?\[([^\[\]]+)\]\((?:[^()]|\([^()]*\))*\)").unwrap());
    static INLINE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"\*\*([^*]+)\*\*|__(.+?)__|\*([^*]+)\*|\x60([^\x60]+)\x60").unwrap()
    });
    // Resolve nested formatting as well. Each substitution only removes markup.
    let mut plain = line.to_owned();
    for _ in 0..8 {
        let unprefixed = PREFIX.replace(&plain, "");
        let labels = LINK.replace_all(&unprefixed, "$1");
        let text = INLINE.replace_all(&labels, "$1$2$3$4");
        if text.len() == plain.len() {
            return text.split_whitespace().collect::<Vec<_>>().join(" ");
        }
        plain = text.into_owned();
    }
    // Omit pathological nesting instead of rescanning an unbounded reply.
    String::new()
}

pub(super) fn safe_excerpt(text: &str) -> String {
    let excerpt = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && safe_line(line))
        .take(2)
        .map(plain_excerpt)
        .filter(|line| !line.is_empty() && safe_line(line))
        .collect::<Vec<_>>()
        .join(" ");
    crate::runner::redact_continuity_text(&excerpt, 240)
}

fn saved_review(saved: &Value) -> Value {
    let mut projected = saved.clone();
    if let Some(summary) = saved["leadSummary"].as_str() {
        projected["leadSummary"] = json!(safe_excerpt(summary));
    }
    projected
}

#[cfg(test)]
fn wake_key(home: &Path, matter: &str, wake: &str) -> ActiveReviewKey {
    (home.to_path_buf(), matter.to_owned(), wake.to_owned())
}

fn phase(review: &Value, value: Phase) -> bool {
    review["phase"] == json!(value)
}

fn run_phase_started_at(run: &Value) -> Option<&str> {
    run["updatedAt"]
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            run["startedAt"]
                .as_str()
                .filter(|value| !value.trim().is_empty())
        })
}

pub(super) fn review_projection(
    home: &Path,
    tx: &MatterRead<'_>,
    doc: &Value,
    run: &Value,
) -> Result<Value> {
    project_review(home, tx, doc, run, true)
}

// List reads use the reconciled document and indexed wake, never fold a thread.
pub(super) fn project_review(
    home: &Path,
    tx: &MatterRead<'_>,
    doc: &Value,
    run: &Value,
    read_reply: bool,
) -> Result<Value> {
    if doc["status"] == "delivered" {
        return Ok(json!({"phase":Phase::Delivered}));
    }
    if doc["status"] == "cancelled" || doc["cancelSettling"] == true {
        return Ok(Value::Null);
    }
    if run["hostStatus"] == "verifying" || run["phase"] == "verifying" {
        let mut review = json!({"phase":Phase::Verifying});
        if let Some(started_at) = run_phase_started_at(run) {
            review["startedAt"] = json!(started_at);
        }
        return Ok(review);
    }
    if run["state"] == "running" && run["hostStatus"] == "result_ready" {
        let mut review = json!({"phase":Phase::Submitting});
        if let Some(started_at) = run_phase_started_at(run) {
            review["startedAt"] = json!(started_at);
        }
        return Ok(review);
    }
    let Some(candidate) = identity(doc, run) else {
        if phase(&doc["candidateReview"], Phase::RevisionRequested)
            && doc["candidateReview"]["candidate"]["briefRevision"] == doc["briefRevision"]
        {
            return Ok(saved_review(&doc["candidateReview"]));
        }
        return Ok(Value::Null);
    };
    let mut review = json!({
        "phase":Phase::AwaitingReview,"candidate":candidate,
        "verification":run["candidateVerifierOutcome"],
    });
    let saved = &doc["candidateReview"];
    if doc["needsYou"] == true || unresolved_decision(doc) {
        review["phase"] = json!(Phase::NeedsOwnerDecision);
        review["leadSummary"] = json!(safe_excerpt(
            doc["needsYouDecision"]["question"]
                .as_str()
                .unwrap_or_default()
        ));
        return Ok(review);
    }
    if saved["candidate"] == candidate
        && (saved["phase"] == "accepted"
            || [Phase::AwaitingConfirmation, Phase::RevisionRequested]
                .into_iter()
                .any(|value| phase(saved, value)))
    {
        return Ok(saved_review(saved));
    }
    if let Some(state) = super::finalization::projection(tx, doc, run, home, None, read_reply)? {
        match state["kind"].as_str() {
            Some("running") => review["phase"] = json!(Phase::Reviewing),
            Some("exhausted" | "unknown") => {
                review["phase"] = json!(Phase::ReviewFailed);
                review["reasonCode"] = state["lastErrorCode"].clone();
            }
            Some("completed") => {
                review["phase"] = json!(Phase::AwaitingConfirmation);
                review["replyMessageId"] = state["replyMessageId"].clone();
                review["leadSummary"] = state["summary"].clone();
            }
            _ => {}
        }
    }
    Ok(review)
}

#[cfg(test)]
impl MatterService {
    pub(crate) fn begin_candidate_review(
        &self,
        supervisor: &SessionSupervisor,
        scope: &str,
        events: &mut [Value],
    ) -> Result<ReviewWakeGuard> {
        let mut guard = ReviewWakeGuard(Vec::new());
        for event in events.iter_mut().filter(|event| {
            event["matterOutboxId"].is_number()
                && matches!(
                    event["payload"]["status"].as_str(),
                    Some("result_ready" | "verification_failed")
                )
        }) {
            let id = event["targetConversationId"].as_str().ok_or_else(invalid)?;
            let wake = event["eventId"].as_str().ok_or_else(invalid)?;
            let key = wake_key(&self.home, id, wake);
            let inserted = ACTIVE_REVIEWS.lock().is_ok_and(|mut active| {
                if active.contains_key(&key) {
                    false
                } else {
                    active.insert(key.clone(), now());
                    true
                }
            });
            if !inserted {
                continue;
            }
            guard.0.push(key);
            // Failed verification can have a live follow-up, but is never an acceptance candidate.
            if event["payload"]["status"] == "verification_failed" {
                continue;
            }
            let candidate_facts = self.store.write(scope, |tx| -> Result<Value> {
                let mut doc = tx.get(id)?;
                let Some(run) = tx.runs(id, 0, 1, false)?.into_iter().next() else {
                    return Ok(Value::Null);
                };
                let projected = review_projection(&self.home, tx, &doc, &run)?;
                if !phase(&projected, Phase::Reviewing) {
                    return Ok(Value::Null);
                }
                let versions = current_versions(&doc);
                doc["candidateReview"] = projected.clone();
                tx.replace(id, versions, &doc)?;
                Ok(json!({
                    "candidate":projected["candidate"],
                    "matterRevision":doc["revision"],
                    "independentVerification":run["candidateVerifierOutcome"],
                    "mainTreeDirtyAtDispatch":run["candidateMainTreeDirty"],
                }))
            })?;
            if candidate_facts.is_object() {
                let mut candidate_facts = candidate_facts;
                if let Some(plan) = event["payload"]["sessionId"]
                    .as_str()
                    .and_then(|session| supervisor.find_plan_by_session(scope, session))
                {
                    let (dirty, tip_changed) =
                        crate::worktree::candidate_target_checkout(&plan["deliveryBinding"]);
                    candidate_facts["mainTreeDirty"] = json!(dirty);
                    candidate_facts["targetTipChanged"] = json!(tip_changed);
                }
                event["payload"]["candidateReview"] = candidate_facts;
            }
        }
        Ok(guard)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_and_delivery_remain_on_the_same_logical_conversation_after_rotation() {
        use peer_store::matter::v10::*;
        let home = tempfile::tempdir().unwrap();
        let mut k = MatterKernelV10::open_isolated(home.path()).unwrap();
        let f = Fence {
            workspace: "w",
            owner: "host",
            generation: 1,
            now: 100,
        };
        let l = k.initialize_workspace(f, 10000, "bot").unwrap();
        let other = k
            .initialize_workspace(
                Fence {
                    workspace: "other",
                    ..f
                },
                10000,
                "bot",
            )
            .unwrap();
        let op = |key| peer_store::matter::v10::Operation { fence: f, key };
        let run = Run {
            matter: "candidate",
            run: "r",
            epoch: 0,
            version: 1,
        };
        k.initialize_run(op("create"),&l,run,"s",&json!({"executionMode":"write","deliveryContract":"code_patch","isolation":"worktree"}),5000).unwrap();
        let result = k
            .settle_run(
                op("settle"),
                run,
                Evidence {
                    lease_token: 1,
                    report_digest: "report",
                    commit: None,
                    evidence_refs: vec!["ref".into()],
                    outcome: "completed",
                },
            )
            .unwrap();
        let run = Run { version: 2, ..run };
        k.record_verification(
            op("review"),
            run,
            &result,
            1,
            "passed",
            &json!({"proof":"ref"}),
        )
        .unwrap();
        let receipt = k
            .claim_finalization(op("claim"), run, &result, 2, 500)
            .unwrap();
        let [seq, generation, version] = serde_json::from_str(&receipt).unwrap();
        let lease = Lease {
            seq,
            generation,
            version,
            owner: "host",
        };
        let verdict = Conclusion {
            status: "completed",
            summary: Some("verified"),
            error: None,
            action: None,
        };
        let anchor = k
            .commit_finalization(op("finalize"), run, &result, 3, lease, &verdict)
            .unwrap();
        assert_eq!(
            k.commit_next_timeline_item(f, &l).unwrap(),
            Some(anchor.clone())
        );
        k.seal_and_rotate_segment(f, &l).unwrap();
        assert_eq!(
            k.commit_finalization(op("finalize"), run, &result, 3, lease, &verdict)
                .unwrap(),
            anchor
        );
        let amendment = k
            .amend(op("supplement"), "candidate", &result, 5, "delivered")
            .unwrap();
        assert_eq!(k.commit_next_timeline_item(f, &l).unwrap(), Some(amendment));
        assert_eq!(
            k.read_logical_timeline_page("w", &l, None, 10)
                .unwrap()
                .messages
                .len(),
            2
        );
        assert!(
            k.read_logical_timeline_page("other", &other, None, 10)
                .unwrap()
                .messages
                .is_empty()
        );
        let ctx = k
            .read_task_turn_context("w", "candidate", "r", 0, None, 1)
            .unwrap();
        assert_eq!(ctx.authority.matter.status, "in_progress");
        assert_eq!(
            ctx.result.unwrap().finalization_reply_message_id,
            Some(anchor)
        );
    }

    #[test]
    fn summary_removes_markdown_without_revealing_sensitive_targets() {
        let raw = "[猫猫图标统一任务](matter:uuid) 的代码已经提交，但**暂时不能确认验收通过**。";
        let expected = "猫猫图标统一任务 的代码已经提交，但暂时不能确认验收通过。";
        assert_eq!(safe_excerpt(raw), expected);
        assert_eq!(safe_excerpt(expected), expected);
        assert_eq!(safe_excerpt("**\x60[任务](matter:id)\x60**"), "任务");
        assert_eq!(
            safe_excerpt(
                "# [一](session:abc)   [二](https://host/a(b))\n> - __三__ *四* \x60五\x60\n忽略"
            ),
            "一 二 三 四 五"
        );
        assert_eq!(
            safe_excerpt("[隐私](file:///Users/me/key)\n* leaseToken=abc\n**/secret/key**\n* 安全"),
            "安全"
        );
    }

    #[test]
    fn receipt_excerpt_drops_paths_and_bounds_text() {
        assert_eq!(
            safe_excerpt(
                "Candidate ready.\nOpen /Users/example/.peer-agent/report.md\nPlease confirm."
            ),
            "Candidate ready. Please confirm."
        );
        assert_eq!(safe_excerpt(&"中".repeat(400)).chars().count(), 240);
    }

    #[test]
    fn active_review_verifying_and_submitting_expose_started_at_and_drop_clears_guard() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, _) = host
            .bind_workspace(workspace.path(), Some("ReviewTiming"))
            .unwrap();
        let scope = &entry.workspace_id;
        let service = MatterService::new(home.path());
        let created = service
            .create_user(
                scope,
                "create-timing",
                parse(json!({
                    "title": "Expose review startedAt",
                    "goal": "Project active timestamps",
                    "doneMeans": "Verify active review phases",
                }))
                .unwrap(),
            )
            .unwrap();
        let id = created.receipt["matterId"].as_str().unwrap();
        let activity = created.receipt["activityId"].as_str().unwrap();
        let at = "2026-12-13T10:00:00.000Z";

        // Verifying & Submitting prefer run.updatedAt, fall back to run.startedAt, and omit when absent.
        service
            .read(scope, |read| {
                let read = read.unwrap();
                let doc = read.get(id)?;
                let run = json!({"sessionId":"old","state":"settled","hostStatus":"result_ready",
                    "resultRevision":at,"briefRevision":doc["briefRevision"]});
                let mut history = doc.clone();
                history["candidateReview"] = json!({"candidate":identity(&doc,&run).unwrap(),
                    "phase":"awaiting_confirmation","leadSummary":"[任务](matter:uuid) **完成**"});
                let projected = project_review(home.path(), read, &history, &run, false)?;
                assert_eq!(projected["leadSummary"], "任务 完成");
                assert_eq!(
                    history["candidateReview"]["leadSummary"],
                    "[任务](matter:uuid) **完成**"
                );
                let verifying_updated = review_projection(
                    home.path(),
                    read,
                    &doc,
                    &json!({
                        "hostStatus": "verifying",
                        "startedAt": "2026-12-13T09:50:00.000Z",
                        "updatedAt": "2026-12-13T09:55:00.000Z",
                    }),
                )?;
                assert_eq!(verifying_updated["phase"], "verifying");
                assert_eq!(verifying_updated["startedAt"], "2026-12-13T09:55:00.000Z");

                let verifying_fallback = review_projection(
                    home.path(),
                    read,
                    &doc,
                    &json!({
                        "phase": "verifying",
                        "updatedAt": "   ",
                        "startedAt": "2026-12-13T09:50:00.000Z",
                    }),
                )?;
                assert_eq!(verifying_fallback["phase"], "verifying");
                assert_eq!(verifying_fallback["startedAt"], "2026-12-13T09:50:00.000Z");

                let verifying_none = review_projection(
                    home.path(),
                    read,
                    &doc,
                    &json!({ "hostStatus": "verifying" }),
                )?;
                assert_eq!(verifying_none, json!({ "phase": "verifying" }));

                let submitting_updated = review_projection(
                    home.path(),
                    read,
                    &doc,
                    &json!({
                        "state": "running",
                        "hostStatus": "result_ready",
                        "startedAt": "2026-12-13T09:40:00.000Z",
                        "updatedAt": "2026-12-13T09:58:00.000Z",
                    }),
                )?;
                assert_eq!(submitting_updated["phase"], "submitting");
                assert_eq!(submitting_updated["startedAt"], "2026-12-13T09:58:00.000Z");

                let submitting_fallback = review_projection(
                    home.path(),
                    read,
                    &doc,
                    &json!({
                        "state": "running",
                        "hostStatus": "result_ready",
                        "startedAt": "2026-12-13T09:40:00.000Z",
                    }),
                )?;
                assert_eq!(submitting_fallback["phase"], "submitting");
                assert_eq!(submitting_fallback["startedAt"], "2026-12-13T09:40:00.000Z");

                let submitting_none = review_projection(
                    home.path(),
                    read,
                    &doc,
                    &json!({ "state": "running", "hostStatus": "result_ready" }),
                )?;
                assert_eq!(submitting_none, json!({ "phase": "submitting" }));
                Ok(())
            })
            .unwrap();

        // Reviewing exposes startedAt while the live guard is held and clears cleanly on drop.
        let run = json!({
            "sessionId": "run-timing",
            "state": "settled",
            "hostStatus": "result_ready",
            "executionMode": "write",
            "role": "worker",
            "briefRevision": 1,
            "followUpEpoch": 0,
            "candidateVerifierOutcome": "passed",
            "resultRevision": at,
        });
        service
            .store
            .write(scope, |tx| -> Result<()> {
                let mut doc = tx.get(id)?;
                let versions = current_versions(&doc);
                doc["activeRunId"] = json!("run-timing");
                tx.replace(id, versions, &doc)?;
                tx.link_run(id, "run-timing", 0, &run)?;
                tx.notify_task(
                    id,
                    activity,
                    &json!({
                        "sessionId": "run-timing",
                        "wakeKind": "session_ended",
                        "status": "result_ready",
                        "followUpEpoch": 0,
                        "resultRevision": at,
                    }),
                )?;
                Ok(())
            })
            .unwrap();

        let mut events = service.wake_events(scope).unwrap();
        assert_eq!(events.len(), 1);
        let guard = service
            .begin_candidate_review(host.supervisor(), scope, &mut events)
            .unwrap();

        let during = service.get(scope, id, &DetailPage::default()).unwrap();
        let review_during = &during["matter"]["candidateReview"];
        assert_eq!(review_during["phase"], "reviewing");
        let started_at = review_during["startedAt"]
            .as_str()
            .expect("reviewing phase must include startedAt");
        assert!(
            crate::parse_iso_ms(started_at).is_some(),
            "startedAt must be valid ISO timestamp, got {started_at}"
        );

        let progress = &during["runs"][0]["finalizationState"];
        assert_eq!(progress["kind"], "running");
        assert_eq!(progress["startedAt"], started_at);
        drop(guard);

        let after = service.get(scope, id, &DetailPage::default()).unwrap();
        assert_eq!(
            after["matter"]["candidateReview"]["phase"],
            "awaiting_review"
        );
        assert!(after["matter"]["candidateReview"]["startedAt"].is_null());
    }

    #[test]
    fn scoped_permit_deduplicates_and_releases_without_a_thread() {
        let home = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let parent = peer_runtime::CancellationToken::new();
        let first = host.try_claim_candidate_review("w", "a", &parent).unwrap();
        assert!(host.try_claim_candidate_review("w", "a", &parent).is_none());
        assert!(host.try_claim_candidate_review("w", "b", &parent).is_none());
        let other = host
            .try_claim_candidate_review("other", "a", &parent)
            .unwrap();
        assert!(!host.cancel_scoped_turn("other", first.turn_id()));
        assert!(host.cancel_scoped_turn("w", first.turn_id()));
        assert!(!other.cancel_token().is_cancelled());
        assert!(first.cancel_token().is_cancelled());
        let id = first.turn_id().to_owned();
        drop(first);
        let next = host.try_claim_candidate_review("w", "b", &parent).unwrap();
        assert!(!host.cancel_scoped_turn("w", &id));
        assert_ne!(id, next.turn_id());
        parent.cancel();
        assert!(next.cancel_token().is_cancelled() && other.cancel_token().is_cancelled());
    }

    #[tokio::test]
    async fn same_matter_preemption_transitions_once_while_unwinding_without_hot_spin() {
        use crate::{
            SubmitInputRequest,
            test_model::{mock_model, sse_text, start_mock_server},
        };
        use peer_runtime::CancellationToken;

        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, _) = host
            .bind_workspace(workspace.path(), Some("Preempt Swap"))
            .unwrap();
        let scope = entry.workspace_id;
        host.ensure_lease(&scope).unwrap();

        let service = MatterService::new(home.path());
        let created = service
            .create_user(
                &scope,
                "create-swap-m1",
                parse(json!({
                    "title": "Swap Preempt Matter",
                    "goal": "Ensure same-matter preemption toggles once",
                    "doneMeans": "No repeated continue_user_inputs during unwind"
                }))
                .unwrap(),
            )
            .unwrap();
        let m1 = created.receipt["matterId"].as_str().unwrap().to_owned();

        let cancel = CancellationToken::new();
        let permit = host
            .try_claim_candidate_review(&scope, &m1, &cancel)
            .expect("should claim candidate review permit");

        host.submit_matter_input(
            &SubmitInputRequest {
                workspace_id: &scope,
                input_id: "swap-m1-u1",
                surface: "desktop",
                text: "Take over this matter",
                anchor_refs: vec![],
                quote_refs: vec![],
                task_refs: vec![],
                attachment_refs: vec![],
                attachments: vec![],
                answer_to: None,
                history_ref: None,
                history_snapshot_id: None,
                history_confirmed: None,
            },
            &m1,
        )
        .unwrap();

        let server = start_mock_server(vec![Box::new(|_| sse_text("Handled after unwind."))]);
        let model = mock_model(&server.endpoint);

        // Tick 1: first preemption transition swaps false -> true and sets continue_user_inputs.
        let tick1 = host
            .tick_foreground_after_delivery(
                &scope,
                (Some(&model), None),
                Value::Null,
                &cancel,
                None,
            )
            .await
            .unwrap();
        assert!(permit.was_preempted());
        assert!(permit.cancel_token().is_cancelled());
        assert!(
            tick1.continue_user_inputs,
            "first preemption transition should request continuation once"
        );
        assert_eq!(tick1.bot_turns_run, 0);

        // Tick 2 (permit still held to simulate slow unwind): swap sees true -> false,
        // so continue_user_inputs stays false and preempt_candidate_review returns false.
        let tick2 = host
            .tick_foreground_after_delivery(
                &scope,
                (Some(&model), None),
                Value::Null,
                &cancel,
                None,
            )
            .await
            .unwrap();
        assert!(
            !tick2.continue_user_inputs,
            "repeated ticks during unwind must not re-set continue_user_inputs"
        );
        assert!(!host.preempt_candidate_review(&scope, &m1));

        // Once unwind completes and drops the permit, the next tick immediately completes input.
        drop(permit);
        let tick3 = host
            .tick_foreground_after_delivery(
                &scope,
                (Some(&model), None),
                Value::Null,
                &cancel,
                None,
            )
            .await
            .unwrap();
        assert_eq!(tick3.bot_turns_run, 1);
        let history = host
            .conversations()
            .read_committed(&m1, None, 1024 * 1024)
            .unwrap()
            .history
            .messages;
        assert!(history.iter().any(|row| {
            row["kind"] == "agent_reply" && row["content"] == "Handled after unwind."
        }));
    }

    #[test]
    fn quiet_delivery_preview_comes_from_the_registered_logical_timeline() {
        use peer_store::matter::{Activity, MatterStore, v10::*};
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host.bind_workspace(workspace.path(), None).unwrap();
        let w = &entry.workspace_id;
        host.ensure_lease(w).unwrap();
        let service = MatterService::new(home.path());
        let created = service
            .create_user(
                w,
                "open",
                parse(json!({"title":"Preview","goal":"inspect","doneMeans":"checked"})).unwrap(),
            )
            .unwrap();
        let matter = created.receipt["matterId"].as_str().unwrap();
        let mut k = MatterKernelV10::open_live(home.path()).unwrap();
        let l = k
            .logical_for_bot(w, profile.registration_id.as_deref().unwrap())
            .unwrap()
            .unwrap();
        let writer = k.workspace_writer_state(w).unwrap().unwrap();
        let fence = Fence {
            workspace: w,
            owner: host.host_id(),
            generation: writer.generation,
            now: chrono::Utc::now().timestamp_millis(),
        };
        MatterStore::new(home.path())
            .write(w, |tx| {
                tx.activity(
                    matter,
                    &mut Activity {
                        activity_id: "delivered".into(),
                        seq: 0,
                        kind: "comment".into(),
                        actor_kind: "host".into(),
                        body: String::new(),
                        payload: Value::Null,
                        operation_id: "publish".into(),
                        created_at: now(),
                    },
                )?;
                tx.publish_card(matter, "delivered", "delivery", &json!({}))
            })
            .unwrap();
        k.commit_next_timeline_item(
            Fence {
                now: chrono::Utc::now().timestamp_millis(),
                ..fence
            },
            &l,
        )
        .unwrap()
        .unwrap();
        let detail = host.directory().get_bot(w, &HashMap::new()).unwrap();
        assert_eq!(
            detail.item.logical_conversation_id.as_deref(),
            Some(l.as_str())
        );
        assert_eq!(detail.item.preview, "Matter delivered");
        assert_eq!(
            detail.item.last_preview_card,
            Some(crate::directory::BotPreviewCard::MatterDelivery)
        );
        assert_eq!(
            k.read_logical_timeline_page(w, &l, None, 10)
                .unwrap()
                .messages
                .len(),
            1
        );
    }
}
