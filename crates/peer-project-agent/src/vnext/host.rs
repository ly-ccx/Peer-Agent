use super::{
    Result, VNextError as Error,
    context::{Context, Source, Target},
    db,
};
use peer_protocol::projection::*;
use serde_json::json;
use std::time::Duration;
use tokio_util::sync::CancellationToken;
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Failpoint {
    AfterSettleBeforeClaim,
    AfterFinalizationResponseBeforeCommit,
    AfterFinalizationCommitBeforeOutbox,
    AfterTimelineFsyncBeforeAck,
}
pub trait FailpointHook {
    fn interrupt(&self, _: Failpoint) -> bool {
        false
    }
}
impl FailpointHook for () {}
pub struct VNextHost<H = ()> {
    pub kernel: db::MatterKernelV10,
    pub hook: H,
}
pub struct Breaker<'a> {
    pub provider: &'a str,
    pub generation: i64,
}
pub enum Reply<'a> {
    Summary(&'a str),
    NoReply,
    Failed(FailureFacts, Breaker<'a>),
    Unknown,
}
pub fn fault(code: CauseCode, _discarded: impl Sized) -> FailureFacts {
    use CauseCode::*;
    let (stage, exit) = match code {
        HelperNotFound => (FailureStage::HelperLookup, Some(HelperExitKind::Missing)),
        HelperDenied => (FailureStage::HelperSpawn, Some(HelperExitKind::Denied)),
        HelperTimeout => (FailureStage::HelperGet, Some(HelperExitKind::Timeout)),
        HelperInvalidReply => (FailureStage::HelperGet, Some(HelperExitKind::InvalidReply)),
        HelperExitFailed => (FailureStage::HelperGet, Some(HelperExitKind::Nonzero)),
        CredentialMissing => (FailureStage::HelperGet, Some(HelperExitKind::Empty)),
        ConfigReadFailed => (FailureStage::Config, None),
        OauthFailed => (FailureStage::Oauth, None),
        ModelMismatch | BindingInvalid => (FailureStage::Frozen, None),
        ProfileMissing => (FailureStage::Profile, None),
        AdmissionDenied => (FailureStage::Admission, None),
        VerifierUnavailable => (FailureStage::Verification, None),
        TimelineFailed => (FailureStage::Timeline, None),
        _ => (FailureStage::ModelLoad, None),
    };
    let mut f = FailureFacts::new(stage, code);
    f.exit = exit;
    if exit.is_some() {
        f.exists = Some(code != HelperNotFound);
        f.source = HelperLookupSource::BundleSibling;
    }
    f
}
fn bind(f: FailureFacts, s: FailureSubjectV1) -> Result<FailureV1> {
    let retry = f.default_retryable();
    f.bind(s, None, retry, true)
        .map_err(|_| Error::Incompatible)
}
pub async fn prepare(
    cancel: CancellationToken,
    budget: Duration,
    expected: &str,
    load: impl Future<Output = std::result::Result<String, FailureFacts>>,
) -> std::result::Result<(), FailureFacts> {
    tokio::select! {biased;
    _=cancel.cancelled()=>{let mut f=fault(CauseCode::Unknown,());f.exit=Some(HelperExitKind::Cancelled);Err(f)}
    result=tokio::time::timeout(budget,load)=>match result{
    Err(_)=>Err(fault(CauseCode::PreparationTimeout,())),
    Ok(Ok(v)) if v.is_empty()=>Err(fault(CauseCode::HelperInvalidReply,())),
    Ok(Ok(v)) if v!=expected=>Err(fault(CauseCode::ModelMismatch,())),
    Ok(v)=>v.map(|_|())
    }}
}
impl<H: FailpointHook> VNextHost<H> {
    fn hit(&self, p: Failpoint) -> Result<()> {
        if self.hook.interrupt(p) {
            Err(Error::Interrupted)
        } else {
            Ok(())
        }
    }
    pub fn settle(&mut self, op: db::Operation, r: db::Run, e: db::Evidence) -> Result<String> {
        let id = self.kernel.settle_run(op, r, e)?;
        self.hit(Failpoint::AfterSettleBeforeClaim)?;
        Ok(id)
    }
    pub fn fail_input(
        &mut self,
        op: db::Operation,
        a: &db::ClaimedTurnAttempt,
        f: FailureFacts,
    ) -> Result<()> {
        let failure = bind(
            f,
            FailureSubjectV1::Attempt {
                attempt_id: a.attempt_id.clone(),
            },
        )?;
        self.kernel.transition_attempt(
            op,
            &a.attempt_id,
            a.version,
            db::Transition::Failed(&failure),
        )?;
        Ok(())
    }
    pub fn record_review(
        &mut self,
        op: db::Operation,
        r: db::Run,
        id: &str,
        version: i64,
        v: &ProjectionVerification,
    ) -> Result<()> {
        let body = json!(v);
        self.kernel.record_verification(
            op,
            r,
            id,
            version,
            body["status"].as_str().ok_or(Error::Incompatible)?,
            &body,
        )?;
        Ok(())
    }
    pub fn finish(
        &mut self,
        op: db::Operation,
        t: Target<'_>,
        ctx: &Context,
        src: &impl Source,
        reply: Reply<'_>,
    ) -> Result<String> {
        self.hit(Failpoint::AfterFinalizationResponseBeforeCommit)?;
        let f = op.fence;
        if f.workspace != t.workspace || f.generation != ctx.identity.writer_generation {
            return Err(Error::StaleEpoch);
        }
        let snap = self.kernel.read_task_turn_context(
            t.workspace,
            t.run.matter,
            t.run.run,
            t.run.epoch,
            t.mail_seq,
            0,
        )?;
        let result = snap.result.ok_or(Error::SourceMissing)?;
        let q = snap.target.ok_or(Error::SourceMissing)?;
        if q.kind != "settled" || q.lease_owner.as_deref() != Some(f.owner) {
            return Err(Error::PermissionDenied);
        }
        let lease = db::Lease {
            seq: q.seq,
            owner: f.owner,
            generation: q.lease_generation,
            version: q.version,
        };
        let mut c = db::Conclusion {
            status: "unknown",
            summary: None,
            error: None,
            action: None,
        };
        let mut breaker = None;
        match reply {
            Reply::Summary(s) if !s.trim().is_empty() => {
                c.status = "completed";
                c.summary = Some(s)
            }
            Reply::Summary(_) => return Err(Error::Conflict),
            Reply::NoReply => c.status = "no_reply",
            Reply::Unknown => {}
            Reply::Failed(facts, b) => {
                let deterministic = matches!(
                    facts.cause,
                    CauseCode::ConfigReadFailed
                        | CauseCode::ModelMismatch
                        | CauseCode::HelperDenied
                        | CauseCode::HelperNotFound
                        | CauseCode::AdmissionDenied
                        | CauseCode::BindingInvalid
                        | CauseCode::ProfileMissing
                );
                let failure = json!(bind(
                    facts,
                    FailureSubjectV1::ResultMail {
                        result_id: result.result_id.clone(),
                        mail_seq: q.seq as u64
                    }
                )?);
                breaker = Some((
                    b,
                    failure["causeCode"]
                        .as_str()
                        .ok_or(Error::Incompatible)?
                        .to_owned(),
                    deterministic,
                ));
                c.status = "failed";
                c.error = Some(failure);
            }
        }
        ctx.revalidate(&self.kernel, t, src, f.now)?;
        let id = self.kernel.commit_finalization(
            op,
            t.run,
            &result.result_id,
            result.version,
            lease,
            &c,
        )?;
        if let Some((b, code, d)) = breaker {
            self.kernel.record_model_breaker_failure(
                db::Operation {
                    key: &format!("breaker-{}", op.key),
                    fence: f,
                },
                b.provider,
                &code,
                b.generation,
                d,
            )?;
        }
        self.hit(Failpoint::AfterFinalizationCommitBeforeOutbox)?;
        Ok(id)
    }
    pub fn flush(&mut self, f: db::Fence, l: &str) -> Result<Option<String>> {
        #[cfg(any(test, feature = "test-fixtures"))]
        if self.hook.interrupt(Failpoint::AfterTimelineFsyncBeforeAck) {
            return self
                .kernel
                .interrupt_after_timeline_sync(f, l)
                .map_err(|e| match e {
                    db::Error::Unknown => Error::Interrupted,
                    e => e.into(),
                });
        }
        Ok(self.kernel.commit_next_timeline_item(f, l)?)
    }
}

/// A turn can only be assembled for an authenticated frozen principal.
/// The caller supplies fresh policy and grant state again at commit time.
pub struct TaskTurn {
    context: Context,
    lease_owner: String,
    delivery: super::engine::Delivery,
}
impl TaskTurn {
    pub fn freeze(
        kernel: &db::MatterKernelV10,
        request: super::authority::AuthorizationRequest<'_>,
        target: Target<'_>,
        source: &impl Source,
        rules: &str,
        budget: usize,
        audit: impl FnOnce(super::authority::AuthorizationEvidence),
    ) -> Result<Self> {
        use super::authority::*;
        let a = authorize(kernel, request, audit)?;
        if !matches!(request.caller_kind, CallerKind::BackgroundTaskTurn { .. })
            || request.action != Action::ReadMatter
            || a.run.run_id != target.run.run
            || a.run.scope != target.workspace
        {
            return Err(Error::PermissionDenied);
        }
        let context =
            super::context::select(kernel, target, source, rules, budget, request.now_ms)?;
        let writer = kernel
            .workspace_writer_state(target.workspace)?
            .ok_or(Error::StaleEpoch)?;
        if writer.generation != context.identity.writer_generation
            || writer.mode != db::WorkspaceMode::Active
            || writer.lease_until <= request.now_ms
        {
            return Err(Error::StaleEpoch);
        }
        let delivery = super::engine::Delivery {
            contract: serde_json::from_value(json!(a.run.delivery_contract))
                .map_err(|_| Error::Incompatible)?,
            read_only: match a.run.execution_mode.as_str() {
                "read_only_research" | "read_only_review" | "read_only" => true,
                "write" => false,
                _ => return Err(Error::Incompatible),
            },
            worktree: a.run.isolation == "worktree",
        };
        Ok(Self {
            context,
            lease_owner: writer.owner,
            delivery,
        })
    }
    pub fn evaluate(
        &self,
        engine: super::engine::Engine,
        adapter: &mut impl super::engine::VNextOrchestrationEngine,
        checkout: super::engine::Checkout<'_>,
        review: impl FnOnce(&str) -> ReviewState,
    ) -> Result<ProjectionVerification> {
        let candidate = super::engine::execute(engine, adapter, &self.context)?;
        Ok(candidate.verify(self.delivery, checkout, review))
    }
    pub fn context(&self) -> &Context {
        &self.context
    }
    pub fn answer(
        &self,
        k: &mut db::MatterKernelV10,
        request: super::authority::AuthorizationRequest<'_>,
        source: &impl Source,
        body: &serde_json::Value,
        audit: impl FnOnce(super::authority::AuthorizationEvidence),
    ) -> Result<String> {
        let id = &self.context.identity;
        if request.principal_workspace_id != id.workspace_id
            || request.principal_bot_id != id.bot_id
            || request.target.run != id.run_id
            || request.target.matter != id.matter_id
            || request.target.epoch != id.epoch
            || !matches!(
                request.caller_kind,
                super::authority::CallerKind::BackgroundTaskTurn { .. }
            )
        {
            return Err(Error::PermissionDenied);
        }
        let t = Target {
            workspace: request.principal_workspace_id,
            run: request.target,
            mail_seq: id.mail_seq,
        };
        self.context.revalidate(k, t, source, request.now_ms)?;
        super::authority::answer_worker(
            k,
            request,
            db::Fence {
                owner: &self.lease_owner,
                workspace: t.workspace,
                generation: id.writer_generation,
                now: request.now_ms,
            },
            body,
            audit,
        )
    }
}
