use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionMessageSender {
    ParentBot,
    User,
}

impl SessionMessageSender {
    pub(crate) fn from_matter_author_role(author_role: &str) -> Self {
        match author_role {
            "parent_bot" | "host" => Self::ParentBot,
            _ => Self::User,
        }
    }

    pub(crate) fn role_str(self) -> &'static str {
        match self {
            Self::ParentBot => "parent_bot",
            Self::User => "user",
        }
    }

    pub(crate) fn kind_str(self) -> &'static str {
        match self {
            Self::ParentBot => "parent_steer",
            Self::User => "user_followup",
        }
    }
}

#[derive(Debug, Clone)]
pub struct MessageSessionRequest<'a> {
    pub workspace_id: &'a str,
    pub session_id: &'a str,
    pub text: &'a str,
    pub intent: &'a str,
    pub expected_epoch: Option<u64>,
    pub anchor_message_ids: Vec<String>,
    pub worker_model_selection: Option<Value>,
    pub holds_lease: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageSessionOutcome {
    pub session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub predecessor_session_id: Option<String>,
    pub delivery: &'static str,
    pub follow_up_epoch: u64,
    pub conversation_id: String,
    pub status: String,
    pub summary: WorkSessionSummary,
}

fn outcome(
    summary: WorkSessionSummary,
    delivery: &'static str,
    predecessor_session_id: Option<String>,
) -> MessageSessionOutcome {
    MessageSessionOutcome {
        session_id: summary.session_id.clone(),
        predecessor_session_id,
        delivery,
        follow_up_epoch: summary.follow_up_epoch.unwrap_or(0),
        conversation_id: summary.conversation_id.clone(),
        status: summary.status.clone(),
        summary,
    }
}

fn model_matches(selection: Option<&Value>, attribution: &Value) -> bool {
    let Some(selection) = selection else {
        return true;
    };
    let model = selection["modelId"].as_str();
    let provider = selection["providerName"]
        .as_str()
        .or_else(|| selection["family"].as_str())
        .or_else(|| selection["provider"].as_str());
    model.is_none_or(|id| attribution["model"] == id)
        && provider.is_none_or(|name| attribution["providerName"] == name)
}

fn reusable_workspace(plan: &Value) -> bool {
    if plan["deliveryBinding"]["executionIsolation"] != "worktree" {
        return plan["targetWorkspacePath"]
            .as_str()
            .or_else(|| plan["originWorkspacePath"].as_str())
            .is_some_and(|path| Path::new(path).is_dir());
    }
    !matches!(
        plan["deliveryHandoff"]["status"].as_str(),
        Some("merged" | "delivered" | "published_branch" | "closed_external" | "reconciling")
    ) && plan["worktreeCleanup"]["status"] != "cleaned"
        && plan["worktreeOperation"].is_null()
        && worktree::verify_binding(&plan["deliveryBinding"])
}

fn queue(plan: &mut Value, at: &str) {
    plan["status"] = json!("running");
    plan["delegationOrigin"]["phase"] = json!("queued");
    plan["delegationOrigin"]["agentWaitMessageId"] = Value::Null;
    plan["delegationOrigin"]["agentWaitQuestion"] = Value::Null;
    plan["runner"]["status"] = json!("running");
    plan["runner"]["waitingOnUser"] = Value::Null;
    plan["runner"]["blockedReason"] = Value::Null;
    plan["runner"]["interruption"] = Value::Null;
    plan["updatedAt"] = json!(at);
}

impl SessionSupervisor {
    // Retain a journaled input across a retry that follows an uncertain plan write.
    fn append_session_input(
        &self,
        conversation: &str,
        mut message: Value,
    ) -> Result<(), ProjectError> {
        let at = message["createdAt"].as_str().unwrap_or_default().to_owned();
        let rows = crate::read_full_conversation_messages(&self.conversations, conversation)?;
        if let Some(existing) = rows.iter().find(|row| row["id"] == message["id"]) {
            message["createdAt"] = existing["createdAt"].clone();
            if existing.get("senderRole").is_none()
                && existing.get("senderKind").is_none()
                && let Some(fields) = message.as_object_mut()
            {
                fields.remove("senderRole");
                fields.remove("senderKind");
            }
            if *existing != message {
                return Err(ProjectError::code("session_input_conflict"));
            }
            return Ok(());
        }
        self.conversations
            .append_message_idempotent(conversation, &message, &at, None)?;
        Ok(())
    }

