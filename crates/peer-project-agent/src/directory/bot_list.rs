use super::*;
use peer_store::matter::v10::actor::{DirectoryDetails, DirectoryReader};

type Candidates = Vec<(BotProfile, Option<LogicalSummary>)>;

impl BotDirectory {
    pub(super) fn roster_reader(&self) -> Result<&DirectoryReader, ProjectError> {
        if let Some(reader) = self.reader.get() {
            return Ok(reader);
        }
        let reader = DirectoryReader::open(&self.data_home)
            .map_err(|_| ProjectError::code("MATTER_STORE_UNAVAILABLE"))?;
        Ok(self.reader.get_or_init(|| reader))
    }

    /// Only a fully enumerated, unfiltered pass proves absence. Preserve all
    /// healthy rows if an individual profile, binding or window is unusable.
    fn candidates(&self, details: bool) -> Result<(Candidates, usize), ProjectError> {
        let unavailable = || ProjectError::code("ROSTER_UNAVAILABLE");
        let mut snapshots = Vec::new();
        let mut isolated = 0;
        let bootstrap = crate::global_bot::pending_bootstrap(&self.data_home)?;
        let ids = self.profiles.checked_workspace_ids()?;
        for id in &ids {
            if peer_store::ReadDeadline::expired() {
                return Err(unavailable());
            }
            if bootstrap.as_ref() == Some(id) {
                continue;
            }
            let candidate = retry_version_changed(|| {
                let Some((profile, revision)) = self.profiles.read_strict_with_revision(id)? else {
                    if self.registry.get(id)?.is_some() {
                        return Err(ProjectError::code("PROFILE_MISSING"));
                    }
                    return Ok(None);
                };
                Ok(profile.is_active().then(|| ProfileSnapshot {
                    profile,
                    revision,
                    path: self.profiles.profile_file(id),
                }))
            });
            match candidate {
                Ok(Some(snapshot)) => snapshots.push(snapshot),
                Ok(None) => (),
                Err(_) => isolated += 1,
            }
        }
        let keys: Vec<_> = snapshots
            .iter()
            .filter_map(|s| {
                Some((
                    s.profile.workspace_id.as_str(),
                    s.profile.registration_id.as_deref()?,
                ))
            })
            .collect();
        let mut entries = if keys.is_empty() {
            Vec::new()
        } else {
            self.roster_reader()?
                .lookup(&keys, details)
                .map_err(|_| unavailable())?
        }
        .into_iter();
        #[cfg(test)]
        if !details {
            interleave_read();
        }
        let mut valid = Vec::with_capacity(snapshots.len());
        for snapshot in snapshots {
            let facts = if snapshot.profile.registration_id.is_some() {
                let Some(Ok(Some(entry))) = entries.next() else {
                    isolated += 1;
                    continue;
                };
                match entry {
                    // Only the roster may retain this verified identity. Detail,
                    // history and send paths must still fail closed.
                    (logical, Some(DirectoryDetails::HistoryUnavailable)) => {
                        isolated += 1;
                        Some(LogicalSummary {
                            logical: Some(logical),
                            history_unavailable: true,
                            ..Default::default()
                        })
                    }
                    entry => match Self::decode_entry(&snapshot.profile, entry) {
                        Ok(facts) => Some(facts),
                        Err(_) => {
                            isolated += 1;
                            continue;
                        }
                    },
                }
            } else {
                None
            };
            if snapshot.check().is_err() {
                isolated += 1;
                continue;
            }
            valid.push((snapshot.profile, facts));
        }
        if peer_store::ReadDeadline::expired()
            || entries.next().is_some()
            || (valid.is_empty() && isolated > 0)
            || crate::global_bot::pending_bootstrap(&self.data_home)? != bootstrap
            || self.profiles.checked_workspace_ids()? != ids
        {
            return Err(unavailable());
        }
        Ok((valid, isolated))
    }

