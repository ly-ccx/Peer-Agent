//! Publish the authoritative Matter specification and worker report files.

use super::*;
use peer_store::{
    MAX_MATTER_ARTIFACT_BYTES, MatterFileError, MatterFiles, WrittenArtifact,
    matter::{MatterArtifactRecord, MatterStore},
};
use std::path::Path;

pub(crate) fn validate_artifact_text(text: &str, field: &'static str) -> Result<()> {
    if text.trim().is_empty()
        || text
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\t' | '\n' | '\r'))
        || crate::memory::memory_secret_reason(text).is_some()
        || peer_store::memory_markdown::redact_credential_text(text) != text
    {
        return Err(invalid());
    }
    let bytes = text.len() as u64;
    if bytes > MAX_MATTER_ARTIFACT_BYTES {
        return Err(MatterError::ArtifactTooLarge {
            field,
            bytes,
            limit: MAX_MATTER_ARTIFACT_BYTES,
        });
    }
    Ok(())
}

pub(super) fn render_matter_spec(doc: &Value, instruction: &str) -> String {
    let constraints = doc["constraints"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(|item| format!("- {item}"))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    format!(
        "# {}\n\n## Goal\n{}\n\n## Constraints\n{}\n\n## Acceptance\n{}\n\n## Instruction\n{}\n",
        doc["title"].as_str().unwrap_or(""),
        doc["goal"].as_str().unwrap_or(""),
        constraints,
        doc["doneMeans"],
        instruction
    )
}

pub(super) fn absolute_artifact(
    home: &Path,
    matter_id: &str,
    relative: &str,
) -> Option<std::path::PathBuf> {
    MatterFiles::new(home)
        .managed_path(matter_id, relative)
        .ok()
}

const DELIVERY_SENTENCE: &str = "Put your complete delivery report in your final message. The host automatically stores it as report.md. No separate submission tool is needed. An empty report does not complete the task.\n";

pub(super) fn specification_brief(
    instruction: &str,
    relative: &str,
    sha: &str,
    absolute: Option<&Path>,
) -> String {
    let absolute = absolute
        .map(|path| format!("absolutePath: {}\n", path.display()))
        .unwrap_or_default();
    format!(
        "{instruction}\n\nAuthoritative specification: {relative}\n{absolute}sha256: {sha}\nRead that file with read_file. Use absolutePath when it is present, or `{relative}` when the Git worktree does not contain the file. The host resolves the relative name to this Matter file and does not copy it into the worktree.\nThis message does not include the specification text.\n{DELIVERY_SENTENCE}"
    )
}

pub(super) fn bounded_handoff_text(full: &str, spec_path: &str, absolute: Option<&Path>) -> String {
    let absolute = absolute
        .map(|path| format!("absolutePath: {}\n", path.display()))
        .unwrap_or_default();
    if full.chars().count() <= 3_500 {
        return format!(
            "{full}\n\nspecPath: {spec_path}\n{absolute}Read that file with read_file. The host resolves the relative name to this Matter file and does not copy it into the worktree.\n{DELIVERY_SENTENCE}"
        );
    }
    let head: String = full.chars().take(1_200).collect();
    format!(
        "{head}\n\nThe full specification is {chars} characters and continues in `{spec_path}`.\n{absolute}Read that file with read_file. This excerpt is not the complete specification.\n{DELIVERY_SENTENCE}",
        chars = full.chars().count()
    )
}

/// Stored summaries for external workers exclude native file instructions.
pub(crate) fn specification_assignment(brief: &str) -> std::borrow::Cow<'_, str> {
    const LEGACY_HANDOFF: &str = "Continue from the stored Matter files.";
    if let Some(pack) = brief.strip_prefix(LEGACY_HANDOFF) {
        let assignment = serde_json::from_str::<Value>(pack.trim_start())
            .ok()
            .and_then(|pack| pack["brief"].as_str().map(str::to_owned))
            .filter(|brief| !brief.trim().is_empty() && !brief.contains(".peer-agent"));
        return assignment.map_or_else(|| LEGACY_HANDOFF.into(), Into::into);
    }
    // Older follow-ups appended a native file hint after the user reply.
    let brief = if let Some((assignment, hint)) = brief.rsplit_once("\n\nMatter ")
        && hint.contains("Continue in this same run and worktree. Read spec.md")
        && hint.contains("absolutePath")
    {
        assignment
    } else {
        brief
    };
    [
        "\n\nAuthoritative specification:",
        "\n\nspecPath:",
        "\n\nThe full specification is",
    ]
    .iter()
    .filter_map(|marker| brief.find(marker))
    .min()
    .map_or(brief, |end| &brief[..end])
    .into()
}

