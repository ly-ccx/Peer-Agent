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

fn wake_key(home: &Path, matter: &str, wake: &str) -> ActiveReviewKey {
    (home.to_path_buf(), matter.to_owned(), wake.to_owned())
}

pub(super) fn active_started_at(home: &Path, matter: &str, wake: &str) -> Option<String> {
    ACTIVE_REVIEWS
        .lock()
        .ok()
        .and_then(|a| a.get(&wake_key(home, matter, wake)).cloned())
}

pub(super) fn real_reply(row: &Value, revision: &str) -> bool {
    row["kind"] == "agent_reply"
        && row["role"] == "assistant"
        && row["fallback"] != true
        && row["id"].as_str().is_some_and(|id| {
            !id.is_empty()
                && !id.starts_with("reply-wake-fallback")
                && !id.starts_with("wake-fallback-")
        })
        && row["content"].as_str().is_some_and(|s| {
            !crate::quiet_reply::parse_quiet_reply(s)
                .leading_text
                .trim()
                .is_empty()
        })
        && row["createdAt"]
            .as_str()
            .and_then(crate::parse_iso_ms)
            .is_some_and(|at| crate::parse_iso_ms(revision).is_some_and(|result| at >= result))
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
        && (saved["phase"] == "accepted"
            || [Phase::AwaitingConfirmation, Phase::RevisionRequested]
                .into_iter()
                .any(|value| phase(saved, value)))
    {
        return Ok(saved_review(saved));
    }
    let wake = tx.candidate_wake(id, session, epoch, revision)?;
    let Some((activity, state, payload)) = wake else {
        return Ok(
            if saved["candidate"] == candidate && phase(saved, Phase::ReviewFailed) {
                saved_review(saved)
            } else {
                review
            },
        );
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
    if state != "pending" && saved["candidate"] == candidate && phase(saved, Phase::ReviewFailed) {
        review = saved_review(saved);
    }
    if state == "unknown" && payload["wakeRetry"]["exhausted"] == true {
        review["phase"] = json!(Phase::ReviewFailed);
        review["reasonCode"] = payload["wakeRetry"]["lastError"]
            .as_str()
            .filter(|code| super::validate_key(code).is_ok())
            .map_or(Value::Null, |code| json!(code));
        // An already committed reply below takes precedence over exhaustion.
    }
    // The committed row is authoritative across both historical settled wake
    // receipts and a crash after committing the reply but before settling the wake.
    if read_reply && let (Some(reply), _) = super::finalization::receipt(home, id, &wake_id, run)? {
        return Ok(json!({
            "phase":Phase::AwaitingConfirmation,"candidate":candidate,
            "replyMessageId":reply["id"],"verification":run["candidateVerifierOutcome"],
            "leadSummary":safe_excerpt(reply["content"].as_str().unwrap_or_default()),
        }));
    }
    Ok(review)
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

    pub(super) fn reconcile_candidate_reviews(
        &self,
        supervisor: &SessionSupervisor,
        scope: &str,
        changes: &mut Vec<Value>,
    ) -> Result<bool> {
        // Only delivered Matters can recover an acceptance. This is a
        // prefilter; the recovery path still rechecks the live document.
        let delivered = self.read(scope, |read| {
            Ok(read
                .map(|r| r.delivered_ids())
                .transpose()?
                .unwrap_or_default())
        })?;
        let mut recovered_acceptance = false;
        for plan in supervisor.workspace_matter_plans(scope) {
            let origin = &plan["delegationOrigin"];
            let Some(id) = origin["matterId"].as_str() else {
                continue;
            };
            if delivered.contains(id) {
                recovered_acceptance |=
                    self.recover_candidate_acceptance(supervisor, scope, id, &plan)?;
            }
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
        Ok(recovered_acceptance)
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
    ) -> Result<bool> {
        if plan["resultAcceptance"]["acceptedAt"].is_string() {
            return Ok(false);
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
        Ok(acceptance.is_object())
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
        service
            .reconcile_activity(host.supervisor(), scope, id)
            .unwrap();
        let feed = crate::quiet_feed::project_quiet_feed(
            crate::quiet_feed::QuietFeedProjector {
                data_home: home.path(),
                host: &host,
                workspace_id: scope,
            },
            &peer_store::QuietWindow {
                first: Some(at.into()),
                ..Default::default()
            },
            true,
        );
        let milestones:Vec<_>=feed.items.iter().filter(|item|matches!(&item.payload,
            peer_protocol::quiet_feed::QuietTimelinePayload::WorkerDelivery{review_phase:Some(phase),reply_message_id:Some(reply),..}
            if phase=="awaiting_confirmation" && reply=="review-reply")).collect();
        assert_eq!(milestones.len(), 1, "{feed:?}");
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
                tx.enqueue(
                    id,
                    activity,
                    "wake_matter_thread",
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

    #[tokio::test]
    async fn candidate_review_permits_bound_concurrency_dedupe_same_matter_and_overlap_reviewing() {
        use peer_runtime::{
            CancellationToken,
            model::{ModelConfig, NativeModel, wire::Wire},
        };
        use std::{
            sync::atomic::{AtomicUsize, Ordering},
            time::Duration,
        };
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
            sync::{Barrier, Notify},
        };

        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let host = std::sync::Arc::new(
            crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap(),
        );
        let (entry, _) = host
            .bind_workspace(workspace.path(), Some("Concurrent Review"))
            .unwrap();
        let scope = entry.workspace_id.clone();
        host.ensure_lease(&scope).unwrap();
        let service = MatterService::new(home.path());
        let at = "2026-12-13T10:30:00.000Z";
        let mut matters = Vec::new();
        for idx in 1..=4 {
            let created = service
                .create_user(
                    &scope,
                    &format!("create-m-{idx}"),
                    parse(json!({
                        "title": format!("Concurrent Matter {idx}"),
                        "goal": "Verify bounded concurrent candidate review",
                        "doneMeans": "Confirm candidate evidence"
                    }))
                    .unwrap(),
                )
                .unwrap();
            let id = created.receipt["matterId"].as_str().unwrap().to_owned();
            let activity = created.receipt["activityId"].as_str().unwrap().to_owned();
            let session = format!("sess-review-{idx}");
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
            service
                .store
                .write(&scope, |tx| -> Result<()> {
                    let mut doc = tx.get(&id)?;
                    let versions = current_versions(&doc);
                    doc["activeRunId"] = json!(session);
                    tx.replace(&id, versions, &doc)?;
                    tx.link_run(&id, &session, 0, &run)?;
                    tx.enqueue(
                        &id,
                        &activity,
                        "wake_matter_thread",
                        &json!({
                            "sessionId": session,
                            "status": "result_ready",
                            "followUpEpoch": 0,
                            "resultRevision": at,
                        }),
                    )?;
                    Ok(())
                })
                .unwrap();
            matters.push(id);
        }

        let cancel = CancellationToken::new();
        let permits = host.claim_candidate_review_permits(&scope, &cancel);
        assert_eq!(
            permits.len(),
            crate::host::MAX_CONCURRENT_CANDIDATE_REVIEWS,
            "should claim exactly MAX_CONCURRENT_CANDIDATE_REVIEWS distinct matters"
        );
        let claimed_ids: Vec<String> = permits.iter().map(|p| p.matter_id().to_owned()).collect();
        assert_eq!(claimed_ids, matters[..3]);
        // Same matter cannot be claimed twice, and 4th matter waits until a slot frees up.
        assert!(
            host.try_claim_candidate_review(&scope, &matters[0], &cancel)
                .is_none()
        );
        assert!(
            host.claim_candidate_review_permits(&scope, &cancel)
                .is_empty()
        );

        // Start a concurrent mock SSE server that synchronizes all 3 reviews at a barrier.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!(
            "http://{}/v1/chat/completions",
            listener.local_addr().unwrap()
        );
        let barrier = std::sync::Arc::new(Barrier::new(3));
        let all_in_flight = std::sync::Arc::new(Notify::new());
        let release = std::sync::Arc::new(Notify::new());
        let entered = std::sync::Arc::new(AtomicUsize::new(0));
        let max_concurrent = std::sync::Arc::new(AtomicUsize::new(0));
        let in_flight = std::sync::Arc::new(AtomicUsize::new(0));

        let server = tokio::spawn({
            let barrier = std::sync::Arc::clone(&barrier);
            let all_in_flight = std::sync::Arc::clone(&all_in_flight);
            let release = std::sync::Arc::clone(&release);
            let entered = std::sync::Arc::clone(&entered);
            let max_concurrent = std::sync::Arc::clone(&max_concurrent);
            let in_flight = std::sync::Arc::clone(&in_flight);
            async move {
                let mut tasks = Vec::new();
                for _ in 0..4 {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    let barrier = std::sync::Arc::clone(&barrier);
                    let all_in_flight = std::sync::Arc::clone(&all_in_flight);
                    let release = std::sync::Arc::clone(&release);
                    let entered = std::sync::Arc::clone(&entered);
                    let max_concurrent = std::sync::Arc::clone(&max_concurrent);
                    let in_flight = std::sync::Arc::clone(&in_flight);
                    tasks.push(tokio::spawn(async move {
                        let mut buf = Vec::new();
                        let mut chunk = [0u8; 4096];
                        loop {
                            let n = stream.read(&mut chunk).await.unwrap();
                            if n == 0 {
                                break;
                            }
                            buf.extend_from_slice(&chunk[..n]);
                            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                let header = std::str::from_utf8(&buf[..pos]).unwrap();
                                let len = header
                                    .lines()
                                    .filter_map(|l| l.split_once(':'))
                                    .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                                    .and_then(|(_, v)| v.trim().parse::<usize>().ok())
                                    .unwrap_or(0);
                                if buf.len() >= pos + 4 + len {
                                    break;
                                }
                            }
                        }
                        let cur = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                        max_concurrent.fetch_max(cur, Ordering::SeqCst);
                        let count = entered.fetch_add(1, Ordering::SeqCst) + 1;
                        if count <= 3 {
                            barrier.wait().await;
                            if count == 3 {
                                all_in_flight.notify_waiters();
                            }
                            release.notified().await;
                        }
                        in_flight.fetch_sub(1, Ordering::SeqCst);
                        let sse = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Candidate reviewed and ready.\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{sse}",
                            sse.len()
                        );
                        stream.write_all(resp.as_bytes()).await.unwrap();
                    }));
                }
                for task in tasks {
                    task.await.unwrap();
                }
            }
        });

        let model = NativeModel::new(
            ModelConfig {
                endpoint,
                model: "mock-review".into(),
                provider: "openai".into(),
                wire: Wire::Chat,
                generation: Default::default(),
            },
            None,
            Duration::from_secs(10),
        )
        .unwrap();

        let [p1, p2, p3]: [crate::host::CandidateReviewPermit; 3] =
            permits.try_into().ok().unwrap();
        let all_entered = all_in_flight.notified();
        tokio::pin!(all_entered);
        all_entered.as_mut().enable();

        let (r1, r2, r3, ()) = tokio::join!(
            host.run_candidate_review_wake(&scope, &p1, (Some(&model), None), Value::Null),
            host.run_candidate_review_wake(&scope, &p2, (Some(&model), None), Value::Null),
            host.run_candidate_review_wake(&scope, &p3, (Some(&model), None), Value::Null),
            async {
                tokio::time::timeout(Duration::from_secs(10), &mut all_entered)
                    .await
                    .expect("all 3 candidate reviews must run concurrently");
                for id in &matters[..3] {
                    let detail = service.get(&scope, id, &DetailPage::default()).unwrap();
                    assert_eq!(
                        detail["matter"]["candidateReview"]["phase"], "reviewing",
                        "matter {id} should be in Reviewing concurrently"
                    );
                }
                let m4 = service
                    .get(&scope, &matters[3], &DetailPage::default())
                    .unwrap();
                assert_eq!(m4["matter"]["candidateReview"]["phase"], "awaiting_review");
                release.notify_waiters();
            }
        );
        assert!(r1.unwrap().is_some());
        assert!(r2.unwrap().is_some());
        assert!(r3.unwrap().is_some());
        drop((p1, p2, p3));
        assert_eq!(max_concurrent.load(Ordering::SeqCst), 3);

        // Once the first 3 finish, the 4th matter is immediately claimable and settles.
        let next = host.claim_candidate_review_permits(&scope, &cancel);
        assert_eq!(next.len(), 1);
        assert_eq!(next[0].matter_id(), matters[3]);
        assert!(
            host.run_candidate_review_wake(&scope, &next[0], (Some(&model), None), Value::Null)
                .await
                .unwrap()
                .is_some()
        );
        drop(next);
        server.await.unwrap();

        for id in &matters {
            let detail = service.get(&scope, id, &DetailPage::default()).unwrap();
            assert_eq!(
                detail["matter"]["candidateReview"]["phase"], "awaiting_confirmation",
                "matter {id} should have settled into awaiting_confirmation"
            );
        }
    }

    #[tokio::test]
    async fn synchronous_candidate_review_fallback_registers_active_wake_and_is_preemptable() {
        use crate::{
            TurnEndKind,
            test_model::{mock_model, sse_text, start_mock_server},
        };
        use peer_runtime::CancellationToken;
        use std::time::Duration;
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
            sync::Notify,
        };

        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let host = std::sync::Arc::new(
            crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap(),
        );
        let (entry, _) = host
            .bind_workspace(workspace.path(), Some("Fallback Preempt"))
            .unwrap();
        let scope = entry.workspace_id.clone();
        host.ensure_lease(&scope).unwrap();

        let service = MatterService::new(home.path());
        let seed_matter = |op: &str, title: &str, session: &str| -> String {
            let created = service
                .create_user(
                    &scope,
                    op,
                    parse(json!({
                        "title": title,
                        "goal": "Test synchronous candidate review fallback preemption",
                        "doneMeans": "Candidate review is preemptable and skips when off-lock"
                    }))
                    .unwrap(),
                )
                .unwrap();
            let id = created.receipt["matterId"].as_str().unwrap().to_owned();
            let activity = created.receipt["activityId"].as_str().unwrap().to_owned();
            let at = "2026-12-13T11:30:00.000Z";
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
            service
                .store
                .write(&scope, |tx| -> Result<()> {
                    let mut doc = tx.get(&id)?;
                    let versions = current_versions(&doc);
                    doc["activeRunId"] = json!(session);
                    tx.replace(&id, versions, &doc)?;
                    tx.link_run(&id, session, 0, &run)?;
                    tx.enqueue(
                        &id,
                        &activity,
                        "wake_matter_thread",
                        &json!({
                            "sessionId": session,
                            "status": "result_ready",
                            "followUpEpoch": 0,
                            "resultRevision": at,
                        }),
                    )?;
                    Ok(())
                })
                .unwrap();
            id
        };

        let m1 = seed_matter("create-fallback-m1", "Fallback Matter 1", "sess-fallback-1");

        // Verify the off-lock foreground tick variant never executes candidate review wakes
        // synchronously under the serialized foreground tick.
        let cancel = CancellationToken::new();
        let dummy_model = mock_model("http://127.0.0.1:9/v1/chat/completions");
        let skipped = host
            .tick_foreground_after_delivery_without_candidate_reviews(
                &scope,
                (Some(&dummy_model), None),
                Value::Null,
                &cancel,
                None,
            )
            .await
            .unwrap();
        assert_eq!(skipped.wake_turns_run, 0);
        assert!(skipped.last_turn.is_none());
        assert_eq!(
            service.get(&scope, &m1, &DetailPage::default()).unwrap()["matter"]["candidateReview"]
                ["phase"],
            "awaiting_review"
        );

        // Now exercise the synchronous fallback path (`tick_foreground`) with a stalled server
        // and verify `preempt_active_wake` cancels it promptly and cleans up active registrations.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let slow_endpoint = format!(
            "http://{}/v1/chat/completions",
            listener.local_addr().unwrap()
        );
        let review_started = std::sync::Arc::new(Notify::new());
        let review_started_srv = std::sync::Arc::clone(&review_started);
        let release_srv = CancellationToken::new();
        let release_srv_task = release_srv.clone();
        let srv = tokio::spawn(async move {
            if let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let _ = socket.read(&mut buf).await;
                review_started_srv.notify_one();
                release_srv_task.cancelled().await;
                let _ = socket.shutdown().await;
            }
        });

        let local = tokio::task::LocalSet::new();
        let preempted_tick = local
            .run_until(async {
                let host_wake = std::sync::Arc::clone(&host);
                let scope_wake = scope.clone();
                let cancel_wake = cancel.clone();
                let slow_model = mock_model(&slow_endpoint);
                let wake_task = tokio::task::spawn_local(async move {
                    host_wake
                        .tick_foreground(&scope_wake, &slow_model, Value::Null, &cancel_wake)
                        .await
                        .unwrap()
                });

                tokio::time::timeout(Duration::from_secs(10), review_started.notified())
                    .await
                    .expect("synchronous candidate review fallback should reach mock server");
                assert!(
                    host.is_candidate_review_active(&scope, &m1),
                    "synchronous fallback must claim candidate review permit"
                );
                host.submit_user_input(&scope, "fallback-preempt-u1", "Handle user input now", None)
                    .unwrap();
                assert!(
                    host.preempt_active_wake(&scope),
                    "synchronous candidate review fallback must register in active_wakes so preempt_active_wake succeeds"
                );

                tokio::time::timeout(Duration::from_secs(3), wake_task)
                    .await
                    .expect("preempted synchronous candidate review must exit promptly")
                    .unwrap()
            })
            .await;
        release_srv.cancel();
        let _ = srv.await;

        assert_eq!(
            preempted_tick.last_turn.as_ref().map(|t| &t.end),
            Some(&TurnEndKind::Preempted)
        );
        assert!(
            !host.is_candidate_review_active(&scope, &m1),
            "candidate review permit must be cleaned up on preemption exit"
        );
        assert!(
            !host.preempt_active_wake(&scope),
            "active_wakes entry must be cleaned up on preemption exit"
        );
        assert_eq!(
            service.get(&scope, &m1, &DetailPage::default()).unwrap()["matter"]["candidateReview"]
                ["phase"],
            "awaiting_review"
        );

        // Next synchronous tick answers the user input first and then settles the deferred review.
        let fast = start_mock_server(vec![
            Box::new(|_| sse_text("User input answered first.")),
            Box::new(|_| sse_text("Candidate review settled after preemption.")),
        ]);
        let next = host
            .tick_foreground(&scope, &mock_model(&fast.endpoint), Value::Null, &cancel)
            .await
            .unwrap();
        assert_eq!(next.bot_turns_run, 1);
        assert_eq!(next.wake_turns_run, 1);
        assert_eq!(
            host.find_reply_for_input(&scope, "fallback-preempt-u1")
                .unwrap()
                .unwrap()["content"],
            "User input answered first."
        );
        assert_eq!(
            service.get(&scope, &m1, &DetailPage::default()).unwrap()["matter"]["candidateReview"]
                ["phase"],
            "awaiting_confirmation"
        );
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
            .tick_foreground_after_delivery_without_candidate_reviews(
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
            .tick_foreground_after_delivery_without_candidate_reviews(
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
            .tick_foreground_after_delivery_without_candidate_reviews(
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

    #[tokio::test]
    async fn candidate_review_wake_bridges_delivery_reply_after_card_and_updates_directory_preview()
    {
        use crate::{
            TurnEndKind,
            test_model::{mock_model, sse_text, sse_tool_call, start_mock_server},
        };
        use peer_runtime::{
            CancellationToken,
            session_host::{LocalPermissionDecision, PermissionInput},
        };
        use std::{future::Future, pin::Pin};

        struct AllowAll;
        impl PermissionInput for AllowAll {
            fn decide<'a>(
                &'a mut self,
                _request: Value,
                _cancel: &'a CancellationToken,
            ) -> Pin<Box<dyn Future<Output = LocalPermissionDecision> + 'a>> {
                Box::pin(async { LocalPermissionDecision::Approve })
            }
        }

        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        std::fs::write(workspace.path().join("README.md"), "# Peer Agent\n").unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
        let (entry, profile) = host
            .bind_workspace(workspace.path(), Some("E2E Delivery Reply"))
            .unwrap();
        let scope = entry.workspace_id;
        let main = profile.agent_conversation_id.unwrap();
        peer_store::PolicyStore::new(home.path())
            .initialize(
                peer_protocol::LocalAccessLevel::AskBeforeLocal,
                &now(),
                None,
            )
            .unwrap();
        host.ensure_lease(&scope).unwrap();

        let service = MatterService::new(home.path());
        let cancel = CancellationToken::new();

        // Dispatch a read-only Matter, run its Worker to `result_ready`, and settle its wake.
        let dispatched = service
            .dispatch_supervised(
                host.supervisor(),
                &crate::matter::LiveDispatch {
                    scope: &scope,
                    workspace: workspace.path(),
                    conversation_id: &main,
                    anchors: &[],
                    holds_lease: true,
                },
                &json!({
                    "operationId": "op-e2e-dispatch-1",
                    "title": "Audit README",
                    "goal": "Read README.md and verify its heading",
                    "doneMeans": ["README.md heading verified"],
                    "deliveryContract":"research_report","specBody": "Read README.md and report the heading.",
                    "workspaceMode": "worktree",
                    "isolation": "none",
                }),
            )
            .unwrap();
        let matter_id = dispatched["matterId"].as_str().unwrap().to_owned();
        let session_id = dispatched["runId"].as_str().unwrap().to_owned();

        host.supervisor().promote_queued(&scope, true).unwrap();
        let worker_server = start_mock_server(vec![
            Box::new(|_| sse_tool_call("call-read-1", "read_file", &json!({"path": "README.md"}))),
            Box::new(|_| {
                sse_text(
                    r##"Verified README.md contains `# Peer Agent`.
{"scope":"README","method":"read_file","evidence":"README.md:1","counterexamples":"none","uncovered":"none"}"##,
                )
            }),
        ]);
        host.run_promoted_session(
            &scope,
            &session_id,
            &mock_model(&worker_server.endpoint),
            None,
            &mut AllowAll,
            8,
            &cancel,
        )
        .await
        .unwrap();
        host.settle_worker_matter(&scope);

        let rev = service
            .get(&scope, &matter_id, &DetailPage::default())
            .unwrap()["matter"]["revision"]
            .as_u64()
            .unwrap();
        let permits = host.claim_candidate_review_permits(&scope, &cancel);
        assert_eq!(permits.len(), 1);
        assert_eq!(permits[0].matter_id(), matter_id);

        let final_reply = "已验收交付，README 标题核对一致，可以继续后续步骤。";
        let resolve_matter = matter_id.clone();
        let review_server = start_mock_server(vec![
            Box::new(move |_| {
                sse_tool_call(
                    "call-resolve-1",
                    "matter_resolve",
                    &json!({
                        "matterId": resolve_matter,
                        "operationId": "op-e2e-resolve-1",
                        "expectedRevision": rev,
                        "outcome": "done",
                        "summary": "README.md heading verified against spec.",
                    }),
                )
            }),
            Box::new(move |_| sse_text(final_reply)),
        ]);
        let outcome = host
            .run_candidate_review_wake(
                &scope,
                &permits[0],
                (Some(&mock_model(&review_server.endpoint)), None),
                Value::Null,
            )
            .await
            .unwrap()
            .expect("candidate review wake should complete");
        assert!(matches!(outcome.end, TurnEndKind::ReplyCommitted { .. }));
        assert_eq!(
            service
                .get(&scope, &matter_id, &DetailPage::default())
                .unwrap()["matter"]["status"],
            "delivered"
        );
        drop(permits);

        // Verify main chat ordering: `matter_delivery` card first, bridged `agent_reply` immediately after.
        let main_msgs = host
            .conversations()
            .read_execution_history(&main)
            .unwrap()
            .history
            .messages;
        let card_idx = main_msgs
            .iter()
            .position(|m| m["card"] == "matter_delivery" && m["matterId"] == matter_id)
            .expect("main chat must contain matter_delivery card");
        let reply_idx = main_msgs
            .iter()
            .position(|m| {
                m["id"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("matter-delivery-reply-"))
                    && m["kind"] == "agent_reply"
                    && m["role"] == "assistant"
            })
            .expect("main chat must contain bridged delivery agent_reply");
        assert_eq!(
            reply_idx,
            card_idx + 1,
            "bridged reply must immediately follow the matter_delivery card"
        );
        assert_eq!(main_msgs[reply_idx]["content"], final_reply);
        let card_ms = crate::parse_iso_ms(main_msgs[card_idx]["createdAt"].as_str().unwrap())
            .expect("card createdAt must be valid ISO");
        let reply_ms = crate::parse_iso_ms(main_msgs[reply_idx]["createdAt"].as_str().unwrap())
            .expect("reply createdAt must be valid ISO");
        assert!(
            reply_ms >= card_ms,
            "bridged reply createdAt must not precede delivery card"
        );

        // Verify sidebar directory summary updates to the bridged natural reply.
        let detail = host.directory().get_bot(&scope, &HashMap::new()).unwrap();
        assert_eq!(detail.item.preview, final_reply);
        assert_eq!(detail.item.last_preview_card, None);
        let listed = host
            .directory()
            .list(&HashMap::new())
            .into_iter()
            .find(|item| item.workspace_id == scope)
            .expect("workspace must appear in directory list");
        assert_eq!(listed.preview, final_reply);
        assert_eq!(listed.last_preview_card, None);

        // Second Matter: when the main Bot resolves done and outputs NO_REPLY, keep only the delivery card.
        let dispatched_quiet = service
            .dispatch_supervised(
                host.supervisor(),
                &crate::matter::LiveDispatch {
                    scope: &scope,
                    workspace: workspace.path(),
                    conversation_id: &main,
                    anchors: &[],
                    holds_lease: true,
                },
                &json!({
                    "operationId": "op-e2e-dispatch-2",
                    "title": "Silent README check",
                    "goal": "Read README.md and stay quiet on delivery",
                    "doneMeans": ["README.md checked"],
                    "deliveryContract":"research_report","specBody": "Read README.md.",
                    "workspaceMode": "worktree",
                    "isolation": "none",
                }),
            )
            .unwrap();
        let quiet_matter = dispatched_quiet["matterId"].as_str().unwrap().to_owned();
        let quiet_session = dispatched_quiet["runId"].as_str().unwrap().to_owned();
        host.supervisor().promote_queued(&scope, true).unwrap();
        let worker_quiet = start_mock_server(vec![
            Box::new(|_| sse_tool_call("call-read-2", "read_file", &json!({"path": "README.md"}))),
            Box::new(|_| {
                sse_text(
                    r##"README.md checked cleanly.
{"scope":"README","method":"read_file","evidence":"README.md:1","counterexamples":"none","uncovered":"none"}"##,
                )
            }),
        ]);
        host.run_promoted_session(
            &scope,
            &quiet_session,
            &mock_model(&worker_quiet.endpoint),
            None,
            &mut AllowAll,
            8,
            &cancel,
        )
        .await
        .unwrap();
        host.settle_worker_matter(&scope);
        let quiet_rev = service
            .get(&scope, &quiet_matter, &DetailPage::default())
            .unwrap()["matter"]["revision"]
            .as_u64()
            .unwrap();
        let quiet_permits = host.claim_candidate_review_permits(&scope, &cancel);
        assert_eq!(quiet_permits.len(), 1);
        assert_eq!(quiet_permits[0].matter_id(), quiet_matter);
        let quiet_resolve_id = quiet_matter.clone();
        let review_quiet = start_mock_server(vec![
            Box::new(move |_| {
                sse_tool_call(
                    "call-resolve-2",
                    "matter_resolve",
                    &json!({
                        "matterId": quiet_resolve_id,
                        "operationId": "op-e2e-resolve-2",
                        "expectedRevision": quiet_rev,
                        "outcome": "done",
                        "summary": "README.md checked cleanly.",
                    }),
                )
            }),
            Box::new(|_| sse_text("NO_REPLY")),
        ]);
        let quiet_outcome = host
            .run_candidate_review_wake(
                &scope,
                &quiet_permits[0],
                (Some(&mock_model(&review_quiet.endpoint)), None),
                Value::Null,
            )
            .await
            .unwrap()
            .expect("quiet candidate review wake should complete");
        assert!(matches!(
            quiet_outcome.end,
            TurnEndKind::QuietSettled { .. }
        ));
        drop(quiet_permits);

        let msgs_after_quiet = host
            .conversations()
            .read_execution_history(&main)
            .unwrap()
            .history
            .messages;
        assert!(
            msgs_after_quiet
                .iter()
                .any(|m| m["card"] == "matter_delivery" && m["matterId"] == quiet_matter),
            "quiet delivery must still emit matter_delivery card"
        );
        assert_eq!(
            msgs_after_quiet
                .iter()
                .filter(|m| {
                    m["id"]
                        .as_str()
                        .is_some_and(|id| id.starts_with("matter-delivery-reply-"))
                })
                .count(),
            1,
            "NO_REPLY delivery must not add a second bridged reply"
        );
        let quiet_detail = host.directory().get_bot(&scope, &HashMap::new()).unwrap();
        assert_eq!(quiet_detail.item.preview, "Matter delivered");
        assert_eq!(
            quiet_detail.item.last_preview_card,
            Some(crate::directory::BotPreviewCard::MatterDelivery)
        );
    }
}
