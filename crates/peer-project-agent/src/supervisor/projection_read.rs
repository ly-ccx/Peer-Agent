use super::*;

impl SessionSupervisor {
    pub(crate) fn all_delegated_summaries(&self) -> Vec<WorkSessionSummary> {
        let mut all = self.classic_summaries();
        all.retain(|s| s.matter_id.is_none());
        all.extend(self.worker_summaries());
        all
    }
    pub(crate) fn has_classic_session(
        &self,
        workspace: &str,
        matches: impl Fn(&WorkSessionSummary) -> bool,
    ) -> bool {
        self.classic_summaries()
            .iter()
            .any(|s| s.workspace_id == workspace && s.matter_id.is_none() && matches(s))
    }

    pub(super) fn classic_summaries(&self) -> Vec<WorkSessionSummary> {
        let Some(cur_index_stamp) = peer_store::SourceRevision::read(&self.index_file())
            .ok()
            .filter(|s| !s.is_missing())
        else {
            if let Ok(mut cache) = self.plan_cache.lock() {
                cache.index_stamp = None;
                cache.index_rows.clear();
                cache.entries.clear();
            }
            return Vec::new();
        };

        let mut cache = match self.plan_cache.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };

        let index_changed = cache.index_stamp.as_ref() != Some(&cur_index_stamp);
        if index_changed {
            let Ok(raw_index) = peer_store::GoalStore::new(&self.data_home).index_entries() else {
                return Vec::new();
            };
            let mut seen = HashSet::new();
            let mut next_rows = Vec::new();
            for value in raw_index {
                if let Ok(row) = serde_json::from_value::<PlanIndexMetaRow>(value)
                    && let Some(pid) = row.plan_id.clone().filter(|s| !s.is_empty())
                    && seen.insert(pid)
                {
                    next_rows.push(row);
                }
            }
            cache.index_rows = next_rows;
            cache.index_stamp = Some(cur_index_stamp);
            if cache.entries.len() > cache.index_rows.len() + 256 {
                let live: HashSet<String> = cache
                    .index_rows
                    .iter()
                    .filter_map(|r| r.plan_id.clone())
                    .collect();
                cache.entries.retain(|pid, _| live.contains(pid));
            }
        }

        let rows_to_check: Vec<PlanIndexMetaRow> = if index_changed {
            cache.index_rows.clone()
        } else {
            cache
                .index_rows
                .iter()
                .filter(|row| {
                    row.plan_id
                        .as_deref()
                        .is_some_and(|pid| cache.entries.get(pid).is_none_or(|(_, v)| v.is_some()))
                })
                .cloned()
                .collect()
        };

        let mut raw_buf = Vec::new();
        for row in &rows_to_check {
            let Some(pid) = row.plan_id.as_deref().filter(|s| !s.is_empty()) else {
                continue;
            };
            let path = self.plan_file(pid);
            let Some(stamp) = file_stamp(&path) else {
                cache.entries.remove(pid);
                continue;
            };
            if cache
                .entries
                .get(pid)
                .is_some_and(|(prev_stamp, _)| *prev_stamp == stamp)
            {
                continue;
            }
            let Ok(mut file) = File::open(&path) else {
                cache.entries.remove(pid);
                continue;
            };
            if stamp.0 > LARGE_PLAN_THRESHOLD
                && let Some(summary) = extract_large_plan_summary(&mut file, stamp.0, pid, row)
            {
                cache.entries.insert(pid.to_owned(), (stamp, Some(summary)));
                continue;
            }
            if stamp.0 > LARGE_PLAN_THRESHOLD {
                let summary = crate::bot_search::read_plan_projection::<PlanSummaryDoc>(&path)
                    .ok()
                    .and_then(|doc| summarize_doc(&doc));
                cache.entries.insert(pid.to_owned(), (stamp, summary));
                continue;
            }
            if file.seek(SeekFrom::Start(0)).is_err() {
                continue;
            }
            raw_buf.clear();
            if file.read_to_end(&mut raw_buf).is_err() {
                continue;
            }
            if !contains_bytes(&raw_buf, DELEGATION_MARKER) {
                cache.entries.insert(pid.to_owned(), (stamp, None));
                continue;
            }
            let summary = serde_json::from_slice::<PlanSummaryDoc>(&raw_buf)
                .ok()
                .and_then(|doc| summarize_doc(&doc));
            cache.entries.insert(pid.to_owned(), (stamp, summary));
        }

