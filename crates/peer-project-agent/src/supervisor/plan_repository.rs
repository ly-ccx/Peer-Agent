use super::*;

fn index_entry(plan: &Value) -> Value {
    json!({
        "planId": plan["planId"],
        "conversationId": plan["conversationId"],
        "title": plan["title"],
        "status": plan["status"],
        "createdAt": plan["createdAt"],
        "updatedAt": plan["updatedAt"],
    })
}

// Disposable observation. Only the plan owner's held locks exclude changes.
pub(super) struct StandaloneFollowup {
    pub(super) plan: Value,
    home: PathBuf,
    path: PathBuf,
    index_path: PathBuf,
    body: peer_store::SourceRevision,
    index: peer_store::SourceRevision,
}

impl StandaloneFollowup {
    pub(super) fn matches_receiver(&self, receiver: &super::worker_fence::PeerObservation) -> bool {
        let origin = &self.plan["delegationOrigin"];
        origin["workerConversationId"] == receiver.execution.conversation_id
            && origin["runtimeAdmission"] == receiver.admission
    }

    pub(super) fn matches_episode(
        &self,
        key: &peer_store::matter::worktree_fences::WorkerKey,
    ) -> bool {
        let origin = &self.plan["delegationOrigin"];
        key.follow_up_epoch == 0
            && key.run_id == key.session_id
            && origin["sessionId"] == key.session_id
            && origin["executionGeneration"] == key.generation
            && origin[if origin["continueWorkerConversation"] == true {
                "activeAttemptId"
            } else {
                "initialAttemptId"
            }] == key.attempt_id
    }
}

impl SessionSupervisor {
    pub(super) fn standalone_followup(
        &self,
        workspace: &str,
        session: &str,
        epoch: u64,
    ) -> Option<StandaloneFollowup> {
        if epoch != 0 || session.is_empty() || workspace.is_empty() {
            return None;
        }
        let goals = peer_store::GoalStore::new(&self.data_home);
        let index = peer_store::SourceRevision::read(&self.index_file()).ok()?;
        let rows = goals.index_entries().ok()?;
        let mut selected = rows.iter().filter(|row| row["conversationId"] == session);
        let row = selected.next()?;
        let id = row["planId"].as_str()?;
        if selected.next().is_some()
            || id.starts_with("plan-matter-")
            || rows.iter().filter(|r| r["planId"] == id).count() != 1
        {
            return None;
        }
        let plan = goals.read_plan_snapshot(id).ok()??;
        let origin = &plan["delegationOrigin"];
        if *row != index_entry(&plan)
            || origin["workspaceId"] != workspace
            || origin["sessionId"] != session
            || !origin["matterId"].is_null()
            || !plan["checkpointRun"].is_null()
            || origin.get("followUpEpoch").is_some_and(|e| e != epoch)
            || !origin["workerRuntimeSelection"]["origin"].is_object()
            || !origin["supersededBy"].is_null()
            || !origin["workerAdmissionClosed"].is_null()
            || !origin["cancellation"].is_null()
        {
            return None;
        }
        let body = peer_store::SourceRevision::read(&self.plan_file(id)).ok()?;
        Some(StandaloneFollowup {
            plan,
            body,
            index,
            home: self.data_home.clone(),
            path: self.plan_file(id),
            index_path: self.index_file(),
        })
    }

