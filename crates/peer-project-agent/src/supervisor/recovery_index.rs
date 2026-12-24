use super::*;

impl SessionSupervisor {
    pub fn find_plan_by_session(&self, workspace_id: &str, session_id: &str) -> Option<Value> {
        self.list_sessions(workspace_id)
            .into_iter()
            .filter_map(|summary| self.read_plan(&summary.plan_id).ok())
            .find(|plan| {
                Self::matches_session(
                    session_id,
                    [
                        plan["delegationOrigin"]["sessionId"].as_str(),
                        plan["delegationOrigin"]["workerConversationId"].as_str(),
                        plan["conversationId"].as_str(),
                        plan["planId"].as_str(),
                    ],
                )
            })
    }

    fn matches_session(session_id: &str, ids: [Option<&str>; 4]) -> bool {
        ids.contains(&Some(session_id))
    }

    pub(super) fn find_plan_for_recovery(
        &self,
        workspace_id: &str,
        session_id: &str,
    ) -> Result<Option<Value>, ProjectError> {
        if let Some(plan) = self.find_plan_by_session(workspace_id, session_id)
            && plan["delegationOrigin"]["workspaceId"] == workspace_id
        {
            PlanSummaryDoc::deserialize(&plan)
                .map_err(|error| ProjectError::new("GOAL_SOURCE_INVALID", error.to_string()))?;
            return Ok(Some(plan));
        }
        // The list projection skips unreadable plans and depends on a derived index.
        // Only the plan files themselves can establish that a historical child is gone.
        let entries = match fs::read_dir(&self.goal_plans_dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(ProjectError::new("IO_ERROR", error.to_string())),
        };
        let mut source_error = None;
        for entry in entries {
            let entry = entry.map_err(|error| ProjectError::new("IO_ERROR", error.to_string()))?;
            let path = entry.path();
            if path.extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            match Self::read_recovery_plan_candidate(&path, workspace_id, session_id) {
                Ok(Some(plan)) => return Ok(Some(plan)),
                Ok(None) => {}
                Err(error) => {
                    source_error.get_or_insert(error);
                }
            }
        }
        // An unreadable source may be the missing child's plan, even if its filename
        // differs from the session ID.
        source_error.map_or(Ok(None), Err)
    }

    fn read_recovery_plan_candidate(
        path: &Path,
        workspace_id: &str,
        session_id: &str,
    ) -> Result<Option<Value>, ProjectError> {
        let io_error =
            |error| ProjectError::new("IO_ERROR", format!("read {}: {error}", path.display()));
        let invalid = || ProjectError::new("GOAL_SOURCE_INVALID", path.display().to_string());
        let raw = match (|| {
            if !fs::symlink_metadata(path)?.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "not a plan file",
                ));
            }
            fs::read_to_string(path)
        })() {
            Ok(raw) => raw,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_error(error)),
        };
        let summary: PlanSummaryDoc = serde_json::from_str(&raw).map_err(|_| invalid())?;
        if summary
            .plan_id
            .as_deref()
            .is_none_or(|id| path.file_stem().is_none_or(|stem| stem != id))
        {
            return Err(invalid());
        }
        let Some(origin) = summary.delegation_origin else {
            return Ok(None);
        };
        if origin.workspace_id.as_deref() != Some(workspace_id)
            || !Self::matches_session(
                session_id,
                [
                    origin.session_id.as_deref(),
                    origin.worker_conversation_id.as_deref(),
                    summary.conversation_id.as_deref(),
                    summary.plan_id.as_deref(),
                ],
            )
        {
            return Ok(None);
        }
        serde_json::from_str(&raw).map(Some).map_err(|_| invalid())
    }

    pub(super) fn emit_event(
        &self,
        workspace_id: &str,
        kind: &str,
        session_id: &str,
        payload: Value,
    ) {
        let at = now_iso();
        let event_id = format!("sup-{kind}-{session_id}-{}", uuid::Uuid::new_v4());
        let _ = self.inbox.append(
            workspace_id,
            &[json!({
                "eventId": event_id,
                "kind": kind,
                "workspaceId": workspace_id,
                "sessionId": session_id,
                "at": at,
                "payload": payload,
            })],
        );
    }

    /// Persist the terminal transition and its replayable inbox event together.
    /// Callers hold the transition lock until both writes have been attempted.
    pub(super) fn persist_terminal_transition(
        &self,
        plan: &mut Value,
        initiated_by: &str,
    ) -> Result<(), ProjectError> {
        if let Some(session_id) = plan["delegationOrigin"]["sessionId"].as_str() {
            self.release_path_lease(session_id);
        }
        if plan["delegationOrigin"]["matterId"].is_string() {
            return self.persist_matter_terminal(plan, None);
        }
        let origin = &plan["delegationOrigin"];
        let workspace = origin["workspaceId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?
            .to_owned();
        let session = origin["sessionId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?
            .to_owned();
        let epoch = origin["followUpEpoch"].as_u64().unwrap_or(0);
        let status = plan["status"].as_str().unwrap_or_default();
        let revision = plan["updatedAt"].as_str().unwrap_or_default();
        let token = format!("{status}:e{epoch}:{revision}");
        let mut payload = json!({
            "planId": plan["planId"], "status": status, "followUpEpoch": epoch,
            "initiatedBy": initiated_by, "sameCauseCount": 0,
            "stopAutoRetry": origin["runtimeOutcome"] == "unknown",
        });
        if matches!(status, "failed" | "interrupted")
            && let Some(mut facts) = crate::watchdog::watch_facts_from_plan(plan)
        {
            let code = plan["failure"]["code"]
                .as_str()
                .or_else(|| plan["runner"]["interruption"]["reason"].as_str())
                .or_else(|| origin["error"].as_str())
                .unwrap_or("WORKER_FAILED");
            facts.interruption_code = code.to_owned();
            facts.interruption_reason = code.to_owned();
            if let Some(detail) = plan["failure"]["message"].as_str() {
                facts.last_error = detail.chars().take(500).collect();
            }
            let failure = crate::watchdog::describe_failure(&facts);
            let same = crate::watchdog::assess_same_cause(&facts, Some(&failure));
            payload["failureCode"] = json!(code);
            payload["failureSummary"] = json!(failure.summary);
            for key in ["deliveryReasonCode", "deliveryReportBytes"] {
                if let Some(value) = plan["failure"]["diagnostic"]
                    .get(key)
                    .filter(|v| !v.is_null())
                {
                    payload[key] = value.clone();
                }
            }
            payload["sameCauseCount"] = json!(same.count);
            payload["stopAutoRetry"] =
                json!(same.stop_auto_retry || code == "worker_runtime_aborted");
            let mut log = facts.failure_log;
            log.push(json!({
                "taskId": same.task_key, "cause": same.cause, "causeClass": same.cause_class,
                "followUpEpoch": epoch,
            }));
            let excess = log.len().saturating_sub(64);
            log.drain(..excess);
            plan["failureLog"] = json!(log);
        }
        let at = plan["updatedAt"].clone();
        let event_id = crate::watchdog::delegation_event_id(&session, "session_ended", &token);
        let event = json!({
            "eventId": event_id, "kind": "session_ended", "workspaceId": workspace,
            "sessionId": session, "at": at, "payload": payload,
        });
        plan["delegationOrigin"]["terminalEvent"] = event.clone();
        self.write_plan(plan)?;
        self.inbox.append(&workspace, &[event])?;
        Ok(())
    }
}
