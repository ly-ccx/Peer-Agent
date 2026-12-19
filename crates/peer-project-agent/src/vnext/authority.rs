pub mod question;
use super::{Result, VNextError as Error, db};
#[derive(Clone, Copy)]
pub enum CallerKind<'a> {
    ForegroundMainBot {
        logical_conversation_id: &'a str,
    },
    BackgroundTaskTurn {
        frozen_matter_id: &'a str,
        frozen_run_id: &'a str,
        frozen_epoch: i64,
    },
    Worker {
        session_id: &'a str,
        epoch: i64,
        attempt_no: i64,
    },
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    ReadMatter,
    GetVerificationDetail,
    AnswerWorker { question_seq: i64 },
    EmitDecisionGate,
    UpgradeToWrite { old_worker_stopped_proof: bool },
    ReadWorkerResource,
}
impl Action {
    pub fn capability(self) -> &'static str {
        match self {
            Self::ReadMatter => "matter_read",
            Self::GetVerificationDetail => "get_verification_detail",
            Self::AnswerWorker { .. } => "answer_worker",
            Self::EmitDecisionGate => "emit_decision_gate",
            Self::UpgradeToWrite { .. } => "upgradeToWrite",
            Self::ReadWorkerResource => "read_worker_resource",
        }
    }
}
#[derive(Clone, Copy)]
pub enum Access {
    Read,
    SessionLocal,
    FullLocal,
}
#[derive(Clone, Copy)]
pub struct Grant<'a> {
    pub capability: &'a str,
    pub resource_scope: &'a str,
    pub expires_at_ms: i64,
    pub revoked: bool,
    pub access: Access,
}
#[derive(Clone, Copy)]
pub struct Claim<'a> {
    pub lease: db::Lease<'a>,
    pub operation_key: &'a str,
}
/// Constructed from authenticated host state, never deserialized from tool arguments.
#[derive(Clone, Copy)]
pub struct AuthorizationRequest<'a> {
    pub principal_workspace_id: &'a str,
    pub principal_bot_id: &'a str,
    pub caller_kind: CallerKind<'a>,
    pub action: Action,
    pub grant: Grant<'a>,
    pub policy_allowed: bool,
    pub now_ms: i64,
    pub target: db::Run<'a>,
    pub session_id: &'a str,
    pub attempt_no: i64,
    pub claim: Option<Claim<'a>>,
    pub new_worktree: bool,
}
#[derive(Debug, serde::Serialize)]
pub struct AuthorizationEvidence {
    pub capability: &'static str,
    pub allowed: bool,
    pub subject_digest: String,
}
pub fn authorize(
    k: &db::MatterKernelV10,
    q: AuthorizationRequest<'_>,
    audit: impl FnOnce(AuthorizationEvidence),
) -> Result<db::RunAuthorityRecord> {
    let result = check(k, q);
    audit(AuthorizationEvidence {
        capability: q.action.capability(),
        allowed: result.is_ok(),
        subject_digest: super::context::digest(
            serde_json::json!([q.principal_workspace_id, q.principal_bot_id, q.target]).to_string(),
        ),
    });
    result
}
fn check(k: &db::MatterKernelV10, q: AuthorizationRequest<'_>) -> Result<db::RunAuthorityRecord> {
    use Action::*;
    use CallerKind::*;
    let deny = Error::PermissionDenied;
    let g = q.grant;
    let r = q.target;
    let w = q.principal_workspace_id;
    if !q.policy_allowed
        || g.revoked
        || g.expires_at_ms <= q.now_ms
        || g.resource_scope != r.matter
        || g.capability != q.action.capability()
    {
        return Err(deny);
    }
    let write = matches!(
        q.action,
        AnswerWorker { .. } | EmitDecisionGate | UpgradeToWrite { .. }
    );
    let active = write || matches!(q.caller_kind, Worker { .. });
    let a = if active {
        k.resolve_active_run_authority(w, q.session_id, r.epoch, q.attempt_no)
    } else {
        k.resolve_run_authority(w, q.session_id, r.epoch, q.attempt_no)
    }?
    .ok_or(Error::PermissionDenied)?;
    let m = &a.matter;
    if m.owner_bot_id != q.principal_bot_id
        || m.scope != w
        || m.matter_id != r.matter
        || a.run.run_id != r.run
        || a.run.version != r.version
    {
        return Err(deny);
    }
    let valid = match q.caller_kind {
        ForegroundMainBot {
            logical_conversation_id,
        } => m.logical_conversation_id == logical_conversation_id && q.action != ReadWorkerResource,
        BackgroundTaskTurn {
            frozen_matter_id,
            frozen_run_id,
            frozen_epoch,
        } => {
            (frozen_matter_id, frozen_run_id, frozen_epoch) == (r.matter, r.run, r.epoch)
                && a.current_slot
                && q.action != ReadWorkerResource
        }
        Worker {
            session_id,
            epoch,
            attempt_no,
        } => {
            (q.action == ReadWorkerResource
                && (session_id, epoch, attempt_no) == (q.session_id, r.epoch, q.attempt_no))
                || q.action == ReadMatter
        }
    };
    if !valid || write && matches!(g.access, Access::Read) {
        return Err(deny);
    }
    match q.action {
        AnswerWorker { .. } | EmitDecisionGate => {
            let c = q.claim.ok_or(Error::PermissionDenied)?;
            let l = c.lease;
            if c.operation_key.trim().is_empty()
                || matches!(q.action,AnswerWorker{question_seq} if question_seq!=l.seq)
            {
                return Err(deny);
            }
            let b = k
                .read_task_turn_context(w, r.matter, r.run, r.epoch, Some(l.seq), 0)
                .map_err(|e| match Error::from(e) {
                    Error::SourceMissing => Error::PermissionDenied,
                    x => x,
                })?
                .target
                .ok_or(Error::PermissionDenied)?;
            if b.kind != "question"
                || b.state != "leased"
                || b.lease_owner.as_deref() != Some(l.owner)
                || b.lease_generation != l.generation
                || b.version != l.version
                || b.lease_until.is_none_or(|t| t <= q.now_ms)
            {
                return Err(deny);
            }
        }
        UpgradeToWrite {
            old_worker_stopped_proof,
        } if !old_worker_stopped_proof || !q.new_worktree => return Err(deny),
        _ => {}
    }
    Ok(a)
}

