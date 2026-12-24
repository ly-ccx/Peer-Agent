use super::*;

impl NativeProjectHost {
    /// Bind a local folder to a persistent project Bot (register workspace, create canonical
    /// `project_agent` conversation, create profile, ensure `bot-access.sqlite` exists).
    pub fn bind_workspace(
        &self,
        workspace_path: &Path,
        display_name: Option<&str>,
    ) -> Result<(ProjectRegistryEntry, BotProfile), ProjectError> {
        let path_str = workspace_path
            .to_str()
            .ok_or_else(|| ProjectError::code("INVALID_PATH"))?;
        self.registry.check_project_path(workspace_path)?;
        let lock = self.registry.lock()?;
        let entry = self.registry.register_locked(&lock, path_str, None, None)?;
        if let Some(existing) = self.profiles.read_strict(&entry.workspace_id)? {
            if !existing.is_active() {
                return Err(ProjectError::code("ARCHIVED"));
            }
            let existing = self.bind_logical_bot(existing)?;
            return Ok((entry, existing));
        }
        let default_name = workspace_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Project");
        let name = display_name.unwrap_or(default_name);
        let locator = uuid::Uuid::new_v4().to_string();
        let (profile, _) = self.profiles.create(&CreateBotProfile {
            workspace_id: &entry.workspace_id,
            display_name: name,
            managed: false,
            agent_conversation_id: &locator,
            avatar_salt: "",
        })?;
        let profile = self.bind_logical_bot(profile)?;
        // Ensure bot-access SQLite policy store is initialized for this data home.
        let _ = PolicyStore::new(&self.data_home);
        Ok((entry, profile))
    }

    fn renew_writer(&self, workspace: &str, now: i64) -> Result<(), ProjectError> {
        use peer_store::matter::{
            MATTER_DATABASE,
            v10::{Error as V10Error, MatterKernelV10, WorkspaceMode},
        };
        if !self.data_home.join(MATTER_DATABASE).exists() {
            return Ok(());
        }
        let unavailable =
            |error: V10Error| ProjectError::new("MATTER_STORE_UNAVAILABLE", format!("{error:?}"));
        let mut k = MatterKernelV10::open_live(&self.data_home).map_err(unavailable)?;
        for attempt in 0..2 {
            let Some(state) = k.workspace_writer_state(workspace).map_err(unavailable)? else {
                return Ok(());
            };
            if state.mode == WorkspaceMode::Paused {
                return Ok(());
            }
            if state.lease_until > now && state.owner != self.host_id() {
                return Err(ProjectError::code("LEASE_REQUIRED"));
            }
            match k.acquire_or_renew_workspace_lease(
                workspace,
                self.host_id(),
                Some(state.generation),
                now,
                15000,
            ) {
                Ok(_) => return Ok(()),
                Err(V10Error::Fenced) if attempt == 0 => continue,
                Err(V10Error::Fenced) => return Err(ProjectError::code("LEASE_REQUIRED")),
                Err(error) => return Err(unavailable(error)),
            }
        }
        Ok(())
    }

