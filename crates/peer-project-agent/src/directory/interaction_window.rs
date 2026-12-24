use super::*;

impl BotDirectory {
    /// Parity `markRead` for Bot conversations: tracks `{ at, messageId }` idempotently
    /// based on the latest visible bot message, avoiding disk writes when unchanged.
    pub fn mark_read_bot(&self, workspace_id: &str) -> Result<MarkReadResult, ProjectError> {
        retry_version_changed(|| self.mark_read_bot_once(workspace_id))
    }

    fn mark_read_bot_once(&self, workspace_id: &str) -> Result<MarkReadResult, ProjectError> {
        let snapshot = self.active_profile_snapshot(workspace_id)?;
        let presented = self.presented_profile(snapshot.profile.clone());
        let read_profile = Self::profile_for_summary_read(&presented);
        let logical = self.logical_summary(&read_profile)?;
        let reader = if logical.is_none() {
            self.interaction_reader(&read_profile)?
        } else {
            None
        };
        let latest = match logical {
            Some(messages) => messages.into_iter().rev().find(is_directory_summary),
            None => reader
                .as_ref()
                .map(|r| r.latest_visible())
                .transpose()?
                .flatten(),
        };
        snapshot.check()?;
        let last = latest.as_ref();
        let message_id = last
            .and_then(|m| m["id"].as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let last_at = last
            .and_then(|m| m["createdAt"].as_str().or_else(|| m["at"].as_str()))
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let from_cursor = |current: Option<(String, Option<String>)>| {
            let at = last_at
                .clone()
                .or_else(|| {
                    current
                        .as_ref()
                        .and_then(|(at, id)| (id == &message_id).then(|| at.clone()))
                })
                .unwrap_or_else(now_iso);
            let changed = current
                .as_ref()
                .is_none_or(|(old_at, old_id)| old_at != &at || old_id != &message_id);
            MarkReadResult {
                at,
                message_id: message_id.clone(),
                changed,
            }
        };
        let observed = from_cursor(self.read_cursor_record(workspace_id));
        if !observed.changed {
            return Ok(observed);
        }
        let file = self.read_cursor_file(workspace_id)?;
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| ProjectError::new("IO_ERROR", error.to_string()))?;
        }
        let _lock =
            peer_store::DirectoryLock::acquire(&file, std::time::Duration::from_secs(2), None)?;
        let receipt = from_cursor(self.read_cursor_record(workspace_id));
        if !receipt.changed {
            return Ok(receipt);
        }
        if let Some(reader) = &reader {
            reader.check()?;
        }
        snapshot.check()?;
        let body = format!(
            "{}\n",
            json!({"at":receipt.at,"messageId":receipt.message_id})
        );
        atomic_write(&file, body.as_bytes())?;
        Ok(receipt)
    }

    /// Bounded paginated read of visible bot conversation messages (newest-tail pagination).
    pub fn read_interactions(
        &self,
        workspace_id: &str,
        limit: usize,
        before_message_id: Option<&str>,
    ) -> Result<InteractionPage, ProjectError> {
        self.read_interaction_window(
            workspace_id,
            limit,
            before_message_id,
            &ReadConversationOptions::default(),
            true,
        )
    }

    /// Use the same owned direct thread as the live status and unread badge.
    pub(crate) fn recent_steward_messages<T>(
        &self,
        workspace_id: &str,
        limit: usize,
        before_seq: Option<u64>,
        project: impl Fn(&Value) -> Option<T>,
    ) -> Result<(Vec<(u64, T)>, bool), ProjectError> {
        read_settling(Instant::now() + REBUILD_WAIT, || {
            retry_version_changed(|| {
                let snapshot = self.active_profile_snapshot(workspace_id)?;
                let conversation = self.resolve_summary_conversation(&snapshot.profile);
                if let Some(bot) = snapshot.profile.registration_id.as_deref() {
                    if !(1..=200).contains(&limit) {
                        return Err(StoreError::InvalidInput.into());
                    }
                    let missing = || ProjectError::code("HistoricalSourceUnavailable");
                    let l = conversation.as_deref().ok_or_else(missing)?;
                    let k = peer_store::matter::v10::MatterKernelV10::open_live(&self.data_home)
                        .map_err(|_| missing())?;
                    let mut tx = k
                        .interaction_snapshot(workspace_id, bot, l, None)
                        .map_err(|_| missing())?;
                    if let Some(seq) = before_seq {
                        tx.seek_before(seq).map_err(|_| StoreError::InvalidInput)?;
                    }
                    let mut items = Vec::new();
                    let mut more = false;
                    while let Some(row) = tx.previous_raw().map_err(|_| missing())? {
                        let seq = row["seq"].as_u64().ok_or_else(missing)?;
                        let m = match crate::vnext::conversation::decode(workspace_id, row) {
                            crate::vnext::conversation::Decoded::Message(m) => m,
                            crate::vnext::conversation::Decoded::Skip => continue,
                            crate::vnext::conversation::Decoded::Unsupported => {
                                return Err(missing());
                            }
                        };
                        if is_visible_bot_message(&m)
                            && let Some(item) = project(&m)
                        {
                            if items.len() == limit {
                                more = true;
                                break;
                            }
                            items.push((seq, item));
                        }
                    }
                    items.reverse();
                    snapshot.check()?;
                    return Ok((items, more));
                }
                let profile = BotProfile {
                    agent_conversation_id: conversation.clone(),
                    ..snapshot.profile.clone()
                };
                let page = self
                    .interaction_reader(&profile)?
                    .map(|reader| reader.recent_visible(limit, before_seq, &project))
                    .transpose()?
                    .unwrap_or_default();
                if self.resolve_summary_conversation(&snapshot.profile) != conversation {
                    return Err(StoreError::VersionChanged.into());
                }
                snapshot.check()?;
                Ok(page)
            })
        })
    }

    fn read_interaction_window(
        &self,
        workspace_id: &str,
        limit: usize,
        before: Option<&str>,
        opts: &ReadConversationOptions,
        verify_on_miss: bool,
    ) -> Result<InteractionPage, ProjectError> {
        self.read_interaction_window_until(
            workspace_id,
            limit,
            before,
            opts,
            verify_on_miss,
            Instant::now() + REBUILD_WAIT,
        )
    }

    pub(super) fn read_interaction_window_until(
        &self,
        workspace_id: &str,
        limit: usize,
        before: Option<&str>,
        opts: &ReadConversationOptions,
        verify_on_miss: bool,
        deadline: Instant,
    ) -> Result<InteractionPage, ProjectError> {
        read_settling(deadline, || {
            retry_version_changed(|| {
                let mut snapshot = self.active_profile_snapshot(workspace_id)?;
                if let Some(id) = opts.conversation_id.as_deref() {
                    self.scope_direct_snapshot(&mut snapshot, id)?;
                }
                self.read_interaction_window_once(&snapshot, limit, before, opts, verify_on_miss)
            })
        })
    }

    pub(super) fn scope_direct_snapshot(
        &self,
        snapshot: &mut ProfileSnapshot,
        id: &str,
    ) -> Result<(), ProjectError> {
        self.conversations
            .read_metadata(id)?
            .metadata
            .filter(|meta| {
                crate::runtime_binding::direct_conversation_owned(&snapshot.profile, id, meta)
            })
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        snapshot.profile.agent_conversation_id = Some(id.to_owned());
        Ok(())
    }

    fn read_interaction_window_once(
        &self,
        snapshot: &ProfileSnapshot,
        limit: usize,
        before: Option<&str>,
        opts: &ReadConversationOptions,
        verify_on_miss: bool,
    ) -> Result<InteractionPage, ProjectError> {
        use peer_store::InteractionChange;
        let profile = &snapshot.profile;
        let familiarize_offer = (before.is_none()
            && (!profile.is_global() && profile.familiarize.is_none()))
        .then(default_familiarize_offer);
        if let Some(bot) = profile.registration_id.as_deref() {
            let k = peer_store::matter::v10::MatterKernelV10::open_live(&self.data_home)
                .map_err(|_| ProjectError::code("MATTER_STORE_UNAVAILABLE"))?;
            let w = &profile.workspace_id;
            let l = k
                .logical_for_bot(w, bot)
                .map_err(|_| ProjectError::code("MATTER_STORE_UNAVAILABLE"))?
                .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
            let mut quiet = Default::default();
            let mut page = crate::vnext::conversation::interactions(
                &self.data_home,
                &k,
                crate::vnext::projection::Main {
                    workspace: w,
                    bot,
                    logical: &l,
                },
                &ReadConversationOptions {
                    limit: Some(limit),
                    before: before.map(str::to_owned),
                    ..opts.clone()
                },
                &mut quiet,
            );
            #[cfg(test)]
            interleave_read();
            snapshot.check()?;
            let window_source_version = page["sourceVersion"]
                .as_str()
                .ok_or_else(|| ProjectError::code("HistoricalSourceUnavailable"))?
                .to_owned();
            let change = if page["status"] == "unchanged" {
                InteractionChange::Unchanged
            } else if opts.source_version.is_some() {
                InteractionChange::Refresh
            } else {
                InteractionChange::Window
            };
            return Ok(InteractionPage {
                quiet,
                messages: page["messages"]
                    .as_array_mut()
                    .map(std::mem::take)
                    .unwrap_or_default(),
                next_cursor: page["nextCursor"].as_str().map(str::to_owned),
                source_version: page["sourceRevision"]
                    .as_str()
                    .ok_or_else(|| ProjectError::code("HistoricalSourceUnavailable"))?
                    .to_owned(),
                window_source_version,
                change,
                familiarize_offer,
            });
        }
        let cap = limit.clamp(1, 200);
        let query = json!([
            cap,
            before,
            opts.presentation_only,
            (!profile.is_global() && profile.familiarize.is_none()),
            opts.accept_fragments,
        ])
        .to_string();
        let empty = || {
            let source_version =
                crate::bot_interactions::empty_source_version(&self.data_home, profile, &query);
            let change = match opts.source_version.as_deref() {
                Some(offered) if offered == source_version => InteractionChange::Unchanged,
                Some(_) => InteractionChange::Refresh,
                None => InteractionChange::Window,
            };
            InteractionPage {
                quiet: Default::default(),
                messages: Vec::new(),
                next_cursor: None,
                window_source_version: source_version.clone(),
                source_version,
                change,
                familiarize_offer: familiarize_offer.clone(),
            }
        };
        let Some(reader) = self.interaction_reader(profile)? else {
            snapshot.check()?;
            return Ok(empty());
        };
        let mut quiet = peer_store::QuietWindow::default();
        let window = reader.window_with_quiet(
            peer_store::InteractionQuery {
                limit: cap,
                before,
                scope_key: &query,
                source_version: opts.source_version.as_deref(),
                delta_cursor: opts.delta_cursor.as_deref(),
                accept_fragments: opts.accept_fragments,
                verify_on_miss,
            },
            opts.include_quiet_feed.then_some(&mut quiet),
        )?;
        snapshot.check()?;
        let selected = window.messages;
        let turns = window.turns;
        let page = present_interactions(&selected, &turns);
        let next_cursor = if let InteractionChange::Delta { continuation, .. } = &window.change {
            continuation.clone()
        } else if window.has_more {
            selected
                .first()
                .and_then(|m| m["id"].as_str())
                .map(str::to_owned)
        } else {
            None
        };
        Ok(InteractionPage {
            quiet,
            messages: page,
            next_cursor,
            source_version: reader.source_revision().to_owned(),
            window_source_version: window.source_version,
            change: window.change,
            familiarize_offer,
        })
    }

    /// Public, committed anchors only. The current registration must still own the segment.
    pub fn committed_bot_message(
        &self,
        workspace: &str,
        logical: Option<&str>,
        message: &str,
    ) -> Result<Value, ProjectError> {
        let snapshot = self.active_profile_snapshot(workspace)?;
        let missing = || ProjectError::code("NOT_FOUND");
        let bot = snapshot
            .profile
            .registration_id
            .as_deref()
            .ok_or_else(missing)?;
        let k = peer_store::matter::v10::MatterKernelV10::open_live(&self.data_home)
            .map_err(|_| missing())?;
        let l = k
            .logical_for_bot(workspace, bot)
            .map_err(|_| missing())?
            .ok_or_else(missing)?;
        if logical.is_some_and(|id| id != l) {
            return Err(missing());
        }
        let tx = k
            .interaction_snapshot(workspace, bot, &l, None)
            .map_err(|_| missing())?;
        let row = tx.message(message).map_err(|_| missing())?;
        let result = crate::vnext::conversation::message(workspace, row)
            .filter(is_visible_bot_message)
            .ok_or_else(missing)?;
        snapshot.check()?;
        Ok(result)
    }
}
