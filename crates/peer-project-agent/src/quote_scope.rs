//! Resolve ADR 80 quote scope from committed messages and delegated plan facts.

use crate::{ProjectInput, SessionSupervisor};
use peer_store::memory_markdown::credential_kind;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};

const MAX_SUCCESSOR_DEPTH: usize = 32;
const MAX_DIAGNOSTIC_IDS: usize = 32;
// Match ConversationStore's committed message identity contract.
const MAX_MESSAGE_ID_BYTES: usize = 200;

#[derive(Debug, Clone, Default)]
pub(crate) enum QuoteScope {
    #[default]
    None,
    Resolved {
        quoted_message_ids: BTreeSet<String>,
        allowed_session_ids: BTreeSet<String>,
    },
    Unresolved {
        quoted_message_ids: BTreeSet<String>,
    },
}

impl QuoteScope {
    pub(crate) fn is_scoped(&self) -> bool {
        !matches!(self, Self::None)
    }

    pub(crate) fn allows(&self, session_id: &str) -> bool {
        match self {
            Self::None => true,
            Self::Resolved {
                allowed_session_ids,
                ..
            } => allowed_session_ids.contains(session_id),
            Self::Unresolved { .. } => false,
        }
    }

    pub(crate) fn diagnostic(&self) -> Option<Value> {
        let (quoted, allowed, reason, action) = match self {
            Self::None => return None,
            Self::Unresolved { quoted_message_ids } => (
                quoted_message_ids,
                None,
                "quoted_message_not_found",
                "Ask the user to quote a message from this thread or identify the task.",
            ),
            Self::Resolved {
                quoted_message_ids,
                allowed_session_ids,
            } => {
                let (reason, action) = if allowed_session_ids.is_empty() {
                    (
                        "quoted_message_has_no_sessions",
                        "Ask the user which task to control.",
                    )
                } else {
                    (
                        "outside_quoted_scope",
                        "Use a listed session only if it matches the request. Otherwise ask the user to clarify.",
                    )
                };
                (
                    quoted_message_ids,
                    Some(allowed_session_ids),
                    reason,
                    action,
                )
            }
        };
        Some(json!({
            "quotedMessageIds": quoted.iter().filter_map(|id| diagnostic_id(id)).take(MAX_DIAGNOSTIC_IDS).collect::<Vec<_>>(),
            "allowedSessionIds": allowed.into_iter().flatten().filter_map(|id| diagnostic_id(id)).take(MAX_DIAGNOSTIC_IDS).collect::<Vec<_>>(),
            "reason": reason,
            "suggestedAction": action,
        }))
    }
}

enum QuotedMessage {
    User { input_id: Option<String> },
    Reply { session_ids: Vec<String> },
    Ineligible,
}

/// Keeps only facts about requested IDs while the turn streams committed history.
#[derive(Default)]
pub(super) struct QuotedMessages {
    // A missing entry value means no committed message matched the ID.
    messages: HashMap<String, Option<QuotedMessage>>,
    invalid_id: bool,
}

impl QuotedMessages {
    pub(super) fn new(inputs: &[ProjectInput]) -> Self {
        let mut messages = HashMap::new();
        let mut invalid_id = false;
        for id in inputs.iter().filter_map(|input| input.quote_refs.first()) {
            if (1..=MAX_MESSAGE_ID_BYTES).contains(&id.len()) {
                messages.insert(id.clone(), None);
            } else {
                invalid_id = true;
            }
        }
        Self {
            messages,
            invalid_id,
        }
    }

    pub(super) fn observe(&mut self, row: &Value, historical: impl FnOnce() -> bool) {
        let Some(entry) = row["id"].as_str().and_then(|id| self.messages.get_mut(id)) else {
            return;
        };
        // Duplicate identities cannot establish authority, even when their payloads agree.
        *entry = Some(if entry.is_some() || !historical() {
            QuotedMessage::Ineligible
        } else {
            match (row["kind"].as_str(), row["role"].as_str()) {
                (Some("user_input"), _) | (None, Some("user")) => QuotedMessage::User {
                    input_id: row["inputId"]
                        .as_str()
                        .or_else(|| row["userInputId"].as_str())
                        .or_else(|| row["id"].as_str().and_then(|id| id.strip_prefix("input-")))
                        .map(str::to_owned),
                },
                (Some("agent_reply" | "assistant"), _) | (None, Some("assistant")) => {
                    QuotedMessage::Reply {
                        session_ids: reply_sessions(row).map(str::to_owned).collect(),
                    }
                }
                _ => QuotedMessage::Ineligible,
            }
        });
    }

