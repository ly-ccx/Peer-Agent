use super::{
    BotDirectory, BotListMessage, BotListSession, BotProfile, BotRowProjection,
    last_summary_message,
};
use crate::{
    search_cache::SearchSourceCache,
    search_index::{
        ConversationSearchDocument, SearchPartition, collect_conversation_search_documents,
    },
};
use peer_store::{ConversationHistoryIndex, SourceRevision};
use serde_json::Value;
use std::{collections::HashMap, sync::Arc};

#[derive(PartialEq)]
struct HistoryStamp {
    id: String,
    files: [SourceRevision; 2],
}

struct History {
    last_message: Option<BotListMessage>,
    attention_messages: Option<Vec<Value>>,
    partition: Arc<SearchPartition>,
}

#[derive(PartialEq)]
struct BotText {
    title: String,
    preview: String,
    updated_at: String,
}

pub(crate) struct DirectorySearch {
    #[cfg(test)]
    pub(crate) history_reads: Vec<String>,
    profiles: SearchSourceCache<String, SourceRevision, BotProfile>,
    index: SearchSourceCache<(), SourceRevision, ConversationHistoryIndex>,
    histories: SearchSourceCache<String, HistoryStamp, History>,
    bots: SearchSourceCache<String, BotText, SearchPartition>,
}

impl Default for DirectorySearch {
    fn default() -> Self {
        const MIB: usize = 1024 * 1024;
        Self {
            #[cfg(test)]
            history_reads: Vec::new(),
            profiles: SearchSourceCache::new(4 * MIB),
            index: SearchSourceCache::new(MIB),
            histories: SearchSourceCache::new(64 * MIB),
            bots: SearchSourceCache::new(MIB),
        }
    }
}

impl DirectorySearch {
    // Message hits do not depend on session attention, previews or Bot rows.
    // Recheck membership and active profile on every request before any history read.
    pub(crate) fn messages(
        &mut self,
        directory: &BotDirectory,
        workspace: &str,
    ) -> Vec<(String, Arc<SearchPartition>)> {
        let mut parts = Vec::new();
        if directory
            .profiles
            .list_workspace_ids()
            .iter()
            .any(|id| id == workspace)
            && let Some(profile) = directory.profiles.read(workspace)
            && profile.is_active()
            && let Some(id) = profile
                .agent_conversation_id
                .as_deref()
                .filter(|id| !id.is_empty())
        {
            let index = self.history_index(directory);
            let history = self.history(directory, index.as_deref(), workspace, id, false, true);
            parts.push((
                format!("messages:{workspace}"),
                Arc::clone(&history.partition),
            ));
        }
        self.histories.finish_pass();
        self.index.finish_pass();
        parts
    }

    pub(crate) fn collect(
        &mut self,
        directory: &BotDirectory,
        sessions: &HashMap<String, Vec<BotListSession>>,
        now_ms: i64,
        partitions: &mut Vec<(String, Arc<SearchPartition>)>,
    ) -> Vec<BotRowProjection> {
        let index = self.history_index(directory);
        let mut rows = Vec::new();
        for workspace in directory.profiles.list_workspace_ids() {
            let Some(profile) = self.profile(directory, &workspace) else {
                continue;
            };
            if !profile.is_active() {
                continue;
            }
            let read = profile
                .agent_conversation_id
                .as_deref()
                .filter(|id| !id.is_empty());
            let waiting = sessions.get(&workspace).is_some_and(|sessions| {
                sessions
                    .iter()
                    .any(|session| session.status == "waiting_user")
            });
            let row = if let Some(id) = read {
                let history =
                    self.history(directory, index.as_deref(), &workspace, id, waiting, false);
                partitions.push((
                    format!("messages:{workspace}"),
                    Arc::clone(&history.partition),
                ));
                directory.project_row_with_preview(
                    (*profile).clone(),
                    history.attention_messages.as_deref().unwrap_or_default(),
                    history.last_message.as_ref(),
                    sessions,
                    now_ms,
                )
            } else {
                directory.project_row_with_preview((*profile).clone(), &[], None, sessions, now_ms)
            };

            let Ok(row) = row else { continue };
            let stamp = BotText {
                title: row.item.profile.display_name.clone(),
                preview: row.item.preview.clone(),
                updated_at: row.item.last_active_at.clone(),
            };
            let bot = self
                .bots
                .get(workspace.as_str(), &stamp, |_| true)
                .unwrap_or_else(|| {
                    let partition = SearchPartition::new(vec![ConversationSearchDocument {
                        id: format!("bot:{workspace}"),
                        kind: "bot".into(),
                        workspace_id: workspace.clone(),
                        title: stamp.title.clone(),
                        text: stamp.preview.clone(),
                        updated_at: stamp.updated_at.clone(),
                        message_id: None,
                        session_id: None,
                        memory_id: None,
                    }]);
                    self.bots.insert(
                        workspace.clone(),
                        stamp,
                        Arc::clone(&partition),
                        partition.bytes(),
                    );
                    partition
                });
            partitions.push((format!("bot:{workspace}"), bot));
            rows.push(row);
        }
        self.profiles.finish_pass();
        self.index.finish_pass();
        self.histories.finish_pass();
        self.bots.finish_pass();
        rows
    }