    pub fn message_session(
        &self,
        workspace_id: &str,
        session_id: &str,
        text: &str,
        intent: &str,
        holds_lease: bool,
    ) -> Result<WorkSessionSummary, ProjectError> {
        self.message_session_full(MessageSessionRequest {
            workspace_id,
            session_id,
            text,
            intent,
            expected_epoch: None,
            anchor_message_ids: Vec::new(),
            worker_model_selection: None,
            holds_lease,
        })
        .map(|sent| sent.summary)
    }

    pub(crate) fn message_session_as_parent(
        &self,
        workspace_id: &str,
        session_id: &str,
        text: &str,
        intent: &str,
        holds_lease: bool,
    ) -> Result<WorkSessionSummary, ProjectError> {
        self.deliver_session_message_inner(
            MessageSessionRequest {
                workspace_id,
                session_id,
                text,
                intent,
                expected_epoch: None,
                anchor_message_ids: Vec::new(),
                worker_model_selection: None,
                holds_lease,
            },
            None,
            &[],
            &Default::default(),
            None,
            None,
            SessionMessageSender::ParentBot,
        )
        .map(|sent| sent.summary)
    }

    pub fn message_session_full(
        &self,
        req: MessageSessionRequest<'_>,
    ) -> Result<MessageSessionOutcome, ProjectError> {
        self.deliver_session_message(req, None, &[], &Default::default(), None)
    }

    pub(crate) fn deliver_session_message(
        &self,
        req: MessageSessionRequest<'_>,
        parent: Option<(&str, bool)>,
        attachments: &[Value],
        answer: &super::parent_coordination::AnswerIdentity<'_>,
        handoff: Option<DelegationHandoff>,
    ) -> Result<MessageSessionOutcome, ProjectError> {
        let sender = if parent.is_some() {
            SessionMessageSender::ParentBot
        } else {
            SessionMessageSender::User
        };
        self.deliver_session_message_inner(req, parent, attachments, answer, None, handoff, sender)
    }

