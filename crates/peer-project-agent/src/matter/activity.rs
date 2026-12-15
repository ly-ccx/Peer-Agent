//! Admission of source records into the Matter's transactional activity sequence.
use super::*;
use crate::ProjectError;
use peer_protocol::{CoordinationExchangeItem, CoordinationLogPage, CoordinationLogQuery};
use peer_store::ConversationStore;

const THREAD: &str = "thread";
const COORDINATION: &str = "coordination";
const BATCH: usize = 100;

type CoordinationLogReader =
    fn(&Path, &CoordinationLogQuery) -> std::result::Result<CoordinationLogPage, ProjectError>;

impl MatterService {
    pub(super) fn reconcile_active_activity(
        &self,
        supervisor: &crate::SessionSupervisor,
        scope: &str,
        targets: Option<&HashSet<String>>,
    ) -> Result<()> {
        let sources = self.read(scope, |read| {
            let Some(read) = read else {
                return Ok(Vec::new());
            };
            if let Some(ids) = targets {
                let mut rows = Vec::new();
                for id in ids {
                    rows.extend(read.activity_sources(Some(id))?);
                }
                Ok(rows)
            } else {
                Ok(read.activity_sources(None)?)
            }
        })?;
        let ids: HashSet<_> = sources
            .iter()
            .filter(|row| row.3)
            .map(|row| row.0.as_str())
            .collect();
        let mut snapshot = if ids.is_empty() {
            Default::default()
        } else {
            crate::coordination_log::activity_snapshot(&self.home, supervisor, scope, &ids)
                .unwrap_or_default()
        };
        if sources.is_empty() {
            return Ok(());
        }
        // Negative lookup only. Existing threads still pass the canonical
        // metadata ownership and committed-history checks below.
        let index = ConversationStore::new(&self.home)
            .read_index_snapshot()
            .ok();
        for (id, thread_mark, coordination_mark, _) in sources {
            if index.as_ref().is_some_and(|i| i.metadata(&id).is_none())
                && snapshot
                    .get(&id)
                    .is_none_or(|items| items.len() <= coordination_mark as usize)
            {
                continue;
            }
            let coordination = snapshot.remove(&id).unwrap_or_default();
            self.admit_sources(scope, &id, thread_mark, coordination_mark, coordination)?;
        }
        Ok(())
    }

    pub(super) fn reconcile_activity(
        &self,
        supervisor: &crate::SessionSupervisor,
        scope: &str,
        id: &str,
    ) -> Result<()> {
        self.reconcile_active_activity(supervisor, scope, Some(&HashSet::from([id.to_owned()])))
    }

    fn admit_sources(
        &self,
        scope: &str,
        id: &str,
        thread_mark: u64,
        coordination_mark: u64,
        coordination: Vec<CoordinationExchangeItem>,
    ) -> Result<()> {
        let threads = self.thread_activity(scope, id, thread_mark)?;
        if threads.is_empty() && coordination.len() <= coordination_mark as usize {
            return Ok(());
        }
        self.store.write(scope, |tx| {
            if !protected_history(&tx.get(id)?) {
                return Ok(());
            }
            for (ordinal, row) in threads {
                let source = row["id"].as_str().ok_or_else(invalid)?;
                let mut activity = source_activity("matter_thread_message",
                    row["role"].as_str().map_or("main_bot", |role| if role == "user" { "user" } else { "main_bot" }),
                    row["createdAt"].as_str().unwrap_or_default(), THREAD, source, "1",
                    json!({"messageId":source,"conversationId":id}));
                tx.admit_activity(id, THREAD, ordinal, (source, "1"), &mut activity)?;
            }
            let mut user_decisions = HashSet::new();
            let mut admitted = 0;
            for (ordinal, item) in (1_u64..).zip(coordination) {
                if item.kind == peer_protocol::CoordinationExchangeKind::UserDecision
                    && let Some(request) = &item.request_id
                {
                    user_decisions.insert(request.clone());
                }
                if ordinal <= coordination_mark {
                    continue;
                }
                if tx.run(id, &item.session_id, item.follow_up_epoch).is_err() || admitted >= BATCH {
                    break;
                }
                let kind = json!(item.kind);
                if let Some(request) = &item.request_id
                    && user_decisions.contains(request)
                    && matches!(kind.as_str(), Some("user_decision" | "parent_answer" | "delivery"))
                    && !tx.has_activity_ref(id, "decision_answered", "requestId", request)?
                {
                    break;
                }
                let payload = json!({
                    "itemId":item.item_id, "sourceSeq":item.seq, "sessionId":item.session_id,
                    "followUpEpoch":item.follow_up_epoch, "requestId":item.request_id, "exchangeKind":kind,
                });
                let mut activity = source_activity("worker_coordination", "host",
                    &item.occurred_at, COORDINATION, &item.item_id, &item.seq, payload);
                tx.admit_activity(id, COORDINATION, ordinal, (&item.item_id, &item.seq), &mut activity)?;
                admitted += 1;
            }
            Ok(())
        })
    }