const INLINE_WORKER_SPEC_BYTES: u64 = 16 * 1024;

pub(crate) struct WorkerSpecification {
    pub(crate) revision: u64,
    pub(crate) artifact: MatterArtifactRecord,
    pub(crate) number: Value,
}

impl WorkerSpecification {
    pub(crate) fn load(
        home: &Path,
        scope: &str,
        matter: &str,
        revision: u64,
    ) -> std::result::Result<Self, crate::ProjectError> {
        let (doc, artifact) = MatterStore::new(home)
            .require(
                scope,
                peer_store::matter::MatterQuery::get(matter).and(
                    peer_store::matter::MatterQuery::latest_matter_artifacts(matter),
                ),
            )
            .map(|(doc, artifacts)| {
                (
                    doc,
                    artifacts.into_iter().find(|artifact| {
                        artifact.kind == "spec" && u64::try_from(artifact.version) == Ok(revision)
                    }),
                )
            })
            .map_err(|_| crate::ProjectError::code("matter_worker_spec_unavailable"))?;
        let artifact = artifact
            .filter(|_| doc["briefRevision"].as_u64() == Some(revision))
            .ok_or_else(|| crate::ProjectError::code("matter_worker_spec_changed"))?;
        Ok(Self {
            revision,
            artifact,
            number: doc["number"].clone(),
        })
    }

    pub(crate) fn header(&self) -> String {
        format!(
            "Matter {} (matterId: {}, briefRevision: {}, spec.sha256: {}, specBytes: {}).",
            self.number,
            self.artifact.matter_id,
            self.revision,
            self.artifact.sha256,
            self.artifact.bytes,
        )
    }

    #[cfg(test)]
    pub(crate) fn mcp_prompt(&self, submit: bool) -> String {
        self.mcp_prompt_for_binding(submit, false)
    }

    pub(crate) fn cli_prompt_for_binding(&self, is_worktree: bool) -> String {
        let location = if is_worktree {
            "Use the assigned Git worktree. After finishing code edits and checks, commit all task-local changes cleanly using \"$PEER_CLI_BIN\" matter commit --all --message \"<summary>\" --json (or --paths <file1,file2>) BEFORE calling matter submit (do not rely on raw git add/commit inside a sandboxed shell; zero commits is valid when no code change is needed). Write any temporary screenshots or scratch artifacts inside \"$PEER_WORKER_SCRATCH_DIR\" (never under ~/.gemini or protected home directories)."
        } else {
            "Use the authorized workspace. Write any temporary scratch artifacts inside \"$PEER_WORKER_SCRATCH_DIR\" (never under ~/.gemini or protected home directories)."
        };
        format!(
            "{}\n{location} Read \"$PEER_CLI_BIN\" matter read --include-spec --json. Follow specNextOffset with --spec-offset until complete and verify SHA-256 against the bound digest. Submit using \"$PEER_CLI_BIN\" matter submit --short-summary <summary> --report-file - --json with the complete report on stdin. Reconcile unknown submission results before any retry.\n{}\n{}",
            self.header(),
            peer_policy::READONLY_GIT_HISTORY_AND_WORKTREE_RULE,
            peer_policy::ANTI_LAZY_ESCALATION_RULE,
        )
    }
    pub(crate) fn mcp_prompt_for_binding(&self, submit: bool, is_worktree: bool) -> String {
        let delivery = if submit {
            "When done, call peer_control matter_submit with operation_id, short_summary, and the complete report_body. Reconcile an unknown submission before retrying."
        } else {
            "Put the complete delivery report in your final reply. The host stores it as report.md."
        };
        let workspace_guidance = if is_worktree {
            "Perform repository edits, commands, and verification in the current managed Git worktree; when committing code changes inside this isolated worktree, prefer the host-managed peer_control commit_task_changes tool instead of raw git add/git commit inside the sandboxed shell (having zero commits is valid when no code change is needed)."
        } else {
            "Complete the requested local operations, investigation, and verification directly in the current authorized workspace and write a clear report; do not create unnecessary git commits."
        };
        format!(
            "{}\nFirst call matter_read on the current session's peer_control MCP tools with {{\"include_spec\":true}}. While specNextOffset is non-null, repeat with include_spec and spec_offset set to that value. Read the complete specification and check its SHA-256 against the bound digest. Use the MCP tool directly. Do not use native file tools to read the host data directory. {}\n{}\n{}\n{}",
            self.header(),
            workspace_guidance,
            peer_policy::READONLY_GIT_HISTORY_AND_WORKTREE_RULE,
            peer_policy::ANTI_LAZY_ESCALATION_RULE,
            delivery,
        )
    }