    pub(super) fn resolve(
        self,
        supervisor: &SessionSupervisor,
        workspace: &str,
        conversation: &str,
        history_visible: bool,
    ) -> QuoteScope {
        if !self.invalid_id && self.messages.is_empty() {
            return QuoteScope::None;
        }
        let quoted_message_ids = self.messages.keys().cloned().collect();
        if self.invalid_id || !history_visible {
            return QuoteScope::Unresolved { quoted_message_ids };
        }
        let plans = supervisor.list_workspace_plans(workspace);
        let plans = plans
            .iter()
            .filter_map(|plan| {
                let origin = &plan["delegationOrigin"];
                let session_id = origin["sessionId"].as_str().filter(|id| !id.is_empty())?;
                visible_session(plan, workspace, conversation, session_id)
                    .then_some((session_id, origin))
            })
            .collect::<HashMap<_, _>>();

        let mut allowed_session_ids = BTreeSet::new();
        // Each admitted quote contributes its own targets. Plain inputs contribute no
        // authority, and an unresolved quote denies control for this shared turn.
        for (id, message) in &self.messages {
            match message {
                Some(QuotedMessage::Reply { session_ids }) => {
                    allowed_session_ids.extend(
                        session_ids
                            .iter()
                            .filter(|id| plans.contains_key(id.as_str()))
                            .cloned(),
                    );
                }
                Some(QuotedMessage::User { input_id }) => {
                    for (sid, origin) in &plans {
                        if anchored_to(origin, id, input_id.as_deref()) {
                            allow_lineage(sid, &plans, &mut allowed_session_ids);
                        }
                    }
                }
                // Compatibility for callers that supplied a canonical session ID as ref 0.
                None if plans.contains_key(id.as_str()) => {
                    allowed_session_ids.insert(id.clone());
                }
                None | Some(QuotedMessage::Ineligible) => {
                    return QuoteScope::Unresolved { quoted_message_ids };
                }
            }
        }
        QuoteScope::Resolved {
            quoted_message_ids,
            allowed_session_ids,
        }
    }
}

fn reply_sessions(row: &Value) -> impl Iterator<Item = &str> {
    [
        &row["sources"],
        &row["meta"]["sources"],
        &row["sourceSessionIds"],
        &row["sessionIds"],
    ]
    .into_iter()
    .filter_map(Value::as_array)
    .flatten()
    .filter_map(Value::as_str)
    .chain(row["sessionId"].as_str())
    .chain(
        [&row["meta"]["sessionStates"], &row["marks"]]
            .into_iter()
            .filter_map(Value::as_array)
            .flatten()
            .filter_map(|item| item["sessionId"].as_str()),
    )
}

fn anchored_to(origin: &Value, message_id: &str, input_id: Option<&str>) -> bool {
    let mut anchors = origin["anchorMessageIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|id| !id.is_empty())
        .peekable();
    // inputId is the first input in a batched Rust turn. Prefer the
    // actual anchor binding when the task explicitly selected another one.
    if anchors.peek().is_some() {
        return anchors.any(|id| id == message_id);
    }
    if let Some(anchor) = origin["anchorMessageId"]
        .as_str()
        .filter(|id| !id.is_empty())
    {
        return anchor == message_id;
    }
    ["userInputId", "inputId"].into_iter().any(|key| {
        origin[key]
            .as_str()
            .is_some_and(|id| id == message_id || input_id == Some(id))
    })
}

fn allow_lineage<'a>(
    root: &'a str,
    plans: &HashMap<&'a str, &Value>,
    allowed: &mut BTreeSet<String>,
) {
    let mut sid = root;
    let mut visited = HashSet::new();
    for _ in 0..=MAX_SUCCESSOR_DEPTH {
        if !visited.insert(sid) {
            break;
        }
        allowed.insert(sid.to_owned());
        let origin = plans[sid];
        let Some(next) = origin["supersededBy"].as_str() else {
            break;
        };
        // Require both host links to agree. An incomplete or conflicting
        // replacement must not extend authority to another task.
        if !plans.get(next).is_some_and(|successor| {
            successor["supersedes"] == sid
                && successor["parentConversationId"] == origin["parentConversationId"]
                && successor["matterId"] == origin["matterId"]
        }) {
            break;
        }
        sid = next;
    }
}

