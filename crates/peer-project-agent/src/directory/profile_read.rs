use super::*;

impl BotDirectory {
    pub(super) fn profile_snapshot(
        &self,
        workspace_id: &str,
    ) -> Result<ProfileSnapshot, ProjectError> {
        if !is_valid_workspace_id(workspace_id)
            || crate::global_bot::bootstrap_incomplete(&self.data_home, workspace_id)
        {
            return Err(ProjectError::code("NOT_FOUND"));
        }
        let path = self.profiles.profile_file(workspace_id);
        let (profile, revision) = self
            .profiles
            .read_strict_with_revision(workspace_id)?
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        Ok(ProfileSnapshot {
            profile,
            path,
            revision,
        })
    }

    pub(super) fn active_profile_snapshot(
        &self,
        workspace_id: &str,
    ) -> Result<ProfileSnapshot, ProjectError> {
        let snapshot = self.profile_snapshot(workspace_id)?;
        if !snapshot.profile.is_active() {
            snapshot.check()?;
            return Err(ProjectError::code("NOT_FOUND"));
        }
        Ok(snapshot)
    }

    pub(super) fn presented_profile(&self, mut profile: BotProfile) -> BotProfile {
        let resolved = self.resolve_summary_conversation(&profile);
        crate::runtime_binding::assign_resolved_active_conversation(
            &mut profile,
            resolved.as_deref(),
        );
        profile
    }

    /// Only the registered L and a verified current-main compatibility request may aggregate.
    pub fn quiet_feed_allowed(&self, profile: &BotProfile, requested: Option<&str>) -> bool {
        if !profile.is_active() {
            return false;
        }
        let Some(bot) = profile.registration_id.as_deref() else {
            return false;
        };
        let Ok(k) = peer_store::matter::v10::MatterKernelV10::open_live_readonly(&self.data_home)
        else {
            return false;
        };
        let Ok(Some(l)) = k.logical_for_bot(&profile.workspace_id, bot) else {
            return false;
        };
        if requested.is_none_or(|id| id == l) {
            return true;
        }
        requested == profile.agent_conversation_id.as_deref()
            && profile
                .active_conversation_id
                .as_deref()
                .is_none_or(|id| Some(id) == requested)
            && requested.is_some_and(|id| {
                self.conversations
                    .read_metadata(id)
                    .ok()
                    .and_then(|r| r.metadata)
                    .is_some_and(|meta| {
                        crate::runtime_binding::direct_conversation_owned(profile, id, &meta)
                            && meta["handoffDestinationId"].is_null()
                    })
            })
    }

    pub(super) fn resolve_summary_conversation(&self, profile: &BotProfile) -> Option<String> {
        if let Some(bot) = profile.registration_id.as_deref() {
            return peer_store::matter::v10::MatterKernelV10::open_live_readonly(&self.data_home)
                .ok()?
                .logical_for_bot(&profile.workspace_id, bot)
                .ok()?;
        }
        crate::runtime_binding::resolve_active_direct_conversation_id(profile, |id| {
            self.conversations
                .read_metadata(id)
                .ok()
                .and_then(|snapshot| snapshot.metadata)
        })
    }

    pub(super) fn summary_conversation_id(profile: &BotProfile) -> Option<&str> {
        profile
            .active_conversation_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .or(profile.agent_conversation_id.as_deref())
            .filter(|id| !id.is_empty())
    }

    /// The engine the live thread is actually using. A lock wins over a
    /// candidate. Peer is returned as peer so the sidebar does not fall back
    /// to the bot's default engine.
    pub(super) fn active_runtime_binding(&self, profile: &BotProfile) -> Option<RuntimeBinding> {
        if profile.registration_id.is_some() {
            return None;
        }
        let id = Self::summary_conversation_id(profile)?;
        let metadata = self.conversations.read_metadata(id).ok()?.metadata?;
        binding_from_thread_metadata(&metadata)
    }

    /// Read the resolved live thread through the root-id reader without moving
    /// the ownership anchor on the profile returned to callers.
    pub(super) fn profile_for_summary_read(presented: &BotProfile) -> BotProfile {
        let mut profile = presented.clone();
        if let Some(id) = Self::summary_conversation_id(presented) {
            profile.agent_conversation_id = Some(id.to_owned());
        }
        profile.active_conversation_id = None;
        profile
    }