    #[cfg(test)]
    pub(crate) fn inline_prompt(&self, home: &Path) -> std::result::Result<String, &'static str> {
        self.inline_prompt_for_binding(home, false)
    }

    pub(crate) fn inline_prompt_for_binding(
        &self,
        home: &Path,
        is_worktree: bool,
    ) -> std::result::Result<String, &'static str> {
        if u64::try_from(self.artifact.bytes).map_or(true, |bytes| bytes > INLINE_WORKER_SPEC_BYTES)
        {
            return Err("matter_worker_spec_mcp_required");
        }
        let path = format!("spec/v{}.md", self.revision);
        let slice = MatterFiles::new(home)
            .read_artifact_slice(&self.artifact.matter_id, &path, 0, INLINE_WORKER_SPEC_BYTES)
            .map_err(|_| "matter_worker_spec_unavailable")?;
        if slice.bytes.len() as u64 != slice.total_bytes
            || i64::try_from(slice.total_bytes) != Ok(self.artifact.bytes)
            || crate::sha256_hex(&slice.bytes) != self.artifact.sha256
        {
            return Err("matter_worker_spec_changed");
        }
        let text = String::from_utf8(slice.bytes).map_err(|_| "matter_worker_spec_unavailable")?;
        validate_artifact_text(&text, "spec").map_err(|_| "matter_worker_spec_unavailable")?;
        let workspace_guidance = if is_worktree {
            "Perform repository work in the current managed Git worktree (when committing code changes, prefer commit_task_changes instead of raw git add/commit inside a sandboxed shell; zero commits is valid when no code change is needed) and deliver the full report in your final reply."
        } else {
            "Complete the requested local work directly in the current authorized workspace (no unnecessary git commits needed) and deliver the full report in your final reply."
        };
        Ok(format!(
            "{}\nThe complete authoritative specification follows as task context. {}\n{}\n{}\n\n{}",
            self.header(),
            workspace_guidance,
            peer_policy::READONLY_GIT_HISTORY_AND_WORKTREE_RULE,
            peer_policy::ANTI_LAZY_ESCALATION_RULE,
            text,
        ))
    }
}

pub(crate) const MISSING_DELIVERY: &str = "The delegated task ended without a valid delivery report (artifact_invalid: missing_delivery_report). The final reply was empty and there was no submitted report.";

