//! Host transaction for retiring the ADR 143 journal and its derived copies.
use super::*;
use peer_runtime::parent_coordination::erasure::{ERASED_BODY, redact_archive};

impl SessionSupervisor {
    pub(crate) fn coordination_trace_generation(&self, workspace: &str) -> Option<String> {
        let head = crate::coordination_log::coordination_head(&self.data_home, workspace)?;
        head["erasureGeneration"].as_str().map(str::to_owned)
    }

    pub(crate) fn persist_coordination_trace(
        &self,
        workspace: &str,
        generation: Option<&str>,
        write: impl FnOnce() -> bool,
    ) -> Option<bool> {
        let _transition = self.transition_lock().ok()?;
        if crate::coordination_log::coordination_erasure_pending(&self.data_home, workspace)
            || self.coordination_trace_generation(workspace).as_deref() != generation
        {
            return None;
        }
        Some(write())
    }

    /// A session erases that session's coordination records. With no session, erase
    /// all existing session records in the workspace. The host must hold its lease.
    pub fn erase_parent_coordination(
        &self,
        workspace: &str,
        session: Option<&str>,
    ) -> Result<Option<String>, ProjectError> {
        let _transition = self.transition_lock()?;
        self.erase_parent_coordination_locked(workspace, None)?;
        let mut sessions: Vec<_> = self
            .list_workspace_plans(workspace)
            .into_iter()
            .filter_map(|plan| {
                plan["delegationOrigin"]["sessionId"]
                    .as_str()
                    .map(str::to_owned)
            })
            .filter(|id| session.is_none_or(|session| session == id))
            .collect();
        sessions.sort_unstable();
        sessions.dedup();
        if sessions.is_empty() && session.is_some() {
            return Err(ProjectError::code("out_of_scope"));
        }
        self.erase_parent_coordination_locked(workspace, Some((&sessions, session.is_none())))
    }

    pub(crate) fn resume_parent_erasure(&self, workspace: &str) -> Result<(), ProjectError> {
        let _transition = self.transition_lock()?;
        self.erase_parent_coordination_locked(workspace, None)
            .map(|_| ())
    }

    fn erase_parent_coordination_locked(
        &self,
        workspace: &str,
        selected: Option<(&[String], bool)>,
    ) -> Result<Option<String>, ProjectError> {
        let hub = self
            .parent_coordination
            .as_deref()
            .ok_or_else(|| ProjectError::code("coordination_unavailable"))?;
        hub.erase_parent_coordination(workspace, selected, |dir, sessions, snapshot| {
            let generation = &snapshot.generation;
            let mut identities: HashSet<String> = sessions.iter().cloned().collect();
            for bucket in ["agentMessages", "agentRequests"] {
                for (id, row) in snapshot.state[bucket].as_object().into_iter().flatten() {
                    if row["sessionId"]
                        .as_str()
                        .is_some_and(|id| sessions.iter().any(|selected| selected == id))
                    {
                        identities.insert(id.clone());
                        if let Some(receipt) = row["userDecisionReceipt"]["receiptId"].as_str() {
                            identities.insert(receipt.to_owned());
                        }
                    }
                }
            }
            for mut plan in self.list_workspace_plans(workspace) {
                let origin = &mut plan["delegationOrigin"];
                if !origin["sessionId"]
                    .as_str()
                    .is_some_and(|id| sessions.iter().any(|s| s == id))
                {
                    continue;
                }
                if origin["agentWaitQuestion"].is_string() {
                    origin["agentWaitQuestion"] = json!(ERASED_BODY);
                }
                origin["coordinationErasureGeneration"] = json!(generation);
                self.write_plan(&plan)?;
            }
            for archive in [".coordination-recovery", ".coordination-fence"] {
                scrub_archive(&dir.join(archive), sessions, generation, 0)?;
            }
            let turns = dir.join("turns");
            if turns.exists() {
                if fs::symlink_metadata(&turns)
                    .map_err(io_error)?
                    .file_type()
                    .is_symlink()
                {
                    return Err(ProjectError::code("coordination_erasure_path_invalid"));
                }
                for entry in fs::read_dir(turns).map_err(io_error)? {
                    let entry = entry.map_err(io_error)?;
                    if entry.path().extension().is_some_and(|ext| ext == "json") {
                        scrub_turn_trace(&entry.path(), &identities, generation)?;
                    }
                }
            }
            Ok(())
        })
    }
}