pub(crate) fn visible_session(
    plan: &Value,
    workspace: &str,
    conversation: &str,
    session_id: &str,
) -> bool {
    let origin = &plan["delegationOrigin"];
    origin["workspaceId"] == workspace
        && origin["sessionId"] == session_id
        && if origin["matterId"].is_string()
            || !origin["matterThreadConversationId"].is_null()
            || !origin["matterBriefRevision"].is_null()
        {
            origin["matterId"].is_string() && origin["matterThreadConversationId"] == conversation
        } else {
            origin["parentConversationId"] == conversation
        }
}

pub(crate) fn diagnostic_id(id: &str) -> Option<&str> {
    (id.len() <= MAX_MESSAGE_ID_BYTES
        && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.' | b':'))
        && credential_kind(id).is_none())
    .then_some(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostic_ids_exclude_paths_and_credential_shaped_values() {
        assert_eq!(diagnostic_id("reply-turn-123"), Some("reply-turn-123"));
        assert_eq!(diagnostic_id("path/to/a/file"), None);
        assert_eq!(
            diagnostic_id("ghp_000000000000000000000000000000000000"),
            None
        );
    }

    #[test]
    fn successor_walk_stops_at_cycles_and_depth_limit() {
        let first = json!({
            "supersedes":"second", "supersededBy":"second", "parentConversationId":"bot",
        });
        let second = json!({
            "supersedes":"first", "supersededBy":"first", "parentConversationId":"bot",
        });
        let cycle = HashMap::from([("first", &first), ("second", &second)]);
        let mut allowed = BTreeSet::new();
        allow_lineage("first", &cycle, &mut allowed);
        assert_eq!(allowed, BTreeSet::from(["first".into(), "second".into()]));

        let chain: HashMap<_, _> = (0..=MAX_SUCCESSOR_DEPTH + 1)
            .map(|i| {
                let node = json!({
                    "supersedes":i.checked_sub(1).map(|prev| prev.to_string()),
                    "supersededBy":(i+1).to_string(),
                    "parentConversationId":"bot",
                });
                (i.to_string(), node)
            })
            .collect();
        let plans = chain.iter().map(|(id, node)| (id.as_str(), node)).collect();
        let mut allowed = BTreeSet::new();
        allow_lineage("0", &plans, &mut allowed);
        assert_eq!(allowed.len(), MAX_SUCCESSOR_DEPTH + 1);
        assert!(allowed.contains(&MAX_SUCCESSOR_DEPTH.to_string()));
        assert!(!allowed.contains(&(MAX_SUCCESSOR_DEPTH + 1).to_string()));
    }

    #[test]
    fn only_canonical_sessions_owned_by_the_exact_thread_are_visible() {
        let mut plan = json!({
            "conversationId":"worker-conversation",
            "delegationOrigin":{
                "sessionId":"session-id", "workspaceId":"workspace", "parentConversationId":"bot",
            }
        });
        assert!(visible_session(&plan, "workspace", "bot", "session-id"));
        assert!(!visible_session(&plan, "foreign", "bot", "session-id"));
        assert!(!visible_session(
            &plan,
            "workspace",
            "bot",
            "worker-conversation"
        ));

        let origin = &mut plan["delegationOrigin"];
        origin["matterId"] = json!("matter");
        origin["matterThreadConversationId"] = json!("thread");
        assert!(visible_session(&plan, "workspace", "thread", "session-id"));
        assert!(!visible_session(&plan, "workspace", "bot", "session-id"));
        assert!(!visible_session(
            &plan,
            "workspace",
            "other-thread",
            "session-id"
        ));
    }
}
