//! One consumer per physical attempt. No replay across the terminal latch.
use super::*;
use peer_protocol::{driver_ir::*, runtime_harness::RuntimeFrozenIdentity};
use peer_runtime::harness::turn::*;
use std::collections::{HashMap, HashSet};

pub(crate) struct DriverTurnKernel {
    stream: DriverStream,
    attempt: String,
    turn: String,
    next: u64,
    pending: HashSet<String>,
    completed: HashMap<String, ToolCallOutcome>,
    denied: bool,
    gap: bool,
    final_usage: bool,
    pub(crate) terminal: Option<DriverTerminalOutcome>,
    pub(super) proof: Option<DriverStopProof>,
    pub(crate) diagnostics: u64,
    pub(super) artifacts: HashMap<String, String>,
    pub(super) usage: Option<Value>,
    root: Option<std::path::PathBuf>,
}
impl DriverTurnKernel {
    pub(crate) fn new(f: &RuntimeFrozenIdentity, root: Option<&Path>) -> Self {
        Self {
            stream: DriverStream::new(f),
            attempt: f.attempt_id.clone(),
            turn: f.turn_id.clone(),
            next: 1,
            pending: HashSet::new(),
            completed: HashMap::new(),
            denied: false,
            gap: false,
            final_usage: false,
            terminal: None,
            proof: None,
            diagnostics: 0,
            artifacts: HashMap::new(),
            usage: None,
            root: root.map(Path::to_owned),
        }
    }
    pub(crate) fn emit(&mut self, event: DriverEvent) -> Option<DriverEvent> {
        let frame = self.stream.envelope(event);
        self.consume(frame)
    }
    fn consume(&mut self, frame: DriverEventEnvelope) -> Option<DriverEvent> {
        if self.terminal.is_some()
            || frame.attempt_id != self.attempt
            || frame.turn_id.as_ref().is_some_and(|t| t != &self.turn)
            || frame.seq < self.next
        {
            self.diagnostics += 1;
            return None;
        }
        if frame.seq != self.next
            || (self.next == 1) != matches!(frame.event, DriverEvent::Started { .. })
        {
            self.gap = true;
            self.diagnostics += 1;
            return None;
        }
        self.next = self.next.checked_add(1)?;
        let mut event = frame.event;
        match &mut event {
            DriverEvent::Started { .. } | DriverEvent::ContentDelta { .. } => {}
            DriverEvent::ToolCallRequested {
                call_id,
                approval_needed,
                ..
            } => {
                if call_id.is_empty()
                    || self.completed.contains_key(call_id)
                    || (!self.pending.insert(call_id.clone()) && approval_needed.is_none())
                {
                    self.diagnostics += 1;
                    return None;
                }
            }
            DriverEvent::ToolCallCompleted {
                call_id, outcome, ..
            } => {
                if !self.pending.remove(call_id) {
                    self.diagnostics += 1;
                    return None;
                }
                self.denied |= *outcome == ToolCallOutcome::Denied;
                self.completed.insert(call_id.clone(), *outcome);
            }
            DriverEvent::UsageReported { is_final, .. } => {
                let last = *is_final;
                if self.final_usage {
                    return None;
                }
                let Some(mut snapshot) = Self::context_usage(&event) else {
                    self.diagnostics += 1;
                    return None;
                };
                if let Some(previous) = &self.usage {
                    for key in ["used", "size"] {
                        if snapshot.get(key).is_none() && previous.get(key).is_some() {
                            snapshot[key] = previous[key].clone();
                        }
                    }
                }
                self.usage = Some(snapshot);
                self.final_usage = last;
            }
            DriverEvent::ArtifactEmitted {
                artifact_id,
                path,
                sha256,
                bytes,
                ..
            } => {
                let root = self.root.as_ref()?;
                let file = root.join(path.as_ref()?).canonicalize().ok()?;
                if !file.starts_with(root)
                    || !file.is_file()
                    || artifact_id.is_empty()
                    || self.artifacts.contains_key(artifact_id)
                {
                    return None;
                }
                let mut handle = std::fs::File::open(file).ok()?;
                use sha2::{Digest, Sha256};
                let mut hash = Sha256::new();
                let size = std::io::copy(&mut handle, &mut hash).ok()?;
                let digest = format!("{:x}", hash.finalize());
                if *bytes != Some(size) || sha256.as_ref() != Some(&digest) {
                    self.diagnostics += 1;
                    return None;
                }
                self.artifacts.insert(artifact_id.clone(), digest);
            }
            DriverEvent::Finished {
                outcome,
                stop_proof,
                ..
            } => {
                if self.gap
                    || !self.pending.is_empty()
                    || matches!(
                        outcome,
                        DriverTerminalOutcome::Failed {
                            effect_uncertainty: true,
                            ..
                        }
                    )
                {
                    *outcome = DriverTerminalOutcome::OutcomeUnknown {
                        reason: "runtime_attempt_effect_unknown".into(),
                    };
                } else if let DriverTerminalOutcome::Failed { retryable, .. } = outcome {
                    *retryable &= !self.denied;
                }
                self.proof = stop_proof.clone();
                self.terminal = Some(outcome.clone());
            }
        }
        Some(event)
    }
    pub(super) fn context_usage(event: &DriverEvent) -> Option<Value> {
        let DriverEvent::UsageReported {
            uncached_input_tokens,
            cache_read_tokens,
            cache_write_tokens,
            output_tokens,
            context_used,
            context_window,
            accounting_mode,
            ..
        } = event
        else {
            return None;
        };
        let read = cache_read_tokens.unwrap_or_default();
        let write = cache_write_tokens.unwrap_or_default();
        let input = accounting_mode.uncached(
            *uncached_input_tokens,
            *cache_read_tokens,
            *cache_write_tokens,
        );
        if input.is_none() && uncached_input_tokens.is_some() && cache_read_tokens.is_some() {
            return None;
        }
        let mut usage = json!({});
        for (field, value) in [
            // Legacy context displays the vendor count when cache accounting
            // is unavailable. Never infer uncached tokens or a hit rate from it.
            ("inputTokens", input.or(*uncached_input_tokens)),
            ("uncachedInputTokens", input),
            ("cacheReadTokens", *cache_read_tokens),
            ("cacheWriteTokens", *cache_write_tokens),
            ("outputTokens", *output_tokens),
            ("used", *context_used),
            ("size", *context_window),
        ] {
            if let Some(n) = value {
                usage[field] = json!(n);
            }
        }
        if let Some(total) = input
            .and_then(|n| n.checked_add(read)?.checked_add(write))
            .filter(|n| *n > 0 && cache_read_tokens.is_some())
        {
            usage["cacheHitRate"] = json!(read as f64 / total as f64);
        }
        Some(usage)
    }
    pub(crate) fn close(&mut self, code: Option<&str>) -> Result<(), ProjectError> {
        let outcome = match code {
            None => DriverTerminalOutcome::Completed,
            Some("CANCELLED") => DriverTerminalOutcome::Cancelled,
            Some(c) => DriverTerminalOutcome::Failed {
                code: c.into(),
                retryable: false,
                effect_uncertainty: c == "runtime_attempt_effect_unknown",
            },
        };
        if self
            .emit(DriverEvent::Finished {
                outcome,
                stop_proof: self.proof.clone(),
                summary: None,
            })
            .is_none()
        {
            return Err(ProjectError::code("runtime_invalid_transition"));
        }
        if matches!(
            self.terminal,
            Some(DriverTerminalOutcome::OutcomeUnknown { .. })
        ) {
            return Err(ProjectError::code("runtime_attempt_effect_unknown"));
        }
        Ok(())
    }
    pub(crate) fn request(
        &mut self,
        id: &str,
        name: &str,
        approval: Option<DriverApprovalPrompt>,
    ) -> bool {
        self.emit(DriverEvent::ToolCallRequested {
            call_id: id.into(),
            tool_name: name.into(),
            arguments_preview: None,
            approval_needed: approval,
        })
        .is_some()
    }
    pub(crate) fn complete(
        &mut self,
        id: &str,
        name: &str,
        success: bool,
        result: &Value,
        duration: u64,
    ) -> bool {
        let outcome = match result["status"].as_str() {
            Some("denied" | "declined") => ToolCallOutcome::Denied,
            Some("cancelled") => ToolCallOutcome::Cancelled,
            _ if success => ToolCallOutcome::Succeeded,
            _ => ToolCallOutcome::Failed,
        };
        self.emit(DriverEvent::ToolCallCompleted {
            call_id: id.into(),
            tool_name: name.into(),
            outcome,
            result_preview: None,
            error: None,
            duration_ms: Some(duration),
        })
        .is_some()
    }
}