pub(crate) fn project_external_delivery(
    home: &Path,
    scope: &str,
    plan: &mut Value,
) -> std::result::Result<bool, &'static str> {
    let Some(matter) = plan["delegationOrigin"]["matterId"].as_str() else {
        return Ok(false);
    };
    let run = canonical_matter_run_id(plan).ok_or("matter_delivery_scope_unavailable")?;
    let epoch = plan["delegationOrigin"]["followUpEpoch"]
        .as_u64()
        .unwrap_or_default();
    let receipt = MatterStore::new(home)
        .require(
            scope,
            peer_store::matter::MatterQuery::worker_submission(matter, run, epoch),
        )
        .map_err(|_| "matter_delivery_lookup_failed")?;
    let Some(receipt) = receipt else {
        return Ok(false);
    };
    let report = &receipt["reportArtifact"];
    let diff = &receipt["diffArtifact"];
    for artifact in [report, diff] {
        let path = artifact["relativePath"]
            .as_str()
            .ok_or("matter_delivery_artifact_unavailable")?;
        let slice = MatterFiles::new(home)
            .read_artifact_slice(matter, path, 0, MAX_MATTER_ARTIFACT_BYTES)
            .map_err(|_| "matter_delivery_artifact_unavailable")?;
        if slice.total_bytes != slice.bytes.len() as u64
            || artifact["bytes"].as_u64() != Some(slice.total_bytes)
            || artifact["sha256"].as_str() != Some(crate::sha256_hex(&slice.bytes).as_str())
        {
            return Err("matter_delivery_artifact_unavailable");
        }
    }
    let origin = &mut plan["delegationOrigin"];
    origin["reportPath"] = report["relativePath"].clone();
    origin["reportBytes"] = report["bytes"].clone();
    origin["reportVersion"] = receipt["reportVersion"].clone();
    origin["diffPath"] = diff["relativePath"].clone();
    origin["diffSummary"] = receipt["diffSummary"].clone();
    Ok(true)
}

pub(crate) fn ensure_matter_delivery(
    home: &Path,
    plan: &Value,
    output: &str,
) -> std::result::Result<Option<String>, String> {
    if plan["delegationOrigin"]["matterId"]
        .as_str()
        .is_none_or(|id| id.is_empty())
    {
        return Ok(None);
    }
    if !output.trim().is_empty() {
        return Ok(Some(output.to_owned()));
    }
    let matter = plan["delegationOrigin"]["matterId"]
        .as_str()
        .unwrap_or_default();
    if let Some(run) = canonical_matter_run_id(plan) {
        let relative = format!("runs/{run}/report.md");
        if let Ok(slice) = MatterFiles::new(home).read_artifact_slice(
            matter,
            &relative,
            0,
            MAX_MATTER_ARTIFACT_BYTES,
        ) && let Ok(text) = String::from_utf8(slice.bytes)
            && !text.trim().is_empty()
        {
            return Ok(Some(text));
        }
    }
    Err(MISSING_DELIVERY.to_owned())
}

pub(super) fn validate_control_spec(text: &str) -> Result<()> {
    if text.len() > 32768 {
        return Err(invalid());
    }
    validate_artifact_text(text, "specBody")
}

fn spec_pointer(result: &mut Value, version: u64, bytes: u64) {
    result["specRevision"] = json!(version);
    result["specRef"] = json!(format!("spec/v{version}.md"));
    result["bytes"] = json!(bytes);
}

pub(super) fn duplicate_spec(
    tx: &MatterRead<'_>,
    doc: &Value,
    body: Option<&str>,
) -> Result<Value> {
    duplicate_spec_from(tx.latest_matter_artifacts(matter_id(doc)?)?, doc, body)
}
pub(super) fn duplicate_spec_from(
    artifacts: Vec<peer_store::matter::MatterArtifactRecord>,
    doc: &Value,
    body: Option<&str>,
) -> Result<Value> {
    let revision = doc["briefRevision"].as_u64().ok_or_else(invalid)?;
    let spec = artifacts
        .into_iter()
        .find(|a| a.kind == "spec" && a.version == revision as i64)
        .ok_or(MatterError::Rejected("SOURCE_UNAVAILABLE"))?;
    if body.is_some_and(|s| crate::sha256_hex(s.as_bytes()) != spec.sha256) {
        return Err(MatterError::Rejected("VERSION_CONFLICT"));
    }
    let mut result = duplicate_receipt(doc);
    spec_pointer(&mut result, revision, spec.bytes as u64);
    Ok(result)
}

