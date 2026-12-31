//! Project only the committed history needed by a Bot turn.
use super::{MAX_BOT_HISTORY_MESSAGES, UserAnchorCandidate, compaction_marker};
use crate::{ProjectInput, quote_scope::QuotedMessages};
use peer_protocol::{
    CONTEXT_BOUNDARY_KIND,
    reply_trace::{ReplyTraceSummary, WorkReplyTrace},
};
use peer_store::{ConversationStore, StoreError};
use serde_json::Value;
use std::collections::{HashSet, VecDeque};

const CONTEXT_WINDOW_BYTES: usize = 4 * 1024 * 1024;

#[derive(Default)]
pub(super) struct TurnHistory {
    pub quoted_messages: QuotedMessages,
    pub users: Vec<UserAnchorCandidate>,
    pub user_ids: HashSet<String>,
    pub answered_ids: HashSet<String>,
    pub report_keys: HashSet<String>,
    pub reported_revisions: HashSet<String>,
    pub model_rows: Vec<Value>,
    pub foreign_runtime: bool,
    pub retry_rows: Vec<Value>,
    pub yield_row: Option<Value>,
    pub yielded_trace: Option<WorkReplyTrace>,
    pub progress: Option<peer_runtime::progress::StallDetector>,
    boundary: Option<(usize, Value)>,
    segment_start: usize,
    segment_user_start: usize,
    live: VecDeque<(Value, usize)>,
    live_bytes: usize,
    ordinal: usize,
    progress_key: String,
    allow_public_observation_replies: bool,
}

fn anchored(message: &Value, key: &str, anchors: &[String]) -> bool {
    message[key].as_array().into_iter().flatten().any(|id| {
        id.as_str()
            .is_some_and(|id| anchors.iter().any(|anchor| anchor == id))
    })
}

pub(super) fn public_observation_reply(message: &Value) -> bool {
    message["role"] == "assistant"
        && message["kind"] == "agent_reply"
        && message["meta"]["crossProjectObservation"] == true
        && message["memorySourceAdmission"] == "blocked"
}

pub(super) fn model_row(message: &Value) -> bool {
    (message["meta"]["crossProjectObservation"] != true || public_observation_reply(message))
        && compaction_marker(message).is_none()
        && !matches!(
            message["kind"].as_str(),
            Some("agent_turn" | "system_card" | CONTEXT_BOUNDARY_KIND)
        )
        && matches!(message["role"].as_str(), Some("user" | "assistant"))
        && (!message["content"].as_str().unwrap_or("").trim().is_empty()
            || (message["role"] == "user"
                && message["attachments"]
                    .as_array()
                    .is_some_and(|items| !items.is_empty())))
}

fn foreign_identity(kind: &Value, instance: &Value) -> bool {
    kind.as_str().is_some_and(|kind| kind != "peer")
        || instance
            .as_str()
            .is_some_and(|id| !matches!(id, "local:peer" | "peer-builtin"))
}

impl TurnHistory {
    pub(super) fn new(inputs: &[ProjectInput]) -> Self {
        Self {
            quoted_messages: QuotedMessages::new(inputs),
            ..Self::default()
        }
    }

    pub(super) fn project_yielded_trace(&self, row: &Value) -> Option<WorkReplyTrace> {
        let meta = &row["meta"];
        if let Ok(trace) = serde_json::from_value(meta["workTrace"].clone()) {
            return Some(trace);
        }
        let summary: ReplyTraceSummary =
            serde_json::from_value(meta["traceSummary"].clone()).ok()?;
        let predecessor = meta["providerCheckpointResumedFrom"].as_str();
        let prior = self
            .yield_row
            .as_ref()
            .filter(|last| {
                predecessor.is_some()
                    && last["turnId"].as_str() == predecessor
                    && last["meta"]["workId"] == meta["workId"]
            })
            .and(self.yielded_trace.as_ref());
        Some(super::reply_trace::settle_work_slice(
            prior,
            summary,
            meta["diagnosticTiming"]["startedAt"].as_str()?,
            row["createdAt"].as_str()?,
            predecessor.filter(|_| prior.is_some()).map(str::to_owned),
        ))
    }

