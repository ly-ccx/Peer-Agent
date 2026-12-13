use super::*;
use crate::SessionSupervisor;
use peer_protocol::project_matter::MatterReviewPhase as Phase;
use peer_store::{ConversationStore, matter::OutboxIntent};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{LazyLock, Mutex},
};

const INTENT: &str = "emit_candidate_review_receipt";
type ActiveReviewKey = (PathBuf, String, String);
static ACTIVE_REVIEWS: LazyLock<Mutex<HashMap<ActiveReviewKey, String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// The durable phase is paired with a host-owned live guard. A daemon restart
/// cannot make a persisted in-flight phase look like an active turn.
pub(crate) struct ReviewWakeGuard(Vec<ActiveReviewKey>);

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

fn safe_excerpt(text: &str) -> String {
    let lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let excerpt = lines
        .filter(|line| {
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
        })
        .take(2)
        .collect::<Vec<_>>()
        .join(" ");
    crate::runner::redact_continuity_text(&excerpt, 240)
}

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
            return Ok(doc["candidateReview"].clone());
        }
        return Ok(Value::Null);
    };
    let id = matter_id(doc)?;
    let session = candidate["runId"].as_str().ok_or_else(invalid)?;
    let epoch = candidate["followUpEpoch"].as_u64().ok_or_else(invalid)?;
    let revision = candidate["resultRevision"].as_str().ok_or_else(invalid)?;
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
        && [
            Phase::AwaitingConfirmation,
            Phase::RevisionRequested,
            Phase::ReviewFailed,
        ]
        .into_iter()
        .any(|value| phase(saved, value))
    {
        return Ok(saved.clone());
    }
    let wake = tx.candidate_wake(id, session, epoch, revision)?;
    let Some((activity, state, payload)) = wake else {
        return Ok(review);
    };
    let wake_id = format!("matter-wake-{activity}");
    if let Ok(active) = ACTIVE_REVIEWS.lock()
        && let Some(started_at) = active.get(&wake_key(home, id, &wake_id))
    {
        review["phase"] = json!(Phase::Reviewing);
        if !started_at.trim().is_empty() {
            review["startedAt"] = json!(started_at);
        }
        return Ok(review);
    }
    if state == "unknown" && payload["wakeRetry"]["exhausted"] == true {
        review["phase"] = json!(Phase::ReviewFailed);
        review["reasonCode"] = payload["wakeRetry"]["lastError"]
            .as_str()
            .filter(|code| super::validate_key(code).is_ok())
            .map_or(Value::Null, |code| json!(code));
        return Ok(review);
    }
    // The committed row is authoritative across both historical settled wake
    // receipts and a crash after committing the reply but before settling the wake.
    let history = ConversationStore::new(home).fold_committed(
        id,
        || (None, None::<(String, Value)>),
        |(reply, prior), row, _| {
            let received = row["meta"]["matterWakeEventIds"]
                .as_array()
                .is_some_and(|ids| ids.iter().any(|value| value.as_str() == Some(&wake_id)));
            if row["kind"] == "agent_reply"
                && row["role"] == "assistant"
                && row["fallback"] != true
                && row["id"].is_string()
            {
                let confirmation = json!({
                    "phase":Phase::AwaitingConfirmation,"candidate":candidate,
                    "replyMessageId":row["id"],"verification":run["candidateVerifierOutcome"],
                    "leadSummary":safe_excerpt(row["content"].as_str().unwrap_or_default()),
                });
                if received {
                    *reply = Some(confirmation);
                } else if let Some(turn) = row["turnId"].as_str() {
                    *prior = Some((turn.to_owned(), confirmation));
                }
            } else if received
                && row["kind"] == "agent_turn"
                && prior
                    .as_ref()
                    .is_some_and(|(turn, _)| row["turnId"] == *turn)
            {
                *reply = prior.take().map(|(_, confirmation)| confirmation);
            }
            Ok(())
        },
    );
    let ((reply, _), _) = match history {
        Ok(history) => history,
        // The supervisor can publish the candidate before the wake creates its
        // Matter thread. This absence supplies no receipt and leaves the wake pending.
        Err(peer_store::StoreError::NotFound) => return Ok(review),
        Err(_) => return Err(MatterStoreError::Unavailable.into()),
    };
    Ok(reply.unwrap_or(review))
}

