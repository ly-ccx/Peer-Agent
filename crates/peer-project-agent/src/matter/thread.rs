use super::*;
use crate::{ProjectError, read_full_conversation_messages};
use peer_store::{ConversationStore, NewProjectConversation, StoreError};

impl MatterService {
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
            if doc["historyWithheld"] == true {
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
            let rows: Vec<_> = rows
                .into_iter()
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
            Ok(json!({
                "ok":true,"messages": &rows[start..end],
                "nextCursor": if start > 0 { rows[start]["id"].clone() } else { Value::Null },
            }))
        })
    }
}
