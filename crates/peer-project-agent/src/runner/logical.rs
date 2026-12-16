//! One running L attempt owns the native runner and its durable effect fence.
//! Spawned capability futures receive an explicit clone of the same authority.
use super::*;
use peer_store::matter::v10 as db;
use std::sync::atomic::{AtomicU8, Ordering};
tokio::task_local! { static LOGICAL: LogicalTurn; }
#[derive(Debug, Clone)]
pub(crate) struct LogicalTurn {
    home: PathBuf,
    workspace: String,
    owner: String,
    writer: i64,
    bot: String,
    pub logical: String,
    pub turn: String,
    pub input_ref: String,
    attempt: String,
    generation: i64,
    lease: i64,
    pub(super) session: db::ForegroundSession,
    phase: Arc<AtomicU8>,
}
pub(crate) fn current(id: &str) -> Option<LogicalTurn> {
    LOGICAL
        .try_with(|t| t.clone())
        .ok()
        .filter(|t| t.logical == id)
}
fn denied() -> ProjectError {
    ProjectError::code("foreground_attempt_fenced")
}
impl LogicalTurn {
    fn token(&self) -> db::ForegroundExecution<'_> {
        db::ForegroundExecution {
            fence: db::Fence {
                workspace: &self.workspace,
                owner: &self.owner,
                generation: self.writer,
                now: chrono::Utc::now().timestamp_millis(),
            },
            bot: &self.bot,
            logical: &self.logical,
            generation: self.generation,
            attempt: &self.attempt,
            turn: &self.turn,
            lease_generation: self.lease,
        }
    }
    fn kernel(&self) -> Result<db::MatterKernelV10, ProjectError> {
        db::MatterKernelV10::open_live(&self.home).map_err(|_| denied())
    }
    pub(super) fn transport(&self, m: &Value) -> Result<bool, &'static str> {
        self.kernel()
            .and_then(|mut k| {
                k.record_foreground_transport(self.token(), m)
                    .map_err(|_| denied())
            })
            .map_err(|_| "runtime_receipt_unconfirmed")
    }
    pub(crate) fn check(&self) -> Result<(), ProjectError> {
        self.kernel()?
            .check_foreground_tool(self.token())
            .map_err(|_| denied())
    }
    pub(crate) fn seal(&self, m: &Value) -> Result<String, ProjectError> {
        let id = self
            .kernel()?
            .seal_foreground_reply(self.token(), m)
            .map_err(|_| denied())?;
        self.phase.store(1, Ordering::Release);
        Ok(id)
    }
    pub(super) fn private(&self, m: &Value) -> Result<(), ProjectError> {
        let mut k = self.kernel()?;
        let c = self.token();
        if m["kind"] == "agent_turn" && self.phase.load(Ordering::Acquire) == 1 {
            k.finish_native_reply(c, &self.session, m, &[])
                .map_err(|_| denied())?;
            self.phase.store(2, Ordering::Release);
        } else {
            k.record_foreground_execution(c, m, &[])
                .map_err(|_| denied())?;
        }
        Ok(())
    }
    pub(crate) fn history(&self, row: &ProjectInput) -> Result<Vec<Value>, ProjectError> {
        let k = self.kernel()?;
        k.check_foreground_tool(self.token())
            .map_err(|_| denied())?;
        let h = k
            .foreground_head(&self.workspace, &self.bot, &self.logical)
            .map_err(|_| denied())?;
        let page = k
            .read_conversation_window(
                &self.workspace,
                &self.bot,
                &self.logical,
                Some(&self.input_ref),
                100,
            )
            .map_err(|_| denied())?;
        let mut history = Vec::new();
        for item in page.messages {
            if item["seq"].as_i64().is_none_or(|seq| seq < h.first_seq) {
                continue;
            }
            let message =
                crate::vnext::conversation::message(&self.workspace, item).ok_or_else(denied)?;
            history.push(message);
        }
        let mut current = row.conversation_message(row.attachments.as_deref())?;
        current["id"] = json!(self.input_ref);
        history.push(current);
        Ok(history)
    }
}
pub struct LogicalInputTurn<'a> {
    pub fence: db::Fence<'a>,
    pub bot: &'a str,
    pub logical: &'a str,
    pub claim: &'a db::ClaimedTurnAttempt,
    pub turn: &'a str,
    pub worker_selection: Value,
}
impl crate::NativeProjectHost {
    pub async fn run_logical_input(
        &self,
        t: LogicalInputTurn<'_>,
        model: Option<&NativeModel>,
        verifier: Option<&NativeModel>,
        cancel: &CancellationToken,
    ) -> Result<AgentTurnOutcome, ProjectError> {
        let w = t.fence.workspace;
        if self.host_id() != t.fence.owner || !self.holds_lease(w) {
            return Err(denied());
        }
        let k = db::MatterKernelV10::open_live(self.data_home()).map_err(|_| denied())?;
        let checked = k
            .claimed_input(t.fence, t.bot, t.logical, t.claim)
            .map_err(|_| denied())?
            .filter(|a| !a.isolated && a.matter.is_none())
            .ok_or_else(denied)?;
        let a = &checked.admission;
        self.revalidate_input(w, a).map_err(|_| denied())?;
        let row: ProjectInput = serde_json::from_value(
            k.foreground_submission(w, t.bot, t.logical, &t.claim.input_id)
                .map_err(|_| denied())?
                .ok_or_else(denied)?,
        )
        .map_err(|_| denied())?;
        let _active = self
            .admit_conversation(w, t.logical, Some(w))?
            .ok_or_else(denied)?;
        let path = self.direct_workspace_path(w)?;
        let selection = crate::runtime_binding::DirectRuntimeSelection::for_locked(
            self.data_home(),
            &path,
            &a.locked,
            Some(&a.binding),
        )?;
        let ctx = LogicalTurn {
            home: self.data_home().into(),
            workspace: w.into(),
            owner: t.fence.owner.into(),
            writer: t.fence.generation,
            bot: t.bot.into(),
            logical: t.logical.into(),
            turn: t.turn.into(),
            input_ref: t.claim.input_ref.clone(),
            attempt: t.claim.attempt_id.clone(),
            generation: a.generation,
            lease: t.claim.lease_generation,
            session: db::ForegroundSession::new(
                self.data_home(),
                db::ForegroundExecution {
                    fence: t.fence,
                    bot: t.bot,
                    logical: t.logical,
                    generation: a.generation,
                    attempt: &t.claim.attempt_id,
                    turn: t.turn,
                    lease_generation: t.claim.lease_generation,
                },
            )
            .map_err(|_| denied())?,
            phase: Arc::new(AtomicU8::new(0)),
        };
        ctx.check()?;
        drop(k);
        let opts = RunTurnOptions {
            workspace_id: w,
            workspace_path: &path,
            conversation_id: t.logical,
            kind: "user",
            user_inputs: std::slice::from_ref(&row),
            wake_events: &[],
            worker_model_selection: t.worker_selection,
            holds_lease: true,
            manual_trial: true,
        };
        let epoch = self.lease_epoch(w).ok_or_else(denied)?;
        let running = cancel.child_token();
        let runner = LOGICAL.scope(
            ctx.clone(),
            self.runner().run_foreground_user_turn(
                &opts,
                model,
                verifier,
                TurnAdmission::default(),
                &selection,
                &running,
            ),
        );
        tokio::pin!(runner);
        let result = loop {
            tokio::select! {
                biased;
                value=&mut runner=>break value?,
                _=tokio::time::sleep(std::time::Duration::from_secs(4)), if !running.is_cancelled() && ctx.phase.load(Ordering::Acquire)==0=>{
                    if self.heartbeat_logical_input(w,&epoch).is_err() ||
                       ctx.kernel().and_then(|mut k|k.heartbeat_foreground(ctx.token()).map_err(|_|denied())).is_err(){
                        running.cancel();
                    }
                }
            }
        };
        if matches!(result.end, TurnEndKind::ReplyCommitted { .. })
            && ctx.phase.load(Ordering::Acquire) != 2
        {
            return Err(denied());
        }
        Ok(result)
    }
}

pub(super) fn record(
    store: &ConversationStore,
    id: &str,
    m: &Value,
    at: &str,
    _revision: Option<()>,
) -> Result<(), ProjectError> {
    if let Some(t) = current(id) {
        return match m["kind"].as_str() {
            Some("system_card") => Ok(()),
            Some("agent_reply") => t.seal(m).map(|_| ()),
            _ => t.private(m),
        };
    }
    store.append_message_idempotent(id, m, at, None)?;
    Ok(())
}