pub(super) fn register_spec(
    home: &Path,
    tx: &MatterWrite<'_>,
    doc: &Value,
    text: &str,
    result: &mut Value,
) -> Result<()> {
    let id = matter_id(doc)?;
    let revision = doc["briefRevision"].as_u64().ok_or_else(invalid)?;
    validate_artifact_text(text, "spec")?;
    let written = MatterFiles::new(home)
        .write_spec(id, revision, text)
        .map_err(|_| MatterError::Rejected("SOURCE_UNAVAILABLE"))?;
    tx.register_matter_artifact(spec_record(id, revision, &written))?;
    spec_pointer(result, revision, written.bytes);
    Ok(())
}

impl MatterService {
    pub(crate) fn revise_spec(
        &self,
        scope: &str,
        id: &str,
        op_id: &str,
        p: &Value,
        owner: bool,
    ) -> Result<Value> {
        let text = p["spec_body"].as_str().ok_or_else(invalid)?;
        validate_control_spec(text)?;
        let expected = p
            .get("expected_revision")
            .map(|v| v.as_u64().filter(|n| *n > 0).ok_or_else(invalid))
            .transpose()?;
        let op = Operation {
            scope,
            id: op_id,
            actor: if owner {
                Actor::User
            } else {
                Actor::MainBot(op_id)
            },
            memory_refs: &[],
        };
        let fingerprint = json!([
            "spec_write",
            id,
            expected,
            crate::sha256_hex(text.as_bytes())
        ]);
        let commit = self.mutate(&op, &fingerprint, |tx| {
            let mut doc = tx.get(id)?;
            if require_active(&doc).is_err() || doc["settledAt"].is_string() {
                return Err(MatterError::Rejected("ALREADY_TERMINAL"));
            }
            let versions = current_versions(&doc);
            if expected.is_some_and(|v| v != versions.revision) {
                return Err(MatterError::Rejected("VERSION_CONFLICT"));
            }
            crate::orchestration::workbench::guard_matter(tx, id)?;
            if tx.has_dispatch_intent(id)? || !tx.runs(id, 0, 1, true)?.is_empty() {
                return Err(MatterError::Rejected("EXECUTION_CONFLICT"));
            }
            decision_gate::brief_changed(tx, id, &mut doc)?;
            reset_verified_criteria(&mut doc);
            doc["briefRevision"] = json!(versions.brief_revision.ok_or_else(invalid)? + 1);
            bump(&mut doc, true);
            let evidence = json!({
                "targetRevision": doc["briefRevision"],
                "specSha256": crate::sha256_hex(text.as_bytes()),
                "bytes": text.len()
            });
            let activity = op.record(tx, &doc, "brief_updated", "", evidence)?;
            tx.replace(id, versions, &doc)?;
            let mut result = receipt(&doc, &activity);
            register_spec(&self.home, tx, &doc, text, &mut result)?;
            Ok(result)
        })?;
        Ok(commit.receipt)
    }
}

fn spec_record(id: &str, revision: u64, written: &WrittenArtifact) -> MatterArtifactRecord {
    MatterArtifactRecord {
        matter_id: id.to_owned(),
        kind: "spec".into(),
        run_id: String::new(),
        version: revision as i64,
        relative_path: written.relative_path.clone(),
        sha256: written.sha256.clone(),
        bytes: written.bytes as i64,
        created_at: crate::now_iso(),
    }
}

pub(super) fn publish_spec(
    home: &Path,
    scope: &str,
    doc: &Value,
    instruction: &str,
) -> Result<WrittenArtifact> {
    let id = doc["matterId"].as_str().ok_or_else(invalid)?;
    let revision = doc["briefRevision"].as_u64().unwrap_or(1).max(1);
    let markdown = render_matter_spec(doc, instruction);
    validate_artifact_text(&markdown, "spec")?;
    let written = MatterFiles::new(home)
        .write_spec(id, revision, &markdown)
        .map_err(|error| map_file("spec", error))?;
    MatterStore::new(home)
        .register_matter_artifact(scope, spec_record(id, revision, &written))
        .map_err(MatterError::from)?;
    Ok(written)
}