    /// Renewal for an already running attempt must never acquire a new host generation.
    pub(crate) fn heartbeat_logical_input(&self, w: &str, epoch: &str) -> Result<(), ProjectError> {
        let now = chrono::Utc::now().timestamp_millis();
        if !self.holds_lease_generation(w, epoch)
            || !self.coordination.heartbeat(w, now)?
            || !self.holds_lease_generation(w, epoch)
        {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        self.renew_writer(w, now)
    }

    /// Fast path for already-owned, quiescent workspaces. Never admits new work.
    pub fn heartbeat_idle_batch(
        &self,
        profiles: &[&BotProfile],
        slot: &mut Option<peer_store::matter::v10::WorkspaceHeartbeat>,
    ) -> std::collections::BTreeMap<String, HostLeaseRecord> {
        let mut leases = std::collections::BTreeMap::new();
        let now = chrono::Utc::now().timestamp_millis();
        let mut candidates = Vec::new();
        for profile in profiles {
            let workspace = profile.workspace_id.as_str();
            let Some(bot) = profile.registration_id.as_deref() else {
                continue;
            };
            // Worker work is checked in the SQLite transaction. Classic sessions
            // and the coordination lease live outside that snapshot.
            if profile.is_active()
                && !self
                    .supervisor
                    .has_classic_session(workspace, |s| s.status == "queued")
                && !self.has_delivery_work(workspace, now)
                && let Ok(Some(record)) = self.coordination.heartbeat_record(workspace, now, true)
            {
                leases.insert(workspace.to_owned(), record);
                candidates.push((workspace, bot));
            }
        }
        if candidates.is_empty() {
            return Default::default();
        }
        if slot.is_none() {
            *slot = peer_store::matter::v10::WorkspaceHeartbeat::open(&self.data_home).ok();
        }
        let Some(heartbeat) = slot else {
            return Default::default();
        };
        let Ok(mut renewed) =
            heartbeat.renew_quiet_host_batch(&self.data_home, &candidates, self.host_id(), now)
        else {
            *slot = None;
            return Default::default();
        };
        if let Some(bus) = self.supervisor.scheduler().existing_bus() {
            renewed.retain(|workspace| {
                self.lease_epoch(workspace)
                    .is_some_and(|epoch| bus.heartbeat_holder(workspace, &epoch).is_ok())
            });
        }
        leases.retain(|w, _| renewed.contains(w));
        leases
    }

    /// Acquire or heartbeat the per-workspace host lease (`host.lease`).
    pub fn ensure_lease(&self, workspace_id: &str) -> Result<LeaseStatus, ProjectError> {
        let archived = || {
            self.profiles
                .read(workspace_id)
                .is_some_and(|profile| !profile.is_active())
        };
        if archived() {
            return Err(ProjectError::code("ARCHIVED"));
        }
        let now_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        if self.coordination.heartbeat(workspace_id, now_ms)? {
            self.renew_writer(workspace_id, now_ms)?;
            if let Some(bus) = self.supervisor.scheduler().existing_bus()
                && let Some(epoch) = self.lease_epoch(workspace_id)
            {
                bus.heartbeat_holder(workspace_id, &epoch)?;
            }
            return Ok(LeaseStatus::Acquired { took_over: false });
        }
        // A recovery receipt belongs to the lease generation that ran it.
        self.recovery.drop_workspace(workspace_id);
        match self
            .leases
            .acquire(workspace_id, &self.host_identity, now_ms)?
        {
            AcquireLease::Acquired { token, took_over } => {
                // Reconstruct the on-disk generation before admitting work under this lease.
                self.memory_policy(workspace_id);
                self.coordination.insert_lease(workspace_id, token);
                if archived() {
                    self.release_lease(workspace_id)?;
                    return Err(ProjectError::code("ARCHIVED"));
                }
                if let Err(error) = self.renew_writer(workspace_id, now_ms) {
                    self.release_lease(workspace_id)?;
                    return Err(error);
                }
                Ok(LeaseStatus::Acquired { took_over })
            }
            AcquireLease::Held(record) => Ok(LeaseStatus::HeldByOther(record)),
        }
    }

    pub fn holds_lease(&self, workspace_id: &str) -> bool {
        self.coordination.holds(workspace_id)
    }

    pub fn holds_lease_generation(&self, workspace_id: &str, epoch: &str) -> bool {
        self.coordination.holds_generation(workspace_id, epoch)
    }

    pub(super) fn conversation_busy(&self, conversation: &str) -> bool {
        self.active_conversations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(conversation)
    }

    pub(super) fn workspace_busy(&self, workspace: &str) -> bool {
        self.active_conversations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .any(|owner| owner == workspace)
    }

    pub(crate) fn admit_conversation<'a>(
        &'a self,
        workspace: &str,
        conversation: &'a str,
        process_scope: Option<&str>,
    ) -> Result<Option<ConversationAdmission<'a>>, ProjectError> {
        let mut active = self
            .active_conversations
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let std::collections::hash_map::Entry::Vacant(entry) =
            active.entry(conversation.to_owned())
        else {
            return Ok(None);
        };
        // Desktop and TUI use separate in-memory maps. Direct threads also
        // hold a recoverable process fence shared by execution and handoff.
        let process_lock = if let Some(lock_id) = process_scope {
            if !crate::is_valid_workspace_id(lock_id) {
                return Err(ProjectError::code("INVALID_WORKSPACE"));
            }
            let path = self
                .data_home
                .join("conversations")
                .join(format!("{lock_id}.bot-turn"));
            fs::create_dir_all(self.data_home.join("conversations"))
                .map_err(|_| ProjectError::code("STORE_LOCK_UNAVAILABLE"))?;
            match DirectoryLock::acquire_recoverable(&path, Duration::ZERO, None) {
                Ok(lock) => Some(lock),
                Err(StoreError::LockBusy) => return Ok(None),
                Err(error) => return Err(error.into()),
            }
        } else {
            None
        };
        entry.insert(workspace.to_owned());
        Ok(Some(ConversationAdmission {
            active: &self.active_conversations,
            conversation,
            process_lock,
        }))
    }

    pub fn new_conversation(&self, workspace: &str) -> Result<ContextBoundaryCommit, ProjectError> {
        let profile = self
            .profiles
            .read(workspace)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        if !profile.is_global() {
            return Err(ProjectError::code("GLOBAL_BOT_REQUIRED"));
        }
        let mut fg = foreground::Foreground::open(self, &profile)?;
        let logical = fg.logical.clone();
        let conversation = logical.as_str();
        let admission = self
            .admit_conversation(workspace, conversation, Some(workspace))?
            .ok_or_else(|| ProjectError::code("BOT_TURN_IN_FLIGHT"))?;
        {
            if self
                .approvals
                .list(Some(workspace), None)?
                .iter()
                .any(|approval| {
                    approval["conversationId"] == conversation
                        && approval["state"] == "open"
                        && ApprovalStore::is_project_turn(approval)
                })
            {
                return Err(ProjectError::code("BOT_TURN_IN_FLIGHT"));
            }
            if let Some(lock) = &admission.process_lock {
                lock.check_owned()?;
            }
            let changed = fg.head.next_seq > fg.head.first_seq;
            let head = if changed {
                let key = format!("reset:{}:{}", fg.logical, fg.head.revision);
                let head = fg.rotate(self, workspace, &key, &key, None).map_err(|e| {
                    if e.code == "HANDOFF_SOURCE_CHANGED" {
                        ProjectError::code("BOT_TURN_IN_FLIGHT")
                    } else {
                        e
                    }
                })?;
                // Ordinary resets can run before the host loop starts.
                let fence = fg.fence(self, workspace)?;
                while let Some(id) = fg
                    .kernel
                    .commit_next_timeline_item(fence, conversation)
                    .map_err(foreground::error)?
                {
                    if Some(&id) == head.boundary_id.as_ref() {
                        break;
                    }
                }
                head
            } else {
                fg.head
            };
            Ok(ContextBoundaryCommit {
                boundary_id: head.boundary_id,
                created: changed,
                revision: head.revision as u64,
                timestamp: head
                    .created_at
                    .and_then(|ms| {
                        time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000)
                            .ok()
                    })
                    .and_then(crate::format_iso),
            })
        }
    }

    pub fn has_pending_work(&self, workspace_id: &str) -> bool {
        self.has_runnable_input(workspace_id).unwrap_or(true)
            || self.supervisor.has_queued_worker(workspace_id)
            || self.inbox.has_pending(workspace_id)
            || MatterService::new(&self.data_home).has_work(workspace_id)
            || self
                .supervisor
                .has_due_coordination_wakes(workspace_id, parse_iso_ms(&now_iso()).unwrap_or(0))
            || self.has_due_delivery(workspace_id, parse_iso_ms(&now_iso()).unwrap_or(0))
    }

    /// Pending work that must run on the serialized foreground workspace pump
    /// (excluding independent `matter_id` candidate review wakes handled concurrently).
    pub fn has_pending_foreground_work(&self, workspace_id: &str) -> bool {
        let now_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        self.supervisor.has_queued_worker(workspace_id)
            || self.has_delivery_work(workspace_id, now_ms)
            || MatterService::new(&self.data_home).has_work_at(workspace_id, now_ms)
    }

    fn has_delivery_work(&self, workspace_id: &str, now_ms: i64) -> bool {
        self.inbox.has_pending(workspace_id)
            || self
                .supervisor
                .has_due_coordination_wakes(workspace_id, now_ms)
            || self.has_due_delivery(workspace_id, now_ms)
    }

    pub fn active_lease(
        &self,
        workspace_id: &str,
    ) -> Result<Option<HostLeaseRecord>, ProjectError> {
        let now_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        Ok(self.leases.inspect(workspace_id)?.filter(|record| {
            parse_iso_ms(&record.heartbeat_at).is_some_and(|heartbeat| {
                now_ms.saturating_sub(heartbeat) < peer_store::HOST_LEASE_STALE_MS
            })
        }))
    }

    /// Read-only inspection of an existing active lease holder.
    pub fn leases_status_readonly(&self, workspace_id: &str) -> Option<String> {
        self.active_lease(workspace_id)
            .ok()
            .flatten()
            .map(|record| record.host_id)
    }

    pub fn release_lease(&self, workspace_id: &str) -> Result<(), ProjectError> {
        self.supervisor.cancel_workspace_verifications(workspace_id);
        self.recovery.drop_workspace(workspace_id);
        self.watch_publisher.forget(workspace_id);
        self.coordination.release_with(workspace_id, |lease| {
            use peer_store::matter::{MATTER_DATABASE, v10::MatterKernelV10};
            if self.data_home.join(MATTER_DATABASE).is_file() {
                MatterKernelV10::open_live(&self.data_home)
                    .and_then(|mut k| k.release_workspace_writer(lease))
                    .map_err(|_| ProjectError::code("MATTER_STORE_UNAVAILABLE"))?;
            }
            Ok(())
        })
    }

    pub fn release_all_leases(&self) {
        if let Ok(entries) = self.registry.list() {
            for entry in entries {
                self.recovery.drop_workspace(&entry.workspace_id);
                self.watch_publisher.forget(&entry.workspace_id);
            }
        }
        for workspace in self.coordination.owned_workspaces() {
            let _ = self.release_lease(&workspace);
        }
    }

    /// Write `host.yield` targeting the active lease holder (`true` if a holder existed,
    /// `false` if no active holder exists so the caller may acquire directly).
    pub fn request_takeover(&self, workspace_id: &str) -> Result<bool, ProjectError> {
        let now_ms = parse_iso_ms(&now_iso()).unwrap_or(0);
        let written = self
            .leases
            .request_takeover(workspace_id, &self.host_identity, now_ms)?;
        Ok(written)
    }

    /// Check whether another host has written `host.yield` targeting this host's held lease.
    pub fn takeover_requested(&self, workspace_id: &str) -> bool {
        self.coordination.takeover_requested(workspace_id)
    }
}