    pub fn initial_roster(&self) -> Result<(Vec<BotListItem>, usize), ProjectError> {
        // A profile or its binding can change between enumeration and
        // validation. Discard the entire observation and give the read one
        // more chance within the original deadline. Never repeat bootstrap.
        let unavailable = || ProjectError::code("ROSTER_UNAVAILABLE");
        let read = || {
            let batch = self.candidates(false)?;
            if batch.0.is_empty() {
                return Err(unavailable());
            }
            Ok(batch)
        };
        let (profiles, isolated) = match read() {
            Err(error) if error.code == "ROSTER_UNAVAILABLE" => {
                let until = peer_store::ReadDeadline::after(REBUILD_WAIT);
                let pause = Duration::from_millis(VERSION_BACKOFF_MS[0]);
                if Instant::now() + pause >= until {
                    return Err(error);
                }
                std::thread::sleep(pause);
                let _limit = peer_store::ReadDeadline::enter(until);
                if peer_store::ReadDeadline::expired() {
                    return Err(error);
                }
                read()
            }
            result => result,
        }
        .map_err(|_| unavailable())?;
        let items = profiles
            .into_iter()
            .map(|(mut profile, facts)| {
                if let Some(facts) = facts {
                    crate::runtime_binding::assign_resolved_active_conversation(
                        &mut profile,
                        facts.logical.as_deref(),
                    );
                } else {
                    profile = self.presented_profile(profile);
                }
                project_bot_list_item(profile, None, &[], &[], None)
            })
            .collect();
        Ok((sort_bot_list(items), isolated))
    }

    pub fn project_rows(
        &self,
        sessions: &HashMap<String, Vec<BotListSession>>,
    ) -> Vec<BotRowProjection> {
        self.checked_rows(sessions).map(|v| v.0).unwrap_or_default()
    }
    fn checked_rows(
        &self,
        sessions_by_workspace: &HashMap<String, Vec<BotListSession>>,
    ) -> Result<(Vec<BotRowProjection>, usize), ProjectError> {
        let (profiles, isolated) = self.candidates(true)?;
        let cache = || self.histories.lock().unwrap_or_else(|e| e.into_inner());
        let history_index = std::cell::OnceCell::new();
        let now_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        let mut rows = Vec::new();
        for (profile, facts) in profiles {
            if let Some(facts) = facts {
                rows.push(
                    self.summary_row(profile, facts, sessions_by_workspace, now_ms)?
                        .0,
                );
                continue;
            }
            let workspace = profile.workspace_id.clone();
            let profile = self.presented_profile(profile);
            let id = Self::summary_conversation_id(&profile).unwrap_or("");
            let key = (workspace.clone(), id.to_owned());
            let index = history_index.get_or_init(|| self.conversations.full_history_index().ok());
            let stamp = index
                .as_ref()
                .filter(|i| i.contains(id))
                .and_then(|_| self.conversations.history_body_revision(id).ok());
            let cached = stamp.as_ref().and_then(|s| cache().get(&key, s, |_| true));
            let facts = cached.unwrap_or_else(|| {
                let indexed = index
                    .as_ref()
                    .and_then(|i| i.read(&self.conversations, id).ok().flatten());
                let complete = indexed.as_ref().is_some_and(|h| h.read_complete);
                let messages = indexed
                    .map(|h| h.messages)
                    .unwrap_or_else(|| self.summary_messages(&profile, |_| Ok(None)));
                let facts = Arc::new(DirectoryFacts::from_history(
                    &self.data_home,
                    &workspace,
                    messages,
                ));
                if complete
                    && !peer_store::ReadDeadline::expired()
                    && let Some(stamp) = stamp
                    && self.conversations.history_body_revision(id).as_ref() == Ok(&stamp)
                {
                    let bytes = if facts.cards.is_empty() {
                        512
                    } else {
                        stamp
                            .iter()
                            .map(|f| f.size() as usize)
                            .sum::<usize>()
                            .saturating_mul(16)
                    };
                    cache().insert(
                        key,
                        stamp,
                        Arc::clone(&facts),
                        bytes.saturating_add(ROW_INPUT_BUDGET * 8),
                    );
                }
                facts
            });
            rows.push(self.project_row_inputs(
                profile,
                &facts.cards,
                facts.head.as_ref(),
                sessions_by_workspace,
                now_ms,
                Some(&facts.row),
            )?);
        }
        if peer_store::ReadDeadline::expired() {
            return Err(ProjectError::code("ROSTER_UNAVAILABLE"));
        }
        if isolated == 0 {
            cache().finish_pass();
        }
        Ok((rows, isolated))
    }