/// The Matter run directory is the supervisor session. A plan stores that id
/// on `sessionId`; older callers also copied it under `delegationOrigin`.
pub(crate) fn canonical_matter_run_id(plan: &Value) -> Option<&str> {
    plan["sessionId"]
        .as_str()
        .filter(|id| !id.is_empty())
        .or_else(|| plan["delegationOrigin"]["sessionId"].as_str())
        .filter(|id| !id.is_empty())
}

pub(crate) fn record_worker_delivery(home: &Path, plan: &mut Value, output: &str) {
    let matter_id = plan["delegationOrigin"]["matterId"]
        .as_str()
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    let run_id = canonical_matter_run_id(plan).map(str::to_owned);
    let (Some(matter_id), Some(run_id)) = (matter_id, run_id) else {
        return;
    };
    let scope = plan["workspaceId"]
        .as_str()
        .filter(|id| !id.is_empty())
        .or_else(|| plan["delegationOrigin"]["workspaceId"].as_str())
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    let files = MatterFiles::new(home);
    let store = MatterStore::new(home);
    let submitted = scope
        .as_deref()
        .map(|scope| store.has_matter_submission(scope, &matter_id, &run_id));
    let version = plan["delegationOrigin"]["reportVersion"]
        .as_u64()
        .unwrap_or(0)
        .saturating_add(1);
    if let (Some(Ok(true)), Some(scope)) = (&submitted, scope.as_deref()) {
        // The explicit submission already owns the report. The final reply may
        // only be an acknowledgment, even when it is nonempty.
        let registered = store
            .max_artifact_version(scope, &matter_id, "report", &run_id)
            .ok()
            .filter(|version| *version > 0)
            .and_then(|version| {
                let relative = format!("runs/{run_id}/report.v{version}.md");
                let slice = files
                    .read_artifact_slice(&matter_id, &relative, 0, 1)
                    .ok()?;
                Some((relative, version, slice.total_bytes))
            });
        if let Some((relative, version, bytes)) = registered {
            plan["delegationOrigin"]["reportPath"] = json!(relative);
            plan["delegationOrigin"]["reportBytes"] = json!(bytes);
            plan["delegationOrigin"]["reportVersion"] = json!(version);
        } else {
            plan["delegationOrigin"]["reportError"] = json!("MATTER_SUBMITTED_REPORT_UNAVAILABLE");
        }
    } else if let Some(Err(_)) = submitted {
        plan["delegationOrigin"]["reportRegisterError"] = json!("MATTER_SUBMISSION_LOOKUP_FAILED");
    } else if !output.trim().is_empty() {
        match files.write_run_report(&matter_id, &run_id, version, output) {
            Ok(written) => {
                plan["delegationOrigin"]["reportPath"] = json!(written.relative_path);
                plan["delegationOrigin"]["reportBytes"] = json!(written.bytes);
                plan["delegationOrigin"]["reportVersion"] = json!(version);
                if let Some(origin) = plan["delegationOrigin"].as_object_mut() {
                    origin.remove("reportError");
                }
                if let Some(scope) = scope.as_deref()
                    && let Err(error) = register_written(
                        home, scope, &matter_id, &run_id, "report", version, &written,
                    )
                {
                    plan["delegationOrigin"]["reportRegisterError"] = json!(error);
                }
            }
            Err(error) => {
                plan["delegationOrigin"]["reportError"] = json!(error.to_string());
            }
        }
    }
    if let Err(code) = record_worker_diff(home, plan, scope.as_deref(), &matter_id, &run_id) {
        plan["delegationOrigin"]["diffError"] = json!(code);
    }
}

