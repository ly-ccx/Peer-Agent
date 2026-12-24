use super::*;

impl MatterService {
    pub(crate) fn deliver_run_message(
        &self,
        supervisor: &crate::SessionSupervisor,
        scope: &str,
        matter_id: &str,
        event_id: &str,
        holds_lease: bool,
    ) -> Result<Option<String>> {
        let delivery = self.read(scope, |read| -> Result<_> {
            let read = read.ok_or(MatterStoreError::NotFound)?;
            let Some(event) = read.matter_event(matter_id, event_id)? else {
                return Ok(None);
            };
            if !matches!(event.kind.as_str(), "reply" | "revision_request") {
                return Ok(None);
            }
            let payload: Value =
                serde_json::from_str(&event.payload_json).map_err(|_| invalid())?;
            let doc = read.get(matter_id)?;
            let Some(run) = event.run_id.as_deref() else {
                return Ok(None);
            };
            // A replay or concurrent handoff must never redirect a persisted
            // message. Recheck the original target for receipts from older hosts.
            if payload["resume"] != true || doc["activeRunId"].as_str() != Some(run) {
                return Ok(None);
            }
            if let Some(reply_to) = &event.reply_to_event_id
                && let Some(target) = read.matter_event(matter_id, reply_to)?
                && self.target_run_is_stale(read, &doc, &target)?
            {
                return Ok(None);
            }
            Ok(Some((event, payload)))
        })?;
        let Some((event, payload)) = delivery else {
            return Ok(None);
        };
        let run_id = event.run_id.ok_or_else(invalid)?;
        let Some(plan) = supervisor.find_plan_by_session(scope, &run_id) else {
            return Ok(None);
        };
        if self.meta(matter_id, &run_id)["deliveredEventId"] == event_id {
            return Ok(None);
        }
        if !holds_lease {
            return Err(MatterError::Rejected("LEASE_REQUIRED"));
        }
        let prior = plan["delegationOrigin"]["followUpEpoch"]
            .as_u64()
            .unwrap_or_default();
        let prior_unknown = self.read(scope, |read| {
            let Some(read) = read else {
                return Ok(false);
            };
            match read.run(matter_id, &run_id, prior) {
                Ok(row) => Ok(row["state"] == "unknown"),
                Err(MatterStoreError::NotFound) => Ok(false),
                Err(error) => Err(error.into()),
            }
        })?;
        if prior_unknown || self.meta(matter_id, &run_id)["unknownOutcome"] == true {
            return Err(MatterError::Rejected("RUN_CLOSED"));
        }
        let mut binding =
            RunBinding::from_previous(&plan["delegationOrigin"], &plan["deliveryBinding"])
                .ok_or_else(invalid)?;
        binding.operation_id = format!("followup:{matter_id}:{event_id}");
        let mut text = format!(
            "{}\n\nMatter {matter_id} run {run_id}. Continue in this same run and worktree.",
            event.body
        );
        if let Some(items) = payload["mustFix"].as_array() {
            text.push_str("\nmustFix:\n");
            for item in items.iter().filter_map(Value::as_str) {
                text.push_str("- ");
                text.push_str(item);
                text.push('\n');
            }
        }
        text.push_str(&format!("\neventId: {event_id}\n"));
        let text: String = text.chars().take(7_600).collect();
        let text = format!(
            "{text}\n\nAuthoritative specification: spec.md\nUse the mounted Matter reader for spec.md and report.md if applicable."
        );
        let anchors = vec![matter_id.to_owned()];
        let sender =
            crate::supervisor::SessionMessageSender::from_matter_author_role(&event.author_role);
        let outcome = supervisor
            .message_matter_session(
                crate::MessageSessionRequest {
                    workspace_id: scope,
                    session_id: &run_id,
                    text: &text,
                    intent: "amend",
                    expected_epoch: plan["delegationOrigin"]["followUpEpoch"].as_u64(),
                    anchor_message_ids: anchors,
                    worker_model_selection: None,
                    holds_lease: true,
                },
                binding,
                None,
                sender,
            )
            .map_err(MatterError::RuntimeRejected)?;
        let summary = &outcome.summary;
        let next_session = &summary.session_id;
        let next_epoch = summary.follow_up_epoch.unwrap_or_default();
        if next_session != &run_id || next_epoch != prior {
            let next_plan = supervisor
                .find_plan_by_session(scope, next_session)
                .ok_or(MatterStoreError::NotFound)?;
            self.with_doc(scope, matter_id, |tx, doc| {
                // A follow-up cannot settle the previous execution or manufacture
                // a stop receipt. Both are preconditions of the preparation CAS.
                if tx.run(matter_id, &run_id, prior)?["state"] != "settled" {
                    return Err(MatterError::Rejected("RUN_CLOSED"));
                }
                let reserved = tx.run(matter_id, next_session, next_epoch)?;
                if !next_plan["checkpointRun"].is_string()
                    || reserved["runId"] != next_plan["checkpointRun"]
                    || reserved["planId"] != next_plan["planId"]
                {
                    return Err(MatterError::Rejected("DISPATCH_OUTCOME_UNKNOWN"));
                }
                if doc["activeRunId"] == reserved["runId"] {
                    activate_run(doc, reserved["runId"].as_str().ok_or_else(invalid)?)?;
                }
                Ok(())
            })?;
        }
        let mut meta = self.meta(matter_id, &run_id);
        meta["deliveredEventId"] = json!(event_id);
        MatterFiles::new(&self.home)
            .write_run_meta(matter_id, &run_id, &meta.to_string())
            .map_err(file_error)?;
        Ok(Some(next_session.clone()))
    }