    fn thread_activity(&self, scope: &str, id: &str, after: u64) -> Result<Vec<(u64, Value)>> {
        let store = ConversationStore::new(&self.home);
        let meta = store
            .read_metadata(id)
            .map_err(|_| MatterStoreError::Unavailable)?
            .metadata;
        let Some(meta) = meta else {
            return Ok(Vec::new());
        };
        if meta["role"] != "matter_thread" || meta["workspaceId"] != scope {
            return Err(MatterStoreError::NotFound.into());
        }
        let ((_, rows), _) = store.fold_committed(id, || (0, Vec::new()), |(ordinal, rows), row, _| {
            if matches!((row["kind"].as_str(), row["role"].as_str()),
                (Some("user_input"), Some("user")) | (Some("agent_reply"), Some("assistant")))
                && row["id"].is_string()
            {
                *ordinal += 1;
                if *ordinal > after && rows.len() < BATCH {
                    // Only the persistent identity is needed during admission.
                    rows.push((*ordinal, json!({"id":row["id"],"role":row["role"],"createdAt":row["createdAt"]})));
                }
            }
            Ok(())
        }).map_err(|_| MatterStoreError::Unavailable)?;
        Ok(rows)
    }

    fn coordination_activity(
        &self,
        scope: &str,
        id: &str,
        log: CoordinationLogReader,
    ) -> Result<Vec<CoordinationExchangeItem>> {
        let mut query = CoordinationLogQuery {
            workspace_id: scope.to_owned(),
            session_id: None,
            follow_up_epoch: None,
            matter_id: Some(id.to_owned()),
            before_cursor: None,
            limit: Some(50),
        };
        let mut pages = Vec::new();
        loop {
            let page = match log(&self.home, &query) {
                Ok(page) => page,
                // A missing, revoked or replaced source cannot supply further admission.
                Err(_) => return Ok(Vec::new()),
            };
            pages.push(page.items);
            if page.next_cursor.is_none() {
                break;
            }
            query.before_cursor = page.next_cursor;
        }
        Ok(pages.into_iter().rev().flatten().collect())
    }

    pub(super) fn project_activity(
        &self,
        doc: &Value,
        activities: Vec<Activity>,
        read: &MatterRead<'_>,
    ) -> Result<Vec<Value>> {
        let id = matter_id(doc)?;
        let scope = doc["workspaceId"].as_str().ok_or_else(invalid)?;
        let permitted = protected_history(doc);
        let needs_coordination = activities.iter().any(|row| {
            row.kind == "worker_coordination"
                || row.kind == "decision_answered"
                    && (row.payload["linkedCoordinationRequestId"].is_string()
                        || row.payload["receiptId"].is_string())
        });
        let coordination = if permitted && needs_coordination {
            self.coordination_activity(
                scope,
                id,
                crate::coordination_log::published_matter_coordination_log,
            )?
        } else {
            Vec::new()
        };
        let store = ConversationStore::new(&self.home);
        let mut rows = Vec::with_capacity(activities.len());
        for mut activity in activities {
            let message = activity.payload["messageId"].as_str();
            if activity.kind == "matter_thread_message" {
                let source = if permitted {
                    message
                        .and_then(|message| store.read_committed_message(id, message).ok())
                        .and_then(|r| r.history.messages.into_iter().next())
                } else {
                    None
                };
                source_summary(&mut activity, source.as_ref(), "content");
            } else if activity.kind == "worker_coordination" {
                let item = coordination.iter().find(|item| {
                    activity.payload["itemId"] == item.item_id
                        && activity.payload["sourceSeq"] == item.seq
                        && item.erased != Some(true)
                });
                let item = item.map(|item| json!(item));
                source_summary(&mut activity, item.as_ref(), "summary");
                if let Some(item) = item {
                    activity.payload["coordination"] = item;
                }
            } else if matches!(
                activity.kind.as_str(),
                "decision_asked" | "decision_answered"
            ) {
                if !permitted {
                    activity.body.clear();
                    activity.payload = json!({"sourceUnavailable":true});
                } else if let Some(request) =
                    activity.payload["requestId"].as_str().map(str::to_owned)
                {
                    if activity.kind == "decision_answered"
                        && activity.payload["receiptId"].is_string()
                        && activity.payload["question"].is_null()
                    {
                        let receipt = activity.payload.clone();
                        let mut payload = read
                            .decision_question(id, &request)?
                            .unwrap_or_else(|| json!({"requestId":request}));
                        payload["userDecisionReceipt"] = receipt.clone();
                        payload["answerReceiptId"] = receipt["receiptId"].clone();
                        payload["answerText"] = receipt["freeText"].clone();
                        payload["answerOptionId"] = receipt["chosenOption"]["id"].clone();
                        activity.body = receipt["freeText"]
                            .as_str()
                            .or_else(|| receipt["chosenOption"]["label"].as_str())
                            .unwrap_or_default()
                            .to_owned();
                        activity.payload = payload;
                    }
                    let latest = coordination.iter().rev().find(|item| {
                        item.request_id.as_deref() == Some(request.as_str())
                            && matches!(
                                item.kind,
                                peer_protocol::CoordinationExchangeKind::Delivery
                                    | peer_protocol::CoordinationExchangeKind::ParentAnswer
                            )
                    });
                    if let Some(latest) = latest {
                        activity.payload["backfeedState"] =
                            json!(backfeed_state(&store, read, id, latest));
                    }
                }
            }
            if !permitted
                && matches!(
                    activity.kind.as_str(),
                    "matter_reviewed" | "deliverable_linked"
                )
            {
                activity.body.clear();
                activity.payload = json!({"sourceUnavailable":true});
            }
            let projected_kind = match activity.kind.as_str() {
                "created" => "matter_created",
                "delivered" => "matter_delivered",
                "reopened" => "matter_reopened",
                "cancelled" => "matter_cancelled",
                "comment" => "matter_comment",
                other => other,
            };
            let mut value = json!(activity);
            value["kind"] = json!(projected_kind);
            rows.push(value);
        }
        Ok(rows)
    }
}