pub(crate) fn record_external_worker_diff(
    home: &Path,
    scope: &str,
    plan: &mut Value,
) -> std::result::Result<(), &'static str> {
    let matter_id = plan["delegationOrigin"]["matterId"]
        .as_str()
        .ok_or("matter_delivery_scope_unavailable")?
        .to_owned();
    let run_id = canonical_matter_run_id(plan)
        .ok_or("matter_delivery_scope_unavailable")?
        .to_owned();
    record_worker_diff(home, plan, Some(scope), &matter_id, &run_id)
}

fn record_worker_diff(
    home: &Path,
    plan: &mut Value,
    scope: Option<&str>,
    matter_id: &str,
    run_id: &str,
) -> std::result::Result<(), &'static str> {
    let base = plan["deliveryBinding"]["baselineCommit"]
        .as_str()
        .unwrap_or("");
    let diff = match plan["deliveryBinding"]["worktreePath"].as_str() {
        Some(path) if !base.is_empty() => crate::worktree::GoalWorktreeAdapter::new(home, None)
            .collect_structured_diff(Path::new(path), base),
        _ => crate::worktree::StructuredWorktreeDiff::unavailable(base, "no_worktree"),
    };
    let body = serde_json::to_string(&diff).map_err(|_| "matter_diff_encoding_failed")?;
    // The thread survives continuation. Its unversioned diff belongs to
    // this physical execution, just as in submit_worker_delivery.
    let diff_run = plan["checkpointRun"].as_str().unwrap_or(run_id);
    let written = MatterFiles::new(home)
        .write_run_diff(matter_id, diff_run, &body)
        .map_err(|_| "matter_diff_write_failed")?;
    if let Some(scope) = scope {
        let version = MatterStore::new(home)
            .max_artifact_version(scope, matter_id, "diff", run_id)
            .map_err(|_| "matter_diff_lookup_failed")?
            .saturating_add(1) as u64;
        register_written(home, scope, matter_id, run_id, "diff", version, &written)
            .map_err(|_| "matter_diff_register_failed")?;
    }
    plan["delegationOrigin"]["diffPath"] = json!(written.relative_path);
    plan["delegationOrigin"]["diffSummary"] = json!({
        "diffStatus":diff.diff_status, "filesChanged":diff.files_changed,
        "insertions":diff.insertions, "deletions":diff.deletions,
        "truncated":diff.truncated, "diffPath":written.relative_path,
    });
    Ok(())
}

pub(crate) fn hydrate_worker_output(home: &Path, plan: &Value, fallback: &str) -> HydratedReport {
    let path = plan["delegationOrigin"]["reportPath"]
        .as_str()
        .map(str::to_owned);
    let diff_path = plan["delegationOrigin"]["diffPath"]
        .as_str()
        .map(str::to_owned);
    let diff_summary = plan["delegationOrigin"]
        .get("diffSummary")
        .filter(|value| !value.is_null())
        .cloned();
    let matter_id = plan["delegationOrigin"]["matterId"].as_str();
    if let (Some(matter_id), Some(relative)) = (matter_id, path.as_deref())
        && let Ok(slice) = MatterFiles::new(home).read_artifact_slice(
            matter_id,
            relative,
            0,
            MAX_MATTER_ARTIFACT_BYTES,
        )
        && slice.bytes.len() as u64 == slice.total_bytes
        && let Ok(text) = String::from_utf8(slice.bytes)
    {
        return HydratedReport {
            worker_output: text,
            report_path: path,
            report_bytes: Some(slice.total_bytes),
            diff_path,
            diff_summary,
        };
    }
    HydratedReport {
        worker_output: fallback.to_owned(),
        report_path: path,
        report_bytes: plan["delegationOrigin"]["reportBytes"].as_u64(),
        diff_path,
        diff_summary,
    }
}

pub(crate) struct HydratedReport {
    pub worker_output: String,
    pub report_path: Option<String>,
    pub report_bytes: Option<u64>,
    pub diff_path: Option<String>,
    pub diff_summary: Option<Value>,
}

