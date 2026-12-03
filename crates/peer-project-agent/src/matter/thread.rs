use super::*;
use crate::{ProjectError, read_full_conversation_messages};
use peer_store::{ConversationStore, NewProjectConversation, StoreError};
use std::collections::HashMap;

impl MatterService {
    pub(super) fn verified_origin(&self, scope: &str, chat: &str, source: &str) -> Option<String> {
        let conversations = ConversationStore::new(&self.home);
        let meta = conversations.read_metadata(chat).ok()?.metadata?;
        if meta["role"] != "project_agent" || meta["workspaceId"] != scope {
            return None;
        }
        conversations
            .read_committed_message(chat, source)
            .ok()?
            .history
            .messages
            .iter()
            .any(|row| row["id"] == source && row["role"] == "user" && row["kind"] == "user_input")
            .then(|| chat.to_owned())
    }

    pub(crate) fn ensure_thread(
        &self,
        scope: &str,
        id: &str,
        parent: &str,
    ) -> std::result::Result<(), ProjectError> {
        self.safe_item(scope, id)
            .map_err(|_| ProjectError::code("MATTER_NOT_AVAILABLE"))?;
        let conversations = ConversationStore::new(&self.home);
        let read = || {
            let meta = conversations.read_metadata(id)?.metadata;
            if let Some(meta) = meta {
                if meta["role"] != "matter_thread"
                    || meta["workspaceId"] != scope
                    || meta["parentConversationId"] != parent
                {
                    return Err(ProjectError::code("MATTER_THREAD_CONFLICT"));
                }
                return Ok(true);
            }
            Ok(false)
        };
        if read()? {
            return Ok(());
        }
        // The generic title keeps Matter brief text out of the conversation index.
        match conversations.create_project_conversation(
            &NewProjectConversation {
                id: Some(id),
                title: "Matter thread",
                workspace_id: scope,
                workspace_path: None,
                role: "matter_thread",
                parent_conversation_id: Some(parent),
                mode: "project_agent",
                created_at: &now(),
            },
            None,
            None,
        ) {
            Ok(_) => Ok(()),
            Err(StoreError::VersionChanged) if read()? => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn thread_history(
        &self,
        scope: &str,
        id: &str,
        before: Option<&str>,
        limit: usize,
    ) -> Result<Value> {
        self.read(scope, |read| {
            let doc = read.ok_or(MatterStoreError::NotFound)?.get(id)?;
            if !activity::protected_history(&doc) {
                return Err(MatterError::Rejected("MATTER_HISTORY_WITHHELD"));
            }
            let conversations = ConversationStore::new(&self.home);
            let meta = conversations
                .read_metadata(id)
                .map_err(|_| MatterStoreError::Unavailable)?;
            let Some(meta) = meta.metadata else {
                return Ok(json!({"ok":true,"messages":[],"nextCursor":null}));
            };
            if meta["workspaceId"] != scope || meta["role"] != "matter_thread" {
                return Err(MatterStoreError::NotFound.into());
            }
            let rows = read_full_conversation_messages(&conversations, id)
                .map_err(|_| MatterStoreError::Unavailable)?;
            let turns: HashMap<_, _> = rows.iter()
                .filter(|row| row["kind"] == "agent_turn")
                .filter_map(|row| Some((row["id"].as_str()?, row)))
                .collect();
            let rows: Vec<_> = rows
                .iter()
                .filter(|row| {
                    matches!(
                        row["kind"].as_str(),
                        Some("user_input" | "agent_reply" | "system_card")
                    )
                })
                .collect();
            let end = match before {
                Some(before) => rows
                    .iter()
                    .position(|row| row["id"] == before)
                    .ok_or(MatterError::Rejected("INVALID_CURSOR"))?,
                None => rows.len(),
            };
            let start = end.saturating_sub(limit.clamp(1, 100));
            let messages: Vec<_> = rows[start..end].iter().map(|&row| {
                let mut reply = row.clone();
                if row["kind"] == "agent_reply"
                    && let Some(turn) = row["turnId"].as_str().and_then(|id| turns.get(id))
                {
                    let mut facts = json!({"id": turn["id"], "turnId": turn["turnId"], "traceRef": turn["traceRef"]});
                    crate::bot_interactions::hydrate_public_turn(&self.home, scope, &mut facts, &turn["rounds"]);
                    crate::bot_interactions::attach_direct_steps(&mut reply, &facts);
                }
                reply
            }).collect();
            Ok(json!({
                "ok":true,"messages": messages,
                "nextCursor": if start > 0 { rows[start]["id"].clone() } else { Value::Null },
            }))
        })
    }
}