fn backfeed_state(
    store: &ConversationStore,
    read: &MatterRead<'_>,
    matter: &str,
    item: &CoordinationExchangeItem,
) -> &'static str {
    if item.kind != peer_protocol::CoordinationExchangeKind::ParentAnswer
        || item.erased == Some(true)
    {
        return "recorded";
    }
    let worker = read
        .run(matter, &item.session_id, item.follow_up_epoch)
        .ok()
        .and_then(|run| run["workerConversationId"].as_str().map(str::to_owned));
    let Some(worker) = worker else {
        return "queued";
    };
    let seen = store
        .fold_committed(
            &worker,
            || (false, false),
            |(delivered, observed), row, _| {
                if row["id"] == item.item_id
                    && row["kind"] == "agent_answer"
                    && row["role"] == "user"
                    && row["receiptId"].is_string()
                {
                    *delivered = true;
                } else if *delivered
                    && row["role"] == "assistant"
                    && (row["segments"]
                        .as_array()
                        .is_some_and(|segments| !segments.is_empty())
                        || row["content"]
                            .as_str()
                            .is_some_and(|content| !content.is_empty()))
                {
                    *observed = true;
                }
                Ok(())
            },
        )
        .map(|(seen, _)| seen)
        .unwrap_or_default();
    match seen {
        (true, true) => "observed",
        (true, false) => "delivered",
        _ => "queued",
    }
}

fn source_activity(
    kind: &str,
    actor: &str,
    at: &str,
    stream: &str,
    source: &str,
    source_revision: &str,
    mut payload: Value,
) -> Activity {
    let identity = crate::sha256_hex(format!("{stream}\0{source}\0{source_revision}").as_bytes());
    payload["sourceRef"] = json!({"stream": stream,"id":source,"revision":source_revision});
    Activity {
        activity_id: format!("matter-source-{}", uuid::Uuid::new_v4()),
        seq: 0,
        kind: kind.to_owned(),
        actor_kind: actor.to_owned(),
        body: String::new(),
        payload,
        operation_id: format!("activity:{identity}"),
        created_at: at.to_owned(),
    }
}

pub(super) fn protected_history(doc: &Value) -> bool {
    doc["historyWithheld"] != true && doc["status"] != "cancelled" && doc["cancelSettling"] != true
}

fn source_summary(activity: &mut Activity, source: Option<&Value>, key: &str) {
    if let Some(source) = source {
        let body = crate::redact_shell_output(source[key].as_str().unwrap_or_default());
        if crate::memory_secret_reason(&body).is_none() {
            activity.body = body.chars().take(500).collect();
            return;
        }
    }
    activity.payload["sourceUnavailable"] = true.into();
}