pub(crate) fn page_report(full: &str, offset: u64, max_chars: u64) -> (String, u64, bool) {
    let max_chars = max_chars.clamp(1, 32_000);
    let total = full.chars().count() as u64;
    let text: String = full
        .chars()
        .skip(usize::try_from(offset).unwrap_or(usize::MAX))
        .take(usize::try_from(max_chars).unwrap_or(8_000))
        .collect();
    let shown = text.chars().count() as u64;
    (text, total, offset.saturating_add(shown) < total)
}

fn register_written(
    home: &Path,
    scope: &str,
    matter_id: &str,
    run_id: &str,
    kind: &str,
    version: u64,
    written: &WrittenArtifact,
) -> std::result::Result<(), String> {
    MatterStore::new(home)
        .register_matter_artifact(
            scope,
            MatterArtifactRecord {
                matter_id: matter_id.to_owned(),
                kind: kind.to_owned(),
                run_id: run_id.to_owned(),
                version: i64::try_from(version).unwrap_or(i64::MAX),
                relative_path: written.relative_path.clone(),
                sha256: written.sha256.clone(),
                bytes: i64::try_from(written.bytes).unwrap_or(i64::MAX),
                created_at: crate::now_iso(),
            },
        )
        .map(|_| ())
        .map_err(|error| format!("{error:?}"))
}

fn map_file(field: &'static str, error: MatterFileError) -> MatterError {
    match error {
        MatterFileError::TooLarge { bytes, limit } => MatterError::ArtifactTooLarge {
            field,
            bytes,
            limit,
        },
        MatterFileError::Secret(_) => invalid(),
        _ => MatterError::Rejected("MATTER_FILE_REJECTED"),
    }
}

#[cfg(test)]
mod artifact_admission_tests {
    use super::*;

    #[test]
    fn artifact_and_preview_distinguish_identifiers_from_credentials() {
        for text in [
            "PeerAgent/task/task-b0b7afae640a1d10",
            "PeerAgent/task/task-ead11f777c170a12",
            "disk-1234567890abcdef",
            "desk-1234567890abcdef",
            "mask-0123456789abcdef",
            "_sk-0123456789abcdef",
        ] {
            assert!(validate_artifact_text(text, "reportBody").is_ok(), "{text}");
            assert_eq!(crate::memory_secret_reason(text), None);
            assert_eq!(crate::redact_shell_output(text), text);
        }
        for text in [
            "sk-0123456789abcdef0123456789",
            "\"sk-0123456789abcdef0123456789\"",
            "OPENAI_API_KEY=sk-proj-0123456789abcdef",
            "Authorization: Bearer sk-0123456789abcdef",
            "中文sk-ant-0123456789abcdef",
            "ghp_0123456789abcdefghijklmnopqrstuvwxyz",
            "github_pat_0123456789abcdefghijklmnopqrstuvwxyz",
            "AKIA0123456789ABCDEF",
            "-----BEGIN PRIVATE KEY-----",
        ] {
            assert!(validate_artifact_text(text, "reportBody").is_err());
            assert!(crate::memory_secret_reason(text).is_some());
            assert_ne!(crate::redact_shell_output(text), text);
        }
        let long = format!("{}task-1234567890abcdef", " ".repeat(1742));
        assert!(validate_artifact_text(&long, "reportBody").is_ok());
    }

    #[test]
    fn stored_handoff_and_followup_never_return_host_paths() {
        assert_eq!(
            specification_assignment(
                "Continue from the stored Matter files.\n{\"spec\":{\"absolutePath\":\"/Users/example/.peer-agent/spec.md\"},\"brief\":\"Run the task\"}"
            ),
            "Run the task"
        );
        assert_eq!(
            specification_assignment(
                "Continue from the stored Matter files.\n{\"spec\":{\"absolutePath\":"
            ),
            "Continue from the stored Matter files."
        );
        assert_eq!(
            specification_assignment(
                "Reply\n\nMatter id run id. Continue in this same run and worktree. Read spec.md and the latest report.md with read_file. spec absolutePath /Users/example/.peer-agent/spec.md"
            ),
            "Reply"
        );
    }
}