impl DriverTurnKernel {
    pub(super) fn file_receipt(&mut self, id: &str, output: &Value) {
        self.emit(DriverEvent::ArtifactEmitted {
            artifact_id: id.into(),
            kind: ArtifactKind::File,
            path: output["path"].as_str().map(str::to_owned),
            mime_type: None,
            sha256: output["contentHash"].as_str().map(str::to_owned),
            bytes: output["bytes"].as_u64(),
        });
    }
    pub(super) fn native<'a>(
        model: &NativeModel,
        prepared: &'a peer_runtime::model::PreparedRequest<'a>,
        workspace: &str,
        memory: &MemorySendContext,
        tools: &Value,
        cancel: &'a CancellationToken,
    ) -> Result<(Self, NativeSession<'a>), ModelError> {
        let manifest = peer_runtime::manifest::ManifestCatalog::get("peer")
            .ok_or_else(|| ModelError::new("frozen_runtime_unavailable"))?;
        let frozen = FrozenTurn {
            control_fingerprint: None,
            fast_mode: None,
            run_runtime_kind: manifest.kind(),
            runtime_instance_id: "peer-builtin".into(),
            manifest_id: Some(manifest.id.clone()),
            instance_config_fingerprint: None,
            model_provider_id: Some(model.provider_id().into()),
            model: Some(model.model_id().into()),
            effort: model.reasoning_effort().map(str::to_owned),
            profile_revision: None,
            account_scope: None,
            account_usage_revision: None,
            worktree_id: None,
            run_id: memory.turn_id.clone(),
            turn_id: memory.turn_id.clone(),
            attempt_id: uuid::Uuid::new_v4().to_string(),
        };
        let projection = tools
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| t["function"]["name"].as_str().map(str::to_owned))
            .collect::<Vec<_>>();
        let request = DriverTurnRequest {
            frozen: &frozen,
            manifest,
            workspace,
            context: ContextPlan::Native(prepared),
            projection: &projection,
            admitted: &|| {
                memory
                    .direct_projection
                    .as_ref()
                    .is_none_or(|(p, _)| p.check().is_ok())
            },
            cancel,
        };
        let mut k = Self::new(&frozen, Some(&memory.workspace_path));
        let (started, session) = PeerNativeDriver::open(&request)?;
        k.emit(started);
        Ok((k, session))
    }
}

#[cfg(test)]
mod replay;
