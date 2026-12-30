//! A released writer has no execution authority. Recover an explicit staged
//! report only after the host has checked the matching committed transcript,
//! filesystem and worktree. The writer rechecks all database facts here.
use super::*;

pub struct ReleasedWriteProof {
    pub report: crate::WrittenArtifact,
    pub candidate_digest: String,
    pub head: String,
    pub ended_at: i64,
}

pub(super) fn reconcile(
    db: &Connection,
    op: Operation,
    r: Run,
    c: &UnconfirmedWorker,
    proof: Option<&ReleasedWriteProof>,
) -> Result<String> {
    let f = op.fence;
    let token = c.released_write_token().ok_or(Error::Conflict)?;
    if db.prepare("SELECT 1 FROM worker_fences
        WHERE scope=? AND session_id=? AND (fenced=1 OR (follow_up_epoch=? AND disposition!='active'))")?
        .exists(params![f.workspace, c.session, r.epoch])? {
        return Err(Error::Conflict);
    }
    let Some(p) = proof else {
        one(db.execute(
            "UPDATE matter_runs SET state='effect_unknown',version=version+1
             WHERE run_id=? AND version=? AND state='running'",
            params![r.run, r.version],
        )?)?;
        termination::notify_unknown(db, f, r.matter, r.run)?;
        return Ok(r.run.to_owned());
    };
    let candidate:String=db.query_row(
        "SELECT d.body FROM matter_delivery_candidates d
         JOIN matter_runs r ON r.scope=d.scope AND r.session_id=d.run_id AND r.epoch=d.epoch
         JOIN matter_run_leases l ON l.run_id=r.run_id AND l.matter_id=r.matter_id
         JOIN run_resources x ON x.run_id=r.run_id
         WHERE d.scope=? AND r.run_id=? AND d.epoch=? AND d.token=? AND d.kind='explicit'
         AND d.digest=? AND d.token=l.fencing_token AND l.follow_up_epoch=d.epoch
         AND l.state='released' AND r.execution_mode='write' AND r.delivery_contract='code_patch'
         AND r.isolation='worktree' AND x.worktree_cleanup_state='live' AND x.resource_json=?
         AND ? BETWEEN r.started_at AND min(?,CAST(l.updated_at AS INTEGER))
         AND NOT EXISTS(SELECT 1 FROM matter_artifacts WHERE matter_id=r.matter_id AND run_id=r.session_id AND kind='report' AND version=r.epoch+1)",
        params![f.workspace,r.run,r.epoch,token,p.candidate_digest,c.binding,p.ended_at,f.now],
        |row|row.get(0)).optional()?.ok_or(Error::Conflict)?;
    let staged: Value = serde_json::from_str(&candidate)?;
    let body = staged["reportBody"].as_str().ok_or(Error::Invalid)?;
    if hash(candidate.as_bytes()) != p.candidate_digest
        || staged["matterId"] != r.matter
        || staged["runId"] != c.session
        || body.trim().is_empty()
        || body.len() as u64 != p.report.bytes
        || hash(body.as_bytes()) != p.report.sha256
        || !matches!(p.head.len(), 40 | 64)
        || !p.head.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(Error::Conflict);
    }
    let refs = register_report(db, f, r, &c.session, &p.report)?;
    let digest = hash(&serde_json::to_vec(&(
        &p.report.sha256,
        Some(&p.head),
        refs,
        "completed",
    ))?);
    let result = r.finish_released_at(
        db,
        op,
        &digest,
        "completed",
        "infra_unavailable",
        "running",
        p.ended_at,
    )?;
    results::record_review(
        db,
        &result,
        1,
        "infra_unavailable",
        &json!({"recovery":"released_writer_explicit_report","candidateDigest":p.candidate_digest,
                 "observedHead":p.head,"failureReasonCode":"verification_unconfirmed"}),
    )?;
    one(db.execute(
        "UPDATE matters SET revision=revision+1,changed_at=?
         WHERE scope=? AND matter_id=? AND revision=?",
        params![f.now, f.workspace, r.matter, c.revision],
    )?)?;
    Ok(result)
}