fn scrub_turn_trace(
    path: &Path,
    identities: &HashSet<String>,
    generation: &str,
) -> Result<(), ProjectError> {
    let meta = fs::symlink_metadata(path).map_err(io_error)?;
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() > 16 * 1024 * 1024 {
        return Err(ProjectError::code("coordination_erasure_path_invalid"));
    }
    let raw = fs::read_to_string(path).map_err(io_error)?;
    if !identities.iter().any(|id| raw.contains(id)) {
        return Ok(());
    }
    let mut trace: Value = serde_json::from_str(&raw)
        .map_err(|_| ProjectError::code("coordination_erasure_archive_invalid"))?;
    let Some(fields) = trace.as_object_mut() else {
        return Err(ProjectError::code("coordination_erasure_archive_invalid"));
    };
    if let Some(rounds) = fields.get_mut("rounds").and_then(Value::as_array_mut) {
        for round in rounds {
            if let Some(text) = round.get_mut("text").filter(|text| text.is_string()) {
                *text = json!(ERASED_BODY);
            }
            if let Some(calls) = round.get_mut("toolCalls").and_then(Value::as_array_mut) {
                for call in calls {
                    // Keep audit identity and tool status. A matching trace can carry
                    // derived excerpts in any subsequent call, including nested results.
                    let result = json!({"ok":call["result"]["ok"],"status":call["result"]["status"],"erased":true});
                    if let Some(call) = call.as_object_mut() {
                        call.shift_remove("arguments");
                        call.insert("input".into(), json!({"erased":true}));
                        call.insert("result".into(), result);
                    }
                }
            }
        }
    }
    if let Some(updates) = fields
        .get_mut("publicUpdates")
        .and_then(Value::as_array_mut)
    {
        for update in updates {
            if let Some(text) = update.get_mut("text").filter(|text| text.is_string()) {
                *text = json!(ERASED_BODY);
            }
        }
    }
    fields.shift_remove("providerCheckpoint");
    fields.insert("erasureGeneration".into(), json!(generation));
    atomic_write(path, trace.to_string().as_bytes())
}

fn io_error(err: std::io::Error) -> ProjectError {
    ProjectError::new("coordination_erasure_cleanup_failed", err.to_string())
}

fn scrub_archive(
    path: &Path,
    sessions: &[String],
    generation: &str,
    depth: usize,
) -> Result<(), ProjectError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(io_error(err)),
    };
    if depth > 24 || meta.file_type().is_symlink() {
        return Err(ProjectError::code("coordination_erasure_path_invalid"));
    }
    if meta.is_dir() {
        for entry in fs::read_dir(path).map_err(io_error)? {
            scrub_archive(
                &entry.map_err(io_error)?.path(),
                sessions,
                generation,
                depth + 1,
            )?;
        }
        return Ok(());
    }
    if !meta.is_file() {
        return Err(ProjectError::code("coordination_erasure_path_invalid"));
    }
    let extension = path
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or_default();
    if !matches!(extension, "json" | "jsonl") {
        return Ok(());
    }
    if meta.len() > 64 * 1024 * 1024 {
        return Err(ProjectError::code("coordination_native_resource_limit"));
    }
    let raw = fs::read_to_string(path).map_err(io_error)?;
    let mut output = String::with_capacity(raw.len());
    let mut changed = false;
    if extension == "json" {
        let mut value: Value = serde_json::from_str(&raw)
            .map_err(|_| ProjectError::code("coordination_erasure_archive_invalid"))?;
        changed = redact_archive(&mut value, sessions, generation);
        if changed {
            output = value.to_string();
        }
    } else {
        for line in raw.split_inclusive('\n') {
            if line.trim().is_empty() {
                output.push_str(line);
                continue;
            }
            let mut value: Value = serde_json::from_str(line)
                .map_err(|_| ProjectError::code("coordination_erasure_archive_invalid"))?;
            if redact_archive(&mut value, sessions, generation) {
                output.push_str(&value.to_string());
                output.push('\n');
                changed = true;
            } else {
                output.push_str(line);
            }
        }
    }
    if changed {
        atomic_write(path, output.as_bytes())?;
    }
    Ok(())
}