    pub fn read_isolated_output(
        &self,
        host: &crate::NativeProjectHost,
        scope: &str,
        id: &str,
        run: &str,
        epoch: u64,
    ) -> Result<Value> {
        if !host.holds_lease(scope) || host.data_home() != self.home {
            return Err(MatterError::Rejected("owner_lease_required"));
        }
        let body = self.store.read(scope, |r| {
            r.ok_or(MatterStoreError::NotFound)?
                .isolated_output(id, run, epoch)
        })?;
        Ok(json!({"ok":true,"matterId":id,"runId":run,"epoch":epoch,"body":body}))
    }

    pub fn handoff_supervised(
        &self,
        supervisor: &crate::SessionSupervisor,
        turn: &LiveDispatch<'_>,
        args: &Value,
    ) -> Result<Value> {
        if args.get("upgrade_request").is_some()
            || [
                "executionMode",
                "readOnly",
                "workspaceMode",
                "grantOrigin",
                "execution_mode",
                "read_only",
            ]
            .iter()
            .any(|key| args.get(key).is_some())
        {
            return Err(MatterError::Rejected("independent_approval_required"));
        }
        if let Some(input) = args.get("upgradeToWrite")
            && (args.get("narrow").is_some()
                || args.get("approvalDigest").is_some()
                || !input.as_object().is_some_and(|fields| {
                    fields.iter().all(|(key, value)| {
                        matches!(
                            key.as_str(),
                            "targetRepo" | "baseRef" | "workspaceBinding" | "isolation"
                        ) && value.is_string()
                    })
                }))
        {
            return Err(MatterError::Rejected("invalid_upgrade"));
        }
        self.handoff_inner(supervisor, turn, args, false)
    }

    /// Resolve a Matter UUID or numeric shorthand (`"4"` / `"#4"`) strictly
    /// within `scope`.
    pub fn resolve_matter_id(&self, scope: &str, raw: &str) -> Result<String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(invalid());
        }
        let numeric = trimmed
            .strip_prefix('#')
            .unwrap_or(trimmed)
            .parse::<u64>()
            .ok();
        Ok(self.store.read(scope, |read| {
            let read = read.ok_or(MatterStoreError::NotFound)?;
            if let Some(number) = numeric {
                let doc = read.get_by_number(number)?;
                return doc["matterId"]
                    .as_str()
                    .map(str::to_owned)
                    .ok_or(MatterStoreError::NotFound);
            }
            let doc = read.get(trimmed)?;
            doc["matterId"]
                .as_str()
                .map(str::to_owned)
                .ok_or(MatterStoreError::NotFound)
        })?)
    }
}
impl MatterService {
    pub fn post_supervised(
        &self,
        supervisor: &crate::SessionSupervisor,
        scope: &str,
        holds_lease: bool,
        args: &Value,
    ) -> Result<Value> {
        self.post_supervised_with_delivery(supervisor, scope, holds_lease, args)
            .map(|(value, _)| value)
    }

    pub(crate) fn post_supervised_with_delivery(
        &self,
        supervisor: &crate::SessionSupervisor,
        scope: &str,
        holds_lease: bool,
        args: &Value,
    ) -> Result<(Value, Option<String>)> {
        let raw_id = required_text(args, "matterId")?;
        let id = self.resolve_matter_id(scope, raw_id)?;
        let mut resolved = args.clone();
        resolved["matterId"] = json!(id);
        resolved["authorRole"] = json!("parent_bot");
        let value = self.matter_post(scope, &resolved, "parent_bot")?;
        if value["circuitBreakerTripped"] == true {
            return Ok((value, None));
        }
        let delivered = self.deliver_run_message(
            supervisor,
            scope,
            &id,
            required_text(&value, "eventId")?,
            holds_lease,
        )?;
        Ok((value, delivered))
    }
}
