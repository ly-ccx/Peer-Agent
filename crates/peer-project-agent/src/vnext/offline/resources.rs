//! This is the only reader of v9 Worker plans for resource migration.
use super::*;
use v10::LegacyResource;

pub(super) fn collect_resources(
    offline: &OfflineIsolation,
    src: &SnapshotSource,
) -> Result<Vec<LegacyResource>> {
    let home = offline.home();
    let dir = home.join("goal-plans");
    if !dir.try_exists().map_err(invalid)? {
        return Ok(vec![]);
    }
    check(&dir)?;
    let mut proofs = vec![];
    for entry in fs::read_dir(dir).map_err(invalid)? {
        let path = entry.map_err(invalid)?.path();
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        regular(&path)?;
        let Ok(plan) = serde_json::from_slice::<Value>(&fs::read(&path).map_err(invalid)?) else {
            continue;
        };
        if plan["planId"].as_str() != path.file_stem().and_then(|s| s.to_str()) {
            continue;
        }
        if let Some(p) = extract(home, &plan)
            && src
                .registrations
                .iter()
                .any(|r| r.scope.workspace_id == p.workspace)
        {
            proofs.push(p);
        }
    }
    Ok(proofs)
}
fn identity(v: &Value) -> Option<String> {
    let s = v.as_str()?;
    (!s.is_empty()
        && !matches!(s, "." | "..")
        && s.len() <= 256
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.:".contains(&c)))
    .then(|| s.to_owned())
}
fn extract(home: &Path, p: &Value) -> Option<LegacyResource> {
    let o = &p["delegationOrigin"];
    let b = &p["deliveryBinding"];
    let a = &o["runtimeAdmission"];
    let plan = identity(&p["planId"])?;
    let session = identity(&o["sessionId"])?;
    let matter = identity(&o["matterId"])?;
    let worker = identity(&o["workerConversationId"])?;
    let generation = identity(&o["executionGeneration"])?;
    let epoch = o["followUpEpoch"].as_i64()?;
    let native_attempt = identity(&a["identity"]["attemptId"])?;
    let prior = b["worktreePath"].is_null();
    let tree = b[if prior {
        "priorWorktreePath"
    } else {
        "worktreePath"
    }]
    .as_str()?;
    let run_dir = home
        .join("project-runtime")
        .join("matters")
        .join(&matter)
        .join("runs")
        .join(&session);
    let meta = run_dir.join("meta.json");
    regular(&meta).ok()?;
    // No mkdir, no writes to archived inputs. An inaccessible or dangling
    // report is not positive proof of absence.
    if !matches!(fs::symlink_metadata(run_dir.join("report.md")),Err(e) if e.kind()==std::io::ErrorKind::NotFound)
        || fs::metadata(&meta).ok()?.len() > peer_store::MAX_MATTER_ARTIFACT_BYTES
    {
        return None;
    }
    let m: Value = serde_json::from_slice(&fs::read(meta).ok()?).ok()?;
    let contract_digest = crate::sha256_hex(
        serde_json::to_string(&m["executionContract"])
            .ok()?
            .as_bytes(),
    );
    if m["contractDigest"] != contract_digest
        || m["executionContract"]["base_ref"] != b["baselineCommit"]
        || m["sessionId"] != session
        || m["runId"] != session
        || m["epoch"] != epoch
        || m["worktree"] != tree
        || m["baseSha"] != b["baselineCommit"]
        || m["unknownOutcome"] != false
        || m["externalSessionAlive"] != false
        || b["taskBranch"] != b["branch"]
        || b["targetWorkspacePath"] != b["repoRoot"]
        || b["baseSha"] != b["baselineCommit"]
        || (!prior
            && (b["executionRoot"] != tree
                || b["executionIsolation"] != "worktree"
                || b["effectiveIsolation"] != "worktree"))
        || (prior
            && (Path::new(tree).try_exists().ok()?
                || b["isolationDiagnostic"]["reasonCode"] != "worktree_missing"))
        || a["generation"] != generation
        || a["epoch"] != epoch
        || a["identity"]["runRuntimeKind"] != "peer"
        || a["identity"]["runId"] != plan
        || !p["worktreeOperation"].is_null()
        || o["takeover"].is_object()
        || o["verifierConversationId"].is_string()
        || (o["cancellation"].is_object() && o["cancellation"]["phase"] != "completed")
    {
        return None;
    }
    let stop = peer_store::ConversationStore::new(home)
        .read_conversation_execution(&worker)
        .ok()??;
    if !stop.valid()
        || !stop.permits_new_run()
        || !stop.pending_tools.is_empty()
        || !stop.handles.is_empty()
        || stop.unknown_usage
        || stop.stop.is_none()
        || stop.engine != "peer-native"
        || stop.attribution["runtimeKind"] != "peer"
        || stop.attribution["runId"] != plan
        || stop.attribution["attemptId"] != native_attempt
    {
        return None;
    }
    let scope_failure = p["failure"]["code"] == "write_scope_changed"
        && p["runner"]["blockedReason"] == "execution_outcome_unknown"
        && o["runtimeOutcome"] == "unknown";
    if !scope_failure && o["runtimeOutcome"] == "unknown" {
        return None;
    }
    let cleanup = &p["worktreeCleanup"];
    Some(LegacyResource {
        workspace: identity(&o["workspaceId"])?,
        matter,
        session,
        plan,
        epoch,
        brief_revision: o["matterBriefRevision"].as_i64()?,
        attempt: o["attemptNo"].as_i64()?,
        worker,
        generation,
        native_attempt,
        contract_digest,
        stop_digest: crate::sha256_json(&serde_json::json!(stop.stop)),
        origin: p["originWorkspacePath"].as_str()?.into(),
        repo: b["repoRoot"].as_str()?.into(),
        common: b["repoCommonDir"].as_str()?.into(),
        repo_key: b["repoKey"].as_str()?.into(),
        tree: tree.into(),
        branch: b["branch"].as_str()?.into(),
        base: b["baselineCommit"].as_str()?.into(),
        target: b["targetBranch"].as_str()?.into(),
        prior,
        cleaned: cleanup["status"] == "cleaned" && cleanup["discarded"] == true,
        cleaned_tip: cleanup["taskHead"].as_str().map(str::to_owned),
        interrupted: p["status"] == "interrupted",
        scope_failure,
        terminal_status: String::new(),
        directory_identity: identity(&m["worktreeIdentity"]),
    })
}
