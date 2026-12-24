use super::*;

impl MatterService {
    pub fn matter_dispatch(&self, scope: &str, args: &Value) -> Result<Value> {
        if args.get("profile").is_some() {
            return Err(MatterError::Rejected("SUPERVISED_DISPATCH_REQUIRED"));
        }
        let request = self.dispatch_request(args)?;
        if args["isolation"] == "worktree" {
            return Err(MatterError::Rejected("SUPERVISED_WORKTREE_REQUIRED"));
        }
        let delivery = args
            .get("deliveryContract")
            .cloned()
            .map(serde_json::from_value::<DeliveryContract>)
            .transpose()
            .map_err(|_| invalid())?;
        let mut fingerprint = json!({
            "title": request.title,
            "goal": request.goal,
            "constraints": request.constraints,
            "doneMeans": request.done_means,
            "specBody": request.spec_body,
            "instruction": request.instruction,
            "workspaceMode": request.workspace_mode,
            "targetRepo": request.target_repo,
            "baseRef": request.base_ref,
            "baseSha": request.base_sha,
        });
        if let Some(contract) = delivery {
            fingerprint["deliveryContract"] = json!(contract);
        }
        if let Some(receipt) = self.replay(scope, request.operation_id, &fingerprint)? {
            return Ok(receipt);
        }
        let access_mode = if let Some(mode) = request.access_mode {
            mode
        } else if request.workspace_mode_explicit == Some("read_only")
            || args["isolation"] == "read_only"
        {
            contract::AccessMode::ReadOnly
        } else if request.workspace_mode_explicit.is_some() {
            contract::AccessMode::WorkspaceWrite
        } else if delivery == Some(DeliveryContract::ResearchReport) {
            contract::AccessMode::ReadOnly
        } else {
            contract::AccessMode::WorkspaceWrite
        };
        let read_only = access_mode == contract::AccessMode::ReadOnly;
        let effective_task_kind = request.task_kind.unwrap_or(if read_only {
            contract::TaskKind::Research
        } else {
            contract::TaskKind::General
        });
        let effective_delivery = delivery.unwrap_or(if read_only {
            DeliveryContract::ResearchReport
        } else {
            DeliveryContract::ConditionalFix
        });
        let frozen = ExecutionContract::root_orthogonal(
            effective_task_kind,
            access_mode,
            contract::WorkspaceBinding::InPlace,
            effective_delivery,
            request.operation_id,
        )?;
        frozen.validate_delivery(false)?;
        let brief = Brief {
            title: request.title.to_owned(),
            goal: request.goal.to_owned(),
            constraints: request.constraints.clone(),
            done_means: DoneMeans::Text(request.done_means.clone()),
        };
        let created = self.create_user(scope, &create_operation(request.operation_id), brief)?;
        let matter_id = created.receipt["matterId"]
            .as_str()
            .ok_or_else(invalid)?
            .to_owned();
        let run_id = run_id_for(request.operation_id);
        let session_id = run_id.clone();
        let files = MatterFiles::new(&self.home);
        let spec = render_spec(&request, frozen.delivery());
        let written = files.write_spec(&matter_id, 1, &spec).map_err(file_error)?;
        self.register(scope, &matter_id, "spec", "", 1, &written)?;
        let worktree = request
            .target_repo
            .filter(|path| Path::new(path).is_dir())
            .map(str::to_owned);
        let execution_mode = if read_only {
            "read_only_research"
        } else {
            "write"
        };
        let mut meta = json!({
            "runId": run_id,
            "sessionId": session_id,
            "epoch": 0,
            "executionMode": execution_mode,"deliveryContract":frozen.delivery(),
            "closed": false,
            "unknownOutcome": false,
            "externalSessionAlive": false,
            "baseSha": request.base_sha.unwrap_or(""),
            "baseRef": request.base_ref.unwrap_or(""),
            "workspaceMode": request.workspace_mode,
        });
        if let Some(path) = &worktree {
            meta["worktree"] = json!(path);
        }
        files
            .write_run_meta(&matter_id, &run_id, &meta.to_string())
            .map_err(file_error)?;
        self.with_doc(scope, &matter_id, |tx, doc| {
            activate_run(doc, &run_id)?;
            tx.link_run(&matter_id, &session_id, 0, &{
                let mut row =
                    run_document(execution_mode, "running", "running", &session_id, &run_id);
                row["executionContract"] = json!(frozen);
                row
            })?;
            Ok(())
        })?;
        self.append_event(
            scope,
            &matter_id,
            CollaborationEvent {
                kind: "run_started",
                role: "host",
                author: "host",
                run_id: Some(run_id.clone()),
                reply_to: None,
                blocking: false,
                body: "Run started.",
                payload: json!({"runId": run_id, "sessionId": session_id}),
                artifact_path: Some(written.relative_path.clone()),
                artifact_sha: Some(written.sha256.clone()),
                event_id: &event_id(request.operation_id, "run"),
            },
        )?;
        let lease = self
            .store
            .acquire_run_lease(scope, &matter_id, &run_id, now_ms())?;
        meta["leaseToken"] = json!(lease.fencing_token);
        files
            .write_run_meta(&matter_id, &run_id, &meta.to_string())
            .map_err(file_error)?;
        let receipt = json!({
            "ok": true,
            "matterId": matter_id,
            "runId": run_id,
            "deduped": false,
            "revision": 2,
            "leaseToken": lease.fencing_token,
            "specArtifact": pointer("spec", &written),
        });
        self.remember(scope, request.operation_id, &fingerprint, receipt)
    }
}
impl MatterService {
    pub(super) fn dispatch_request<'a>(&self, args: &'a Value) -> Result<DispatchRequest<'a>> {
        let operation_id = required_text(args, "operationId")?;
        validate_key(operation_id)?;
        let title = required_text(args, "title")?;
        let worker_title = args
            .get("workerTitle")
            .or_else(|| args.get("worker_title"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(wt) = worker_title {
            validate_text(wt, 120)?;
        }
        let goal = required_text(args, "goal")?;
        validate_text(title, 240)?;
        validate_text(goal, MAX_TEXT)?;
        let constraints = args["constraints"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_owned))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if constraints.len() > 16 {
            return Err(invalid());
        }
        for constraint in &constraints {
            validate_text(constraint, 1000)?;
        }
        let done_means = args["doneMeans"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .or_else(|| args["doneMeans"].as_str().map(str::to_owned))
            .ok_or_else(invalid)?;
        validate_text(&done_means, 1000)?;
        let spec_body = required_text(args, "specBody")?;
        validate_artifact_text(spec_body, "specBody")?;
        let workspace_mode_explicit = match args.get("workspaceMode") {
            None | Some(Value::Null) => None,
            Some(value) => {
                let mode = value.as_str().ok_or_else(invalid)?;
                if !matches!(
                    mode,
                    "worktree" | "git_worktree" | "in_place" | "shared_workspace" | "read_only"
                ) {
                    return Err(invalid());
                }
                Some(mode)
            }
        };
        let workspace_mode = workspace_mode_explicit.unwrap_or("worktree");
        let task_kind = match args.get("taskKind") {
            None | Some(Value::Null) => None,
            Some(value) => {
                let raw = value.as_str().ok_or_else(invalid)?;
                Some(contract::TaskKind::parse_compat(raw).ok_or_else(invalid)?)
            }
        };
        let access_mode = match args.get("accessMode") {
            None | Some(Value::Null) => None,
            Some(value) => Some(
                serde_json::from_value::<contract::AccessMode>(value.clone())
                    .map_err(|_| invalid())?,
            ),
        };
        let workspace_binding = match args.get("workspaceBinding") {
            None | Some(Value::Null) => None,
            Some(value) => Some(
                serde_json::from_value::<contract::WorkspaceBinding>(value.clone())
                    .map_err(|_| invalid())?,
            ),
        };
        if let Some(instruction) = args["instruction"].as_str() {
            validate_artifact_text(instruction, "instruction")?;
        }
        let target_repo = match args.get("targetRepo") {
            None | Some(Value::Null) => None,
            Some(value) => Some(value.as_str().ok_or_else(invalid)?),
        };
        Ok(DispatchRequest {
            operation_id,
            title,
            worker_title,
            goal,
            constraints,
            done_means,
            spec_body,
            instruction: args["instruction"].as_str(),
            workspace_mode,
            workspace_mode_explicit,
            task_kind,
            access_mode,
            workspace_binding,
            target_repo,
            base_ref: args["baseRef"].as_str(),
            base_sha: args["baseSha"].as_str(),
        })
    }
}
