use super::*;

impl MatterService {
    pub(super) fn has_report(&self, scope: &str, id: &str) -> Result<bool> {
        Ok(self.artifact(scope, id, "report").is_some())
    }

    pub(super) fn artifact(&self, scope: &str, id: &str, kind: &str) -> Option<Value> {
        let rows = self.store.latest_matter_artifacts(scope, id).ok()?;
        rows.into_iter()
            .filter(|row| row.kind == kind)
            .max_by_key(|row| row.version)
            .map(|row| {
                json!({
                    "kind": row.kind,
                    "relativePath": row.relative_path,
                    "sha256": row.sha256,
                    "bytes": row.bytes,
                })
            })
    }

    pub(super) fn resolve_artifact_path(
        &self,
        scope: &str,
        id: &str,
        relative: &str,
    ) -> Result<String> {
        let alias = match relative {
            "report" | "report.md" => Some("report"),
            "diff" | "diff.json" => Some("diff"),
            "run-brief" | "run-brief.md" => Some("run_brief"),
            "spec" | "spec.md" => Some("spec"),
            _ => None,
        };
        if artifact_path_allowed(relative) {
            let files = MatterFiles::new(&self.home);
            if files.read_artifact_slice(id, relative, 0, 1).is_ok() {
                return Ok(relative.to_owned());
            }
        }
        if let Some(kind) = alias
            && let Some(path) = self
                .artifact(scope, id, kind)
                .and_then(|row| row["relativePath"].as_str().map(str::to_owned))
        {
            return Ok(path);
        }
        if artifact_path_allowed(relative) {
            return Ok(relative.to_owned());
        }
        Err(invalid())
    }

    pub(super) fn active_run_id(&self, scope: &str, id: &str) -> Result<Option<String>> {
        let doc = self
            .store
            .require(scope, peer_store::matter::MatterQuery::get(id))?;
        Ok(doc["activeRunId"].as_str().map(str::to_owned))
    }

    pub(in crate::matter) fn meta(&self, matter_id: &str, run_id: &str) -> Value {
        let relative = format!("runs/{run_id}/meta.json");
        let Ok(slice) = MatterFiles::new(&self.home).read_artifact_slice(
            matter_id,
            &relative,
            0,
            peer_store::MAX_MATTER_ARTIFACT_BYTES,
        ) else {
            return json!({});
        };
        serde_json::from_slice(&slice.bytes).unwrap_or_else(|_| json!({}))
    }

    pub(super) fn run_closed(&self, matter_id: &str, run_id: &str) -> bool {
        self.meta(matter_id, run_id)["closed"] == true
    }

    pub(super) fn release_active_lease(&self, scope: &str, matter_id: &str, run_id: Option<&str>) {
        let Some(run_id) = run_id else {
            return;
        };
        let token = self.meta(matter_id, run_id)["leaseToken"].as_i64();
        if let Some(token) = token {
            let _ = self.store.release_run_lease(scope, run_id, token, now_ms());
        }
    }

    pub(super) fn register(
        &self,
        scope: &str,
        matter_id: &str,
        kind: &str,
        run_id: &str,
        version: i64,
        written: &WrittenArtifact,
    ) -> Result<()> {
        self.store
            .register_matter_artifact(
                scope,
                MatterArtifactRecord {
                    matter_id: matter_id.to_owned(),
                    kind: kind.to_owned(),
                    run_id: run_id.to_owned(),
                    version,
                    relative_path: written.relative_path.clone(),
                    sha256: written.sha256.clone(),
                    bytes: i64::try_from(written.bytes).unwrap_or(i64::MAX),
                    created_at: now(),
                },
            )
            .map(|_| ())
            .map_err(MatterError::from)
    }

    pub(super) fn append_event(
        &self,
        scope: &str,
        matter_id: &str,
        event: CollaborationEvent<'_>,
    ) -> Result<MatterEventRow> {
        if let Some(existing) = self.find_event(scope, matter_id, event.event_id)? {
            return Ok(existing);
        }
        let row = self
            .store
            .append_matter_event(scope, matter_id, event.into())?;
        self.mirror_event(matter_id, &row);
        Ok(row)
    }

    pub(in crate::matter) fn mirror_event(&self, matter_id: &str, row: &MatterEventRow) {
        let line = serde_json::to_string(&event_json(row)).unwrap_or_default();
        if !line.is_empty() && !line.contains('\n') {
            let _ = MatterFiles::new(&self.home).append_thread_mirror(matter_id, &line);
        }
    }

    pub(super) fn find_event(
        &self,
        scope: &str,
        matter_id: &str,
        event_id: &str,
    ) -> Result<Option<MatterEventRow>> {
        self.require_query(
            scope,
            peer_store::matter::MatterQuery::matter_event(matter_id, event_id),
        )
    }

    pub(super) fn target_run_is_stale(
        &self,
        read: &MatterRead<'_>,
        doc: &Value,
        target: &MatterEventRow,
    ) -> Result<bool> {
        let Some(run) = target.run_id.as_deref() else {
            return Ok(false);
        };
        Ok(doc["activeRunId"].as_str() != Some(run)
            || matches!(doc["status"].as_str(), Some("cancelled" | "delivered"))
            || self.run_closed(&target.matter_id, run)
            || read.run_event_superseded(&target.matter_id, target.seq)?
            || read
                .run_by_identity(&target.matter_id, run, None)?
                .is_some_and(|fact| {
                    matches!(
                        fact["hostStatus"].as_str(),
                        Some("failed" | "cancelled" | "superseded")
                    )
                }))
    }

    pub(super) fn with_doc(
        &self,
        scope: &str,
        id: &str,
        change: impl FnOnce(&peer_store::matter::MatterWrite<'_>, &mut Value) -> Result<()>,
    ) -> Result<()> {
        self.store.write(scope, |tx| {
            let mut doc = tx.get(id)?;
            let versions = current_versions(&doc);
            change(tx, &mut doc)?;
            bump(&mut doc, true);
            tx.replace(id, versions, &doc)?;
            Ok(())
        })
    }

    pub(super) fn replay(
        &self,
        scope: &str,
        operation: &str,
        request: &Value,
    ) -> Result<Option<Value>> {
        let found = self
            .store
            .query(
                scope,
                peer_store::matter::MatterQuery::replay(operation, request),
            )
            .map(Option::flatten)?;
        Ok(found.map(|commit| {
            let mut receipt = commit.receipt;
            receipt["deduped"] = json!(true);
            receipt
        }))
    }

    pub(super) fn remember(
        &self,
        scope: &str,
        operation: &str,
        request: &Value,
        receipt: Value,
    ) -> Result<Value> {
        let commit = self
            .store
            .mutate(scope, operation, request, |_| Ok::<_, MatterError>(receipt))?;
        let mut receipt = commit.receipt;
        if commit.replay {
            receipt["deduped"] = json!(true);
        }
        Ok(receipt)
    }
}
