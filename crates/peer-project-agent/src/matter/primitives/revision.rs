use super::*;

impl MatterService {
    pub fn read_collaboration_artifact(
        &self,
        scope: &str,
        id: &str,
        relative: &str,
        offset: u64,
        max_bytes: u64,
    ) -> Result<Value> {
        validate_key(id)?;
        let relative = self.resolve_artifact_path(scope, id, relative)?;
        if !artifact_path_allowed(&relative) {
            return Err(invalid());
        }
        let max_bytes = max_bytes.clamp(1, peer_store::MAX_MATTER_ARTIFACT_BYTES);
        let slice = MatterFiles::new(&self.home)
            .read_artifact_slice(id, &relative, offset, max_bytes)
            .map_err(file_error)?;
        let text = String::from_utf8(slice.bytes.clone()).ok();
        let sha = self
            .store
            .latest_matter_artifacts(scope, id)
            .unwrap_or_default()
            .into_iter()
            .find(|row| row.relative_path == relative)
            .map(|row| row.sha256);
        Ok(json!({
            "ok": true,
            "version": VERSION,
            "matterId": id,
            "relativePath": relative,
            "offset": slice.offset,
            "totalBytes": slice.total_bytes,
            "sha256": sha,
            "text": text,
            "truncated": slice.offset + slice.bytes.len() as u64 != slice.total_bytes,
        }))
    }

    pub fn collaboration_events(
        &self,
        scope: &str,
        id: &str,
        after_seq: i64,
        limit: u32,
    ) -> Result<Value> {
        validate_key(id)?;
        let rows = self.store.list_matter_events(scope, id, after_seq, limit)?;
        let latest = self.store.latest_matter_event_seq(scope, id).unwrap_or(0);
        let detail = self.get(scope, id, &DetailPage::default()).ok();
        Ok(json!({
            "ok": true,
            "version": VERSION,
            "matterId": id,
            "latestSeq": latest,
            "lifecycleState": detail.as_ref().map(|row| row["matter"]["lifecycleState"].clone()).unwrap_or(Value::Null),
            "events": rows.iter().map(event_json).collect::<Vec<_>>(),
        }))
    }

    pub fn request_revision(&self, scope: &str, args: &Value) -> Result<Value> {
        self.finish_revision(scope, args, None)
    }

    pub fn request_revision_with_supervisor(
        &self,
        supervisor: &crate::SessionSupervisor,
        scope: &str,
        args: &Value,
        holds_lease: bool,
    ) -> Result<Value> {
        self.finish_revision(scope, args, Some((supervisor, holds_lease)))
    }

    fn finish_revision(
        &self,
        scope: &str,
        args: &Value,
        supervisor: Option<(&crate::SessionSupervisor, bool)>,
    ) -> Result<Value> {
        let mut args = args.clone();
        args["kind"] = json!("revision_request");
        args["authorRole"] = json!("owner");
        if args["body"].is_null() {
            return Err(invalid());
        }
        let value = self.matter_post(scope, &args, "owner")?;
        if !value["deduped"].as_bool().unwrap_or(false)
            && let Some((supervisor, holds_lease)) = supervisor
        {
            self.deliver_run_message(
                supervisor,
                scope,
                required_text(&value, "matterId")?,
                required_text(&value, "eventId")?,
                holds_lease,
            )?;
        }
        Ok(value)
    }
}
