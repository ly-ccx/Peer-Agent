use super::*;

pub(super) fn require_worktree_receipt(receipt: &mut Value, plan: Option<&Value>) {
    if receipt["ok"] != true {
        return;
    }
    // A replay can describe a checkout that has already been cleaned. Its
    // recorded path still distinguishes a managed checkout from the old fallback.
    let checkout_is_bound = plan.is_some_and(|plan| {
        let binding = &plan["deliveryBinding"];
        receipt["worktree"].is_string()
            && (receipt["worktree"] == binding["worktreePath"]
                || receipt["worktree"] == binding["priorWorktreePath"])
    });
    let has_frozen_base = receipt["baseSha"]
        .as_str()
        .is_some_and(crate::worktree::valid_oid);
    if checkout_is_bound && has_frozen_base {
        return;
    }
    let reason = plan
        .and_then(super::super::execution::run_block_reason)
        .unwrap_or(super::super::execution::UNKNOWN_BLOCK_REASON);
    receipt["ok"] = json!(false);
    receipt["error"] = json!("WORKTREE_PREPARATION_BLOCKED");
    receipt["worktree"] = Value::Null;
    if !has_frozen_base {
        receipt["baseSha"] = Value::Null;
    }
    receipt["blockReason"] = json!(crate::runner::clip_utf8_bytes(reason, 160));
}

pub(super) fn head_sha(path: &Path) -> String {
    Command::new("git")
        .arg("-C")
        .arg(path)
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|sha| sha.trim().to_owned())
        .filter(|sha| sha.len() == 40)
        .unwrap_or_default()
}

pub(crate) fn external_resume(
    home: &Path,
    scope: &str,
    matter_id: &str,
    run_id: &str,
    control: Option<&str>,
) -> Result<ResumeChoice> {
    let service = MatterService::new(home);
    let meta = service.meta(matter_id, run_id);
    if meta["unknownOutcome"] == true {
        return Ok(ResumeChoice::RefuseUnknown);
    }
    match meta["externalSessionRef"].as_str() {
        Some(session)
            if !session.is_empty()
                && control.is_some_and(|digest| {
                    !digest.is_empty() && meta["controlFingerprint"] == digest
                })
                && (meta["externalSessionResumable"] == true
                    || meta["externalSessionAlive"] != false) =>
        {
            Ok(ResumeChoice::Continue(session.to_owned()))
        }
        Some(session) if !session.is_empty() => Ok(ResumeChoice::Degrade {
            events: event_digest(&service, scope, matter_id),
        }),
        _ => Ok(ResumeChoice::Fresh),
    }
}

fn event_digest(service: &MatterService, scope: &str, matter_id: &str) -> String {
    let rows = service
        .store
        .list_matter_events(scope, matter_id, 0, 200)
        .unwrap_or_default();
    let mut text = String::new();
    for row in rows.iter().skip(rows.len().saturating_sub(8)) {
        let line = format!("{} {}", row.kind, row.body);
        let clipped = crate::runner::clip_utf8_bytes(&line, 160);
        if text.len() + clipped.len() > 1200 {
            break;
        }
        text.push_str(clipped);
        text.push('\n');
    }
    text
}

pub(crate) fn admit_external_run(
    home: &Path,
    scope: &str,
    matter_id: &str,
    run_id: &str,
    worktree: &Path,
    base_sha: Option<&str>,
    launch: Option<&peer_store::matter::v10::WorkerLaunch>,
) -> Result<Option<i64>> {
    let required_epoch = launch.map(|p| p.epoch);
    if !valid_run_token(run_id) {
        return Ok(None);
    }
    let service = MatterService::new(home);
    let files = MatterFiles::new(home);
    service.read(scope, |r| {
        let tx = r.ok_or(MatterStoreError::NotFound)?;
        crate::orchestration::workbench::guard_matter(tx, matter_id)?;
        if tx.retired_worker(run_id, required_epoch.unwrap_or(0))? {
            return Err(MatterError::Rejected("WORKTREE_FENCED"));
        }
        Ok(())
    })?;
    let mut meta = service.meta(matter_id, run_id);
    let write_binding = |meta: &mut Value, token: Option<i64>| {
        if let Some(token) = token {
            meta["leaseToken"] = json!(token);
        }
        meta["worktree"] = json!(worktree);
        if let Some(sha) = base_sha.filter(|sha| !sha.is_empty()) {
            meta["baseSha"] = json!(sha);
        }
        files
            .write_run_meta(matter_id, run_id, &meta.to_string())
            .map_err(file_error)
    };
    if let Some(proof) = launch {
        let epoch = proof.epoch;
        if proof.session != run_id || proof.matter != matter_id || proof.workspace != scope {
            return Err(invalid());
        }
        if meta["unknownOutcome"] == true {
            return Err(MatterError::Rejected("execution_outcome_unknown"));
        }
        let lease = service.store.claim_preflight_worker(proof, now_ms())?;
        if meta["externalSessionEpoch"].is_null()
            && (meta["externalSessionRef"].is_string() || meta["externalSessionAlive"] == true)
        {
            // Keep the provenance of the resumable session when starting a new episode.
            meta["externalSessionEpoch"] = json!(meta["epoch"].as_u64().unwrap_or_default());
        }
        meta["epoch"] = json!(epoch);
        // Failure after claim leaves the execution fenced for reconciliation.
        write_binding(&mut meta, Some(lease.fencing_token))?;
        return Ok(Some(lease.fencing_token));
    }
    #[cfg(not(test))]
    {
        Err(MatterError::Rejected("LEASE_REQUIRED"))
    }
    #[cfg(test)]
    match service
        .store
        .acquire_run_lease(scope, matter_id, run_id, now_ms())
    {
        Ok(lease) => {
            write_binding(&mut meta, Some(lease.fencing_token))?;
            Ok(Some(lease.fencing_token))
        }
        Err(MatterStoreError::NotFound) => Ok(None),
        Err(MatterStoreError::SessionOwned) => {
            let token = meta["leaseToken"].as_i64();
            write_binding(&mut meta, token)?;
            Ok(token)
        }
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn beat_external_lease(
    home: &Path,
    scope: &str,
    _matter_id: &str,
    run_id: &str,
    token: i64,
) -> Result<()> {
    MatterService::new(home)
        .store
        .heartbeat_run_lease(scope, run_id, token, now_ms())?;
    Ok(())
}

pub(crate) fn beat_external_lease_status(
    home: &Path,
    scope: &str,
    _matter_id: &str,
    run_id: &str,
    token: i64,
) -> peer_store::matter::LeaseBeatStatus {
    MatterService::new(home)
        .store
        .heartbeat_run_lease_status(scope, run_id, token, now_ms())
}

pub(crate) fn release_external_lease(
    home: &Path,
    scope: &str,
    run_id: &str,
    token: i64,
) -> Result<()> {
    crate::matter::path_lease::PathLeaseManager::for_home(home).release_run(run_id);
    MatterService::new(home)
        .store
        .release_run_lease(scope, run_id, token, now_ms())?;
    Ok(())
}