/// Keep authorization and the claim-consuming write adjacent. An idempotency
/// collision or a lost race must not reveal a different task's existence.
pub fn answer_worker(
    k: &mut db::MatterKernelV10,
    request: AuthorizationRequest<'_>,
    f: db::Fence<'_>,
    body: &serde_json::Value,
    audit: impl FnOnce(AuthorizationEvidence),
) -> Result<String> {
    let mut evidence = AuthorizationEvidence {
        capability: request.action.capability(),
        allowed: false,
        subject_digest: super::context::digest(
            serde_json::json!([
                request.principal_workspace_id,
                request.principal_bot_id,
                request.target
            ])
            .to_string(),
        ),
    };
    let result = (|| {
        let claim = request.claim.ok_or(Error::PermissionDenied)?;
        if f.workspace != request.principal_workspace_id
            || f.now != request.now_ms
            || f.owner != claim.lease.owner
            || !matches!(
                request.action,
                Action::AnswerWorker { .. } | Action::EmitDecisionGate
            )
        {
            return Err(Error::PermissionDenied);
        }
        check(k, request)?;
        if request.action == Action::EmitDecisionGate {
            let questions = crate::matter::decision_gate::validate_questions(
                &serde_json::json!({"questions":body["questions"],"contextMd":""}),
                5,
            )
            .map_err(|_| Error::PermissionDenied)?;
            return k
                .escalate_question(
                    db::Operation {
                        key: claim.operation_key,
                        fence: f,
                    },
                    request.target,
                    claim.lease,
                    request.principal_bot_id,
                    &questions,
                )
                .map_err(Into::into);
        }
        k.post_answer(
            db::Operation {
                key: claim.operation_key,
                fence: f,
            },
            request.target,
            claim.lease,
            body,
        )
        .map_err(|e| match e {
            db::Error::Conflict | db::Error::OperationConflict | db::Error::Fenced => {
                Error::PermissionDenied
            }
            _ => e.into(),
        })
    })();
    evidence.allowed = result.is_ok();
    audit(evidence);
    result
}