    pub(crate) fn message_matter_session(
        &self,
        req: MessageSessionRequest<'_>,
        matter: crate::matter::RunBinding,
        handoff: Option<DelegationHandoff>,
        sender: SessionMessageSender,
    ) -> Result<MessageSessionOutcome, ProjectError> {
        self.deliver_session_message_inner(
            req,
            None,
            &[],
            &Default::default(),
            Some(matter),
            handoff,
            sender,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn deliver_session_message_inner(
        &self,
        req: MessageSessionRequest<'_>,
        parent: Option<(&str, bool)>,
        attachments: &[Value],
        answer: &super::parent_coordination::AnswerIdentity<'_>,
        matter: Option<crate::matter::RunBinding>,
        handoff: Option<DelegationHandoff>,
        sender: SessionMessageSender,
    ) -> Result<MessageSessionOutcome, ProjectError> {
        if !req.holds_lease {
            return Err(ProjectError::code("LEASE_REQUIRED"));
        }
        let text = req.text.trim();
        if !matches!(req.intent, "answer" | "amend" | "followup")
            || text.is_empty()
            || text.chars().count() > 8_000
        {
            return Err(ProjectError::code("invalid_input"));
        }
        if matches!(req.intent, "amend" | "answer") && crate::memory_secret_reason(text).is_some() {
            return Err(ProjectError::code("coordination_sensitive_payload"));
        }
        let _transition = self.transition_lock()?;
        let mut plan = if let Some((parent_id, _)) = parent {
            self.plan_for_bot(req.workspace_id, parent_id, req.session_id)?
        } else {
            self.find_plan_by_session(req.workspace_id, req.session_id)
                .ok_or_else(|| ProjectError::code("NOT_FOUND"))?
        };
        self.authorize_plan(&plan)?;
        let origin = &plan["delegationOrigin"];
        if let Some(session) = origin["sessionId"].as_str()
            && origin["matterId"].is_null()
            && crate::matter::MatterService::new(&self.data_home)
                .historical_session(req.workspace_id, session)
                .map_err(|_| ProjectError::code("MATTER_STORE_UNAVAILABLE"))?
        {
            return Err(ProjectError::code("HISTORICAL_SESSION_READ_ONLY"));
        }
        if origin["matterId"].is_string()
            && req.intent == "followup"
            && matter
                .as_ref()
                .is_none_or(|binding| origin["matterId"] != binding.matter_id)
        {
            return Err(ProjectError::code("USE_DISPATCH_MATTER_RUN"));
        }
        if let Some(successor) = plan["delegationOrigin"]["supersededBy"].as_str() {
            return Err(ProjectError::new(
                "session_superseded",
                format!("supersededBy={successor}"),
            ));
        }
        let status = if plan["status"] == "interrupted" {
            "interrupted".to_owned()
        } else {
            derive_session_status(&plan)
        };
        if worktree_write_reconciliation_pending(&plan) {
            return Err(ProjectError::code(WORKTREE_WRITE_RECONCILIATION));
        }
        if status == "blocked" {
            return Err(ProjectError::code("ISOLATION_BLOCKED"));
        }
        if status == "cancelled" {
            return Err(ProjectError::code("session_cancelled"));
        }
        let epoch = plan["delegationOrigin"]["followUpEpoch"]
            .as_u64()
            .unwrap_or(0);
        if req.expected_epoch.is_some_and(|expected| expected != epoch) {
            return Err(ProjectError::new(
                "follow_up_claimed",
                format!("followUpEpoch={epoch}"),
            ));
        }
        if matches!(
            status.as_str(),
            "stopping" | "awaiting_outcome" | "verifying"
        ) || matches!(
            plan["runner"]["blockedReason"].as_str(),
            Some(
                "execution_outcome_unknown"
                    | "cancelled_outcome_unknown"
                    | "coordination_reconciliation_required"
                    | "conversation_persistence_failed"
            )
        ) {
            return Err(ProjectError::code("session_busy_settling"));
        }
        // Only a leased answer can resume a parked Worker. A direct session
        // steer must not replace its pending question or reissue the episode.
        if plan["checkpointRun"].is_string() && status == "waiting_agent" {
            return Err(ProjectError::code("UPGRADE_REQUIRED"));
        }
        if req.intent == "answer" {
            if let Some(summary) = self.answer_coordination_locked(
                &mut plan,
                text,
                attachments,
                parent.map(|(id, _)| id),
                answer,
            )? {
                return Ok(outcome(summary, "answered", None));
            }
        } else if answer.explicit() {
            return Err(ProjectError::code("invalid_input"));
        }
        let autonomous = parent.is_some_and(|(_, wake)| wake);
        let is_terminal = matches!(
            status.as_str(),
            "result_ready" | "accepted" | "failed" | "interrupted"
        ) || (status == "paused"
            && plan["runner"]["interruption"]["recoverable"] == true);
        let wake_amend =
            autonomous && req.intent == "amend" && answer.wake_amend && status == "running";
        if wake_amend {
            self.check_recovery_gates(&plan)?;
        }
        if autonomous
            && !wake_amend
            && req.intent != "answer"
            && (!is_terminal || status == "accepted")
        {
            return Err(ProjectError::code("current_user_required"));
        }
        if is_terminal {
            if req.intent == "answer" {
                return Err(ProjectError::code("session_not_waiting_answer"));
            }
            if autonomous {
                if plan["delegationOrigin"]["terminalEvent"]["payload"]["stopAutoRetry"] == true {
                    return Err(ProjectError::code("same_cause_retry_limit"));
                }
                self.check_recovery_gates(&plan)?;
            }
            return self.follow_up_finished_session(
                req,
                plan,
                &status,
                epoch,
                attachments,
                matter,
                handoff,
                sender,
            );
        }
        let is_waiting = matches!(status.as_str(), "waiting_user" | "waiting_agent");
        if req.intent == "answer" && !is_waiting {
            return Err(ProjectError::code("no_pending_question"));
        }
        if status == "waiting_agent" && req.intent == "answer" {
            self.check_recovery_gates(&plan)?;
            let summary = self.answer_worker_locked(&mut plan, text, attachments, sender)?;
            return Ok(outcome(summary, "answered", None));
        }
        if autonomous && !wake_amend {
            return Err(ProjectError::code("current_user_required"));
        }
        if status == "waiting_user" && plan["runner"]["status"] != "waiting_user" {
            // Planning approval, budget recovery and result acceptance have their own host gates.
            return Err(ProjectError::code("current_user_required"));
        }
        if !matches!(
            status.as_str(),
            "waiting_user" | "waiting_agent" | "queued" | "starting" | "running" | "paused"
        ) {
            return Err(ProjectError::code("session_not_messageable"));
        }
        let conv_id = plan["conversationId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?
            .to_owned();
        let seq = plan["delegationOrigin"]["pendingSteerSeq"]
            .as_u64()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or_else(|| ProjectError::code("session_message_limit"))?;
        let at = now_iso();
        let answered = req.intent == "answer";
        let message_id = format!("worker-input-{conv_id}-{seq}");
        let mut message = json!({
            "id": message_id, "role": "user",
            "kind": if answered { "user_input" } else { "user_correction" },
            "senderRole": sender.role_str(),
            "senderKind": sender.kind_str(),
            "content": text, "followUpEpoch": epoch, "steerSeq": seq,
            "attachments": attachments, "createdAt": at,
        });
        if let Some(handoff) = handoff {
            message["directHandoff"] = json!(handoff);
        }
        self.append_session_input(&conv_id, message)?;
        if matter.is_some() && super::external_worker::external(&plan) {
            plan["delegationOrigin"]["followUpPrompt"] = json!(text);
        }
        if is_waiting || status == "paused" {
            if self.load_worker_checkpoint(&plan)?.is_some() {
                plan["delegationOrigin"]["continueWorkerConversation"] = json!(true);
            }
            queue(&mut plan, &at);
        }
        plan["delegationOrigin"]["pendingSteerSeq"] = json!(seq);
        plan["delegationOrigin"]["pendingSteerEpoch"] = json!(epoch);
        plan["updatedAt"] = json!(at);
        self.write_plan(&plan)?;
        if req.intent == "amend" {
            self.record_parent_steer_locked(&plan, seq, &message_id, text)?;
        }

        Ok(outcome(
            self.summarize(&plan),
            if answered { "answered" } else { "steered" },
            None,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn follow_up_finished_session(
        &self,
        req: MessageSessionRequest<'_>,
        mut plan: Value,
        status: &str,
        epoch: u64,
        attachments: &[Value],
        mut matter: Option<crate::matter::RunBinding>,
        handoff: Option<DelegationHandoff>,
        sender: SessionMessageSender,
    ) -> Result<MessageSessionOutcome, ProjectError> {
        let at = now_iso();
        let text = req.text.trim();
        let mut anchors = self.summarize(&plan).anchor_message_ids;
        for anchor in req.anchor_message_ids {
            if !anchors.contains(&anchor) {
                anchors.push(anchor);
            }
        }
        let prior_git = &plan["deliveryBinding"];
        let frozen_commit = (prior_git["readOnlyReview"] == true)
            .then(|| prior_git["baselineCommit"].as_str())
            .flatten();
        if let Some(binding) = &mut matter
            && binding.execution_mode == "read_only_review"
            && binding.review_commit.is_none()
        {
            binding.review_commit = frozen_commit.map(str::to_owned);
        }
        let compatible_commit = matter
            .as_ref()
            .and_then(|binding| binding.review_commit.as_deref())
            .is_none_or(|requested| {
                frozen_commit.is_some_and(|prior| prior.eq_ignore_ascii_case(requested))
            });
        if let Ok(Some(checkpoint)) = self.load_worker_checkpoint(&plan)
            && reusable_workspace(&plan)
            && compatible_commit
            && model_matches(req.worker_model_selection.as_ref(), &checkpoint.attribution)
        {
            let next_epoch = epoch
                .checked_add(1)
                .ok_or_else(|| ProjectError::code("session_message_limit"))?;
            let conv_id = &checkpoint.identity.conversation_id;
            let id = format!("worker-followup-{}-{next_epoch}", req.session_id);
            let publish_input = || {
                self.append_session_input(
                    conv_id,
                    json!({
                        "id": id, "role": "user", "kind": "user_followup",
                        "senderRole": sender.role_str(),
                        "senderKind": sender.kind_str(),
                        "content": text, "followUpEpoch": next_epoch, "attachments": attachments,
                        "createdAt": at,
                    }),
                )
            };
            if matter.is_none() {
                publish_input()?;
            }
            let previous = json!({
                "epoch": epoch,
                "previousStatus": status,
                "archivedAt": at,
                "workerOutputPreview": plan["delegationOrigin"]["lastWorkerOutput"].as_str()
                    .unwrap_or_default().chars().take(1000).collect::<String>(),
                "resultRevision": plan["updatedAt"],
                "resultAcceptance": plan["resultAcceptance"],
                "manualConfirmations": plan["manualConfirmations"],
                "verificationReport": plan["verificationReport"],
                "failure": plan["failure"],
            });
            // Pin pre-epoch repair receipts before reusing this session for a new request.
            if plan["handoffRepair"]["targetTip"].is_string()
                && plan["handoffRepair"]["followUpEpoch"].is_null()
            {
                plan["handoffRepair"]["followUpEpoch"] = json!(epoch);
            }
            let origin = &mut plan["delegationOrigin"];
            let mut history = origin["followUpHistory"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            history.push(previous);
            history.drain(..history.len().saturating_sub(16));
            origin["followUpHistory"] = json!(history);
            if let Some(binding) = &matter {
                binding.apply(origin);
            }
            origin["followUpEpoch"] = json!(next_epoch);
            origin["initialAttemptId"] = json!(uuid::Uuid::new_v4().to_string());
            origin["parentCoordinationMaxRounds"] =
                json!(self.parent_question_round_limit(req.workspace_id));
            origin["continueWorkerConversation"] = json!(true);
            origin["followUpPrompt"] = json!(text);
            origin["followUpDirectHandoff"] = json!(handoff);
            origin["anchorMessageIds"] = json!(anchors);
            origin["executionGeneration"] = json!(uuid::Uuid::new_v4().to_string());
            origin["workerTurnsUsed"] = json!(0);
            origin["error"] = Value::Null;
            origin["errorDetail"] = Value::Null;
            origin["independentVerifier"] = Value::Null;
            plan["resultAcceptance"] = Value::Null;
            plan["workerResultRevision"] = Value::Null;
            plan["workerResultAt"] = Value::Null;
            plan["manualConfirmations"] = Value::Null;
            plan["modelReviews"] = Value::Null;
            plan["criterionResults"] = Value::Null;
            plan["failure"] = Value::Null;
            plan["verificationReport"] = Value::Null;
            plan["modelReviewSourceRevision"] = Value::Null;
            plan.as_object_mut()
                .expect("plan object")
                .remove("matterResultGit");
            queue(&mut plan, &at);
            if let Some(binding) = &matter {
                plan["checkpointVersion"] = json!(0);
                plan["preparationAttempt"] = json!(0);
                self.prepare_worker_with(&mut plan, binding, publish_input)?;
            } else {
                self.write_plan(&plan)?;
            }
            if let Some(worker_cid) = plan["delegationOrigin"]["workerConversationId"]
                .as_str()
                .filter(|id| !id.is_empty())
            {
                let _ = WorkingPlanStore::new(&self.data_home)
                    .archive_for_epoch(worker_cid, next_epoch, &at);
            }
            if plan["delegationOrigin"]["matterId"].is_null() {
                self.emit_event(
                    req.workspace_id,
                    "session_resumed",
                    req.session_id,
                    json!({
                        "planId": plan["planId"], "followUpEpoch": next_epoch,
                    }),
                );
            }
            return Ok(outcome(self.summarize(&plan), "resumed_followup", None));
        }

        let origin = &plan["delegationOrigin"];
        let title = plan["title"]
            .as_str()
            .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?;
        let prior: String = origin["lastWorkerOutput"]
            .as_str()
            .unwrap_or_default()
            .chars()
            .take(2000)
            .collect();
        let brief = format!(
            "[Follow-up to prior task \"{title}\" (session {}, status={status})]\nPrior outcome summary:\n{prior}\n\nNew follow-up instruction:\n{text}",
            req.session_id
        );
        let successor = self.spawn_session_impl(
            SpawnSessionRequest {
                workspace_id: req.workspace_id.to_owned(),
                workspace_path: plan["originWorkspacePath"]
                    .as_str()
                    .map(PathBuf::from)
                    .ok_or_else(|| ProjectError::code("INVALID_PLAN"))?,
                parent_conversation_id: origin["parentConversationId"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                anchor_message_ids: anchors,
                input_id: origin["inputId"].as_str().unwrap_or_default().to_owned(),
                surface: origin["surface"].as_str().unwrap_or("tui").to_owned(),
                title: title.to_owned(),
                brief,
                kind: origin["kind"].as_str().unwrap_or("other").to_owned(),
                read_only: origin["readOnly"] == true,
                resource_tags: crate::bot_bus::declared_tags(origin.get("resourceTags"))?,
                required_capabilities: serde_json::from_value(
                    origin["requiredCapabilities"].clone(),
                )
                .unwrap_or_default(),
                success_criteria: serde_json::from_value(plan["successCriteria"].clone())
                    .map_err(|_| ProjectError::code("INVALID_PLAN"))?,
                priority: origin["priority"].as_str().unwrap_or("normal").to_owned(),
                depends_on: serde_json::from_value(origin["dependsOn"].clone()).unwrap_or_default(),
                supersedes: Some(req.session_id.to_owned()),
                objective_id: origin["objectiveId"].as_str().map(str::to_owned),
                isolation: prior_git["requestedIsolation"]
                    .as_str()
                    .or_else(|| prior_git["executionIsolation"].as_str())
                    .or_else(|| origin["isolation"].as_str())
                    .unwrap_or("none")
                    .to_owned(),
                target_repo: prior_git["repoKey"].as_str().map(str::to_owned),
                base_ref: (prior_git["readOnlyReview"] != true)
                    .then(|| prior_git["baseRef"].as_str().map(str::to_owned))
                    .flatten(),
                runtime_spec: None,
                worker_model_selection: req
                    .worker_model_selection
                    .unwrap_or_else(|| origin["modelSelection"]["worker"].clone()),
            },
            None,
            Some(attachments),
            None,
            matter
                .or_else(|| {
                    crate::matter::RunBinding::from_previous(origin, &plan["deliveryBinding"])
                })
                .map(|binding| (binding, origin["requireIndependentVerifier"] == true)),
            handoff,
        )?;
        // The new reservation has already replaced the authoritative slot.
        // A settled Worker checkpoint and its execution evidence stay frozen.
        if !plan["checkpointRun"].is_string() {
            self.retire_replaced_session(&mut plan, &json!(successor.session_id))?;
        }
        Ok(outcome(
            successor,
            "started_fresh",
            Some(req.session_id.to_owned()),
        ))
    }
}