    fn profile(&mut self, directory: &BotDirectory, workspace: &str) -> Option<Arc<BotProfile>> {
        let path = directory.profiles.profile_file(workspace);
        let stamp = SourceRevision::read(&path).ok();
        if let Some(stamp) = &stamp {
            if stamp.is_missing() {
                return None;
            }
            if let Some(profile) = self.profiles.get(workspace, stamp, |_| true) {
                return Some(profile);
            }
        }
        let profile = Arc::new(directory.profiles.read(workspace)?);
        if let Some(stamp) = stamp
            && SourceRevision::read(&path).as_ref() == Ok(&stamp)
        {
            let bytes = (stamp.size() as usize).saturating_mul(8);
            self.profiles
                .insert(workspace.to_owned(), stamp, Arc::clone(&profile), bytes);
        }
        Some(profile)
    }

    fn history_index(&mut self, directory: &BotDirectory) -> Option<Arc<ConversationHistoryIndex>> {
        let store = &directory.conversations;
        let stamp = store.history_index_revision().ok();
        if let Some(stamp) = &stamp
            && let Some(index) = self.index.get(&(), stamp, |_| true)
        {
            return Some(index);
        }
        let index = Arc::new(store.full_history_index().ok()?);
        if let Some(stamp) = stamp
            && store.history_index_revision().as_ref() == Ok(&stamp)
        {
            let bytes = (stamp.size() as usize).saturating_mul(2);
            self.index.insert((), stamp, Arc::clone(&index), bytes);
        }
        Some(index)
    }

    fn history(
        &mut self,
        directory: &BotDirectory,
        index: Option<&ConversationHistoryIndex>,
        workspace: &str,
        id: &str,
        waiting: bool,
        messages_only: bool,
    ) -> Arc<History> {
        let store = &directory.conversations;
        // In the indexed path only membership matters. Unrelated index row
        // updates must not invalidate every message partition.
        let stamp = index.filter(|index| index.contains(id)).and_then(|_| {
            let files = store.history_body_revision(id).ok()?;
            Some(HistoryStamp {
                id: id.to_owned(),
                files,
            })
        });
        if let Some(stamp) = &stamp
            && let Some(history) = self.histories.get(workspace, stamp, |history| {
                !waiting || history.attention_messages.is_some()
            })
        {
            return history;
        }

        #[cfg(test)]
        self.history_reads.push(workspace.to_owned());
        let indexed = index.and_then(|index| index.read(store, id).ok().flatten());
        let observed_indexed = indexed
            .as_ref()
            .is_some_and(|history| history.read_complete);
        let messages = indexed.map(|history| history.messages).unwrap_or_else(|| {
            store
                .read_committed(id, None, 8 * 1024 * 1024)
                .map(|snap| snap.history.messages)
                .unwrap_or_default()
        });
        let refs: Vec<_> = messages
            .iter()
            .map(|message| (workspace, message))
            .collect();
        let partition =
            SearchPartition::new(collect_conversation_search_documents(&[], &refs, &[], &[]));
        let history = Arc::new(History {
            last_message: last_summary_message(&messages),
            attention_messages: (!messages_only
                && (waiting
                    || messages
                        .iter()
                        .any(|message| message["question"].is_object())))
            .then_some(messages),
            partition,
        });
        if observed_indexed
            && let Some(stamp) = stamp
            && store.history_body_revision(id).as_ref() == Ok(&stamp.files)
        {
            // JSON values and map entries expand in memory. The file allowance
            // covers that expansion and the partition accounts for its own text.
            let message_weight = if history.attention_messages.is_some() {
                stamp
                    .files
                    .iter()
                    .map(|file| file.size() as usize)
                    .sum::<usize>()
                    .saturating_mul(16)
            } else {
                0
            };
            let weight = message_weight.saturating_add(history.partition.bytes());
            self.histories
                .insert(workspace.to_owned(), stamp, Arc::clone(&history), weight);
        }
        history
    }
}
