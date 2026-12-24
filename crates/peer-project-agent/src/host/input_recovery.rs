use super::*;

impl NativeProjectHost {
    /// Submit a user input with full question-state idempotency and closed-question rejection.
    pub fn submit_user_input_full(
        &self,
        req: &SubmitInputRequest<'_>,
    ) -> Result<ProjectInput, ProjectError> {
        self.submit_user_input_with_runtime(req, None)
    }

    pub fn submit_user_input_with_runtime(
        &self,
        req: &SubmitInputRequest<'_>,
        binding: Option<&peer_protocol::runtime_harness::RuntimeBinding>,
    ) -> Result<ProjectInput, ProjectError> {
        self.submit_scoped_input(req, None, binding, false)
    }

    pub fn submit_conversation_input(
        &self,
        req: &SubmitInputRequest<'_>,
        conversation: Option<&str>,
        binding: Option<&peer_protocol::runtime_harness::RuntimeBinding>,
    ) -> Result<ProjectInput, ProjectError> {
        self.submit_scoped_input(req, conversation, binding, true)
    }

    fn submit_scoped_input(
        &self,
        req: &SubmitInputRequest<'_>,
        conversation: Option<&str>,
        binding: Option<&peer_protocol::runtime_harness::RuntimeBinding>,
        probe_external: bool,
    ) -> Result<ProjectInput, ProjectError> {
        self.submit_locked_conversation_input(req, conversation, binding, probe_external)
    }

    #[cfg(test)]
    pub(crate) fn assert_no_physical_task(
        &self,
        workspace: &str,
        id: &str,
    ) -> Result<(), ProjectError> {
        MatterService::new(&self.data_home)
            .safe_item(workspace, id)
            .map_err(|_| ProjectError::code("MATTER_NOT_AVAILABLE"))?;
        assert!(
            !self
                .data_home
                .join("conversations")
                .join(format!("{id}.jsonl"))
                .exists()
        );
        if self.data_home.join("conversations/index.jsonl").exists() {
            assert!(self.conversations.read_metadata(id)?.metadata.is_none());
        }
        Ok(())
    }

    pub fn act_handoff_card(&self, request: &crate::acceptance::HandoffCardRequest) -> Value {
        let ws = &request.workspace_id;
        let reject =
            |reason| json!({"ok":false,"handled":false,"status":"rejected","reason":reason});
        let Some(epoch) = self.lease_epoch(ws) else {
            return reject("LEASE_REQUIRED");
        };
        if self
            .profiles
            .read(ws)
            .filter(BotProfile::is_active)
            .is_none()
        {
            return reject("BOT_NOT_BOUND");
        }
        match self
            .supervisor
            .act_handoff_card(request, || self.holds_lease_generation(ws, &epoch))
        {
            Ok(receipt) => receipt,
            Err(err) => {
                let mut rejected = reject(err.code);
                if !err.detail.is_empty() && err.detail != err.code {
                    rejected["detail"] = json!(err.detail);
                }
                rejected
            }
        }
    }