    /// Let search reuse the same authorized history that was read for each row.
    pub fn project_rows_with_history(
        &self,
        sessions_by_workspace: &HashMap<String, Vec<BotListSession>>,
        mut observe: impl FnMut(&str, Vec<Value>),
    ) -> Vec<BotRowProjection> {
        let now_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        let reader = self.conversations.indexed_full_message_reader();
        let mut out = Vec::new();
        let Ok((profiles, _)) = self.candidates(true) else {
            return out;
        };
        for (profile, facts) in profiles {
            let workspace_id = profile.workspace_id.clone();
            if let Some(facts) = facts {
                let verified = !facts.history_unavailable;
                let Ok((row, messages)) =
                    self.summary_row(profile, facts, sessions_by_workspace, now_ms)
                else {
                    continue;
                };
                out.push(row);
                if verified {
                    observe(&workspace_id, messages);
                }
                continue;
            }
            let messages = self.summary_messages(&profile, &reader);
            let Ok(row) = self.project_row(profile, &messages, sessions_by_workspace, now_ms)
            else {
                continue;
            };
            out.push(row);
            observe(&workspace_id, messages);
        }
        out
    }

    pub fn filter_projected_rows(
        rows: Vec<BotRowProjection>,
        query: Option<&str>,
        needs_you_only: bool,
    ) -> (Vec<BotListItem>, Vec<BotListItem>) {
        let q = query
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty());
        let mut catalog = Vec::with_capacity(rows.len());
        let mut matched = Vec::new();
        for row in rows {
            let needs_you_ok = !needs_you_only || row.item.state.needs_you > 0;
            let text_ok = match q.as_ref() {
                None => true,
                Some(text) => {
                    row.item.profile.display_name.to_lowercase().contains(text)
                        || row.item.preview.to_lowercase().contains(text)
                        || row.titles.iter().any(|t| t.to_lowercase().contains(text))
                }
            };
            if needs_you_ok && text_ok {
                matched.push(row.item.clone());
            }
            catalog.push(row.item);
        }
        (sort_bot_list(matched), sort_bot_list(catalog))
    }

    pub fn query_items_checked(
        &self,
        sessions: &HashMap<String, Vec<BotListSession>>,
        query: Option<&str>,
        needs_you_only: bool,
    ) -> Result<(Vec<BotListItem>, usize), ProjectError> {
        let (rows, isolated) = self.checked_rows(sessions)?;
        Ok((
            Self::filter_projected_rows(rows, query, needs_you_only).0,
            isolated,
        ))
    }

    /// Compatibility view for callers that do not reconcile by absence.
    pub fn query_items(
        &self,
        sessions_by_workspace: &HashMap<String, Vec<BotListSession>>,
        query: Option<&str>,
        needs_you_only: bool,
    ) -> Vec<BotListItem> {
        let rows = self.project_rows(sessions_by_workspace);
        Self::filter_projected_rows(rows, query, needs_you_only).0
    }

    pub fn list(
        &self,
        sessions_by_workspace: &HashMap<String, Vec<BotListSession>>,
    ) -> Vec<BotListItem> {
        self.query_items(sessions_by_workspace, None, false)
    }

    pub fn get_bot(
        &self,
        workspace_id: &str,
        sessions_by_workspace: &HashMap<String, Vec<BotListSession>>,
    ) -> Result<BotDetail, ProjectError> {
        if !is_valid_workspace_id(workspace_id) {
            return Err(ProjectError::code("INVALID_WORKSPACE"));
        }
        retry_version_changed(|| self.get_bot_once(workspace_id, sessions_by_workspace))
    }

    fn get_bot_once(
        &self,
        workspace_id: &str,
        sessions_by_workspace: &HashMap<String, Vec<BotListSession>>,
    ) -> Result<BotDetail, ProjectError> {
        let snapshot = self.profile_snapshot(workspace_id)?;
        if !snapshot.profile.is_active() {
            snapshot.check()?;
            return Err(ProjectError::code("ARCHIVED"));
        }
        let now_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        if snapshot.profile.registration_id.is_some() {
            let facts = self.read_summary(&snapshot.profile)?;
            let (row, _) = self.summary_row(
                snapshot.profile.clone(),
                facts,
                sessions_by_workspace,
                now_ms,
            )?;
            snapshot.check()?;
            return Ok(BotDetail {
                profile: row.item.profile.clone(),
                item: row.item,
                path: self.workspace_path(workspace_id),
            });
        }
        let presented = self.presented_profile(snapshot.profile.clone());
        let read_profile = Self::profile_for_summary_read(&presented);
        let reader = self.interaction_reader(&read_profile)?;
        let facts = reader
            .as_ref()
            .map(|reader| reader.directory_facts())
            .transpose()?
            .unwrap_or_default();
        snapshot.check()?;
        let last_message = facts.activity.as_ref().map(|head| {
            let mut activity = project_bot_list_message(head);
            if activity.text.is_empty()
                && let Some(preview) = &facts.preview
            {
                let preview = project_bot_list_message(preview);
                activity.text = preview.text;
                activity.preview_card = preview.preview_card;
            }
            activity
        });
        let row = self.project_row_with_preview(
            presented.clone(),
            &facts.cards,
            last_message.as_ref(),
            sessions_by_workspace,
            now_ms,
        )?;
        snapshot.check()?;
        Ok(BotDetail {
            item: row.item,
            path: self.workspace_path(workspace_id),
            profile: presented,
        })
    }

    pub fn list_attention(
        &self,
        workspace_id: Option<&str>,
        sessions_by_workspace: &HashMap<String, Vec<BotListSession>>,
    ) -> Result<Vec<AttentionItem>, ProjectError> {
        let now_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        if let Some(ws) = workspace_id {
            if !is_valid_workspace_id(ws) {
                return Err(ProjectError::code("NOT_FOUND"));
            }
            let snapshot = self.active_profile_snapshot(ws)?;
            if snapshot.profile.registration_id.is_some() {
                let facts = self.read_summary(&snapshot.profile)?;
                snapshot.check()?;
                let profile = snapshot.profile;
                return Ok(self
                    .summary_row(profile, facts, sessions_by_workspace, now_ms)?
                    .0
                    .attention);
            }
            let messages = self.summary_messages_for_profile(&snapshot.profile);
            snapshot.check()?;
            let profile = snapshot.profile;
            return Ok(self
                .project_row(profile, &messages, sessions_by_workspace, now_ms)?
                .attention);
        }
        Ok(self
            .checked_rows(sessions_by_workspace)?
            .0
            .into_iter()
            .flat_map(|row| row.attention)
            .collect())
    }

    pub fn find_active_bot_for_path(&self, workspace_path: &str) -> Option<BotProfile> {
        let entry = self.registry.find_by_path(workspace_path).ok()??;
        let profile = self.profiles.read(&entry.workspace_id)?;
        profile.is_active().then_some(profile)
    }

    pub fn question_state(&self, workspace_id: &str, question_id: &str) -> Option<QuestionState> {
        let profile = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)?;
        let bot = profile.registration_id?;
        let k =
            peer_store::matter::v10::MatterKernelV10::open_live_readonly(&self.data_home).ok()?;
        let l = k.logical_for_bot(workspace_id, &bot).ok()??;
        let facts = k
            .read_question_facts(workspace_id, &bot, &l, question_id)
            .ok()?
            .into_iter()
            .map(|row| crate::vnext::conversation::message(workspace_id, row))
            .collect::<Option<Vec<_>>>()?;
        project_reply_questions(&facts, parse_iso_ms(&now_iso())?)
            .get(question_id)
            .map(|s| s.state)
    }
}