impl MatterService {
    pub(crate) fn begin_candidate_review(
        &self,
        supervisor: &SessionSupervisor,
        scope: &str,
        events: &mut [Value],
    ) -> Result<ReviewWakeGuard> {
        let mut guard = ReviewWakeGuard(Vec::new());
        for event in events.iter_mut().filter(|event| {
            event["matterOutboxId"].is_number() && event["payload"]["status"] == "result_ready"
        }) {
            let id = event["targetConversationId"].as_str().ok_or_else(invalid)?;
            let wake = event["eventId"].as_str().ok_or_else(invalid)?;
            let key = wake_key(&self.home, id, wake);
            if let Ok(mut active) = ACTIVE_REVIEWS.lock() {
                active.insert(key.clone(), now());
                guard.0.push(key);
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

    pub(super) fn reconcile_candidate_reviews(
        &self,
        supervisor: &SessionSupervisor,
        scope: &str,
    ) -> Result<Vec<Value>> {
        let mut changes = Vec::new();
        for plan in supervisor.workspace_matter_plans(scope) {
            let origin = &plan["delegationOrigin"];
            let Some(id) = origin["matterId"].as_str() else {
                continue;
            };
            self.recover_candidate_acceptance(supervisor, scope, id, &plan)?;
            if !matches!(
                supervisor.summarize(&plan).status.as_str(),
                "result_ready" | "accepted"
            ) {
                continue;
            }
            let pending = self.read(scope, |read| {
                let Some(read) = read else { return Ok(false) };
                let doc = match read.get(id) {
                    Ok(doc) => doc,
                    Err(MatterStoreError::NotFound) => return Ok(false),
                    Err(error) => return Err(error.into()),
                };
                let Some(run) = read.runs(id, 0, 1, false)?.into_iter().next() else {
                    return Ok(false);
                };
                Ok(origin["sessionId"] == run["sessionId"]
                    && review_projection(&self.home, read, &doc, &run)? != doc["candidateReview"]
                    && require_active(&doc).is_ok())
            })?;
            if !pending {
                continue;
            }
            if let Some(change) = self.store.write(scope, |tx| -> Result<Option<Value>> {
                let mut doc = tx.get(id)?;
                if require_active(&doc).is_err() {
                    return Ok(None);
                }
                let Some(run) = tx.runs(id, 0, 1, false)?.into_iter().next() else {
                    return Ok(None);
                };
                if origin["sessionId"] != run["sessionId"] {
                    return Ok(None);
                }
                let mut review = review_projection(&self.home, tx, &doc, &run)?;
                if review.is_null()
                    || phase(&review, Phase::Reviewing)
                    || review == doc["candidateReview"]
                {
                    return Ok(None);
                }
                let versions = current_versions(&doc);
                if let Some(message) = review["replyMessageId"].as_str() {
                    review["activitySeq"] = tx
                        .source_activity_seq(id, "thread", message)?
                        .map_or(Value::Null, |seq| json!(seq));
                }
                enqueue_receipt(tx, &doc, &run, origin, &review)?;
                doc["candidateReview"] = review;
                // Review scheduling is separate from brief and operation versions.
                tx.replace(id, versions, &doc)?;
                Ok(Some(json!({"matterId":id,"revision":doc["revision"]})))
            })? {
                changes.push(change);
            }
        }
        Ok(changes)
    }

    pub(crate) fn unresolved_review_wakes(
        &self,
        scope: &str,
        id: &str,
        events: &[Value],
    ) -> Result<Vec<Value>> {
        self.read(scope, |read| {
            let read = read.ok_or(MatterStoreError::NotFound)?;
            let doc = read.get(id)?;
            let Some(run) = read.runs(id, 0, 1, false)?.into_iter().next() else {
                return Ok(Vec::new());
            };
            let projected = review_projection(&self.home, read, &doc, &run)?;
            if !phase(&projected, Phase::AwaitingReview) {
                return Ok(Vec::new());
            }
            Ok(events
                .iter()
                .filter(|event| {
                    event["payload"]["candidateReview"]["candidate"] == projected["candidate"]
                })
                .map(|event| event["eventId"].clone())
                .collect())
        })
    }

    fn recover_candidate_acceptance(
        &self,
        supervisor: &SessionSupervisor,
        scope: &str,
        id: &str,
        plan: &Value,
    ) -> Result<()> {
        if plan["resultAcceptance"]["acceptedAt"].is_string() {
            return Ok(());
        }
        let acceptance = self.read(scope, |read| {
            let Some(read) = read else {
                return Ok(Value::Null);
            };
            let doc = match read.get(id) {
                Ok(doc) => doc,
                Err(MatterStoreError::NotFound) => return Ok(Value::Null),
                Err(error) => return Err(error.into()),
            };
            let delivery = &doc["delivery"];
            let origin = &plan["delegationOrigin"];
            if doc["status"] == "delivered"
                && delivery["sessionId"] == origin["sessionId"]
                && delivery["followUpEpoch"].as_u64()
                    == Some(origin["followUpEpoch"].as_u64().unwrap_or_default())
                && delivery["acceptance"]["resultRevision"] == *super::review::result_revision(plan)
                && delivery["acceptance"]["acceptedBy"] == "main_bot"
            {
                return Ok(delivery["acceptance"].clone());
            }
            Ok(Value::Null)
        })?;
        if acceptance.is_object() {
            supervisor
                .apply_matter_acceptance(plan, &acceptance)
                .map_err(MatterError::RuntimeRejected)?;
        }
        Ok(())
    }

    pub(super) fn deliver_candidate_review_receipt(
        &self,
        supervisor: &SessionSupervisor,
        scope: &str,
        intent: &OutboxIntent,
        main: &str,
    ) -> Result<()> {
        let _transition = supervisor.transition_lock_for_matter()?;
        let payload = &intent.payload;
        let requested = payload["targetConversationId"]
            .as_str()
            .ok_or_else(invalid)?;
        let target = if requested == intent.matter_id {
            main
        } else {
            requested
        };
        let id = payload["receiptId"].as_str().ok_or_else(invalid)?;
        let at = payload["createdAt"].as_str().ok_or_else(invalid)?;
        let conversations = ConversationStore::new(&self.home);
        let current = self.read(scope, |read| {
            let doc = read
                .ok_or(MatterStoreError::NotFound)?
                .get(&intent.matter_id)?;
            Ok(require_active(&doc).is_ok()
                && doc["candidateReview"]["candidate"] == payload["candidate"]
                && doc["candidateReview"]["phase"] == payload["card"]["disposition"])
        })?;
        if current && self.delivery_target_owned(scope, main, target, &conversations)? {
            conversations.append_message_idempotent(target, &json!({
                "id":id,"kind":"system_card","role":"assistant","card":"matter_candidate_review",
                "content":"","createdAt":at,"replyTo":payload["replyTo"],"cards":[payload["card"]],
                    "meta":{"matterCandidateReviewReceiptId":id},
            }), at, None).map_err(|_| MatterStoreError::Unavailable)?;
        }
        self.settle(scope, intent)
    }
}

fn enqueue_receipt(
    tx: &MatterWrite<'_>,
    doc: &Value,
    run: &Value,
    origin: &Value,
    review: &Value,
) -> Result<()> {
    if ![
        Phase::AwaitingConfirmation,
        Phase::NeedsOwnerDecision,
        Phase::ReviewFailed,
    ]
    .into_iter()
    .any(|value| phase(review, value))
    {
        return Ok(());
    }
    let Some(target) = origin["parentConversationId"].as_str() else {
        return Ok(());
    };
    let id = matter_id(doc)?;
    let candidate = &review["candidate"];
    let receipt = format!(
        "matter-candidate-review-{}",
        crate::sha256_json(&json!([
            id,
            candidate["runId"],
            candidate["followUpEpoch"],
            candidate["resultRevision"],
            review["phase"],
        ]))
    );
    if tx.has_candidate_review_receipt(id, &receipt)? {
        return Ok(());
    }
    let (Some(session), Some(epoch), Some(revision)) = (
        candidate["runId"].as_str(),
        candidate["followUpEpoch"].as_u64(),
        candidate["resultRevision"].as_str(),
    ) else {
        return Ok(());
    };
    let Some((activity, _, _)) = tx.candidate_wake(id, session, epoch, revision)? else {
        return Ok(());
    };
    let disposition = review["phase"].as_str().ok_or_else(invalid)?;
    tx.enqueue(id, &activity, &format!("{INTENT}:{disposition}"), &json!({
        "receiptId":receipt,"targetConversationId":target,"createdAt":now(),
        "replyTo":origin["anchorMessageIds"],"candidate":candidate,
        "card":{"cardId":receipt,"kind":"matter_candidate_review","matterId":id,
            "number":doc["number"],"title":safe_excerpt(doc["title"].as_str().unwrap_or_default()),
            "runId":session,"followUpEpoch":epoch,"briefRevision":candidate["briefRevision"],
            "resultRevision":revision,"disposition":disposition,
            "verification":origin["independentVerifier"],"changedFileCount":origin["diffSummary"]["filesChanged"],
            "reportBytes":origin["reportBytes"],"leadSummary":review["leadSummary"],
            "reasonCode":review["reasonCode"],"mainTreeDirty":run["candidateMainTreeDirty"],
            "decisionOptions":doc["needsYouDecision"]["options"].as_array().map(|options| {
                options.iter().filter_map(|option| {
                    let label = safe_excerpt(option["label"].as_str()?);
                    (!label.is_empty()).then_some(label)
                }).collect::<Vec<_>>()
            })},
    }))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn committed_candidate_reply_and_delivery_reach_the_active_handoff_only() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host
            .bind_workspace(workspace.path(), Some("Review"))
            .unwrap();
        let scope = &entry.workspace_id;
        let main = profile.agent_conversation_id.as_deref().unwrap();
        let service = MatterService::new(home.path());
        let created = service.create_user(scope, "create", parse(json!({
            "title":"Repair reply filters", "goal":"Close the loop", "doneMeans":"Check changed files",
        })).unwrap()).unwrap();
        let id = created.receipt["matterId"].as_str().unwrap();
        let other = service
            .create_user(
                scope,
                "create-other",
                parse(json!({
                    "title":"Other Matter","goal":"Stay separate","doneMeans":"Keep the same scope",
                }))
                .unwrap(),
            )
            .unwrap();
        assert!(matches!(
            service.resolve_supervised(host.supervisor(), scope, true, id, &json!({
                "matterId":other.receipt["matterId"],"operationId":"wrong-matter",
                "expectedRevision":other.receipt["revision"],"outcome":"done","summary":"Wrong Matter",
            })),
            Err(MatterError::Rejected("CROSS_MATTER_FORBIDDEN"))
        ));
        let activity = created.receipt["activityId"].as_str().unwrap();
        let wake = format!("matter-wake-{activity}");
        let at = "2026-12-11T14:53:12.310Z";
        let run = json!({"sessionId":"result-ready","state":"settled","hostStatus":"result_ready",
            "executionMode":"write","role":"worker","briefRevision":1,"followUpEpoch":0,
            "candidateVerifierOutcome":"passed","resultRevision":at});
        service.store.write(scope, |tx| -> Result<()> {
            let mut doc = tx.get(id)?;
            let versions = current_versions(&doc);
            doc["activeRunId"] = json!("result-ready");
            doc["revision"] = json!(84);
            tx.replace(id, versions, &doc)?;
            tx.link_run(id, "result-ready", 0, &run)?;
            tx.enqueue(id, activity, "wake_matter_thread", &json!({
                "sessionId":"result-ready","status":"result_ready","followUpEpoch":0,"resultRevision":at,
            }))?;
            Ok(())
        }).unwrap();
        assert_eq!(
            service.get(scope, id, &DetailPage::default()).unwrap()["matter"]["candidateReview"]["phase"],
            "awaiting_review"
        );
        host.ensure_matter_thread(scope, id).unwrap();
        let conversations = ConversationStore::new(home.path());
        let handoff = "handoff-candidate-origin";
        conversations
            .create_direct_conversation(
                &peer_store::NewProjectConversation {
                    id: Some(handoff),
                    title: "Dispatch after engine handoff",
                    workspace_id: scope,
                    workspace_path: None,
                    role: "project_agent",
                    mode: "project_agent",
                    parent_conversation_id: None,
                    created_at: at,
                },
                main,
                &peer_protocol::runtime_harness::RuntimeBinding::default(),
                None,
            )
            .unwrap();
        conversations
            .append_message_idempotent(
                id,
                &json!({"id":"quiet-turn", "kind":"agent_turn","role":"assistant",
                    "turnId":"quiet-review-turn","content":"",
                    "createdAt":at,"meta":{"matterWakeEventIds":[wake]}}),
                at,
                None,
            )
            .unwrap();
        let mut events = service.wake_events(scope).unwrap();
        service
            .reconcile_wake_receipts(scope, id, &mut events)
            .unwrap();
        assert_eq!(
            events.len(),
            1,
            "quiet audit does not consume the candidate"
        );
        conversations.append_message_idempotent(id, &json!({
            "id":"review-reply", "kind":"agent_reply","role":"assistant","content":"The change is ready for confirmation.",
            "createdAt":at, "meta":{"matterWakeEventIds":[wake]},
        }),at,None).unwrap();
        service
            .reconcile_wake_receipts(scope, id, &mut events)
            .unwrap();
        assert!(
            events.is_empty(),
            "a committed reply consumes its wake after restart"
        );
        assert!(service.has_work(scope));
        let detail = service.get(scope, id, &DetailPage::default()).unwrap();
        assert_eq!(
            detail["matter"]["candidateReview"]["phase"],
            "awaiting_confirmation"
        );
        assert_eq!(
            detail["matter"]["candidateReview"]["replyMessageId"],
            "review-reply"
        );
        assert_eq!(detail["matter"]["revision"], 84);
        let origin = json!({"parentConversationId":handoff,"independentVerifier":"passed","reportBytes":5263,
            "diffSummary":{"filesChanged":4}});
        for _ in 0..3 {
            service
                .store
                .write(scope, |tx| -> Result<()> {
                    let mut doc = tx.get(id)?;
                    let versions = current_versions(&doc);
                    let review = review_projection(home.path(), tx, &doc, &run)?;
                    enqueue_receipt(tx, &doc, &run, &origin, &review)?;
                    doc["candidateReview"] = review;
                    tx.replace(id, versions, &doc)?;
                    Ok(())
                })
                .unwrap();
        }
        let intent = service
            .outbox(scope)
            .unwrap()
            .into_iter()
            .find(|intent| intent.kind.starts_with(INTENT))
            .unwrap();
        service
            .deliver_candidate_review_receipt(host.supervisor(), scope, &intent, main)
            .unwrap();
        // Simulate an ACK lost after append. Retrying uses the same conversation message ID.
        service
            .deliver_candidate_review_receipt(host.supervisor(), scope, &intent, main)
            .unwrap();
        let (cards, _) = conversations
            .fold_committed(
                handoff,
                || 0,
                |count, row, _| {
                    if row["card"] == "matter_candidate_review" {
                        *count += 1;
                    }
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(cards, 1);
        assert!(service.wake_events(scope).unwrap().is_empty());
        let (review, criteria) = service
            .read(scope, |read| {
                let doc = read.unwrap().get(id)?;
                Ok((doc["review"].clone(), doc["doneMeans"].clone()))
            })
            .unwrap();
        assert!(review.is_null());
        assert_eq!(criteria[0]["status"], "open");
        service
            .matter_post(
                scope,
                &json!({
                    "matterId":id,"operationId":"owner-decision","kind":"needs_you",
                    "body":"Choose whether to review the diff or request a revision.",
                    "options":["查看改动","提出修改"],"recommended":"option-1",
                }),
                "parent_bot",
            )
            .unwrap();
        assert!(
            service.has_work(scope),
            "a new decision schedules a separate receipt"
        );
        let detail = service.get(scope, id, &DetailPage::default()).unwrap();
        assert_eq!(
            detail["matter"]["candidateReview"]["phase"],
            "needs_owner_decision"
        );
        assert_eq!(
            detail["matter"]["needsYouDecision"]["options"][0]["recommended"],
            true
        );
        service
            .store
            .write(scope, |tx| -> Result<()> {
                let mut doc = tx.get(id)?;
                let versions = current_versions(&doc);
                let op = Operation {
                    scope,
                    id: "close",
                    actor: Actor::MainBot(id),
                    memory_refs: &[],
                };
                doc["status"] = json!("delivered");
                MatterService::record_delivery(
                    &op,
                    tx,
                    &mut doc,
                    "Accepted candidate",
                    json!({"targetConversationId":handoff,"deliveredAt":at}),
                )?;
                tx.replace(id, versions, &doc)?;
                Ok(())
            })
            .unwrap();
        for _ in 0..2 {
            service.pump(host.supervisor(), scope, main).unwrap();
        }
        let cards = |target| {
            conversations
                .fold_committed(target, Vec::new, |cards, row, _| {
                    if let Some(kind @ ("matter_candidate_review" | "matter_delivery")) =
                        row["card"].as_str()
                    {
                        cards.push(kind.to_owned());
                    }
                    Ok(())
                })
                .unwrap()
                .0
        };
        assert_eq!(
            cards(handoff),
            ["matter_candidate_review", "matter_delivery"]
        );
        assert!(cards(main).is_empty());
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
                tx.enqueue(
                    id,
                    activity,
                    "wake_matter_thread",
                    &json!({
                        "sessionId": "run-timing",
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

        drop(guard);

        let after = service.get(scope, id, &DetailPage::default()).unwrap();
        assert_eq!(
            after["matter"]["candidateReview"]["phase"],
            "awaiting_review"
        );
        assert!(after["matter"]["candidateReview"]["startedAt"].is_null());
    }
}