    /// Explicit human confirmation of a `manual_dod_confirmation_required` completion review gate.
    pub fn confirm_completion_review(
        &self,
        workspace_id: &str,
        session_id: &str,
        review_token: &str,
    ) -> Result<Value, ProjectError> {
        let _ = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("BOT_NOT_BOUND"))?;
        self.require_held_or_acquire_lease(workspace_id)?;
        let token = review_token.trim();
        if token.is_empty() {
            return Ok(json!({ "ok": false, "error": "invalid_review" }));
        }
        let mut plan = self
            .supervisor
            .find_plan_by_session(workspace_id, session_id)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let plan_id = plan["planId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?
            .to_owned();
        let child_conv_id = plan["delegationOrigin"]["workerConversationId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| plan["conversationId"].as_str())
            .unwrap_or(session_id);
        let child_msgs = self.supervisor.child_conversation_messages(child_conv_id);
        let report = build_session_report(
            &plan,
            session_id,
            plan["status"].as_str().unwrap_or(""),
            &child_msgs,
        );
        let review = project_completion_review_for_plan(&plan, &report);
        let confirmation_id = format!("completion-review:{token}");
        let previous = plan["manualConfirmations"].as_array().and_then(|arr| {
            arr.iter()
                .find(|row| row["confirmationId"].as_str() == Some(&confirmation_id))
                .cloned()
        });
        if let Some(ref prev) = previous {
            if prev["decision"] != "approve" {
                return Ok(json!({ "ok": false, "error": "stale_completion_review" }));
            }
            if plan["runner"]["status"] == "blocked"
                && plan["runner"]["blockedReason"] == "manual_dod_confirmation_required"
                && review.as_ref().and_then(|r| r["reviewToken"].as_str()) != Some(token)
            {
                return Ok(json!({ "ok": false, "error": "stale_completion_review" }));
            }
        } else {
            let Some(ref rev) = review else {
                return Ok(json!({ "ok": false, "error": "stale_completion_review" }));
            };
            if rev["reviewToken"].as_str() != Some(token) {
                return Ok(json!({ "ok": false, "error": "stale_completion_review" }));
            }
            let criterion_ids: Vec<Value> = rev["criteria"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| c.get("id").cloned())
                .collect();
            let at = now_iso();
            let mut confirmations = plan["manualConfirmations"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            confirmations.push(json!({
                "confirmationId": confirmation_id,
                "kind": "manual_dod",
                "decision": "approve",
                "criterionIds": criterion_ids,
                "decidedBy": "local_ui",
                "decidedAt": at,
            }));
            plan["manualConfirmations"] = Value::Array(confirmations);
            plan["updatedAt"] = json!(at);
            self.supervisor.save_plan_json(&plan)?;
            plan = self.supervisor.read_plan(&plan_id)?;
        }
        let still_blocked = !matches!(plan["status"].as_str(), Some("failed" | "cancelled"))
            && plan["runner"]["status"] == "blocked"
            && plan["runner"]["blockedReason"] == "manual_dod_confirmation_required";
        if still_blocked {
            plan["runner"]["status"] = json!("running");
            plan["runner"]["phase"] = json!("verify");
            plan["runner"]["intent"] = json!("verify");
            if let Some(obj) = plan["runner"].as_object_mut() {
                obj.remove("blockedReason");
            }
            plan["delegationOrigin"]["phase"] = json!("queued");
            plan["updatedAt"] = json!(now_iso());
            self.supervisor.save_plan_json(&plan)?;
        }
        Ok(if previous.is_some() {
            json!({ "ok": true, "alreadyConfirmed": true })
        } else {
            json!({ "ok": true })
        })
    }

    /// Resume a `paused` or `superseded` delegated session with idempotent user anchor message.
    pub fn resume_session_with_anchor(
        &self,
        workspace_id: &str,
        session_id: &str,
        request_id: &str,
    ) -> Result<Value, ProjectError> {
        let profile = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("OUT_OF_SCOPE"))?;
        let conv_id = self.logical_main(&profile)?;
        if !self.holds_lease(workspace_id) {
            return Err(ProjectError::code("AGENT_OFFLINE"));
        }
        if request_id.is_empty()
            || request_id.len() > 100
            || !request_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(ProjectError::code("INVALID_INPUT"));
        }
        let plan = self
            .supervisor
            .find_plan_by_session(workspace_id, session_id)
            .ok_or_else(|| ProjectError::code("OUT_OF_SCOPE"))?;
        if plan["delegationOrigin"]["workspaceId"].as_str() != Some(workspace_id)
            || plan["delegationOrigin"]["parentConversationId"].as_str() != Some(conv_id.as_str())
        {
            return Err(ProjectError::code("OUT_OF_SCOPE"));
        }
        let anchor = peer_store::matter::v10::LifecycleAnchor::Resume {
            session: session_id,
            request: request_id,
        };
        let anchor_id = peer_store::matter::v10::deterministic_message_id(
            workspace_id,
            profile
                .registration_id
                .as_deref()
                .ok_or_else(|| ProjectError::code("OUT_OF_SCOPE"))?,
            &conv_id,
            "lifecycle",
            &crate::sha256_json(&json!([conv_id, session_id, request_id])),
            "resume",
        );
        if plan["delegationOrigin"]["lastResumeAnchorMessageId"].as_str() == Some(&anchor_id) {
            let projected = get_session_projected(&self.data_home, session_id, Some("report"))
                .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
            return Ok(projected);
        }
        let summary = self
            .supervisor
            .list_sessions(workspace_id)
            .into_iter()
            .find(|s| s.session_id == session_id)
            .ok_or_else(|| ProjectError::code("OUT_OF_SCOPE"))?;
        if !matches!(summary.status.as_str(), "paused" | "superseded") {
            return Err(ProjectError::code("NOT_PAUSED"));
        }
        let anchor_id =
            self.lifecycle_anchor(&profile, anchor, &format!("恢复任务「{}」", summary.title))?;
        if !self.holds_lease(workspace_id) {
            return Err(ProjectError::code("AGENT_OFFLINE"));
        }
        self.supervisor
            .resume_session_anchored(workspace_id, session_id, &anchor_id)?;
        let projected = get_session_projected(&self.data_home, session_id, Some("report"))
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        Ok(projected)
    }