    /// The transition precedes the shared Goal writer lock. No Actor call,
    /// callbacks or writer waits here. A missing owner releases both on return.
    pub(super) fn try_hold_standalone(
        &self,
        original: &StandaloneFollowup,
    ) -> Option<impl Sized + '_> {
        let transition = self.transitions.try_lock().ok()?;
        let index = original.pin()?;
        Some((index, transition))
    }

    pub fn scheduler(&self) -> &ExecutionScheduler {
        &self.scheduler
    }

    pub(super) fn plan_file(&self, plan_id: &str) -> PathBuf {
        self.goal_plans_dir.join(format!("{plan_id}.json"))
    }

    pub(super) fn index_file(&self) -> PathBuf {
        self.goal_plans_dir.join("index.jsonl")
    }

    pub fn read_plan(&self, plan_id: &str) -> Result<Value, ProjectError> {
        Self::load_current_plan(&self.data_home, plan_id, &self.plan_file(plan_id))
    }

    pub(super) fn load_current_plan(
        home: &Path,
        plan_id: &str,
        path: &Path,
    ) -> Result<Value, ProjectError> {
        if plan_id.starts_with("plan-matter-") {
            return checkpoint::worker_projection(home, plan_id);
        }
        let raw = fs::read_to_string(path).map_err(|_| ProjectError::code("NOT_FOUND"))?;
        let plan: Value =
            serde_json::from_str(&raw).map_err(|_| ProjectError::code("GOAL_SOURCE_INVALID"))?;
        if !plan["delegationOrigin"]["matterId"].is_null() {
            return Err(ProjectError::code("UPGRADE_REQUIRED"));
        }
        Ok(plan)
    }

    pub fn save_plan_json(&self, plan: &Value) -> Result<(), ProjectError> {
        let _transition = self.transition_lock()?;
        self.write_plan(plan)
    }

    pub(super) fn write_plan(&self, plan: &Value) -> Result<(), ProjectError> {
        if plan["delegationOrigin"]["matterId"].is_string()
            || plan["planId"]
                .as_str()
                .is_some_and(|id| id.starts_with("plan-matter-"))
        {
            return self.write_checkpoint(plan);
        }
        let plan_id = plan["planId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?;
        fs::create_dir_all(&self.goal_plans_dir)
            .map_err(|e| ProjectError::new("IO_ERROR", e.to_string()))?;
        let index_path = self.index_file();
        let _lock = DirectoryLock::acquire(&index_path, LOCK_TIMEOUT, None)?;
        self.write_locked_plan(plan, plan_id, _lock)
    }
    pub(super) fn write_locked_plan(
        &self,
        plan: &Value,
        plan_id: &str,
        _lock: DirectoryLock,
    ) -> Result<(), ProjectError> {
        let index_path = self.index_file();
        // Preserve the plan publisher's I/O error contract and avoid changing
        // the plan body when the index cannot be published at this location.
        match fs::symlink_metadata(&index_path) {
            Ok(meta) if !meta.is_file() => {
                return Err(ProjectError::new(
                    "IO_ERROR",
                    format!(
                        "cannot rename to {}: expected a regular file",
                        index_path.display()
                    ),
                ));
            }
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err(ProjectError::new(
                    "IO_ERROR",
                    format!("inspect {}: {error}", index_path.display()),
                ));
            }
            _ => {}
        }
        let mut timed_plan;
        let plan = if plan["delegationOrigin"].is_object() {
            let previous = self.read_plan(plan_id).unwrap_or(Value::Null);
            let times = session_execution_times(plan, &previous, &now_iso());
            let has_times = times.as_object().is_some_and(|fields| !fields.is_empty());
            let erased = &previous["delegationOrigin"]["coordinationErasureGeneration"];
            if has_times || erased.is_string() {
                timed_plan = plan.clone();
                if has_times {
                    timed_plan["sessionExecution"] = times;
                }
                if erased.is_string() {
                    let origin = &mut timed_plan["delegationOrigin"];
                    if !origin["coordinationErasureGeneration"].is_string() {
                        origin["coordinationErasureGeneration"] = erased.clone();
                    }
                    if origin["agentWaitQuestion"].is_string() {
                        origin["agentWaitQuestion"] =
                            json!(peer_runtime::parent_coordination::erasure::ERASED_BODY);
                    }
                }
                &timed_plan
            } else {
                plan
            }
        } else {
            plan
        };
        let body = serde_json::to_string_pretty(plan)
            .map_err(|e| ProjectError::new("SERIALIZE_ERROR", e.to_string()))?;
        atomic_write(&self.plan_file(plan_id), format!("{body}\n").as_bytes())?;

        #[cfg(test)]
        if super::peer_opening::CUT.get() == super::peer_opening::Cut::PartialPlan {
            return Err(super::standalone::lost());
        }
        let index_row = index_entry(plan);
        peer_store::GoalStore::new(&self.data_home).publish_index_entry(&index_row, &_lock)?;
        if let Ok(mut cache) = self.plan_cache.lock() {
            cache.index_stamp = None;
            cache.entries.remove(plan_id);
        }
        Ok(())
    }
}

impl StandaloneFollowup {
    pub(super) fn pin(&self) -> Option<DirectoryLock> {
        let path = self.index_path.clone();
        let index = DirectoryLock::acquire(&path, Duration::ZERO, None).ok()?;
        let id = self.plan["planId"].as_str()?;
        if self.index.is_missing()
            || self.body.is_missing()
            || peer_store::SourceRevision::read(&path).ok()? != self.index
            || peer_store::SourceRevision::read(&self.path).ok()? != self.body
            || peer_store::GoalStore::new(&self.home)
                .read_plan_snapshot(id)
                .ok()??
                != self.plan
        {
            return None;
        }
        index.check_owned().ok()?;
        Some(index)
    }
}
