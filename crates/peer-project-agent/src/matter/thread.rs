use super::*;
use crate::ProjectError;
use peer_store::{ConversationStore, NewProjectConversation, StoreError};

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
        use peer_store::matter::v10::legacy_archive::{ArchiveScope, LegacyArchiveReader};
        let unavailable = || MatterError::Rejected("HistoricalSourceUnavailable");
        let bot_id = crate::BotProfileStore::new(&self.home)
            .read(scope)
            .filter(|p| p.is_active() && p.workspace_id == scope)
            .and_then(|p| p.registration_id)
            .ok_or(MatterStoreError::NotFound)?;
        let archive =
            LegacyArchiveReader::open_read_only(&self.home.join("project-runtime/legacy_archive"))
                .map_err(|_| unavailable())?;
        let cursor = before
            .map(|v| {
                v.parse::<u64>()
                    .map_err(|_| MatterError::Rejected("INVALID_CURSOR"))
            })
            .transpose()?;
        let mut page = archive
            .read_legacy_matter_thread(
                &ArchiveScope {
                    workspace_id: scope.to_owned(),
                    bot_id,
                },
                id,
                None,
                cursor,
                limit.clamp(1, 100),
            )
            .map_err(|_| unavailable())?;
        page.messages.retain(|row| {
            matches!(
                row["kind"].as_str(),
                Some("user_input" | "agent_reply" | "system_card")
            )
        });
        Ok(
            json!({"ok":true,"messages":page.messages,"nextCursor":page.next_cursor.map(|n|n.to_string())}),
        )
    }
}