        cache
            .index_rows
            .iter()
            .filter_map(|row| {
                let pid = row.plan_id.as_deref()?;
                cache
                    .entries
                    .get(pid)
                    .and_then(|(_, summary)| summary.clone())
            })
            .collect()
    }

    /// The projection cache is stamped by the catalog and plan directory.
    /// Canonical writes publish both by replacement. Direct command lookups
    /// continue through the supervisor's existing fresh reads.
    pub fn projected_delegated_summaries(&self) -> Arc<Vec<WorkSessionSummary>> {
        let mut all = self.projected_classic_summaries();
        let workers = self.worker_summaries();
        if !workers.is_empty() || all.iter().any(|s| s.matter_id.is_some()) {
            Arc::make_mut(&mut all).retain(|s| s.matter_id.is_none());
            Arc::make_mut(&mut all).extend(workers);
        }
        all
    }
    pub(super) fn projected_classic_summaries(&self) -> Arc<Vec<WorkSessionSummary>> {
        type CatalogEntry = (
            PathBuf,
            Arc<Mutex<Option<(String, Arc<Vec<WorkSessionSummary>>)>>>,
        );
        static CACHE: OnceLock<Mutex<VecDeque<CatalogEntry>>> = OnceLock::new();
        let cache = CACHE.get_or_init(Mutex::default);
        let slot = {
            let mut entries = cache.lock().unwrap_or_else(|e| e.into_inner());
            let entry = entries
                .iter()
                .position(|(p, _)| p == &self.goal_plans_dir)
                .and_then(|index| entries.remove(index))
                .unwrap_or_else(|| (self.goal_plans_dir.clone(), Arc::new(Mutex::new(None))));
            let slot = Arc::clone(&entry.1);
            entries.push_front(entry);
            entries.truncate(4);
            slot
        };
        let stamp = || {
            let directory = fs::symlink_metadata(&self.goal_plans_dir).ok()?;
            let index = fs::symlink_metadata(self.index_file()).ok()?;
            if !directory.is_dir() || !index.is_file() {
                return None;
            }
            Some(format!(
                "{}:{}",
                peer_store::file_stat_token(&directory),
                format_args!(
                    "{:?}",
                    peer_store::SourceRevision::read(&self.index_file()).ok()?
                )
            ))
        };
        let mut slot = slot.lock().unwrap_or_else(|e| e.into_inner());
        let before = stamp();
        if let Some((version, summaries)) = slot.as_ref()
            && before.as_ref() == Some(version)
        {
            return Arc::clone(summaries);
        }
        let summaries = Arc::new(self.classic_summaries());
        if let Some(before) = before.filter(|v| stamp().as_ref() == Some(v))
            && summaries.len() <= 4096
        {
            *slot = Some((before, Arc::clone(&summaries)));
        }
        summaries
    }

    pub(crate) fn read_projection_plan(&self, plan_id: &str) -> Result<Arc<Value>, ProjectError> {
        self.read_cached_plan(plan_id, false)
    }

    pub(super) fn read_cached_plan(
        &self,
        plan_id: &str,
        lifecycle_only: bool,
    ) -> Result<Arc<Value>, ProjectError> {
        if plan_id.starts_with("plan-matter-") {
            return checkpoint::worker_projection(&self.data_home, plan_id).map(Arc::new);
        }
        type PlanEntry = (PathBuf, String, bool, u64, Arc<Value>);
        static CACHE: OnceLock<Mutex<VecDeque<PlanEntry>>> = OnceLock::new();
        let cache = CACHE.get_or_init(Mutex::default);
        let path = self.plan_file(plan_id);
        let meta = fs::symlink_metadata(&path).map_err(|_| ProjectError::code("NOT_FOUND"))?;
        if !lifecycle_only && (!meta.is_file() || meta.len() > LARGE_PLAN_THRESHOLD) {
            return self.read_plan(plan_id).map(Arc::new);
        }
        let stamp = peer_store::file_stat_token(&meta);
        {
            let mut entries = cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(index) = entries.iter().position(|(p, v, lifecycle, _, _)| {
                p == &path && v == &stamp && *lifecycle == lifecycle_only
            }) {
                let entry = entries.remove(index).expect("cached plan position");
                let value = Arc::clone(&entry.4);
                entries.push_front(entry);
                return Ok(value);
            }
        }
        let value = if lifecycle_only {
            let plan = crate::bot_search::read_plan_projection::<MaintenancePlanProjection>(&path)
                .map_err(|_| ProjectError::code("GOAL_SOURCE_INVALID"))?;
            serde_json::to_value(plan).map_err(|_| ProjectError::code("GOAL_SOURCE_INVALID"))?
        } else {
            self.read_plan(plan_id)?
        };
        if !value["delegationOrigin"]["matterId"].is_null() {
            return Err(ProjectError::code("UPGRADE_REQUIRED"));
        }
        let cache_bytes = if lifecycle_only {
            // A legacy plan can also have large tasks or runner fields.
            serde_json::to_vec(&value).map_or(u64::MAX, |bytes| bytes.len() as u64)
        } else {
            meta.len()
        };
        let value = Arc::new(value);
        if cache_bytes <= LARGE_PLAN_THRESHOLD
            && fs::symlink_metadata(&path)
                .ok()
                .is_some_and(|after| peer_store::file_stat_token(&after) == stamp)
        {
            let mut entries = cache.lock().unwrap_or_else(|e| e.into_inner());
            entries.retain(|(p, _, lifecycle, _, _)| p != &path || *lifecycle != lifecycle_only);
            entries.push_front((path, stamp, lifecycle_only, cache_bytes, Arc::clone(&value)));
            let mut bytes = 0u64;
            let keep = entries
                .iter()
                .take(2048)
                .take_while(|(_, _, _, size, _)| {
                    bytes += size;
                    bytes <= 12 * 1024 * 1024
                })
                .count();
            entries.truncate(keep);
        }
        Ok(value)
    }

    pub(super) fn read_settled_plan_projection(
        &self,
        summary: &WorkSessionSummary,
    ) -> Option<Arc<Value>> {
        let path = self.plan_file(&summary.plan_id);
        if summary.status != "accepted"
            || fs::symlink_metadata(&path).ok()?.len() <= LARGE_PLAN_THRESHOLD
        {
            return None;
        }
        let plan = self.read_cached_plan(&summary.plan_id, true).ok()?;
        let accepted = plan["resultAcceptance"]["acceptedAt"].as_str()?.trim();
        // Manual completion cards still need the full verification source.
        if accepted.is_empty()
            || plan["runner"]["blockedReason"] == "manual_dod_confirmation_required"
        {
            return None;
        }
        Some(plan)
    }

    pub fn list_workspace_plans(&self, workspace_id: &str) -> Vec<Value> {
        self.list_sessions(workspace_id)
            .into_iter()
            .filter_map(|s| self.read_plan(&s.plan_id).ok())
            .collect()
    }

    pub fn has_queued_worker(&self, workspace: &str) -> bool {
        if self
            .projected_classic_summaries()
            .iter()
            .any(|s| s.workspace_id == workspace && (s.status == "queued" || s.phase == "queued"))
        {
            return true;
        }
        let store = checkpoint::worker_store(&self.data_home);
        // Coalesce the pump and promotion probes, never a grant or a positive
        // scheduling decision. Any database, WAL or registration change invalidates it.
        let stamp = || {
            let profile = fs::symlink_metadata(self.profiles.profile_file(workspace)).ok()?;
            Some(format!(
                "{}:{}",
                store.observation_stamp()?,
                peer_store::file_stat_token(&profile)
            ))
        };
        let before = stamp();
        if let Some(key) = before.as_ref()
            && self.empty_queues.lock().is_ok_and(|entries| {
                entries.get(workspace).is_some_and(|(stamp, at)| {
                    stamp == key && at.elapsed() < std::time::Duration::from_millis(500)
                })
            })
        {
            return false;
        }
        if store.has_queued_worker(workspace).unwrap_or(true) {
            return true;
        }
        if let Some(key) = before
            && stamp().as_ref() == Some(&key)
            && let Ok(mut entries) = self.empty_queues.lock()
        {
            if entries.len() >= 512 {
                entries.clear()
            }
            entries.insert(workspace.into(), (key, std::time::Instant::now()));
        }
        false
    }

    pub fn workspace_presence_sessions(&self, workspace: &str) -> Vec<WorkSessionSummary> {
        let mut rows: Vec<_> = self
            .projected_classic_summaries()
            .iter()
            .filter(|s| s.workspace_id == workspace && s.matter_id.is_none())
            .cloned()
            .collect();
        rows.extend(
            checkpoint::worker_store(&self.data_home)
                .worker_presence(workspace)
                .unwrap_or_default()
                .into_iter()
                .map(|row| {
                    let phase = match row.state.as_deref() {
                        Some("settled") if row.outcome.as_deref() == Some("completed") => {
                            "completed"
                        }
                        Some("settled") => row.outcome.as_deref().unwrap_or("cancelled"),
                        Some("effect_unknown") => "awaiting_outcome",
                        Some(_) => row.phase.as_deref().unwrap_or("queued"),
                        None => &row.preparation,
                    };
                    let plan_status = match phase {
                        "blocked" | "awaiting_outcome" => "paused",
                        "approved" | "queued" => "accepted",
                        "running" => "executing",
                        "result_ready" | "accepted" => "completed",
                        p => p,
                    };
                    let runner =
                        if matches!(row.state.as_deref(), Some("settled" | "effect_unknown")) {
                            Some(plan_status)
                        } else {
                            row.runner.as_deref()
                        };
                    let accepted = row.accepted_at.is_some();
                    let phase = if accepted { "accepted" } else { phase };
                    let status = derive_status_fields(
                        plan_status,
                        accepted,
                        row.superseded,
                        Some(phase),
                        row.agent_wait,
                        None,
                        None,
                        runner,
                        row.reason.as_deref(),
                        row.waiting,
                    );
                    WorkSessionSummary {
                        phase: normalize_summary_phase(&status, Some(phase)),
                        status,
                        accepted,
                        result_accepted_at: row.accepted_at,
                        workspace_id: workspace.into(),
                        plan_id: row.plan,
                        session_id: row.session,
                        follow_up_epoch: Some(row.epoch),
                        matter_id: Some(row.matter),
                        ..Default::default()
                    }
                }),
        );
        rows
    }

    pub(crate) fn classic_workspace_plans_matching(
        &self,
        workspace_id: &str,
        matches: impl Fn(&Value) -> bool,
    ) -> Vec<Value> {
        // Parent coordination has its own classic journal. Matter-bound
        // checkpoints are recovered by the kernel, never by this protocol.
        let mut summaries = self.classic_summaries();
        summaries.retain(|s| s.workspace_id == workspace_id && s.matter_id.is_none());
        summaries.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        summaries
            .into_iter()
            .filter(|summary| {
                self.read_settled_plan_projection(summary)
                    .is_none_or(|plan| matches(&plan))
            })
            .filter_map(|summary| self.read_plan(&summary.plan_id).ok())
            .filter(&matches)
            .collect()
    }

    pub(crate) fn workspace_matter_plans(&self, workspace_id: &str) -> Vec<Value> {
        self.projected_delegated_summaries()
            .iter()
            .filter(|summary| summary.workspace_id == workspace_id && summary.matter_id.is_some())
            .filter_map(|summary| {
                self.read_projection_plan(&summary.plan_id)
                    .ok()
                    .map(|p| (*p).clone())
            })
            .filter(|plan| {
                plan["delegationOrigin"]["workspaceId"] == workspace_id
                    && plan["delegationOrigin"]["matterId"].is_string()
            })
            .collect()
    }

    pub(crate) fn workspace_maintenance_plans(&self, workspace_id: &str) -> Vec<Value> {
        self.list_sessions(workspace_id)
            .into_iter()
            .filter_map(|summary| {
                if summary.matter_id.is_some() {
                    return self.read_plan(&summary.plan_id).ok();
                }
                let large = fs::symlink_metadata(self.plan_file(&summary.plan_id))
                    .ok()?
                    .len()
                    > LARGE_PLAN_THRESHOLD;
                self.read_cached_plan(&summary.plan_id, large)
                    .ok()
                    .map(|plan| (*plan).clone())
            })
            .filter(|plan| plan["delegationOrigin"]["workspaceId"] == workspace_id)
            .collect()
    }

    pub(crate) fn list_delegated_plans(
        &self,
        all: &[WorkSessionSummary],
        workspace_id: Option<&str>,
    ) -> Vec<(WorkSessionSummary, Arc<Value>, bool)> {
        let mut items = Vec::new();
        for summary in all {
            if workspace_id.is_some_and(|ws| summary.workspace_id != ws) {
                continue;
            }
            if let Some(plan) = self.read_settled_plan_projection(summary) {
                items.push((summary.clone(), plan, true));
            } else if let Ok(plan) = self.read_projection_plan(&summary.plan_id) {
                items.push((summary.clone(), plan, false));
            }
        }
        items.sort_by(|a, b| b.0.updated_at.cmp(&a.0.updated_at));
        items
    }

    pub(crate) fn child_conversation_messages(&self, conversation_id: &str) -> Vec<Value> {
        if conversation_id.trim().is_empty() {
            return Vec::new();
        }
        crate::read_full_conversation_messages(&self.conversations, conversation_id)
            .unwrap_or_default()
    }

    pub(crate) fn indexed_child_messages(
        &self,
        index: Option<&peer_store::ConversationIndexSnapshot>,
        id: &str,
    ) -> Vec<Value> {
        let Some(index) = index else {
            return Vec::new();
        };
        self.conversations
            .read_indexed_full_messages(index, id)
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    pub(crate) fn conversation_index(&self) -> Option<Arc<peer_store::ConversationIndexSnapshot>> {
        self.conversations.read_index_snapshot().ok()
    }

    pub(crate) fn list_retained_unknowns(&self, plan: &Value) -> Vec<Value> {
        let Ok(rstore) = peer_store::ExecutionResourceStore::open_existing(&self.data_home) else {
            return Vec::new();
        };
        let Some(host_plan) = crate::host_resource_plan_from_plan(plan) else {
            return Vec::new();
        };
        rstore.retained_unknowns(&host_plan).unwrap_or_default()
    }

    pub fn list_all_bot_sessions(&self) -> HashMap<String, Vec<BotListSession>> {
        let summaries = self.projected_delegated_summaries();
        let mut parent_anchors = HashMap::new();
        let mut coord_cache = HashMap::new();
        let dependencies = SessionDependencies::new(&summaries);
        let mut grouped: HashMap<String, Vec<BotListSession>> = HashMap::new();
        for s in summaries.iter() {
            if s.workspace_id.is_empty() {
                continue;
            }
            let ws_id = s.workspace_id.clone();
            grouped
                .entry(ws_id)
                .or_default()
                .push(self.to_bot_list_session(
                    s.clone(),
                    &dependencies,
                    &mut parent_anchors,
                    &mut coord_cache,
                ));
        }
        for sessions in grouped.values_mut() {
            sessions.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        }
        grouped
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn summarize(&self, plan: &Value) -> WorkSessionSummary {
        let origin = &plan["delegationOrigin"];
        let anchor_message_ids = origin["anchorMessageIds"]
            .as_array()
            .filter(|a| !a.is_empty())
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_else(|| {
                origin["anchorMessageId"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(|s| vec![s.to_owned()])
                    .unwrap_or_default()
            });
        let status = derive_session_status(plan);
        let phase = normalize_summary_phase(&status, origin["phase"].as_str());
        let plan_conversation_id = plan["conversationId"].as_str().unwrap_or("");
        let session_id = origin["sessionId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(plan_conversation_id)
            .to_owned();
        let conversation_id = origin["workerConversationId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(plan_conversation_id)
            .to_owned();
        WorkSessionSummary {
            session_id,
            workspace_id: origin["workspaceId"].as_str().unwrap_or("").to_owned(),
            conversation_id,
            plan_id: plan["planId"].as_str().unwrap_or("").to_owned(),
            title: plan["title"].as_str().unwrap_or("").to_owned(),
            status,
            phase,
            read_only: origin["readOnly"] == true,
            priority: origin["priority"].as_str().unwrap_or("normal").to_owned(),
            updated_at: plan["updatedAt"].as_str().unwrap_or("").to_owned(),
            accepted: plan["resultAcceptance"]["acceptedAt"].as_str().is_some(),
            result_accepted_at: plan["resultAcceptance"]["acceptedAt"]
                .as_str()
                .map(str::to_owned),
            matter_id: origin["matterId"].as_str().map(str::to_owned),
            accepted_by: plan["resultAcceptance"]["acceptedBy"]
                .as_str()
                .map(str::to_owned),
            worktree_path: plan["deliveryBinding"]["worktreePath"]
                .as_str()
                .map(str::to_owned),
            approval_id: origin["planApprovalId"].as_str().map(str::to_owned),
            handoff_status: plan["deliveryHandoff"]["status"]
                .as_str()
                .map(str::to_owned),
            anchor_message_ids,
            follow_up_epoch: origin["followUpEpoch"].as_u64(),
        }
    }

    pub fn list_sessions(&self, workspace_id: &str) -> Vec<WorkSessionSummary> {
        // Recovery runs once per workspace. Projecting all workspaces here
        // would decode every historical checkpoint once per registered bot.
        let mut items = self.classic_summaries();
        items.retain(|s| s.workspace_id == workspace_id && s.matter_id.is_none());
        items.extend(
            checkpoint::worker_store(&self.data_home)
                .workspace_workers(workspace_id)
                .unwrap_or_default()
                .into_iter()
                .map(|row| self.summarize(&checkpoint::project(row))),
        );
        items.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        items
    }

    // Delivery eligibility is read from the same canonical Plan as the
    // summary, so startup does not rescan every Plan for each candidate.
    pub(crate) fn pending_result_sessions(
        &self,
        workspace_id: &str,
        conversation_id: &str,
    ) -> Vec<WorkSessionSummary> {
        self.projected_delegated_summaries()
            .iter()
            .filter(|summary| {
                summary.workspace_id == workspace_id && summary.status == "result_ready"
            })
            .filter_map(|summary| self.read_projection_plan(&summary.plan_id).ok())
            .filter(|plan| {
                plan["status"] == "completed"
                    && plan["delegationOrigin"]["matterId"].is_null()
                    && plan["delegationOrigin"]["cancellation"]["disposition"] != "user_withdrawn"
                    && !plan["delegationOrigin"]["supersededBy"].is_string()
                    && plan["delegationOrigin"]["parentConversationId"] == conversation_id
                    && derive_session_status(plan) == "result_ready"
                    && plan["updatedAt"]
                        .as_str()
                        .is_some_and(|revision| !revision.is_empty())
            })
            .map(|plan| self.summarize(&plan))
            .collect()
    }

    pub fn list_bot_sessions(&self, workspace_id: &str) -> Vec<BotListSession> {
        let all_summaries = self.projected_delegated_summaries();
        let mut parent_anchors = HashMap::new();
        let mut coord_cache = HashMap::new();
        let dependencies = SessionDependencies::new(&all_summaries);
        let mut items: Vec<BotListSession> = all_summaries
            .iter()
            .filter(|s| s.workspace_id == workspace_id)
            .cloned()
            .map(|s| {
                self.to_bot_list_session(s, &dependencies, &mut parent_anchors, &mut coord_cache)
            })
            .collect();
        items.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        items
    }
}
