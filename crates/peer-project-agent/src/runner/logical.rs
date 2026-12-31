//! One running L attempt owns the native runner and its durable effect fence.
//! Spawned capability futures receive an explicit clone of the same authority.
use super::*;
use peer_store::matter::v10 as db;
use std::sync::atomic::{AtomicU8, Ordering};
tokio::task_local! { static LOGICAL: LogicalTurn; }
#[derive(Clone, Default)]
struct CommitListener(Arc<Mutex<Option<crate::host::MatterChangedListener>>>);
impl std::fmt::Debug for CommitListener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CommitListener")
    }
}
impl LogicalTurn {
    pub(crate) fn publish_commit(&self, receipt: &Value) {
        let listener = self.commits.0.lock().ok().and_then(|slot| slot.clone());
        if let (Some(send), Some(id), Some(rev)) = (
            listener,
            receipt["matterId"].as_str(),
            receipt["revision"].as_u64(),
        ) {
            send(&self.workspace, id, rev);
        }
    }
}
#[derive(Debug, Clone)]
pub(crate) struct LogicalTurn {
    commits: CommitListener,
    pub(super) home: PathBuf,
    pub(super) workspace: String,
    owner: String,
    writer: i64,
    bot: String,
    pub logical: String,
    pub turn: String,
    pub input_ref: String,
    pub(crate) group_access: Option<crate::group_chat::control::GroupAccess>,
    pub(crate) roster_user: bool,
    pub(crate) owner_reply: Option<Arc<crate::vnext::context::OwnerReply>>,
    pub(crate) desktop_retry: bool,
    pub(super) isolated_wake: bool,
    pub task: Option<(String, u64)>,
    task_account: Option<(u64, String, peer_protocol::runtime_harness::RuntimeBinding)>,
    pub(super) attempt: String,
    generation: i64,
    lease: i64,
    pub(super) session: db::ForegroundSession,
    phase: Arc<AtomicU8>,
    // Scheduled MainChat seals the reply first. Hold only its final private
    // record until the runner has relinquished the cancellation handle.
    terminal: Option<Arc<std::sync::OnceLock<Value>>>,
    pub(super) interruption: Arc<Mutex<Option<peer_protocol::projection::FailureV1>>>,
    pub(super) model_rejected: Arc<AtomicBool>,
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
fn map_kernel_err(err: db::Error) -> ProjectError {
    match err {
        e if e.is_busy() => ProjectError::code("store_lock_busy"),
        db::Error::Fenced => denied(),
        db::Error::DigestConflict | db::Error::Corrupt => {
            ProjectError::code("HistoricalSourceUnavailable")
        }
        _ => ProjectError::code("MATTER_STORE_UNAVAILABLE"),
    }
}
fn with_live_kernel<T>(
    home: &Path,
    dirty: bool,
    mut f: impl FnMut(&mut db::MatterKernelV10) -> db::Result<T>,
) -> Result<T, ProjectError> {
    let mut last_busy = false;
    for attempt in 0..4u32 {
        match db::actor_for(home) {
            Ok(actor) => match actor.with_kernel(dirty, &mut f) {
                Ok(value) => return Ok(value),
                Err(err) if err.is_busy() => {
                    last_busy = true;
                }
                Err(err) => return Err(map_kernel_err(err)),
            },
            Err(err) if err.is_transient_lock() => {
                last_busy = true;
            }
            Err(_) => return Err(ProjectError::code("MATTER_STORE_UNAVAILABLE")),
        }
        if attempt < 3 {
            std::thread::sleep(std::time::Duration::from_millis(15 * (1u64 << attempt)));
        }
    }
    if last_busy {
        Err(ProjectError::code("store_lock_busy"))
    } else {
        Err(denied())
    }
}
impl LogicalTurn {
    pub(super) fn for_background(
        home: &std::path::Path,
        fence: db::Fence,
        bot: &str,
        l: &str,
        generation: i64,
        attempt: String,
        turn: String,
    ) -> Result<Self, ProjectError> {
        let w = fence.workspace;
        let session = db::ForegroundSession::new(
            home,
            db::ForegroundExecution {
                fence,
                bot,
                logical: l,
                generation,
                attempt: &attempt,
                turn: &turn,
                lease_generation: 1,
            },
        )
        .map_err(|_| ProjectError::code("background_session"))?;
        Ok(LogicalTurn {
            home: home.into(),
            workspace: w.into(),
            owner: fence.owner.into(),
            writer: fence.generation,
            bot: bot.into(),
            logical: l.into(),
            turn,
            input_ref: String::new(),
            group_access: None,
            roster_user: false,
            owner_reply: None,
            commits: Default::default(),
            desktop_retry: false,
            isolated_wake: false,
            task: None,
            task_account: None,
            attempt,
            generation,
            lease: 1,
            session,
            terminal: None,
            phase: Arc::new(AtomicU8::new(0)),
            interruption: Default::default(),
            model_rejected: Arc::new(AtomicBool::new(false)),
        })
    }
    pub(crate) fn for_input(
        home: &Path,
        t: &LogicalInputTurn<'_>,
        generation: i64,
    ) -> Result<Self, ProjectError> {
        let w = t.fence.workspace;
        let ctx = LogicalTurn {
            home: home.into(),
            workspace: w.into(),
            owner: t.fence.owner.into(),
            writer: t.fence.generation,
            bot: t.bot.into(),
            logical: t.logical.into(),
            turn: t.turn.into(),
            input_ref: t.claim.input_ref.clone(),
            group_access: None,
            roster_user: false,
            owner_reply: None,
            commits: Default::default(),
            desktop_retry: false,
            isolated_wake: false,
            task: None,
            task_account: None,
            attempt: t.claim.attempt_id.clone(),
            generation,
            lease: t.claim.lease_generation,
            session: db::ForegroundSession::new(
                home,
                db::ForegroundExecution {
                    fence: t.fence,
                    bot: t.bot,
                    logical: t.logical,
                    generation,
                    attempt: &t.claim.attempt_id,
                    turn: t.turn,
                    lease_generation: t.claim.lease_generation,
                },
            )
            .map_err(map_kernel_err)?,
            terminal: None,
            phase: Arc::new(AtomicU8::new(0)),
            interruption: Default::default(),
            model_rejected: Arc::new(AtomicBool::new(false)),
        };
        Ok(ctx)
    }
    #[cfg(test)]
    pub(crate) fn scoped<T>(self, run: impl FnOnce() -> T) -> T {
        LOGICAL.sync_scope(self, run)
    }

