use super::*;

impl MatterService {
    pub fn matter_handoff_run(&self, scope: &str, args: &Value) -> Result<Value> {
        let id = required_text(args, "matterId")?;
        let operation = required_text(args, "operationId")?;
        validate_key(operation)?;
        if args["unknownOutcome"] == true {
            return Err(MatterError::Rejected("RUN_CLOSED"));
        }
        let brief = required_text(args, "brief")?;
        validate_artifact_text(brief, "brief")?;
        let mut fingerprint = json!(["handoff", id, brief]);
        if let Some(value) = args.get("deliveryContract") {
            fingerprint
                .as_array_mut()
                .ok_or_else(invalid)?
                .push(value.clone());
        }
        if let Some(receipt) = self.replay(scope, operation, &fingerprint)? {
            return Ok(receipt);
        }
        let previous = self.active_run_id(scope, id)?;
        let mode = previous
            .as_ref()
            .and_then(|run| {
                self.meta(id, run)["executionMode"]
                    .as_str()
                    .map(str::to_owned)
            })
            .ok_or(MatterError::Rejected("contract_missing"))?;
        let mut delivery = if mode == "write" {
            DeliveryContract::CodePatch
        } else {
            DeliveryContract::ResearchReport
        };
        if let Some(previous) = &previous {
            let mut meta = self.meta(id, previous);
            if let Some(value) = meta.get("deliveryContract") {
                delivery = parse(value.clone())?;
            }
            if args
                .get("deliveryContract")
                .is_some_and(|v| *v != json!(delivery))
            {
                return Err(MatterError::Rejected("delivery_contract_frozen"));
            }

            if meta["unknownOutcome"] == true {
                return Err(MatterError::Rejected("RUN_CLOSED"));
            }
            meta["closed"] = json!(true);
            MatterFiles::new(&self.home)
                .write_run_meta(id, previous, &meta.to_string())
                .map_err(file_error)?;
            self.release_active_lease(scope, id, Some(previous));
        }
        let run_id = format!("h{}", &crate::sha256_hex(operation.as_bytes())[..20]);
        let session_id = run_id.clone();
        let files = MatterFiles::new(&self.home);
        let written = files
            .write_run_brief(id, &run_id, brief)
            .map_err(file_error)?;
        self.register(scope, id, "run_brief", &run_id, 1, &written)?;
        let spec = self.artifact(scope, id, "spec");
        let report = self.artifact(scope, id, "report");
        let diff = self.artifact(scope, id, "diff");
        let pack = json!({
            "spec": spec,
            "report": report,
            "diff": diff,
            "runBrief": pointer("run_brief", &written),
        });
        let encoded = serde_json::to_string(&pack).map_err(|_| invalid())?;
        if encoded.len() > HANDOFF_PACK_LIMIT {
            return Err(MatterError::ArtifactTooLarge {
                field: "handoff",
                bytes: encoded.len() as u64,
                limit: HANDOFF_PACK_LIMIT as u64,
            });
        }
        let mut meta = json!({
            "runId": run_id,
            "sessionId": session_id,
            "epoch": 0,
            "executionMode": mode,"deliveryContract":delivery,
            "closed": false,
            "unknownOutcome": false,
            "externalSessionAlive": false,
            "previousRunId": previous,
        });
        files
            .write_run_meta(id, &run_id, &meta.to_string())
            .map_err(file_error)?;
        self.with_doc(scope, id, |tx, doc| {
            activate_run(doc, &run_id)?;
            tx.link_run(
                id,
                &session_id,
                0,
                &run_document(&mode, "running", "running", &session_id, &run_id),
            )?;
            Ok(())
        })?;
        self.append_event(
            scope,
            id,
            CollaborationEvent {
                kind: "handoff_run",
                role: "host",
                author: "host",
                run_id: Some(run_id.clone()),
                reply_to: None,
                blocking: false,
                body: "Run handoff recorded.",
                payload: json!({"pack": pack, "bytes": encoded.len()}),
                artifact_path: Some(written.relative_path.clone()),
                artifact_sha: Some(written.sha256.clone()),
                event_id: &event_id(operation, "handoff"),
            },
        )?;
        let lease = self.store.acquire_run_lease(scope, id, &run_id, now_ms())?;
        meta["leaseToken"] = json!(lease.fencing_token);
        files
            .write_run_meta(id, &run_id, &meta.to_string())
            .map_err(file_error)?;
        let detail = self.get(scope, id, &DetailPage::default())?;
        self.remember(
            scope,
            operation,
            &fingerprint,
            json!({
                "ok": true,
                "deduped": false,
                "matterId": id,
                "runId": run_id,
                "previousRunId": previous,
                "leaseToken": lease.fencing_token,
                "handoff": pack,
                "handoffBytes": encoded.len(),
                "lifecycleState": detail["matter"]["lifecycleState"],
                "waitingOn": detail["matter"]["waitingOn"],
            }),
        )
    }
}
