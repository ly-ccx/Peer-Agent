use super::*;

impl BotDirectory {
    // Never infer an identity from a directory name. Recheck the source after
    // joining registration facts so a concurrent profile swap cannot mix eras.
    fn roster_candidate_with_map(
        &self,
        id: &str,
        logical_map: &LogicalBotMapCell,
    ) -> Result<Option<BotProfile>, ProjectError> {
        retry_version_changed(|| {
            if crate::global_bot::bootstrap_incomplete(&self.data_home, id) {
                return Ok(None);
            }
            let Some(profile) = self.profiles.read_strict_cached(id)? else {
                if self.registry.get(id)?.is_some() {
                    return Err(ProjectError::code("PROFILE_MISSING"));
                }
                return Ok(None);
            };
            if !profile.is_active() {
                return Ok(None);
            }
            if let Some(bot) = &profile.registration_id {
                let map = logical_map
                    .get_or_init(|| {
                        peer_store::matter::v10::MatterKernelV10::logical_for_bots_all_cached(
                            &self.data_home,
                        )
                        .ok()
                    })
                    .as_ref()
                    .ok_or_else(|| ProjectError::code("MATTER_STORE_UNAVAILABLE"))?;
                if !map.contains_key(&(id.to_owned(), bot.clone())) {
                    return Err(ProjectError::code("REGISTRATION_CONFLICT"));
                }
            }
            Ok(Some(profile))
        })
    }

    fn roster_candidate(
        &self,
        id: &str,
        kernel: &std::cell::OnceCell<Option<peer_store::matter::v10::MatterKernelV10>>,
    ) -> Result<Option<BotProfile>, ProjectError> {
        retry_version_changed(|| {
            if crate::global_bot::bootstrap_incomplete(&self.data_home, id) {
                return Ok(None);
            }
            let Some((profile, revision)) = self.profiles.read_strict_with_revision(id)? else {
                if self.registry.get(id)?.is_some() {
                    return Err(ProjectError::code("PROFILE_MISSING"));
                }
                return Ok(None);
            };
            if !profile.is_active() {
                return Ok(None);
            }
            if let Some(bot) = &profile.registration_id {
                kernel
                    .get_or_init(|| {
                        peer_store::matter::v10::MatterKernelV10::open_live_readonly(
                            &self.data_home,
                        )
                        .ok()
                    })
                    .as_ref()
                    .ok_or_else(|| ProjectError::code("MATTER_STORE_UNAVAILABLE"))?
                    .logical_for_bot(id, bot)
                    .map_err(|_| ProjectError::code("MATTER_STORE_UNAVAILABLE"))?
                    .ok_or_else(|| ProjectError::code("REGISTRATION_CONFLICT"))?;
                let path = self.profiles.profile_file(id);
                let snapshot = ProfileSnapshot {
                    profile,
                    path,
                    revision,
                };
                snapshot.check()?;
                return Ok(Some(snapshot.profile));
            }
            Ok(Some(profile))
        })
    }

    pub fn initial_roster(&self) -> Result<(Vec<BotListItem>, usize), ProjectError> {
        let mut items = Vec::new();
        let mut isolated = 0;
        let logical_map = std::cell::OnceCell::new();
        for id in self.profiles.list_workspace_ids() {
            match self.roster_candidate_with_map(&id, &logical_map) {
                Ok(Some(profile)) => items.push(project_bot_list_item(
                    self.presented_profile_with_map(profile, &logical_map),
                    None,
                    &[],
                    &[],
                    None,
                )),
                Ok(None) => (),
                Err(error) => {
                    isolated += 1;
                    eprintln!("initial_roster isolated project code={}", error.code);
                }
            }
        }
        if items.is_empty() {
            return Err(ProjectError::code("ROSTER_UNAVAILABLE"));
        }
        Ok((sort_bot_list(items), isolated))
    }

    pub fn project_rows(
        &self,
        sessions_by_workspace: &HashMap<String, Vec<BotListSession>>,
    ) -> Vec<BotRowProjection> {
        let cache = || self.histories.lock().unwrap_or_else(|e| e.into_inner());
        let history_index = std::cell::OnceCell::new();
        let now_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        let kernel = std::cell::OnceCell::new();
        let mut rows = Vec::new();
        for workspace in self.profiles.list_workspace_ids() {
            let Ok(Some(profile)) = self.roster_candidate(&workspace, &kernel) else {
                continue;
            };
            if profile.registration_id.is_some() {
                rows.push(
                    self.catalog_row(&kernel, profile, sessions_by_workspace, now_ms)
                        .0,
                );
                continue;
            }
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
            ));
        }
        cache().finish_pass();
        rows
    }

    /// Let search reuse the same authorized history that was read for each row.
    pub fn project_rows_with_history(
        &self,
        sessions_by_workspace: &HashMap<String, Vec<BotListSession>>,
        mut observe: impl FnMut(&str, Vec<Value>),
    ) -> Vec<BotRowProjection> {
        let now_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        let reader = self.conversations.indexed_full_message_reader();
        let kernel = std::cell::OnceCell::new();
        let mut out = Vec::new();
        for workspace_id in self.profiles.list_workspace_ids() {
            let Some(profile) = self.profiles.read(&workspace_id) else {
                continue;
            };
            if !profile.is_active()
                || crate::global_bot::bootstrap_incomplete(&self.data_home, &workspace_id)
            {
                continue;
            }
            if profile.registration_id.is_some() {
                let (row, messages) =
                    self.catalog_row(&kernel, profile, sessions_by_workspace, now_ms);
                out.push(row);
                observe(&workspace_id, messages);
                continue;
            }
            let messages = self.summary_messages(&profile, &reader);
            out.push(self.project_row(profile, &messages, sessions_by_workspace, now_ms));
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
            let k = peer_store::matter::v10::MatterKernelV10::open_live(&self.data_home)
                .map_err(|_| ProjectError::code("MATTER_STORE_UNAVAILABLE"))?;
            let facts = Self::read_summary(&k, &snapshot.profile)?;
            let (row, _) = self.summary_row(
                snapshot.profile.clone(),
                facts,
                sessions_by_workspace,
                now_ms,
            );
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
        );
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
            let Some(profile) = self.profiles.read(ws).filter(BotProfile::is_active) else {
                return Err(ProjectError::code("NOT_FOUND"));
            };
            if profile.registration_id.is_some() {
                let k = peer_store::matter::v10::MatterKernelV10::open_live(&self.data_home)
                    .map_err(|_| ProjectError::code("MATTER_STORE_UNAVAILABLE"))?;
                let facts = Self::read_summary(&k, &profile)?;
                return Ok(self
                    .summary_row(profile, facts, sessions_by_workspace, now_ms)
                    .0
                    .attention);
            }
            let messages = self.summary_messages_for_profile(&profile);
            return Ok(self
                .project_row(profile, &messages, sessions_by_workspace, now_ms)
                .attention);
        }
        Ok(self
            .project_rows(sessions_by_workspace)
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
        let k = peer_store::matter::v10::MatterKernelV10::open_live(&self.data_home).ok()?;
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
