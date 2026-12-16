use super::*;
use peer_store::ConversationStore;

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

    pub(super) fn archived_message(&self, scope: &str, id: &str, message: &str) -> Option<Value> {
        use peer_store::matter::v10::legacy_archive::{ArchiveScope, LegacyArchiveReader};
        let bot_id = crate::BotProfileStore::new(&self.home)
            .read(scope)
            .filter(|p| p.is_active() && p.workspace_id == scope)?
            .registration_id?;
        let reader =
            LegacyArchiveReader::open_read_only(&self.home.join("project-runtime/legacy_archive"))
                .ok()?;
        reader
            .read_legacy_matter_thread(
                &ArchiveScope {
                    workspace_id: scope.into(),
                    bot_id,
                },
                id,
                Some(message),
                None,
                1,
            )
            .ok()?
            .messages
            .into_iter()
            .find(|m| m["id"] == message)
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
