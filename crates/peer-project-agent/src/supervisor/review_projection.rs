use super::*;

impl SessionSupervisor {
    pub(super) fn objective_acceptance_policy(
        &self,
        workspace_id: &str,
        objective_id: &str,
    ) -> &'static str {
        let Ok(Some(item)) = ObjectiveStore::new(&self.data_home).get(workspace_id, objective_id)
        else {
            return "confirm";
        };
        if item.status != "active" || item.auto_accept != Some(true) {
            return "confirm";
        }
        let Some(anchor_id) = item.auto_accept_approved_by.as_deref() else {
            return "confirm";
        };
        let parent_msgs = crate::read_full_conversation_messages(
            &self.conversations,
            &item.project_agent_conversation_id,
        )
        .unwrap_or_default();
        let authorized = parent_msgs.iter().any(|row| {
            row["id"].as_str() == Some(anchor_id)
                && row["role"].as_str() == Some("user")
                && row["kind"].as_str() == Some("user_input")
                && row["content"]
                    .as_str()
                    .is_some_and(authorizes_objective_auto_accept)
        });
        if authorized { "auto" } else { "confirm" }
    }

    /// Reads the combined user message text for one or more anchor message IDs
    /// in a parent project-agent conversation.
    pub(super) fn registered_bot_parent(
        &self,
        workspace: &str,
    ) -> Result<Option<(String, String)>, ProjectError> {
        let Some(profile) = self.profiles.read_strict(workspace)? else {
            return Ok(None);
        };
        let Some(bot) = profile.registration_id.as_deref() else {
            return Ok(None);
        };
        if !profile.is_active() {
            return Err(ProjectError::code("BOT_NOT_BOUND"));
        }
        let logical = peer_store::matter::MatterStore::new(&self.data_home)
            .require(
                workspace,
                peer_store::matter::MatterQuery::registered_logical(bot),
            )
            .map_err(|_| ProjectError::code("BOT_NOT_BOUND"))?;
        Ok(Some((bot.to_owned(), logical)))
    }

    pub(crate) fn anchor_text_for_ids(
        &self,
        workspace: &str,
        parent_conv_id: &str,
        anchor_ids: &[String],
    ) -> String {
        if parent_conv_id.is_empty() || anchor_ids.is_empty() {
            return String::new();
        }
        match self.registered_bot_parent(workspace) {
            Ok(Some((bot, l))) if l == parent_conv_id => {
                let Ok(k) = peer_store::matter::v10::MatterKernelV10::open_live(&self.data_home)
                else {
                    return String::new();
                };
                let Ok(snapshot) = k.interaction_snapshot(workspace, &bot, &l, None) else {
                    return String::new();
                };
                return anchor_ids
                    .iter()
                    .filter_map(|id| snapshot.message(id).ok())
                    .filter_map(|row| crate::vnext::conversation::message(workspace, row))
                    .filter_map(|m| m["content"].as_str().map(str::to_owned))
                    .collect::<Vec<_>>()
                    .join("\n");
            }
            Err(_) => return String::new(),
            _ => {}
        }
        let Ok(msgs) = crate::read_full_conversation_messages(&self.conversations, parent_conv_id)
        else {
            return String::new();
        };
        let wanted: HashSet<&str> = anchor_ids
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        msgs.into_iter()
            .filter(|m| m["id"].as_str().is_some_and(|id| wanted.contains(id)))
            .filter_map(|m| m["content"].as_str().map(str::to_owned))
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub(super) fn resolve_plan_anchor_text(
        &self,
        plan: &Value,
        parent_anchors: Option<&mut HashMap<String, HashMap<String, String>>>,
    ) -> String {
        let origin = &plan["delegationOrigin"];
        let parent_conv_id = origin["parentConversationId"].as_str().unwrap_or("");
        if parent_conv_id.is_empty() {
            return String::new();
        }
        let mut ids: Vec<String> = origin["anchorMessageIds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        if ids.is_empty()
            && let Some(single) = origin["anchorMessageId"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            ids.push(single.to_owned());
        }
        if ids.is_empty() {
            return String::new();
        }
        let workspace = origin["workspaceId"].as_str().unwrap_or("");
        if !matches!(self.registered_bot_parent(workspace), Ok(None)) {
            return self.anchor_text_for_ids(workspace, parent_conv_id, &ids);
        }
        if let Some(cache) = parent_anchors {
            let map = cache.entry(parent_conv_id.to_owned()).or_insert_with(|| {
                crate::read_full_conversation_messages(&self.conversations, parent_conv_id)
                    .ok()
                    .map(|msgs| {
                        msgs.into_iter()
                            .filter_map(|m| {
                                Some((
                                    m["id"].as_str()?.to_owned(),
                                    m["content"].as_str()?.to_owned(),
                                ))
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            });
            ids.iter()
                .filter_map(|id| map.get(id).cloned())
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            self.anchor_text_for_ids(workspace, parent_conv_id, &ids)
        }
    }

    #[allow(dead_code)]
    pub(crate) fn compute_human_gate(&self, plan: &Value, summary: &WorkSessionSummary) -> bool {
        let mut parent_anchors = HashMap::new();
        self.compute_human_gate_with_cache(plan, summary, &mut parent_anchors)
    }

    pub(crate) fn compute_human_gate_with_cache(
        &self,
        plan: &Value,
        summary: &WorkSessionSummary,
        parent_anchors: &mut HashMap<String, HashMap<String, String>>,
    ) -> bool {
        if crate::matter::is_matter_owned_plan(plan) {
            return false;
        }
        if plan["status"].as_str() != Some("completed") {
            return false;
        }
        if plan["runner"]["enabled"].as_bool() == Some(true)
            && plan["runner"]["status"].as_str() != Some("completed")
        {
            return false;
        }
        let origin = &plan["delegationOrigin"];
        if origin["phase"].as_str() == Some("verifying")
            || origin["independentVerifier"].as_str() == Some("failed")
            || plan["verificationReport"]["passed"].as_bool() == Some(false)
        {
            return false;
        }
        let evidence = self.indexed_evidence_refs_for_plan(plan);
        if !close_gate_passed_for_list(plan, &evidence) {
            return false;
        }
        let ws_id = summary.workspace_id.as_str();
        let policy = if let Some(oid) = origin["objectiveId"].as_str().filter(|s| !s.is_empty()) {
            self.objective_acceptance_policy(ws_id, oid)
        } else if self
            .profiles
            .read(ws_id)
            .is_some_and(|p| p.acceptance_policy_str() == "confirm")
        {
            "confirm"
        } else {
            "auto"
        };

        let independent_verifier = origin["independentVerifier"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let verification_below_floor = !matches!(
            independent_verifier.as_deref(),
            Some("passed" | "not_required")
        );
        let manual_pending = plan["successCriteria"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|c| {
                let Some(cid) = c["id"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                    return false;
                };
                c["kind"].as_str() == Some("manual") && !is_manual_criterion_approved(plan, cid)
            });

        let anchor_text = self.resolve_plan_anchor_text(plan, Some(parent_anchors));

        let decision = decide_session_acceptance(
            &AcceptanceFacts {
                plan,
                session_id: &summary.session_id,
                evidence_index: &evidence,
                host_authority: HostAuthorityFacts {
                    independent_verifier,
                    verifier_model: origin["verifierModel"].as_str().map(str::to_owned),
                    same_family_as_worker: origin["sameFamilyAsWorker"].as_bool(),
                },
                policy,
                reported: false,
                read_only: summary.read_only,
                changed_files: self.session_changed_files(plan),
                manual_criteria_pending: manual_pending,
                external_side_effects: false,
                irreversible: false,
                out_of_scope_write: false,
                anchor_text: &anchor_text,
                verification_below_floor,
            },
            false,
        );
        decision.mode == "confirm"
    }

    fn compute_completion_review_required(
        &self,
        plan: &Value,
        summary: &WorkSessionSummary,
    ) -> bool {
        if crate::matter::is_matter_owned_plan(plan) {
            return false;
        }
        if matches!(
            plan["delegationOrigin"]["phase"].as_str(),
            Some("paused" | "superseded" | "queued" | "awaiting_approval")
        ) || matches!(plan["status"].as_str(), Some("failed" | "cancelled"))
            || plan["runner"]["status"].as_str() != Some("blocked")
            || plan["runner"]["blockedReason"].as_str() != Some("manual_dod_confirmation_required")
        {
            return false;
        }
        let manual_ids: Vec<&str> = plan["successCriteria"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| c["kind"].as_str() == Some("manual"))
            .filter_map(|c| c["id"].as_str().map(str::trim).filter(|s| !s.is_empty()))
            .collect();
        if manual_ids.is_empty() {
            return false;
        }
        let child_msgs = if !summary.conversation_id.is_empty() {
            crate::read_full_conversation_messages(&self.conversations, &summary.conversation_id)
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let report_summary = child_msgs
            .iter()
            .rev()
            .find_map(|m| {
                if m["role"].as_str() == Some("assistant") && m["_compaction"].is_null() {
                    let v = visible_worker_result(m);
                    if !v.is_empty() {
                        return Some(v);
                    }
                }
                None
            })
            .unwrap_or_else(|| {
                let mut findings = Vec::new();
                if let Some(tasks) = plan["tasks"].as_array() {
                    completed_leaf_results(tasks, &mut findings);
                }
                findings.join("\n\n")
            });
        if report_summary.trim().is_empty() {
            return false;
        }
        let confirmations = plan["manualConfirmations"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let non_approved: Vec<Value> = confirmations
            .iter()
            .filter(|row| row["decision"].as_str() != Some("approve"))
            .cloned()
            .collect();
        let review_token = sha256_json(&json!([
            plan["planId"],
            plan["successCriteria"],
            plan["criterionResults"],
            plan["tasks"],
            report_summary,
            non_approved,
        ]));
        let expected_conf_id = format!("completion-review:{review_token}");
        let all_criteria_approved = manual_ids.iter().all(|cid| {
            confirmations
                .iter()
                .rev()
                .find(|row| {
                    row["criterionIds"]
                        .as_array()
                        .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some(*cid)))
                })
                .and_then(|row| row["decision"].as_str())
                == Some("approve")
        });
        let token_confirmed = confirmations.iter().any(|row| {
            row["confirmationId"].as_str() == Some(expected_conf_id.as_str())
                && row["decision"].as_str() == Some("approve")
        });
        !(all_criteria_approved && token_confirmed)
    }

    pub(super) fn to_bot_list_session(
        &self,
        summary: WorkSessionSummary,
        inventory_plan: Option<Arc<Value>>,
        dependencies: &SessionDependencies<'_>,
        parent_anchors: &mut HashMap<String, HashMap<String, String>>,
        coord_cache: &mut HashMap<String, Option<crate::obligation::CoordinationBuckets>>,
    ) -> BotListSession {
        let mut result_confirmation_required = None;
        let mut completion_review_required = false;
        let mut queue_reason = None;
        let mut follow_up = None;
        let mut phase_label = None;
        let mut started_at = None;
        let mut ended_at = None;
        let mut resolved_status = summary.status.clone();
        let anchor_message_id = summary.anchor_message_ids.first().cloned();
        let plan_id = (!summary.plan_id.is_empty()).then(|| summary.plan_id.clone());

        let buckets = coord_cache
            .entry(summary.workspace_id.clone())
            .or_insert_with(|| {
                crate::session_projection::load_workspace_session_coordination(
                    &self.data_home,
                    &summary.workspace_id,
                )
            })
            .as_ref();

        let plan = inventory_plan
            .or_else(|| self.read_settled_plan_projection(&summary))
            .or_else(|| self.read_projection_plan(&summary.plan_id).ok());
        let matter_owner = self.project_matter_owner(&summary, plan.as_deref());
        let matter_owned = matter_owner.is_some()
            || summary.matter_id.is_some()
            || plan
                .as_deref()
                .is_some_and(crate::matter::is_matter_owned_plan);
        if let Some(plan) = plan.as_ref() {
            started_at = plan["sessionExecution"]["startedAt"]
                .as_str()
                .map(str::to_owned);
            ended_at = plan["sessionExecution"]["endedAt"]
                .as_str()
                .map(str::to_owned);
            let (lc, human_gate) = crate::session_projection::compute_bot_list_session_lifecycle(
                self,
                plan,
                &summary,
                buckets,
                parent_anchors,
            );
            resolved_status = lc.status.clone();
            phase_label = (!lc.status_label.is_empty()).then_some(lc.status_label);
            follow_up = Some(lc.follow_up);
            if resolved_status == "result_ready" && !summary.accepted {
                result_confirmation_required = Some(!matter_owned && human_gate);
            } else if resolved_status == "waiting_user" {
                if summary.phase == "queued" {
                    queue_reason = dependencies.queue_reason(plan, &summary.workspace_id);
                }
                completion_review_required =
                    !matter_owned && self.compute_completion_review_required(plan, &summary);
            }
        } else if summary.status == "result_ready" && !summary.accepted {
            result_confirmation_required = Some(!matter_owned);
        }

        let run_id = plan
            .as_deref()
            .and_then(|p| p["checkpointRun"].as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| (!summary.session_id.is_empty()).then(|| summary.session_id.clone()));
        let host_status = plan
            .as_deref()
            .and_then(|p| p["delegationOrigin"]["phase"].as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let runtime_id = plan
            .as_deref()
            .and_then(|p| {
                p["delegationOrigin"]["workerRuntimeSelection"]["manifestId"]
                    .as_str()
                    .or_else(|| {
                        p["delegationOrigin"]["workerRuntimeSelection"]["binding"]["kind"].as_str()
                    })
                    .or_else(|| p["delegationOrigin"]["runtimeSpec"]["instanceId"].as_str())
            })
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let model_id = plan
            .as_deref()
            .and_then(|p| {
                p["delegationOrigin"]["workerRuntimeSelection"]["binding"]["model"]
                    .as_str()
                    .or_else(|| p["delegationOrigin"]["modelSelection"]["model"].as_str())
            })
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let worker_conversation_id = plan
            .as_deref()
            .and_then(|p| p["delegationOrigin"]["workerConversationId"].as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                (!summary.conversation_id.is_empty()).then(|| summary.conversation_id.clone())
            });
        let display_title =
            peer_state_kernel::derive_worker_title(&peer_state_kernel::WorkerTitleInput {
                explicit_worker_title: plan
                    .as_deref()
                    .and_then(|p| p["delegationOrigin"]["workerTitle"].as_str()),
                plan_title: (!summary.title.is_empty()).then_some(summary.title.as_str()),
                instruction: plan.as_deref().and_then(|p| p["goal"].as_str()),
                engine_label: runtime_id.as_deref(),
                sibling_run_count: 1,
                ..Default::default()
            });

        BotListSession {
            matter_owner,
            session_id: summary.session_id,
            title: display_title,
            status: resolved_status,
            updated_at: Some(summary.updated_at),
            started_at,
            ended_at,
            result_confirmation_required,
            completion_review_required,
            conversation_id: (!summary.conversation_id.is_empty())
                .then_some(summary.conversation_id),
            queue_reason,
            follow_up,
            phase_label,
            anchor_message_id,
            plan_id,
            run_id,
            host_status,
            runtime_id,
            model_id,
            follow_up_epoch: summary.follow_up_epoch,
            worker_conversation_id,
        }
    }

    pub(crate) fn project_matter_owner(
        &self,
        summary: &WorkSessionSummary,
        plan: Option<&Value>,
    ) -> Option<peer_protocol::project_matter::MatterOwner> {
        let epoch = summary.follow_up_epoch.unwrap_or_default();
        crate::matter::MatterService::new(&self.data_home)
            .session_owner(&summary.workspace_id, &summary.session_id, epoch)
            .ok()
            .flatten()
            .or_else(|| {
                Some(peer_protocol::project_matter::MatterOwner {
                    matter_id: plan?["delegationOrigin"]["matterId"].as_str()?.to_owned(),
                    matter_number: None,
                    follow_up_epoch: epoch,
                    run_available: false,
                })
            })
    }
}