    pub fn retry_finalization(
        &self,
        scope: &str,
        id: &str,
        request: &Value,
    ) -> Result<peer_store::matter::MatterCommit, crate::matter::MatterError> {
        use crate::{
            matter::MatterError,
            vnext::{actions, projection::Main},
        };
        let reject = || MatterError::Rejected("UPGRADE_REQUIRED");
        let bot = self
            .profiles
            .read(scope)
            .filter(|p| p.is_active())
            .and_then(|p| p.registration_id)
            .ok_or_else(reject)?;
        let mut k = peer_store::matter::v10::MatterKernelV10::open_live(&self.data_home)
            .map_err(|_| MatterError::Rejected("MATTER_UNAVAILABLE"))?;
        let logical = k
            .logical_for_bot(scope, &bot)
            .map_err(|_| reject())?
            .ok_or_else(reject)?;
        let action = request["actionId"].as_str().ok_or_else(reject)?;
        let run = MatterService::new(&self.data_home).get(scope, id, &Default::default())?["runs"]
            [0]
        .clone();
        if run["finalizationState"]["actionId"] != action {
            return Err(MatterError::Rejected("VERSION_CONFLICT"));
        }
        let q = actions::Command {
            workspace_id: scope.to_owned(),
            bot_id: bot.clone(),
            logical_conversation_id: logical.clone(),
            action_id: action.to_owned(),
            operation_id: request["operationId"]
                .as_str()
                .ok_or_else(reject)?
                .to_owned(),
            expected_version: request["expectedVersion"].as_i64().ok_or_else(reject)?,
            answers: None,
            attempt_id: None,
            confirmed: None,
            retry_input: None,
        };
        let reply = actions::execute(
            self,
            &mut k,
            Main {
                workspace: scope,
                bot: &bot,
                logical: &logical,
            },
            "retry_finalization",
            &q,
        )
        .map_err(|_| MatterError::Rejected("VERSION_CONFLICT"))?;
        Ok(peer_store::matter::MatterCommit {
            receipt: json!({"ok":true,"matterId":id,"claimed":true,"receipt":reply}),
            replay: false,
        })
    }
    /// Retry a stopped/failed Bot turn by clearing its circuit breaker and
    /// requeuing its inputs or marking its existing durable wake batch.
    pub fn retry_turn(&self, workspace_id: &str, turn_id: &str) -> Result<Value, ProjectError> {
        let profile = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let trimmed = turn_id.trim();
        if trimmed.is_empty() || trimmed.len() > 200 {
            return Err(ProjectError::code("INVALID_INPUT"));
        }
        self.require_held_or_acquire_lease(workspace_id)?;
        let conv_id = self.logical_main(&profile)?;
        if self
            .inbox
            .request_wake_retry(workspace_id, &conv_id, trimmed)?
        {
            self.runner
                .reset_circuit_breaker_for_thread(workspace_id, None);
            self.clear_failure_hold(workspace_id);
            return Ok(json!({ "ok": true, "turnId": trimmed, "requeued": 0 }));
        }
        let fg = foreground::Foreground::open(self, &profile)?;
        if fg
            .kernel
            .background_retry_completed(workspace_id, &fg.bot, &fg.logical, trimmed)
            .map_err(foreground::error)?
        {
            return Ok(json!({"ok":true,"turnId":trimmed,"requeued":0}));
        }
        if self.retry_stopped_input(workspace_id, trimmed)? {
            return Ok(json!({ "ok": true, "turnId": trimmed, "requeued": 1 }));
        }
        Err(ProjectError::code("NOT_FOUND"))
    }