    fn observe_reply(&mut self, row: &Value) {
        self.answered_ids.extend(
            row["replyTo"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_owned),
        );
        let keys: Vec<_> = row["meta"]["reportFactKeys"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        self.report_keys
            .extend(keys.iter().map(|key| (*key).to_owned()));
        if row["role"] != "assistant" {
            return;
        }
        for source in [&row["sources"], &row["meta"]["sources"]]
            .into_iter()
            .filter_map(Value::as_array)
            .flatten()
            .filter_map(Value::as_str)
        {
            let prefix = crate::reply::result_fact_key(source, "");
            self.reported_revisions.extend(
                keys.iter()
                    .filter(|key| key.strip_prefix(&prefix).is_some_and(|rev| !rev.is_empty()))
                    .map(|key| (*key).to_owned()),
            );
            self.reported_revisions.extend(
                row["meta"]["sessionStates"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|state| {
                        state["sessionId"] == source
                            && matches!(
                                state["status"].as_str(),
                                Some("result_ready" | "completed")
                            )
                    })
                    .filter_map(|state| {
                        state["sourceRevision"]
                            .as_str()
                            .filter(|rev| !rev.is_empty())
                    })
                    .map(|revision| crate::reply::result_fact_key(source, revision)),
            );
        }
    }

    fn observe(&mut self, row: Value, bytes: usize, anchors: &[String], deferred: &HashSet<&str>) {
        let ordinal = self.ordinal;
        self.ordinal += 1;
        let kind = row["kind"].as_str().unwrap_or("");
        let id = row["id"].as_str().unwrap_or("");
        let is_deferred = id
            .strip_prefix("input-")
            .is_some_and(|id| deferred.contains(id));
        self.quoted_messages.observe(&row, || {
            if row["meta"]["crossProjectObservation"] == true
                && !(self.allow_public_observation_replies && public_observation_reply(&row))
            {
                return false;
            }
            !is_deferred && !anchors.iter().any(|anchor| anchor == id)
        });
        if kind == "user_input" && is_deferred {
            return;
        }
        if kind == CONTEXT_BOUNDARY_KIND {
            // Keep identities for existing work and receipts. Their excerpts
            // can reach the model through reply-anchor repair diagnostics.
            for user in &mut self.users[self.segment_user_start..] {
                user.text.clear();
            }
            self.segment_user_start = self.users.len();
            self.foreign_runtime = false;
            self.segment_start = ordinal + 1;
            self.boundary = None;
            self.live.clear();
            self.live_bytes = 0;
            self.retry_rows.clear();
            self.yield_row = None;
            self.yielded_trace = None;
            return;
        }
        // A later Peer turn or a compaction marker does not make earlier
        // foreign text safe to replay. Only a context boundary resets this bit.
        if !anchors.iter().any(|anchor| anchor == id) {
            let lock = &row["lockedRuntime"];
            self.foreign_runtime |= foreign_identity(&lock["kind"], &lock["instanceId"])
                || [&row["runtimeIdentity"], &row["meta"]["runtimeIdentity"]]
                    .iter()
                    .any(|identity| {
                        foreign_identity(
                            &identity["runRuntimeKind"],
                            &identity["runtimeInstanceId"],
                        )
                    });
        }
        if compaction_marker(&row).is_some() {
            self.boundary = Some((ordinal, row));
            self.live.clear();
            self.live_bytes = 0;
            return;
        }
        if (kind == "user_input" || (kind.is_empty() && row["role"] == "user"))
            && self.user_ids.insert(id.to_owned())
        {
            self.users.push(UserAnchorCandidate {
                message_id: id.to_owned(),
                input_id: row["inputId"]
                    .as_str()
                    .or_else(|| id.strip_prefix("input-"))
                    .map(str::to_owned),
                text: if anchors.iter().any(|anchor| anchor == id) {
                    row["content"].as_str().unwrap_or("").to_owned()
                } else {
                    // Historical anchors use identity for admission and a short
                    // excerpt for diagnostics. Full text belongs to the context window.
                    row["content"]
                        .as_str()
                        .unwrap_or("")
                        .chars()
                        .take(120)
                        .collect()
                },
            });
        }
        if kind == "agent_reply" {
            self.observe_reply(&row);
            if anchored(&row, "replyTo", anchors) {
                self.yield_row = None;
                self.yielded_trace = None;
                self.retry_rows.clear();
            }
        }
        if kind == "execution_progress" && row["progressKey"] == self.progress_key {
            self.progress = serde_json::from_value(row["hostProgress"].clone()).ok();
        }
        if kind == "agent_turn" {
            let outcome = &row["meta"]["diagnosticTiming"]["outcome"];
            if row["turnKind"] == "user"
                && !anchors.is_empty()
                && row["userInputs"].as_array().is_some_and(|ids| {
                    ids.len() == anchors.len()
                        && ids.iter().zip(anchors).all(|(id, anchor)| id == anchor)
                })
            {
                if outcome == "yielded" {
                    if self.yield_row.as_ref().is_some_and(|last| last["id"] == id) {
                        return;
                    }
                    self.yielded_trace = self.project_yielded_trace(&row);
                } else {
                    self.yielded_trace = None;
                }
                self.yield_row = (outcome == "yielded").then(|| serde_json::json!({
                    "id": id,
                    "kind": "agent_turn",
                    "turnKind": "user",
                    "turnId": row["turnId"],
                    "userInputs": row["userInputs"],
                    "meta": {"workId": row["meta"]["workId"], "yieldCount": row["meta"]["yieldCount"], "diagnosticTiming": {"outcome": "yielded"}}
                }));
            }
            let anchor_key = if row["userInputs"].is_array() {
                "userInputs"
            } else {
                "replyTo"
            };
            if matches!(outcome.as_str(), Some("stopped" | "error"))
                && anchored(&row, anchor_key, anchors)
            {
                self.retry_rows.clear();
                self.retry_rows.push(row);
            }
            return;
        }
        if model_row(&row) {
            while !self.live.is_empty()
                && (self.live.len() >= MAX_BOT_HISTORY_MESSAGES
                    || self.live_bytes + bytes > CONTEXT_WINDOW_BYTES)
            {
                self.live_bytes -= self.live.pop_front().unwrap().1;
            }
            self.live.push_back((row, bytes));
            self.live_bytes += bytes;
        }
    }
}

pub(super) fn logical_history(
    t: &super::logical::LogicalTurn,
    anchors: &[String],
    inputs: &[ProjectInput],
    progress: &str,
    allow_public_observation_replies: bool,
) -> Result<TurnHistory, crate::ProjectError> {
    let mut history = TurnHistory {
        progress_key: progress.to_owned(),
        allow_public_observation_replies,
        ..TurnHistory::new(inputs)
    };
    let deferred = HashSet::new();
    let rows = t.history(inputs.first())?;
    // Resolve only the quoted fact outside the model window, never its surrounding history.
    if let Some(id) = inputs.first().and_then(|i| i.quote_refs.first())
        && !rows.iter().any(|m| m["id"] == *id)
        && let Some(m) = t.quoted_fact(id)?
    {
        history.quoted_messages.observe(&m, || {
            m["meta"]["crossProjectObservation"] != true && !anchors.contains(id)
        });
    }
    // Logical compactions are private records anchored immediately *after*
    // their input. A marker may deliberately retain that question. Recover
    // only verified selected rows from this segment before observe clears it.
    for m in rows {
        if let Some(marker) = compaction_marker(&m) {
            let retained = marker["historySelection"]["retainedMessageIds"].as_array();
            history.model_rows = history
                .live
                .drain(..)
                .filter(|(row, _)| {
                    row["id"].is_string() && retained.is_some_and(|ids| ids.contains(&row["id"]))
                })
                .map(|(row, _)| row)
                .collect();
        } else if m["kind"] == CONTEXT_BOUNDARY_KIND {
            history.model_rows.clear();
        }
        let bytes = m.to_string().len();
        history.observe(m, bytes, anchors, &deferred);
    }
    history
        .model_rows
        .extend(history.boundary.take().map(|(_, marker)| marker));
    history
        .model_rows
        .extend(history.live.drain(..).map(|(row, _)| row));
    if history.foreign_runtime {
        for user in &mut history.users {
            if !anchors.contains(&user.message_id) {
                user.text.clear()
            }
        }
    }
    Ok(history)
}
pub(super) fn read_turn_history(
    store: &ConversationStore,
    id: &str,
    anchors: &[String],
    deferred: &HashSet<&str>,
    inputs: &[ProjectInput],
    progress_key: &str,
    allow_public_observation_replies: bool,
) -> Result<TurnHistory, StoreError> {
    let (mut history, source) = store.fold_committed(
        id,
        || TurnHistory {
            progress_key: progress_key.to_owned(),
            allow_public_observation_replies,
            ..TurnHistory::new(inputs)
        },
        |history, row, bytes| {
            history.observe(row, bytes, anchors, deferred);
            Ok(())
        },
    )?;
    // The model window above serves ordinary continuation. A handoff needs
    // every admitted row in the same committed segment, even on the legacy
    // conversation adapter. Require the same source revision across folds.
    if history.foreign_runtime && !inputs.is_empty() {
        let (rows, verified) = store.fold_committed(id, Vec::new, |rows, row, _| {
            if row["kind"] == CONTEXT_BOUNDARY_KIND {
                rows.clear();
            } else if !anchors.iter().any(|a| row["id"] == *a)
                && !row["inputId"]
                    .as_str()
                    .is_some_and(|i| deferred.contains(i))
                && !row["id"]
                    .as_str()
                    .and_then(|i| i.strip_prefix("input-"))
                    .is_some_and(|i| deferred.contains(i))
                && (model_row(&row) || compaction_marker(&row).is_some())
            {
                rows.push(row);
            }
            Ok(())
        })?;
        if verified.source_revision != source.source_revision {
            return Err(StoreError::VersionChanged);
        }
        history.model_rows = rows;
    }
    let retained: HashSet<_> = history
        .boundary
        .as_ref()
        .into_iter()
        .flat_map(|(_, marker)| {
            compaction_marker(marker).unwrap()["historySelection"]["retainedMessageIds"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
        })
        .collect();
    let retry_turn = history
        .retry_rows
        .first()
        .and_then(|row| row["turnId"].as_str().or_else(|| row["id"].as_str()));
    if (!retained.is_empty() && history.live.len() < MAX_BOT_HISTORY_MESSAGES)
        || retry_turn.is_some()
    {
        let ((retained_rows, stopped_card, _), second) = store.fold_committed(
            id,
            || (VecDeque::<(Value, usize)>::new(), None, (0, 0)),
            |(rows, stopped_card, (ordinal, total_bytes)), row, bytes| {
                let at = *ordinal;
                *ordinal += 1;
                if at < history.segment_start {
                    return Ok(());
                }
                let before = history
                    .boundary
                    .as_ref()
                    .is_some_and(|(marker, _)| at < *marker);
                if retry_turn.is_some_and(|id| row["turnId"] == id)
                    && row["kind"] == "system_card"
                    && row["card"] == "agent_stopped"
                {
                    *stopped_card = Some(row);
                } else if !history.foreign_runtime
                    && let Some(id) = row["id"].as_str()
                    && before
                    && retained.contains(id)
                    && model_row(&row)
                    && !(row["kind"] == "user_input"
                        && id
                            .strip_prefix("input-")
                            .is_some_and(|id| deferred.contains(id)))
                {
                    while !rows.is_empty()
                        && (rows.len() + history.live.len() >= MAX_BOT_HISTORY_MESSAGES
                            || *total_bytes + history.live_bytes + bytes > CONTEXT_WINDOW_BYTES)
                    {
                        *total_bytes -= rows.pop_front().unwrap().1;
                    }
                    if rows.len() + history.live.len() < MAX_BOT_HISTORY_MESSAGES
                        && (history.live.is_empty()
                            || *total_bytes + history.live_bytes + bytes <= CONTEXT_WINDOW_BYTES)
                    {
                        rows.push_back((row, bytes));
                        *total_bytes += bytes;
                    }
                }
                Ok(())
            },
        )?;
        if source.source_revision != second.source_revision {
            return Err(StoreError::VersionChanged);
        }
        history
            .model_rows
            .extend(retained_rows.into_iter().map(|(row, _)| row));
        history.retry_rows.extend(stopped_card);
    }
    if !history.foreign_runtime || inputs.is_empty() {
    history
        .model_rows
        .extend(history.boundary.take().map(|(_, marker)| marker));
    history
        .model_rows
        .extend(history.live.drain(..).map(|(row, _)| row));
    }
    if history.foreign_runtime {
        for user in &mut history.users {
            if !anchors.contains(&user.message_id) {
                user.text.clear();
            }
        }
    }
    Ok(history)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn newer_compaction_retains_only_origins_from_the_current_segment() {
        let home = tempfile::tempdir().unwrap();
        let store = ConversationStore::new(home.path());
        let at = "2026-12-03T00:00:00Z";
        let id = "bot-main";
        store
            .create_project_conversation(
                &peer_store::NewProjectConversation {
                    id: Some(id),
                    title: "Peer",
                    workspace_id: "ws",
                    workspace_path: None,
                    role: "project_agent",
                    parent_conversation_id: None,
                    mode: "project_agent",
                    created_at: at,
                },
                None,
                None,
            )
            .unwrap();
        for row in [
            json!({"id":"old","role":"user","content":"First segment"}),
            json!({"id":"old-compact","role":"assistant","_compaction":{"summary":"Old summary"}}),
            json!({"id":"split","role":"assistant","kind":CONTEXT_BOUNDARY_KIND}),
            json!({"id":"retained","role":"user","content":"Current segment origin"}),
            json!({"id":"new-compact","role":"assistant","meta":{"compactionSource":{"memoryFree":true}},"_compaction":{
                "summary":"Current summary",
                "historySelection":{"retainedMessageIds":["old","retained"]}
            }}),
            json!({"id":"live","role":"assistant","content":"Current segment reply"}),
        ] {
            store.append_message_idempotent(id, &row, at, None).unwrap();
        }
        let history = read_turn_history(&store, id, &[], &HashSet::new(), &[], "", false).unwrap();
        assert!(history.user_ids.contains("old"));
        assert!(
            history
                .users
                .iter()
                .any(|user| user.message_id == "old" && user.text.is_empty())
        );
        let projected =
            super::super::load_bot_history(home.path(), "ws", "conv", &history.model_rows);
        assert_eq!(
            projected.continuity_summary.as_deref(),
            Some("Current summary")
        );
        assert_eq!(
            projected.committed_message_ids,
            [Some("retained".into()), Some("live".into())]
        );
        let mut legacy = history.model_rows;
        let marker = legacy
            .iter_mut()
            .find(|row| row["id"] == "new-compact")
            .unwrap();
        marker.as_object_mut().unwrap().remove("meta");
        let projected = super::super::load_bot_history(home.path(), "ws", "conv", &legacy);
        assert!(projected.continuity_summary.is_none());
        assert_eq!(
            projected.committed_message_ids,
            [Some("retained".into()), Some("live".into())]
        );
    }
}