    pub(crate) fn token(&self) -> db::ForegroundExecution<'_> {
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
    fn with_kernel<T>(
        &self,
        dirty: bool,
        f: impl FnMut(&mut db::MatterKernelV10) -> db::Result<T>,
    ) -> Result<T, ProjectError> {
        with_live_kernel(&self.home, dirty, f)
    }
    pub(super) fn external_launch(&self) -> Result<(), ProjectError> {
        if !self.input_ref.is_empty() {
            self.check()?;
            self.with_kernel(true, |k| k.authorize_external_launch(self.token()))?;
        }
        Ok(())
    }
    #[cfg(test)]
    pub(super) fn end_external(&self, end: db::ExternalExit) -> Result<(), ProjectError> {
        self.with_kernel(true, |k| k.end_external_foreground(self.token(), end))
    }
    pub(super) fn transport(&self, m: &Value) -> Result<bool, &'static str> {
        self.with_kernel(true, |k| k.record_foreground_transport(self.token(), m))
            .map_err(|_| "runtime_receipt_unconfirmed")
    }
    pub(super) fn acp_before_intake(&self) -> Result<(), &'static str> {
        self.account()
            .and_then(|_| self.with_kernel(true, |k| k.acp_before_intake(self.token())))
            .map_err(|_| "runtime_attempt_effect_unknown")
    }
    pub(super) fn external_permission(
        &self,
        row: &Value,
        decision: Option<bool>,
    ) -> Result<(), ProjectError> {
        self.with_kernel(true, |k| {
            k.external_permission(self.token(), row, decision, || self.account().is_ok())
        })
    }
    pub(super) fn secondary_read(
        &self,
        approval: &Value,
        decision: Option<bool>,
    ) -> Result<(), ProjectError> {
        self.account()?;
        self.with_kernel(true, |k| match decision {
            None => k.open_secondary_read(self.token(), approval),
            Some(approved) => k.consume_secondary_read(self.token(), approval, approved),
        })
    }
    pub(super) fn park(&self, approval: &Value) -> Result<(), ProjectError> {
        self.account()?;
        self.with_kernel(true, |k| k.park_approval(self.token(), approval))
    }
    pub(super) fn resume(&self, approval: &Value) -> Result<bool, ProjectError> {
        self.account()?;
        let tool_call_id = approval["toolCallId"].as_str().ok_or_else(denied)?;
        let approval_id = approval["approvalId"].as_str().ok_or_else(denied)?;
        self.with_kernel(true, |k| {
            k.resume_approval(self.token(), tool_call_id, approval_id)
        })
    }
    fn account(&self) -> Result<(), ProjectError> {
        if !self.input_ref.is_empty() {
            let (revision, digest, binding) = self.task_account.as_ref().ok_or_else(denied)?;
            crate::vnext::input::check_task_account(
                &self.home,
                &self.workspace,
                &self.bot,
                *revision,
                digest,
                binding,
            )
            .map_err(|e| match e {
                crate::vnext::input::PrincipalRead::Busy => ProjectError::code("store_lock_busy"),
                crate::vnext::input::PrincipalRead::Rejected(_) => denied(),
            })?;
        }
        Ok(())
    }
    pub(crate) fn check(&self) -> Result<(), ProjectError> {
        self.account()?;
        self.with_kernel(false, |k| k.check_foreground_tool(self.token()))
    }
    pub(crate) fn seal(&self, m: &Value) -> Result<String, ProjectError> {
        let id = self.with_kernel(true, |k| k.seal_foreground_reply(self.token(), m))?;
        self.phase.store(1, Ordering::Release);
        Ok(id)
    }
    pub(super) fn private_intake(&self, digest: &str) -> Result<Value, ProjectError> {
        let row = self
            .with_kernel(false, |k| {
                k.foreground_execution(self.token(), &super::direct_recovery::intake_id(&self.turn))
            })?
            .ok_or_else(denied)?;
        if row["directIntakeDigest"] != digest
            || row["turnId"] != self.turn
            || !row["runtimeIdentity"].is_object()
        {
            return Err(denied());
        }
        Ok(row)
    }
    pub(super) fn private(&self, m: &Value) -> Result<(), ProjectError> {
        let finish_reply = m["kind"] == "agent_turn" && self.phase.load(Ordering::Acquire) == 1;
        if finish_reply && let Some(terminal) = &self.terminal {
            return terminal.set(m.clone()).map_err(|_| denied());
        }
        self.with_kernel(true, |k| {
            let c = self.token();
            if finish_reply {
                k.finish_native_reply(c, &self.session, m, &[])
            } else {
                k.record_foreground_execution(c, m, &[])
            }
        })?;
        if finish_reply {
            self.phase.store(2, Ordering::Release);
        }
        Ok(())
    }
    pub(super) fn previous_slice(&self) -> Result<Option<Value>, ProjectError> {
        self.with_kernel(false, |k| k.previous_slice(self.token()))
    }
    pub(super) fn previous_interruption(&self) -> Result<Option<Value>, ProjectError> {
        self.with_kernel(false, |k| k.prior_interrupted_turn(self.token()))
    }
    pub(super) fn background_checkpoint(
        &self,
        prior: &str,
    ) -> Result<Option<ProviderCheckpoint>, ProjectError> {
        let record = self.with_kernel(false, |k| {
            k.previous_background_checkpoint(self.token(), prior)
        })?;
        Ok(record.and_then(|v| serde_json::from_value(v).ok()))
    }
    pub(crate) fn previous_session(
        &self,
    ) -> Result<
        Option<(
            peer_protocol::runtime_harness::RuntimeFrozenIdentity,
            String,
        )>,
        ProjectError,
    > {
        if self.task.is_some() || self.input_ref.is_empty() {
            return Ok(None);
        }
        self.with_kernel(false, |k| k.previous_foreground_session(self.token()))
    }
    pub(crate) fn handoff_route(&self) -> Result<Option<db::HandoffRoute>, ProjectError> {
        if self.task.is_some() || self.input_ref.is_empty() || self.desktop_retry {
            return Ok(None);
        }
        self.with_kernel(false, |k| k.handoff_route(self.token()))
    }

    pub(super) fn next_compaction_epoch(&self) -> Result<u64, ProjectError> {
        let previous = self.with_kernel(false, |k| k.prior_compaction(self.token()))?;
        let epoch = previous
            .as_ref()
            .and_then(|(_, record)| {
                record["_compaction"]["historySelection"]["compactionEpoch"].as_u64()
            })
            .unwrap_or(0);
        epoch
            .checked_add(1)
            .ok_or_else(|| ProjectError::code("HANDOFF_CONTEXT_UNAVAILABLE"))
    }

    /// Read prior public turns lazily, only when a native session cannot
    /// continue. Keep disk IO and transcript projection off the writer actor.
    pub(crate) fn handoff_context(&self) -> Result<Option<String>, ProjectError> {
        if self.task.is_some() || self.input_ref.is_empty() || self.desktop_retry {
            return Ok(None);
        }
        self.check()?;
        self.with_kernel(true, |k| {
            k.check_foreground_tool(self.token())?;
            k.prepare_handoff_history(
                self.token().fence,
                &self.bot,
                &self.logical,
                self.generation,
                Some(&self.input_ref),
            )
        })?;
        let kernel = db::MatterKernelV10::open_live_readonly(&self.home).map_err(map_kernel_err)?;
        let facts = crate::host::conversation_runtime::HandoffFacts::read(
            &kernel,
            &self.home,
            &self.workspace,
            &self.bot,
            &self.logical,
            self.generation,
            Some(&self.input_ref),
        )?;
        self.check()?;
        Ok(facts.silent_context())
    }

    /// Stateless native requests need the inherited prefix on later turns
    /// until the first accepted compaction absorbs it.
    pub(super) fn inherited_history(&self) -> Result<Option<String>, ProjectError> {
        if self.task.is_some() || self.input_ref.is_empty() || self.desktop_retry {
            return Ok(None);
        }
        self.with_kernel(false, |k| {
            k.check_foreground_tool(self.token())?;
            let head = k.foreground_head(&self.workspace, &self.bot, &self.logical)?;
            if head.generation != self.generation {
                return Err(db::Error::Fenced);
            }
            Ok(head.runtime.and_then(|r| r.pack))
        })?
        .filter(|pack| pack.pack_version == peer_runtime::context_handoff::CONVERSATION_VERSION)
        .map(|pack| {
            peer_runtime::context_handoff::conversation_handoff_prompt(&pack)
                .map_err(ProjectError::code)
        })
        .transpose()
    }

    pub(crate) fn handoff_prompt(&self) -> Result<Option<String>, ProjectError> {
        if self.task.is_some() || self.input_ref.is_empty() || self.desktop_retry {
            return Ok(None);
        }
        self.with_kernel(false, |k| k.first_handoff_pack(self.token()))?
            .map(|pack| {
                peer_runtime::context_handoff::conversation_handoff_prompt(&pack)
                    .map_err(ProjectError::code)
            })
            .transpose()
    }
    pub(crate) fn search_history(&self) -> Result<Vec<Value>, ProjectError> {
        if self.task.is_some() {
            return Err(denied());
        }
        self.with_kernel(false, |k| {
            k.check_foreground_tool(self.token())?;
            let head = k.foreground_head(&self.workspace, &self.bot, &self.logical)?;
            if head.generation != self.generation {
                return Err(db::Error::Fenced);
            }
            let mut snapshot =
                k.interaction_snapshot(&self.workspace, &self.bot, &self.logical, None)?;
            let mut messages = Vec::new();
            while let Some(row) = snapshot.previous_raw()? {
                if row["seq"].as_i64().is_none_or(|seq| seq < head.first_seq) {
                    break;
                }
                if let Some(m) = crate::vnext::conversation::message(&self.workspace, row) {
                    messages.push(m)
                }
            }
            messages.reverse();
            Ok(messages)
        })
    }
    pub(super) fn direct_quote(&self) -> Result<db::DirectQuote, ProjectError> {
        self.with_kernel(false, |k| k.foreground_quote(self.token()))?
            .ok_or_else(|| ProjectError::code("HistoricalSourceUnavailable"))
    }
    pub(super) fn quoted_fact(&self, id: &str) -> Result<Option<Value>, ProjectError> {
        if self.task.is_some() || id.len() > 512 {
            return Ok(None);
        }
        self.with_kernel(false, |k| {
            k.check_foreground_tool(self.token())?;
            let h = k.foreground_head(&self.workspace, &self.bot, &self.logical)?;
            if h.generation != self.generation {
                return Ok(None);
            }
            let snap = k.interaction_snapshot(&self.workspace, &self.bot, &self.logical, None)?;
            match snap.message(id) {
                Ok(row) if row["seq"].as_i64().is_some_and(|seq| seq >= h.first_seq) => {
                    Ok(crate::vnext::conversation::message(&self.workspace, row))
                }
                Ok(_) | Err(db::Error::Fenced) => Ok(None),
                Err(err) => Err(err),
            }
        })
    }
    pub(crate) fn history(&self, row: Option<&ProjectInput>) -> Result<Vec<Value>, ProjectError> {
        if self.task.is_some() || (self.desktop_retry && row.is_some()) {
            self.with_kernel(false, |k| k.check_foreground_tool(self.token()))?;
            let row = row.ok_or_else(denied)?;
            let mut current = row.conversation_message(row.attachments.as_deref())?;
            current["id"] = json!(self.input_ref);
            return Ok(vec![current]);
        }
        let (h, page, marker) = self.with_kernel(false, |k| {
            k.check_foreground_tool(self.token())?;
            let h = k.foreground_head(&self.workspace, &self.bot, &self.logical)?;
            let page = k.read_conversation_window(
                &self.workspace,
                &self.bot,
                &self.logical,
                row.map(|_| self.input_ref.as_str()),
                100,
            )?;
            let marker = if row.is_some() {
                k.prior_compaction(self.token())?
            } else {
                None
            };
            Ok((h, page, marker))
        })?;
        let mut history = Vec::new();
        // The ordinary page may start after a compaction. Keep its verified
        // summary; never substitute a pre-compaction inherited pack for it.
        if let Some((at, older)) = &marker
            && *at > 0
            && *at >= h.first_seq
            && page
                .messages
                .first()
                .and_then(|m| m["seq"].as_i64())
                .is_some_and(|first| *at < first)
        {
            history.push(older.clone());
        }
        for item in page.messages {
            if item["seq"].as_i64().is_none_or(|seq| seq < h.first_seq) {
                continue;
            }
            let seq = item["seq"].as_i64();
            match crate::vnext::conversation::decode(&self.workspace, item) {
                crate::vnext::conversation::Decoded::Message(message) => history.push(message),
                crate::vnext::conversation::Decoded::Skip => {}
                crate::vnext::conversation::Decoded::Unsupported => return Err(denied()),
            }
            if let Some((at, marker)) = &marker
                && seq == Some(*at)
            {
                history.push(marker.clone())
            }
        }
        if let Some((0, marker)) = marker {
            history.push(marker);
        }
        let Some(row) = row else { return Ok(history) };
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
    async fn drive_logical(
        &self,
        ctx: &LogicalTurn,
        running: &CancellationToken,
        runner: impl std::future::Future<Output = Result<AgentTurnOutcome, ProjectError>>,
    ) -> Result<AgentTurnOutcome, ProjectError> {
        let w = &ctx.workspace;
        let epoch = self.lease_epoch(w).ok_or_else(denied)?;
        tokio::pin!(runner);
        let renewal = std::time::Duration::from_secs(4);
        let mut next = tokio::time::Instant::now() + renewal;
        loop {
            tokio::select! {
                biased;
                value=&mut runner=>break value,
                _=tokio::time::sleep_until(next), if !running.is_cancelled() && ctx.phase.load(Ordering::Acquire)==0=>{
                    next=tokio::time::Instant::now()+renewal;
                    if self.heartbeat_logical_input(w,&epoch).is_err() ||
                       ctx.with_kernel(false, |k| k.heartbeat_foreground(ctx.token())).is_err(){
                        running.cancel();
                    }
                }
            }
        }
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn run_logical_background(
        &self,
        fence: db::Fence<'_>,
        bot: &str,
        generation: i64,
        prior: Option<&str>,
        opts: &RunTurnOptions<'_>,
        model: Option<&NativeModel>,
        verifier: Option<&NativeModel>,
        admission: TurnAdmission<'_>,
        selection: &crate::host::DirectRuntimeSelection,
        cancel: &CancellationToken,
    ) -> Result<AgentTurnOutcome, ProjectError> {
        let l = opts.conversation_id;
        let w = opts.workspace_id;
        if fence.workspace != w || fence.owner != self.host_id() || !self.holds_lease(w) {
            return Err(denied());
        }
        if super::retired_outbox_input(opts.wake_events) {
            return Err(ProjectError::code("UPGRADE_REQUIRED"));
        }
        let events = crate::inbox::wake_event_ids(opts.wake_events).ok_or_else(denied)?;
        crate::verifier::delegated_access(self.data_home(), w)?;
        let (profile, policy) = self
            .input_principal(w, bot)
            .map_err(|_| ProjectError::code("background_principal"))?;
        let accounts = peer_store::usage_accounts::UsageAccounts::source_revision(self.data_home())
            .map_err(|_| ProjectError::code("background_account"))?;
        let route = |m: &NativeModel| {
            json!([
                m.provider(),
                m.provider_id(),
                m.model_id(),
                m.checkpoint_route()
            ])
        };
        let binding = crate::sha256_json(&json!([
            bot,
            policy,
            profile.model_policy,
            accounts,
            selection.exact_binding(),
            selection.account_fingerprint(opts.workspace_path),
            model.map(route),
            verifier.map(route)
        ]));
        let mut batch = events.clone();
        let mut deliveries = Vec::new();
        for (key, event) in batch.iter_mut().zip(opts.wake_events) {
            if let Some(rev) = event["payload"]["deliveryRevision"].as_str() {
                let sid = crate::wake_envelope::wake_event_session_id(event).ok_or_else(denied)?;
                *key = crate::sha256_json(&json!(["delivery", sid, rev]));
                deliveries.push((sid, rev));
            }
        }
        let isolated = std::cell::Cell::new(false);
        let claim_res = db::actor_for(self.data_home())
            .map_err(|e| {
                ProjectError::code(if e.is_transient_lock() {
                    "store_lock_busy"
                } else {
                    "background_claim"
                })
            })?
            .with_kernel(true, |k| {
                k.claim_checked_inbox_batch(
                    fence,
                    bot,
                    l,
                    generation,
                    &batch,
                    &binding,
                    prior,
                    || {
                        if deliveries.is_empty() || prior.is_some() {
                            return Ok(None);
                        }
                        let cursor = self.inbox().read_cursor_document(w);
                        let mut count = None;
                        for (id, rev) in &deliveries {
                            let item = cursor
                                .pending_deliveries
                                .get(*id)
                                .ok_or(db::Error::Fenced)?;
                            if item.stage != crate::inbox::DeliveryStage::Wake
                                || item.revision != *rev
                                || !item.is_due(fence.now)
                                || count.is_some_and(|n| n != item.attempts)
                            {
                                return Err(db::Error::Fenced);
                            }
                            count = Some(item.attempts);
                        }
                        Ok(count)
                    },
                    |admission, before| {
                        isolated.set(true);

                        admission.binding == selection.exact_binding()
                            && self.revalidate_input(w, admission).is_ok()
                            && prior.is_none()
                            && self.independent_terminal_batch(opts, before)
                    },
                )
            })
            .map_err(|e| {
                ProjectError::code(if matches!(e, db::Error::Unknown) {
                    "background_effect_unknown"
                } else if e.is_busy() {
                    "store_lock_busy"
                } else {
                    "background_claim"
                })
            })?;
        let (attempt, turn) = match claim_res {
            db::BackgroundClaim::New { attempt, turn } => (attempt, turn),
            db::BackgroundClaim::Completed { turn, message } => {
                return Ok(AgentTurnOutcome {
                    turn_id: turn,
                    end: match message {
                        Some(message_id) => TurnEndKind::ReplyCommitted { message_id },
                        None => TurnEndKind::QuietSettled {
                            reason: "batch_already_committed".into(),
                        },
                    },
                    spawned_session_ids: vec![],
                    messaged_session_ids: vec![],
                    coordination_event_ids: events,
                    matter_changes: vec![],
                    tool_calls: 0,
                    evidenced_results: vec![],
                    question: None,
                    failure_hold: None,
                    failure_card_in_thread: false,
                    delivery_commit_failed: false,
                    halt_foreground: false,
                });
            }
        };
        let mut ctx = LogicalTurn::for_background(
            self.data_home(),
            fence,
            bot,
            l,
            generation,
            attempt,
            turn,
        )?;
        ctx.commits = CommitListener(self.matter_changed_listener.clone());
        ctx.isolated_wake = isolated.get();
        let running = cancel.child_token();
        let runner = LOGICAL.scope(
            ctx.clone(),
            self.runner().run_foreground_turn(
                opts,
                model,
                verifier,
                admission,
                Some(selection),
                &running,
            ),
        );
        let result = self.drive_logical(&ctx, &running, runner).await;
        if ctx.phase.load(Ordering::Acquire) != 2 {
            let end = match &result {
                Ok(o) if matches!(&o.end,TurnEndKind::ReplyCommitted{message_id} if super::non_chat_delivery(message_id)) => {
                    db::BackgroundEnd::Silent
                }
                Ok(o)
                    if matches!(
                        o.end,
                        TurnEndKind::QuietSettled { .. } | TurnEndKind::AwaitingChildren { .. }
                    ) =>
                {
                    db::BackgroundEnd::Silent
                }
                Ok(o)
                    if o.tool_calls == 0
                        && matches!(o.end, TurnEndKind::Preempted | TurnEndKind::CircuitOpen) =>
                {
                    db::BackgroundEnd::Undispatched
                }
                Ok(o) if matches!(&o.end,TurnEndKind::Failed{code} if code=="model_http_rejected") => {
                    db::BackgroundEnd::Rejected {
                        tool_count: o.tool_calls,
                    }
                }
                Ok(o) if matches!(o.end, TurnEndKind::Yielded) => db::BackgroundEnd::Deferred {
                    tool_count: o.tool_calls,
                },
                _ => db::BackgroundEnd::Unknown,
            };
            match ctx.with_kernel(true, |k| k.end_background(ctx.token(), end)) {
                Ok(()) => (),
                Err(_) if matches!(&result,Ok(o) if matches!(&o.end,TurnEndKind::Failed{code} if code=="WAKE_TIMEOUT")) =>
                    {}
                Err(err) => return Err(err),
            }
        } else {
            ctx.with_kernel(true, |k| {
                for _ in 0..64 {
                    if k.commit_next_timeline_item(ctx.token().fence, l)?.is_none() {
                        break;
                    }
                }
                Ok(())
            })?;
        }
        result
    }
    pub async fn run_logical_input(
        &self,
        t: LogicalInputTurn<'_>,
        renewal: Option<&peer_runtime::model::AccountRenewal>,
        model: Option<&NativeModel>,
        verifier: Option<&NativeModel>,
        cancel: &CancellationToken,
    ) -> Result<AgentTurnOutcome, ProjectError> {
        self.run_logical_input_with_end(t, renewal, model, verifier, cancel, None)
            .await
    }

    pub async fn run_logical_input_with_end(
        &self,
        t: LogicalInputTurn<'_>,
        renewal: Option<&peer_runtime::model::AccountRenewal>,
        model: Option<&NativeModel>,
        verifier: Option<&NativeModel>,
        cancel: &CancellationToken,
        mut handoff: Option<&mut db::MainChatEnd>,
    ) -> Result<AgentTurnOutcome, ProjectError> {
        let w = t.fence.workspace;
        if self.host_id() != t.fence.owner || !self.holds_lease(w) {
            return Err(denied());
        }
        let (checked, raw_submission) = with_live_kernel(self.data_home(), false, |k| {
            let checked = k
                .claimed_input(t.fence, t.bot, t.logical, t.claim)?
                .filter(|a| {
                    !a.isolated
                        && (a.matter.is_none()
                            || a.surface == "decision_gate"
                            || a.admission.binding.kind
                                == peer_protocol::runtime_harness::RuntimeKind::Peer)
                })
                .ok_or(db::Error::Fenced)?;
            let raw_submission = if checked.matter.is_some() {
                None
            } else {
                Some(
                    k.foreground_submission(w, t.bot, t.logical, &t.claim.input_id)?
                        .ok_or(db::Error::Fenced)?,
                )
            };
            Ok((checked, raw_submission))
        })?;
        let wake_surface = checked.surface.clone();
        let source_result_id = checked.source_result_id.clone();
        let a = &checked.admission;
        let effective_account = self
            .validate_attempt_account(w, a, &t.claim.attempt_id, renewal)
            .map_err(|_| denied())?;
        let row: ProjectInput = serde_json::from_value(if checked.matter.is_some() {
            json!({"workspaceId":w,"inputId":t.claim.input_id,"createdAt":checked.created_at,
            "surface":checked.surface,"text":checked.text,"lockedRuntime":a.locked,"runtimeOverride":a.binding})
        } else {
            raw_submission.ok_or_else(denied)?
        })
        .map_err(|_| denied())?;
        let _active = self
            .admit_conversation(w, t.turn, None)?
            .ok_or_else(denied)?;
        let path = self.direct_workspace_path(w)?;
        let selection = crate::runtime_binding::DirectRuntimeSelection::for_locked(
            self.data_home(),
            &path,
            &a.locked,
            Some(&a.binding),
        )?;
        let mut ctx = LogicalTurn::for_input(self.data_home(), &t, a.generation)?;
        ctx.commits = CommitListener(self.matter_changed_listener.clone());
        ctx.desktop_retry = checked.retry && checked.matter.is_none() && row.surface == "desktop";
        ctx.roster_user = checked.matter.is_none()
            && source_result_id.is_none()
            && matches!(row.surface.as_str(), "desktop" | "quick_chat" | "tui")
            && row.thread_target.is_main()
            && row.memory_source_origin
                == peer_protocol::memory::MemorySourceOrigin::DirectUserChat;

        // The raw foreground submission carries the original transport.
        // The attempt summary omits surface for unbound inputs.
        if ctx.roster_user
            && row.input_id == t.claim.input_id
            && row.text == checked.text
            && self.holds_lease(w)
        {
            ctx.group_access = crate::group_chat::control::GroupAccess::bind(
                self.data_home(),
                w,
                &row.input_id,
                self.group_listener.clone(),
            );
        }
        // Bound desktop commands admit only plain text in vnext/input.rs.
        // Keep roster authority independent of this narrow preference capability.
        let bound_owner = checked.matter.is_some()
            && source_result_id.is_none()
            && checked.surface == "desktop"
            && row.surface == checked.surface;
        if (ctx.roster_user || bound_owner)
            && row.input_id == t.claim.input_id
            && row.text == checked.text
            && row.attachments.as_ref().is_none_or(Vec::is_empty)
            && row.quote_refs.is_empty()
            && row.history_ref.is_none()
        {
            ctx.owner_reply = with_live_kernel(self.data_home(), false, |k| {
                Ok(crate::vnext::context::OwnerReply::read(
                    k,
                    w,
                    t.bot,
                    t.logical,
                    &row,
                    checked.matter.as_deref(),
                )
                .map(Arc::new))
            })?;
        }
        ctx.task_account = Some((a.policy_revision, effective_account, a.binding.clone()));
        if let Some(id) = checked.matter {
            ctx.task = Some((id, checked.brief_revision.ok_or_else(denied)?));
        }
        ctx.check()?;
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
        let running = cancel.child_token();
        let original = ctx.with_kernel(false, |k| k.original_turn(ctx.token()))?;
        let active = self.active_input_guard(w, original, t.turn, running.clone())?;
        ctx.terminal = handoff.is_some().then(Default::default);
        let runner = LOGICAL.scope(
            ctx.clone(),
            self.runner().run_foreground_turn(
                &opts,
                model,
                verifier,
                TurnAdmission::default(),
                Some(&selection),
                &running,
            ),
        );
        // Both scheduler adapters retain AttemptLease from claim through settlement.
        let result = runner.await;
        if !running.is_cancelled() {
            let code = match &result {
                Err(error) => Some(error.code),
                Ok(outcome) => match &outcome.end {
                    TurnEndKind::Failed { code } => Some(code.as_str()),
                    _ => None,
                },
            };
            if let Some(code) = code {
                super::handoff::record_issue(&ctx, code, false);
            }
        }
        drop(active);
        // No in-memory ownership check can race a post-commit successor.
        // Sealing alone still never establishes an answered attempt.
        if let Some(record) = ctx.terminal.as_ref().and_then(|cell| cell.get()) {
            ctx.with_kernel(true, |k| {
                k.finish_native_reply_with_end(
                    ctx.token(),
                    &ctx.session,
                    record,
                    &[],
                    handoff.as_deref_mut(),
                )
            })?;
            ctx.phase.store(2, Ordering::Release);
        }
        if a.binding.kind != peer_protocol::runtime_harness::RuntimeKind::Peer {
            // No currently mounted external driver attests an exhaustive list of
            // effects. The kernel therefore requires a pre-launch refusal.
            let out = match result {
                Ok(out) => out,
                Err(error) if ctx.phase.load(Ordering::Acquire) == 0 => {
                    let stopped = error.code == "CANCELLED" && running.is_cancelled();
                    AgentTurnOutcome {
                        turn_id: t.turn.into(),
                        end: if stopped {
                            TurnEndKind::UserStopped
                        } else {
                            TurnEndKind::Failed {
                                code: error.code.into(),
                            }
                        },
                        spawned_session_ids: vec![],
                        messaged_session_ids: vec![],
                        coordination_event_ids: vec![],
                        matter_changes: vec![],
                        tool_calls: 0,
                        evidenced_results: vec![],
                        question: None,
                        failure_hold: None,
                        failure_card_in_thread: false,
                        delivery_commit_failed: false,
                        halt_foreground: true,
                    }
                }
                Err(error) => return Err(error),
            };
            if let TurnEndKind::Failed { code } = &out.end
                && let Some(h) = handoff.as_deref_mut()
            {
                h.failure_code(code);
            }
            let mut external = |exit| {
                ctx.with_kernel(true, |k| {
                    k.end_external_foreground_with_end(ctx.token(), exit, handoff.as_deref_mut())
                })
            };
            match &out.end {
                TurnEndKind::ReplyCommitted { .. } if ctx.phase.load(Ordering::Acquire) == 2 => {}
                TurnEndKind::ReplyCommitted { .. } => return Err(denied()),
                TurnEndKind::QuietSettled { .. } | TurnEndKind::AwaitingChildren { .. }
                    if wake_surface == "autonomous_wake"
                        && ctx.phase.load(Ordering::Acquire) == 0 =>
                {
                    ctx.with_kernel(true, |k| {
                        k.finish_quiet_autonomous_turn_with_end(ctx.token(), handoff.as_deref_mut())
                    })?;
                }
                TurnEndKind::UserStopped => external(db::ExternalExit::Stopped)?,
                TurnEndKind::Failed { code }
                    if matches!(
                        code.as_str(),
                        "invalid_workspace"
                            | "runtime_login_before_launch"
                            | "runtime_scope_mismatch"
                            | "BOT_NOT_BOUND"
                            | "ADMISSION_DENIED"
                            | "invalid_runtime_input"
                    ) =>
                {
                    external(db::ExternalExit::RejectedBeforeLaunch)?
                }
                _ => {
                    let failure = ctx.interruption.lock().ok().and_then(|slot| slot.clone());
                    external(db::ExternalExit::Unconfirmed(failure.as_ref()))?
                }
            }
            return Ok(out);
        }
        let result = result?;
        if let TurnEndKind::AwaitingChildren { session_ids } = &result.end {
            ctx.with_kernel(true, |k| {
                k.wait_for_children_with_end(
                    ctx.token(),
                    result.tool_calls,
                    session_ids,
                    handoff.as_deref_mut(),
                )?;
                Ok(())
            })?;
        }
        if matches!(result.end, TurnEndKind::Yielded | TurnEndKind::UserStopped) {
            let stop = matches!(result.end, TurnEndKind::UserStopped);
            ctx.with_kernel(true, |k| {
                let transition = if stop {
                    db::Transition::Stopped(result.tool_calls)
                } else {
                    db::Transition::Suspend(result.tool_calls)
                };
                let f = ctx.token().fence;
                k.transition_attempt_with_end(
                    db::Operation {
                        fence: f,
                        key: &format!("slice-end:{}", t.turn),
                    },
                    &t.claim.attempt_id,
                    t.claim.version,
                    transition,
                    handoff.as_deref_mut(),
                )?;
                if !stop
                    && k.suspended_turn(f, t.logical, &t.claim.attempt_id)?
                        .is_none()
                {
                    return Err(db::Error::Fenced);
                }
                Ok(())
            })?;
        }
        if matches!(result.end, TurnEndKind::QuietSettled { .. }) {
            if wake_surface == "autonomous_wake" && ctx.phase.load(Ordering::Acquire) == 0 {
                ctx.with_kernel(true, |k| {
                    k.finish_quiet_autonomous_turn_with_end(ctx.token(), handoff.as_deref_mut())
                })?;
            } else {
                return Err(denied());
            }
        }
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

#[cfg(test)]
impl LogicalTurn {
    /// Exercise the same fenced input and execution records as the native runner.
    pub(crate) fn fixture(host: &crate::NativeProjectHost, w: &str, turn: &str) -> Self {
        Self::fixture_for(host, w, turn, None)
    }
    pub(crate) fn session_handle(&self) -> db::ForegroundSession {
        self.session.clone()
    }
    pub(crate) fn fixture_for(
        host: &crate::NativeProjectHost,
        w: &str,
        turn: &str,
        external: Option<peer_protocol::runtime_harness::RuntimeKind>,
    ) -> Self {
        use peer_protocol::runtime_harness::{LockedConversationRuntime, RuntimeBinding};
        let profile = host.profiles().read(w).unwrap();
        let l = host.logical_main(&profile).unwrap();
        let bot = profile.registration_id.as_deref().unwrap();
        host.ensure_lease(w).unwrap();
        let mut k = db::MatterKernelV10::open_live(host.data_home()).unwrap();
        let head = k.foreground_head(w, bot, &l).unwrap();
        if let Some(kind) = external {
            crate::verifier::delegated_access(host.data_home(), w).unwrap();
            let (_, policy_revision) = host.input_principal(w, bot).unwrap();
            let binding = RuntimeBinding {
                kind,
                instance_id: Some("fixture-engine".into()),
                ..Default::default()
            };
            let admission = db::InputAdmission {
                generation: head.generation,
                bot: bot.into(),
                policy_revision,
                provider_digest: host.provider_identity(&profile, &binding).unwrap(),
                binding,
                memory_admission: Value::Null,
                memory_epoch: None,
                locked: LockedConversationRuntime {
                    kind,
                    instance_id: "fixture-engine".into(),
                    manifest_id: "fixture".into(),
                    account_scope_fingerprint: "fixture-account".into(),
                    locked_at: now_iso(),
                    handoff_origin: None,
                },
            };
            k.admit_foreground(db::ForegroundSubmission {
                workspace: w,
                bot,
                logical: &l,
                generation: head.generation,
                input: turn,
                text: "Inspect project",
                question: None,
                admission: Some(&admission),
                now: chrono::Utc::now().timestamp_millis(),
            })
            .unwrap();
        } else {
            host.submit_user_input(w, turn, "Inspect project", None)
                .unwrap();
        }
        let writer = k.workspace_writer_state(w).unwrap().unwrap();
        let fence = db::Fence {
            workspace: w,
            owner: host.host_id(),
            generation: writer.generation,
            now: chrono::Utc::now().timestamp_millis(),
        };
        let mut claim = k
            .claim_next_due_input(
                db::Operation {
                    fence,
                    key: &format!("claim-{turn}"),
                },
                &l,
                fence.now + 120000,
            )
            .unwrap()
            .unwrap();
        assert_eq!(claim.input_id, turn);
        k.transition_attempt(
            db::Operation {
                fence,
                key: &format!("start-{turn}"),
            },
            &claim.attempt_id,
            claim.version,
            db::Transition::Running(turn),
        )
        .unwrap();
        claim.version += 1;
        let head = k.foreground_head(w, bot, &l).unwrap();
        let admission = k
            .claimed_input(fence, bot, &l, &claim)
            .unwrap()
            .unwrap()
            .admission;
        let mut ctx = Self::for_input(
            host.data_home(),
            &LogicalInputTurn {
                fence,
                bot,
                logical: &l,
                claim: &claim,
                turn,
                worker_selection: Value::Null,
            },
            head.generation,
        )
        .unwrap();
        ctx.task_account = Some((
            admission.policy_revision,
            admission.provider_digest,
            admission.binding,
        ));
        ctx
    }
    pub(super) fn saved_fixture(&self) -> Value {
        let db = rusqlite::Connection::open_with_flags(
            self.home.join(peer_store::matter::MATTER_DATABASE),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let raw:String=db.query_row("SELECT record_json FROM foreground_execution_records WHERE attempt_id=? AND turn_id=? AND record_id=turn_id",rusqlite::params![self.attempt,self.turn],|r|r.get(0)).unwrap();
        serde_json::from_str(&raw).unwrap()
    }
    pub(super) fn close_fixture(&self) {
        let mut k = db::MatterKernelV10::open_live(&self.home).unwrap();
        let token = self.token();
        let id = k.foreground_execution(token, &self.turn).unwrap();
        assert!(id.is_none());
        k.commit_turn_answer(
            db::Operation {
                fence: token.fence,
                key: &format!("finish-{}", self.turn),
            },
            &self.bot,
            &self.logical,
            &db::ClaimedTurnAttempt {
                attempt_id: self.attempt.clone(),
                input_id: self.turn.clone(),
                input_ref: self.input_ref.clone(),
                version: 3,
                lease_generation: self.lease,
            },
            "Fixture tool processing completed.",
        )
        .unwrap();
    }
}

// Only a Classic work_session whose terminal event predates the unknown
// input can establish an independent cause. The inbox is not its own proof.
impl crate::NativeProjectHost {
    fn independent_terminal_batch(&self, opts: &RunTurnOptions<'_>, before: i64) -> bool {
        let stored = self.inbox().take_batch(opts.workspace_id, i64::MAX, true);
        !opts.wake_events.is_empty()
            && opts.wake_events.iter().all(|event| {
                let (Some(sid), Some(plan), Some(at)) = (
                    event["sessionId"].as_str(),
                    event["payload"]["planId"].as_str(),
                    event["at"].as_str().and_then(crate::parse_iso_ms),
                ) else {
                    return false;
                };

                if at >= before
                    || event["kind"] != "session_ended"
                    || event["workspaceId"] != opts.workspace_id
                    || event.get("matterId").is_some()
                    || event["payload"].get("matterId").is_some()
                {
                    return false;
                }
                let Ok(Some(p)) =
                    peer_store::GoalStore::new(self.data_home()).read_plan_snapshot(plan)
                else {
                    return false;
                };
                let Ok(Some(meta)) = self.conversations().read_metadata(sid).map(|m| m.metadata)
                else {
                    return false;
                };
                let o = &p["delegationOrigin"];
                let mut original = event.clone();
                if let Some(revision) = original["payload"].get("deliveryRevision") {
                    if !revision.is_string() || revision != &p["updatedAt"] {
                        return false;
                    }
                    original["payload"]
                        .as_object_mut()
                        .unwrap()
                        .remove("deliveryRevision");
                }
                if !stored.events.contains(&original) && !stored.events.contains(event) {
                    return false;
                }
                let Some(fields) = original.as_object_mut() else {
                    return false;
                };
                fields.remove("seq");
                fields.remove("memorySourceAdmission");

                meta["role"] == "work_session"
                    && meta["workspaceId"] == opts.workspace_id
                    && meta["parentConversationId"] == opts.conversation_id
                    && p["planId"] == plan
                    && p["conversationId"] == sid
                    && p["matterId"].is_null()
                    && o["matterId"].is_null()
                    && o["sessionId"] == sid
                    && o["workspaceId"] == opts.workspace_id
                    && o["parentConversationId"] == opts.conversation_id
                    && o["terminalEvent"] == original
                    && matches!(
                        p["status"].as_str(),
                        Some("completed" | "failed" | "cancelled")
                    )
                    && p["status"] == event["payload"]["status"]
                    && o["followUpEpoch"].as_u64().unwrap_or(0)
                        == event["payload"]["followUpEpoch"]
                            .as_u64()
                            .unwrap_or(u64::MAX)
            })
    }
}

#[test]
fn history_integrity_is_not_a_foreground_fence() {
    assert_eq!(
        map_kernel_err(db::Error::DigestConflict).code,
        "HistoricalSourceUnavailable"
    );
    assert_eq!(
        map_kernel_err(db::Error::Fenced).code,
        "foreground_attempt_fenced"
    );
    assert_eq!(
        map_kernel_err(db::Error::Unknown).code,
        "MATTER_STORE_UNAVAILABLE"
    );
}