    pub fn retry_input_delivery(
        &self,
        workspace_id: &str,
        thread: &ConversationThreadTarget,
    ) -> Result<(), ProjectError> {
        if !thread.is_main() {
            return Err(ProjectError::code("UPGRADE_REQUIRED"));
        }
        let profile = self
            .profiles
            .read(workspace_id)
            .filter(BotProfile::is_active)
            .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
        let mut fg = foreground::Foreground::open(self, &profile)?;
        if let Some((id, version)) = fg
            .kernel
            .blocked_input_delivery(workspace_id, &fg.bot, &fg.logical)
            .map_err(foreground::error)?
        {
            if !self.holds_lease(workspace_id) {
                return Err(ProjectError::code("LEASE_REQUIRED"));
            }
            let fence = fg.fence(self, workspace_id)?;
            fg.kernel
                .verify_all_segments(fence, &fg.logical)
                .map_err(|_| ProjectError::code("BACKGROUND_HISTORY_CORRUPT"))?;
            let key = format!("retry-input-delivery:{id}:{version}");
            fg.kernel
                .replay_dead_letter(
                    peer_store::matter::v10::Operation { fence, key: &key },
                    &id,
                    version,
                )
                .map_err(foreground::error)?;
        }
        let parent = fg.logical;
        let target = parent.as_str();
        // Retry schedules work through the existing lease gate. It cannot take over.
        let key = Self::thread_hold_key(workspace_id, &parent, target);
        self.clear_failure_hold(&key);

        if self.holds_lease(workspace_id) {
            self.runner.reset_circuit_breaker_for_thread(
                workspace_id,
                if thread.is_main() { None } else { Some(target) },
            );
        }
        Ok(())
    }

    /// Deliver a user's question answer directly to an existing delegated session when the Bot agent is offline.
    pub fn deliver_offline_answer(
        &self,
        workspace_id: &str,
        session_id: &str,
        text: &str,
    ) -> Result<Value, ProjectError> {
        let sid = session_id.trim();
        let Some(plan) = self.supervisor.find_plan_by_session(workspace_id, sid) else {
            return Ok(json!({ "ok": false, "error": "workspace_mismatch" }));
        };
        if plan["delegationOrigin"]["workspaceId"].as_str() != Some(workspace_id) {
            return Ok(json!({ "ok": false, "error": "workspace_mismatch" }));
        }
        let had_lease = self.holds_lease(workspace_id);
        if !had_lease {
            match self.ensure_lease(workspace_id)? {
                LeaseStatus::Acquired { .. } => {}
                LeaseStatus::HeldByOther(_) => {
                    return Ok(json!({ "ok": false, "error": "lease_held" }));
                }
            }
        }
        let res = self
            .supervisor
            .message_session(workspace_id, sid, text, "answer", true);
        if !had_lease {
            let _ = self.release_lease(workspace_id);
        }
        res?;
        Ok(json!({ "ok": true, "userIntervened": true }))
    }
    /// Suppress watchdog `failed` / `cancelled` transition echoes when the supervisor has already
    /// appended an authoritative `session_ended` event for the same session and terminal status.
    pub(super) fn filter_duplicate_watchdog_events(
        &self,
        workspace_id: &str,
        events: Vec<Value>,
    ) -> Vec<Value> {
        if events.is_empty() {
            return events;
        }
        let has_terminal_candidates = events
            .iter()
            .any(|ev| matches!(ev["kind"].as_str(), Some("failed" | "cancelled")));
        if !has_terminal_candidates {
            return events;
        }
        let recent = self.inbox.list_recent(workspace_id, 200);
        events
            .into_iter()
            .filter(|ev| {
                let kind = ev["kind"].as_str().unwrap_or("");
                if !matches!(kind, "failed" | "cancelled") {
                    return true;
                }
                let Some(sid) = ev["sessionId"].as_str().filter(|s| !s.is_empty()) else {
                    return true;
                };
                let already_ended = recent.iter().any(|existing| {
                    existing["sessionId"].as_str() == Some(sid)
                        && ((existing["kind"].as_str() == Some("session_ended")
                            && existing["payload"]["status"].as_str() == Some(kind))
                            || existing["kind"].as_str() == Some(kind))
                });
                !already_ended
            })
            .collect()
    }
}