    pub(super) fn interaction_reader<'a>(
        &self,
        profile: &'a BotProfile,
    ) -> Result<Option<peer_store::InteractionReader<'a>>, ProjectError> {
        let Some(id) = profile.agent_conversation_id.as_deref() else {
            return Ok(None);
        };
        match self.conversations.interaction_reader(
            &profile.workspace_id,
            id,
            crate::bot_interactions::project,
        ) {
            Ok(reader) => {
                #[cfg(test)]
                interleave_read();
                Ok(Some(reader))
            }
            Err(StoreError::NotFound) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub(super) fn read_cursor_file(&self, workspace_id: &str) -> Result<PathBuf, ProjectError> {
        if !is_valid_workspace_id(workspace_id) {
            return Err(ProjectError::code("INVALID_WORKSPACE"));
        }
        Ok(self
            .data_home
            .join("project-runtime")
            .join(workspace_id)
            .join("read-cursor.json"))
    }

    pub fn read_cursor(&self, workspace_id: &str) -> Option<String> {
        let file = self.read_cursor_file(workspace_id).ok()?;
        let raw = fs::read_to_string(file).ok()?;
        let parsed: Value = serde_json::from_str(&raw).ok()?;
        parsed["at"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    }

    pub fn read_cursor_record(&self, workspace_id: &str) -> Option<(String, Option<String>)> {
        let file = self.read_cursor_file(workspace_id).ok()?;
        let raw = fs::read_to_string(file).ok()?;
        let parsed: Value = serde_json::from_str(&raw).ok()?;
        let at = parsed["at"].as_str().filter(|s| !s.is_empty())?.to_owned();
        let message_id = parsed["messageId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        Some((at, message_id))
    }

    pub fn mark_read(&self, workspace_id: &str, at: Option<&str>) -> Result<String, ProjectError> {
        let file = self.read_cursor_file(workspace_id)?;
        let stamp = at
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(now_iso);
        let body = serde_json::to_string(&json!({ "at": stamp }))
            .map_err(|e| ProjectError::new("SERIALIZE_ERROR", e.to_string()))?;
        atomic_write(&file, body.as_bytes())?;
        Ok(stamp)
    }

    pub(super) fn logical_summary(
        &self,
        profile: &BotProfile,
    ) -> Result<Option<Vec<Value>>, ProjectError> {
        if profile.registration_id.is_none() {
            return Ok(None);
        }
        self.read_summary(profile).map(|r| Some(r.messages))
    }
    pub(super) fn read_summary(
        &self,
        profile: &BotProfile,
    ) -> Result<LogicalSummary, ProjectError> {
        let unavailable = || ProjectError::code("MATTER_STORE_UNAVAILABLE");
        let bot = profile.registration_id.as_deref().ok_or_else(unavailable)?;
        let mut entries = self
            .roster_reader()?
            .lookup(&[(&profile.workspace_id, bot)], true)
            .map_err(|_| unavailable())?;
        let entry = entries
            .pop()
            .ok_or_else(unavailable)?
            .map_err(|_| unavailable())?
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        Self::decode_entry(profile, entry)
    }
    pub(super) fn decode_entry(
        profile: &BotProfile,
        (l, details): peer_store::matter::v10::actor::DirectoryEntry,
    ) -> Result<LogicalSummary, ProjectError> {
        let w = &profile.workspace_id;
        let Some(details) = details else {
            return Ok(LogicalSummary {
                logical: Some(l),
                ..Default::default()
            });
        };
        let peer_store::matter::v10::actor::DirectoryDetails::Verified(snapshot) = details else {
            return Err(ProjectError::code("HistoricalSourceUnavailable"));
        };
        let (page, head) = *snapshot;
        #[cfg(test)]
        interleave_read();
        let mut messages = Vec::with_capacity(page.messages.len());
        for m in page.messages {
            match crate::vnext::conversation::decode(w, m) {
                crate::vnext::conversation::Decoded::Message(msg) => messages.push(msg),
                crate::vnext::conversation::Decoded::Skip => {}
                crate::vnext::conversation::Decoded::Unsupported => {
                    return Err(ProjectError::code("INCOMPATIBLE_PROJECTION"));
                }
            }
        }
        Ok(LogicalSummary {
            history_unavailable: false,
            logical: Some(l),
            runtime: head.runtime.map(|f| f.binding),
            messages,
        })
    }
    pub(super) fn summary_messages_for_profile(&self, profile: &BotProfile) -> Vec<Value> {
        self.summary_messages(profile, self.conversations.indexed_full_message_reader())
    }

    pub(super) fn summary_messages(
        &self,
        profile: &BotProfile,
        read: impl FnOnce(&str) -> Result<Option<Vec<Value>>, StoreError>,
    ) -> Vec<Value> {
        match self.logical_summary(profile) {
            Ok(Some(messages)) => return messages,
            Err(_) => return Vec::new(),
            Ok(None) => {}
        }
        let presented = self.presented_profile(profile.clone());
        let Some(conv_id) = Self::summary_conversation_id(&presented) else {
            return Vec::new();
        };
        if let Ok(Some(messages)) = read(conv_id) {
            messages
        } else {
            self.conversations
                .read_committed(conv_id, None, 8 * 1024 * 1024)
                .map(|snap| snap.history.messages)
                .unwrap_or_default()
        }
    }

    pub(super) fn workspace_path(&self, workspace_id: &str) -> String {
        self.registry
            .paths()
            .ok()
            .and_then(|paths| paths.get(workspace_id).cloned())
            .unwrap_or_default()
    }
}
