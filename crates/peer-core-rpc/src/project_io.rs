//! Bounded admission and priority for synchronous project projections.
use crate::{
    pages, project, project_bot, project_bot_live, project_bot_ops, project_bot_read,
    project_matter, protocol::RpcError, server::ServerContext,
};
use peer_project_agent::{BotProfileStore, is_valid_workspace_id};
use serde_json::Value;
use std::{
    collections::HashMap,
    fs,
    path::Path,
    sync::{Arc, Mutex, Weak},
};
use tokio::sync::{OwnedMutexGuard, OwnedSemaphorePermit, Semaphore, watch};

type Reply = Result<Value, RpcError>;
type Handler = fn(&ServerContext, Value) -> Reply;
type Flight = watch::Sender<Option<Arc<Reply>>>;

#[derive(Clone, Copy)]
pub(crate) enum Lane {
    Interactive,
    Background,
    Write,
}

pub(crate) fn operation(method: &str, params: &Value) -> Option<(Lane, Handler)> {
    use Lane::{Background, Interactive, Write};
    let entry: (Lane, Handler) = match method {
        "workspace.botTeams.get" => (Interactive, crate::workspace::bot_teams),
        "workspace.botTeams.update" => (Write, crate::workspace::update_bot_teams),
        peer_contract::registry::VAULT_SUMMARY => (Background, |ctx, params| {
            crate::vault::handle(ctx, peer_contract::registry::VAULT_SUMMARY, params)
        }),
        peer_contract::registry::VAULT_GLOBAL_RULES_GET => (Interactive, |ctx, params| {
            crate::vault::handle(ctx, peer_contract::registry::VAULT_GLOBAL_RULES_GET, params)
        }),
        peer_contract::registry::VAULT_GLOBAL_RULES_SET => (Write, |ctx, params| {
            crate::vault::handle(ctx, peer_contract::registry::VAULT_GLOBAL_RULES_SET, params)
        }),
        "vault.templates.list" => (Background, |ctx, params| {
            crate::vault::handle(ctx, "vault.templates.list", params)
        }),
        "vault.templates.get" => (Interactive, |ctx, params| {
            crate::vault::handle(ctx, "vault.templates.get", params)
        }),
        "vault.templates.save" => (Write, |ctx, params| {
            crate::vault::handle(ctx, "vault.templates.save", params)
        }),
        "vault.templates.delete" => (Write, |ctx, params| {
            crate::vault::handle(ctx, "vault.templates.delete", params)
        }),
        peer_contract::registry::VAULT_RULES_LIST => (Background, |ctx, params| {
            crate::vault::handle(ctx, peer_contract::registry::VAULT_RULES_LIST, params)
        }),
        "vault.rules.upsert" => (Write, |ctx, params| {
            crate::vault::handle(ctx, "vault.rules.upsert", params)
        }),
        "vault.browserGrants.revoke" => (Write, crate::vault::revoke_browser_grant),
        peer_contract::registry::VAULT_RULES_REVOKE => (Write, |ctx, params| {
            crate::vault::handle(ctx, peer_contract::registry::VAULT_RULES_REVOKE, params)
        }),
        "project.worktree.listFencedCleanupCandidates" => (Background, |ctx, p| {
            crate::project_worktree::handle(ctx, p, false)
        }),
        "presence.snapshot" => (Background, crate::project_host::presence::snapshot),
        "presence.markRead" => (Write, crate::project_host::presence::mark_read),
        peer_contract::registry::PAGE_LIST => {
            (Background, |ctx, params| pages::handle(ctx, "list", params))
        }
        peer_contract::registry::PAGE_GET => {
            (Interactive, |ctx, params| pages::handle(ctx, "get", params))
        }
        peer_contract::registry::PAGE_REVISIONS => (Background, |ctx, params| {
            pages::handle(ctx, "revisions", params)
        }),
        "page.create" => (Write, |ctx, params| pages::handle(ctx, "create", params)),
        "page.update" => (Write, |ctx, params| pages::handle(ctx, "update", params)),
        "page.archive" => (Write, |ctx, params| pages::handle(ctx, "archive", params)),
        "page.pin" => (Write, |ctx, params| pages::handle(ctx, "pin", params)),
        "project.bot.roster.get" => (Interactive, project_bot_read::roster_get),
        "project.bot.roster.patch" => (Write, project_bot_read::roster_patch),
        "project.bot.get" => (Interactive, project_bot_read::handle_bot_get),
        "project.bot.readQuietItemDetail" => (
            Interactive,
            project_bot_read::handle_bot_read_quiet_item_detail,
        ),
        "project.bot.listSessions" => (Interactive, project_bot_read::handle_bot_list_sessions),
        "project.bot.listObligationGrants" => (
            Interactive,
            project_bot_read::handle_bot_list_obligation_grants,
        ),
        "project.bot.resolveLegacyDeepLink" => (Interactive, |ctx, p| {
            crate::vnext_projection::live::history(ctx, p, false)
        }),
        "project.bot.readArchivedMatter" => (Interactive, |ctx, p| {
            crate::vnext_projection::live::history(ctx, p, true)
        }),
        "project.bot.retryAttempt" => (Write, |ctx, p| {
            crate::vnext_projection::live::action(ctx, p, "retry_attempt")
        }),
        "project.bot.reopenFinalization" => (Write, |ctx, p| {
            crate::vnext_projection::live::action(ctx, p, "retry_finalization")
        }),
        "project.bot.answerDecisionGate" => (Write, |ctx, p| {
            crate::vnext_projection::live::action(ctx, p, "decision_gate")
        }),
        "project.bot.confirmSkipUnknown" => (Write, |ctx, p| {
            crate::vnext_projection::live::action(ctx, p, "confirm_skip_unknown")
        }),
        "project.bot.reconcileEffectUnknown" => (Write, |ctx, p| {
            crate::vnext_projection::live::action(ctx, p, "reconcile")
        }),
        peer_contract::registry::PROJECT_BOT_READ_PROJECTION_V1 => {
            (Interactive, crate::vnext_projection::live::read)
        }
        peer_contract::registry::PROJECT_BOT_READ_CONVERSATION => {
            let interactive_view =
                matches!(params["view"].as_str(), Some("interactions" | "cards"));
            let latest = interactive_view
                && ["before", "processFor", "fragmentFor", "matterId"]
                    .into_iter()
                    .all(|field| params[field].is_null());
            (
                if latest { Interactive } else { Background },
                project_bot_read::handle_bot_read_conversation,
            )
        }
        "project.bot.hostStatus" => (Interactive, project_bot_live::handle_host_status),
        "project.bot.readInputDraft" => (Interactive, project_bot_ops::handle_bot_read_input_draft),
        peer_contract::registry::PROJECT_ACCESS_READ => {
            (Interactive, project_bot::handle_access_read)
        }
        "project.objectives.list" => (Interactive, project::handle_objectives_list),
        peer_contract::registry::PROJECT_BOT_LIST => {
            (Background, project_bot_read::handle_bot_list)
        }
        "project.bot.listAttention" => (Background, project_bot_read::handle_bot_list_attention),
        "project.bot.getSession" => (Interactive, project_bot_read::handle_bot_get_session),
        "project.bot.listApprovals" => (Background, project_bot::handle_bot_list_approvals),
        "project.bot.listHistory" => (Background, project_bot::handle_bot_list_history),
        "project.matter.spec_write" => (Write, |ctx, p| {
            crate::control::handle(ctx, "project.matter.spec_write", p)
        }),
        peer_contract::registry::PROJECT_WORKTREE_HANDOFF_RESOLVE => (Write, |ctx, p| {
            crate::control::handle(
                ctx,
                peer_contract::registry::PROJECT_WORKTREE_HANDOFF_RESOLVE,
                p,
            )
        }),
        "bus.host_lease_request" => (Write, |ctx, p| {
            crate::control::handle(ctx, "bus.host_lease_request", p)
        }),
        "bus.host_lease_release" => (Write, |ctx, p| {
            crate::control::handle(ctx, "bus.host_lease_release", p)
        }),
        "bus.host_lease_status" => (Background, |ctx, p| {
            crate::control::handle(ctx, "bus.host_lease_status", p)
        }),
        "bus.broadcast" => (Write, |ctx, p| {
            crate::control::handle(ctx, "bus.broadcast", p)
        }),
        "project.matter.ask_gate" => (Write, |ctx, p| {
            crate::control::handle(ctx, "project.matter.ask_gate", p)
        }),
        "project.matter.answer_gate" => (Write, |ctx, p| {
            crate::control::handle(ctx, "project.matter.answer_gate", p)
        }),
        "project.worker.list" => (Background, |ctx, p| {
            crate::control::handle(ctx, "project.worker.list", p)
        }),
        "project.worker.get" => (Background, |ctx, p| {
            crate::control::handle(ctx, "project.worker.get", p)
        }),
        "project.worker.read" => (Background, |ctx, p| {
            crate::control::handle(ctx, "project.worker.read", p)
        }),
        "project.worker.start" => (Write, |ctx, p| {
            crate::control::handle(ctx, "project.worker.start", p)
        }),
        "project.worker.send" => (Write, |ctx, p| {
            let ws = p["workspaceId"].as_str().map(str::to_owned);
            let run_id = p["runId"].as_str().map(str::to_owned);
            let out = crate::control::handle(ctx, "project.worker.send", p);
            if let (Ok(val), Some(ws), Some(run_id)) = (&out, ws.as_deref(), run_id.as_deref())
                && crate::control::fresh_worker_send(val)
            {
                let is_matter =
                    val.get("targetKind").and_then(Value::as_str) != Some("standalone_worker");
                crate::worker_delivery_rpc::emit_worker_send_delta_from_control(
                    ctx,
                    ws,
                    val["targetId"].as_str().unwrap_or(run_id),
                    is_matter,
                );
                if matches!(
                    val.get("outcome").and_then(Value::as_str),
                    Some("resumed_in_place" | "continued_with_context_handoff")
                ) || val["reason"] == "worker_followup_reserved"
                {
                    ctx.project_host.promote_and_spawn_queued_workers(ws);
                }
            }
            out
        }),
        #[cfg(all(
            feature = "local-daily",
            target_os = "macos",
            not(feature = "local-acceptance")
        ))]
        peer_contract::delivery_receipt::READ_MATTER_CONTINUATION => {
            (Interactive, crate::delivery_receipt::continuation::read)
        }
        #[cfg(all(
            feature = "local-daily",
            target_os = "macos",
            not(feature = "local-acceptance")
        ))]
        peer_contract::delivery_receipt::CONTINUE_MATTER_WORKER => {
            (Write, crate::delivery_receipt::continuation::submit)
        }
        #[cfg(feature = "local-acceptance")]
        peer_contract::delivery_receipt::MATTER_FOLLOWUP_READ => (Interactive, crate::delivery_receipt::read_followup),
        #[cfg(feature = "local-acceptance")]
        peer_contract::delivery_receipt::MATTER_FOLLOWUP => (Write, crate::delivery_receipt::queue_followup),
        #[cfg(feature = "local-acceptance")]
        peer_contract::delivery_receipt::FOLLOWUP_PLAN => (Interactive, crate::delivery_receipt::read_plan),
        #[cfg(feature = "local-acceptance")]
        peer_contract::delivery_receipt::STANDALONE_FOLLOWUP_READ => (Interactive, crate::delivery_receipt::read_standalone),
        #[cfg(feature = "local-acceptance")]
        peer_contract::delivery_receipt::STANDALONE_FOLLOWUP => (Write, crate::delivery_receipt::queue_standalone),
        #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
        peer_contract::delivery_receipt::QUEUE_CHANGE_READ => (Interactive, crate::delivery_receipt::tray::read),
        #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
        peer_contract::delivery_receipt::QUEUE_PRIORITIZE => (Write, crate::delivery_receipt::tray::prioritize),
        #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
        peer_contract::delivery_receipt::QUEUE_REMOVE => (Write, crate::delivery_receipt::tray::remove),
        #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
        peer_contract::delivery_receipt::QUEUE_TAKE_BACK => (Write, crate::delivery_receipt::tray::take_back),
        #[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
        peer_contract::delivery_receipt::QUEUE_CONTINUE => (Write, crate::delivery_receipt::tray::resume),
        peer_contract::registry::READ_DELIVERY_RECEIPT => (Interactive, crate::delivery_receipt::read),
        peer_contract::registry::WORKER_DELIVERY_SEND => {
            (Write, crate::worker_delivery_rpc::handle_send)
        }
        peer_contract::registry::SET_WORKER_EFFORT => {
            (Write, crate::worker_delivery_rpc::handle_effort)
        }
        peer_contract::registry::WORKER_QUEUE_LIST => {
            (Interactive, crate::worker_delivery_rpc::handle_list)
        }
        peer_contract::registry::WORKER_QUEUE_ACTION => {
            (Write, crate::worker_delivery_rpc::handle_action)
        }
        "project.worker.stop" => (Write, |ctx, p| {
            crate::control::handle(ctx, "project.worker.stop", p)
        }),
        "project.worker.abandon" => (Write, |ctx, p| {
            crate::control::handle(ctx, "project.worker.abandon", p)
        }),
        "project.worktree.list" => (Background, |ctx, p| {
            crate::control::handle(ctx, "project.worktree.list", p)
        }),
        "project.worktree.get" => (Background, |ctx, p| {
            crate::control::handle(ctx, "project.worktree.get", p)
        }),
        "project.worktree.ps" => (Background, |ctx, p| {
            crate::control::handle(ctx, "project.worktree.ps", p)
        }),
        "project.worktree.ports" => (Background, |ctx, p| {
            crate::control::handle(ctx, "project.worktree.ports", p)
        }),
        "project.worktree.ref_add" => (Write, |ctx, p| {
            crate::control::handle(ctx, "project.worktree.ref_add", p)
        }),
        "project.worktree.ref_rm" => (Write, |ctx, p| {
            crate::control::handle(ctx, "project.worktree.ref_rm", p)
        }),
        "project.worktree.cleanup_preview" => (Background, |ctx, p| {
            crate::control::handle(ctx, "project.worktree.cleanup_preview", p)
        }),
        "project.worktree.cleanup_run" => (Write, |ctx, p| {
            crate::control::handle(ctx, "project.worktree.cleanup_run", p)
        }),
        "project.wait.list" => (Background, |ctx, p| {
            crate::control::handle(ctx, "project.wait.list", p)
        }),
        "project.wait.get" => (Background, |ctx, p| {
            crate::control::handle(ctx, "project.wait.get", p)
        }),
        "project.wait.create" => (Write, |ctx, p| {
            crate::control::handle(ctx, "project.wait.create", p)
        }),
        "project.wait.cancel" => (Write, |ctx, p| {
            crate::control::handle(ctx, "project.wait.cancel", p)
        }),
        "bus.send" => (Write, |ctx, p| crate::control::handle(ctx, "bus.send", p)),
        "bus.list_bots" => (Background, |ctx, p| {
            crate::control::handle(ctx, "bus.list_bots", p)
        }),
        "bus.inbox" => (Background, |ctx, p| {
            crate::control::handle(ctx, "bus.inbox", p)
        }),
        "bus.reply" => (Write, |ctx, p| crate::control::handle(ctx, "bus.reply", p)),
        peer_contract::registry::PROJECT_BOT_SEARCH => (Background, crate::control::search::handle),
        "project.bot.diagnostics" => (Background, project_bot_ops::handle_bot_diagnostics),
        "project.bot.readEvidence" => (Background, project_bot_ops::handle_bot_read_evidence),
        "project.session.coordination_log" => {
            (Background, project_bot_read::handle_coordination_log)
        }
        peer_contract::registry::PROJECT_PROFILE_READ_AVATAR => {
            (Background, project_bot::handle_profile_read_avatar)
        }
        "project.profile.readUnknownOutcomePolicy" => (
            Background,
            project::handle_profile_read_unknown_outcome_policy,
        ),
        "project.memory.purge" => (Write, |ctx, params| {
            project::handle_memory_governance_action(ctx, params, "purge")
        }),
        "memory.consolidate" => (Write, |ctx, params| {
            project::handle_memory_governance_action(ctx, params, "consolidate")
        }),
        "memory.candidates.list" => (Background, |ctx, params| {
            project::handle_memory_governance_action(ctx, params, "list")
        }),
        peer_contract::registry::MEMORY_CANDIDATES_RESOLVE => (Background, |ctx, params| {
            project::handle_memory_governance_action(ctx, params, "resolve")
        }),
        "memory.propose.undo" => (Background, |ctx, params| {
            project::handle_memory_governance_action(ctx, params, "undo")
        }),
        "memory.propose.rescope" => (Background, |ctx, params| {
            project::handle_memory_governance_action(ctx, params, "promote")
        }),
        "memory.learned.receipt" => (Background, |ctx, params| {
            project::handle_memory_governance_action(ctx, params, "receipt")
        }),
        "project.memory.policy" => (Background, project::handle_memory_policy),
        "project.memory.governanceStatus" => (Background, project::handle_memory_governance_status),
        peer_contract::registry::PROJECT_MEMORY_LIST => (Background, project::handle_memory_list),
        "project.memory.export" => (Background, project::handle_memory_export),
        peer_contract::registry::PROJECT_INLINE_CANVAS_READ => (
            Interactive,
            crate::project_attachments_rpc::handle_inline_canvas_read,
        ),
        "project.bot.read_input_image" => (
            Interactive,
            crate::project_attachments_rpc::handle_read_input_image,
        ),
        "attachments.ingest_path" => (
            Write,
            crate::project_attachments_rpc::handle_attachments_ingest_path,
        ),
        peer_contract::registry::PROJECT_MATTER_LIST => (Background, |ctx, params| {
            project_matter::handle(ctx, "list", params)
        }),
        peer_contract::registry::PROJECT_MATTER_GET => (Background, |ctx, params| {
            project_matter::handle(ctx, "get", params)
        }),
        peer_contract::registry::PROJECT_MATTER_READ_ARTIFACT => (Background, |ctx, params| {
            project_matter::handle(ctx, "read_artifact", params)
        }),
        peer_contract::registry::PROJECT_MATTER_EVENTS => (Background, |ctx, params| {
            project_matter::handle(ctx, "events", params)
        }),
        "project.matter.resolve_deliverable" => (Background, |ctx, params| {
            project_matter::handle(ctx, "resolve_deliverable", params)
        }),
        peer_contract::registry::PROJECT_MATTER_EXPORT_MARKDOWN => (Background, |ctx, params| {
            project_matter::handle(ctx, "export_markdown", params)
        }),
        peer_contract::registry::PROJECT_CONVERSATION_SET_RUNTIME => {
            (Write, project_bot_live::handle_set_conversation_runtime)
        }
        "project.conversation.handoff.preview" => (
            Interactive,
            project_bot_live::handle_conversation_handoff_preview,
        ),
        "project.conversation.handoff.commit" => {
            (Write, project_bot_live::handle_conversation_handoff_commit)
        }
        peer_contract::registry::PROJECT_BOT_NEW_CONVERSATION => {
            (Write, project_bot_live::handle_new_conversation)
        }
        peer_contract::registry::PROJECT_BOT_MARK_READ => {
            (Write, project_bot::handle_bot_mark_read)
        }
        peer_contract::registry::PROJECT_BOT_ACT_HANDOFF_CARD => {
            (Write, project_bot_live::handle_handoff_card)
        }
        peer_contract::registry::PROJECT_BOT_SUBMIT_INPUT => {
            (Write, project_bot_live::handle_submit_input)
        }
        "project.bot.continueHistory" => (Write, project_bot_ops::handle_bot_continue_history),
        "project.bot.writeInputDraft" => (Write, project_bot_ops::handle_bot_write_input_draft),
        peer_contract::registry::PROJECT_ACCESS_UPDATE => {
            (Write, project_bot::handle_access_update)
        }
        peer_contract::registry::PROJECT_PROFILE_UPDATE => {
            (Write, project_bot::handle_profile_update)
        }
        "project.profile.setUnknownOutcomePolicy" => {
            (Write, project::handle_profile_set_unknown_outcome_policy)
        }
        "project.objectives.update" => (Write, |ctx, params| {
            project::handle_objectives_command(ctx, params, "update")
        }),
        "project.objectives.pause" => (Write, |ctx, params| {
            project::handle_objectives_command(ctx, params, "pause")
        }),
        "project.objectives.resume" => (Write, |ctx, params| {
            project::handle_objectives_command(ctx, params, "resume")
        }),
        "project.objectives.delete" => (Write, |ctx, params| {
            project::handle_objectives_command(ctx, params, "close")
        }),
        "project.matter.create" => (Write, |ctx, params| {
            project_matter::handle(ctx, "create", params)
        }),
        "project.matter.update" => (Write, |ctx, params| {
            project_matter::handle(ctx, "update", params)
        }),
        "project.matter.comment" => (Write, |ctx, params| {
            project_matter::handle(ctx, "comment", params)
        }),
        peer_contract::registry::PROJECT_MATTER_REQUEST_REVISION => (Write, |ctx, params| {
            project_matter::handle(ctx, "request_revision", params)
        }),
        peer_contract::registry::PROJECT_MATTER_ANSWER_DECISION => (Write, |ctx, params| {
            project_matter::handle(ctx, "answer_decision", params)
        }),
        peer_contract::registry::PROJECT_MATTER_REOPEN => (Write, |ctx, params| {
            project_matter::handle(ctx, "reopen", params)
        }),
        "project.matter.cancel" => (Write, |ctx, params| {
            project_matter::handle(ctx, "cancel", params)
        }),
        "project.matter.set_waiting" => (Write, |ctx, params| {
            project_matter::handle(ctx, "set_waiting", params)
        }),
        "project.matter.link_external" => (Write, |ctx, params| {
            project_matter::handle(ctx, "link_external", params)
        }),
        peer_contract::registry::PROJECT_MATTER_CLOSE_PREVIEW => (Write, |ctx, params| {
            project_matter::handle(ctx, "close_preview", params)
        }),
        "project.matter.read_isolated_output" => (Write, |ctx, params| {
            project_matter::handle(ctx, "read_isolated_output", params)
        }),
        "project.matter.upgrade_request" => (Write, |ctx, params| {
            project_matter::handle(ctx, "upgrade_request", params)
        }),
        "project.matter.handoff_runtime_preview" => (Write, |ctx, params| {
            project_matter::handle(ctx, "handoff_runtime_preview", params)
        }),
        peer_contract::registry::PROJECT_MATTER_CLOSE => (Write, |ctx, params| {
            project_matter::handle(ctx, "close", params)
        }),
        peer_contract::registry::PROJECT_MATTER_RETRY_FINALIZATION => (Write, |ctx, params| {
            project_matter::handle(ctx, "retry_finalization", params)
        }),
        peer_contract::registry::PROJECT_MATTER_FORCE_CLOSE => (Write, |ctx, params| {
            project_matter::handle(ctx, "force_close", params)
        }),
        peer_contract::registry::PROJECT_MATTER_HANDOFF_RUNTIME => (Write, |ctx, params| {
            project_matter::handle(ctx, "handoff_runtime", params)
        }),
        "project.matter.claim_session" => (Write, |ctx, params| {
            project_matter::handle(ctx, "claim_session", params)
        }),
        _ => return None,
    };
    Some(entry)
}

#[derive(Clone, Eq, Hash, PartialEq)]
struct ReadKey {
    method: Arc<str>,
    params: String,
    conversation: String,
    scope: Vec<Option<String>>,
}

pub(crate) struct ProjectIo {
    interactive: Arc<Semaphore>,
    background: Arc<Semaphore>,
    writes: Arc<Semaphore>,
    queued: [Arc<Semaphore>; 3],
    write_keys: Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>,
    reads: Mutex<HashMap<ReadKey, Flight>>,
    presence_flights: Mutex<HashMap<String, Flight>>,
}

impl Default for ProjectIo {
    fn default() -> Self {
        Self {
            interactive: Arc::new(Semaphore::new(16)),
            background: Arc::new(Semaphore::new(8)),
            writes: Arc::new(Semaphore::new(4)),
            queued: [128, 32, 64].map(|n| Arc::new(Semaphore::new(n))),
            write_keys: Mutex::default(),
            reads: Mutex::default(),
            presence_flights: Mutex::default(),
        }
    }
}

pub(crate) fn busy() -> RpcError {
    let mut error = RpcError::internal_error("Project I/O queue is full");
    error.data = Some(serde_json::json!({ "code": "PROJECT_IO_BUSY", "retryable": true }));
    error
}

enum Work {
    Done(Reply),
    Joined(ReadKey, Value, watch::Receiver<Option<Arc<Reply>>>),
}

enum ReadAdmission<'a> {
    Lead(FlightGuard<'a>),
    Follow(watch::Receiver<Option<Arc<Reply>>>),
}

impl ProjectIo {
    fn admit(&self, lane: Lane) -> Result<OwnedSemaphorePermit, RpcError> {
        Arc::clone(&self.queued[lane as usize])
            .try_acquire_owned()
            .map_err(|_| busy())
    }

    pub(crate) async fn write_key(&self, params: &Value) -> OwnedMutexGuard<()> {
        let workspace = params["workspaceId"].as_str().map(str::trim).unwrap_or("");
        let lock = {
            let mut keys = self.write_keys.lock().unwrap_or_else(|e| e.into_inner());
            keys.retain(|_, key| key.strong_count() > 0);
            let slot = keys.entry(workspace.to_owned()).or_default();
            slot.upgrade().unwrap_or_else(|| {
                let lock = Arc::new(tokio::sync::Mutex::new(()));
                *slot = Arc::downgrade(&lock);
                lock
            })
        };
        lock.lock_owned().await
    }

    async fn permit(&self, lane: Lane) -> Result<OwnedSemaphorePermit, RpcError> {
        let slots = match lane {
            Lane::Interactive => &self.interactive,
            Lane::Background => &self.background,
            Lane::Write => &self.writes,
        };
        Arc::clone(slots)
            .acquire_owned()
            .await
            .map_err(|_| RpcError::shutting_down())
    }

    fn read_flight(&self, key: &ReadKey) -> ReadAdmission<'_> {
        let mut flights = self.reads.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(active) = flights.get(key) {
            return ReadAdmission::Follow(active.subscribe());
        }
        let (send, _) = watch::channel(None);
        flights.insert(key.clone(), send.clone());
        ReadAdmission::Lead(FlightGuard {
            pool: self,
            key: key.clone(),
            send,
        })
    }

    fn presence_flight(&self, key: &str) -> PresenceAdmission<'_> {
        let mut flights = self
            .presence_flights
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(active) = flights.get(key) {
            return PresenceAdmission::Follow(active.subscribe());
        }
        let (send, _) = watch::channel(None);
        flights.insert(key.to_owned(), send.clone());
        PresenceAdmission::Lead(PresenceFlightGuard {
            pool: self,
            key: key.to_owned(),
            send,
        })
    }

    async fn run_coalesced_read(
        self: &Arc<Self>,
        method: &str,
        context: Arc<ServerContext>,
        lane: Lane,
        params: Value,
        handle: Handler,
    ) -> Reply {
        // Scope `readProjectionV1` coalescing to the caller's `ServerContext` pointer so
        // per-connection `ordered:v1` stream subscriptions are never shared across distinct peers.
        let ctx_scope = if method == peer_contract::registry::PROJECT_BOT_READ_PROJECTION_V1 {
            Arc::as_ptr(&context) as usize
        } else {
            0
        };
        let key = format!("{ctx_scope}:{method}:{params}");
        loop {
            match self.presence_flight(&key) {
                PresenceAdmission::Follow(mut receive) => {
                    if receive.borrow().is_none() {
                        let _ = receive.changed().await;
                    }
                    if let Some(answer) = receive.borrow().clone() {
                        return answer.as_ref().clone();
                    }
                }
                PresenceAdmission::Lead(guard) => {
                    let _admission = self.admit(lane)?;
                    let permit = self.permit(lane).await?;
                    let result = tokio::task::spawn_blocking(move || {
                        let _permit = permit;
                        handle(&context, params)
                    })
                    .await
                    .map_err(|e| RpcError::internal_error(e.to_string()))?;
                    guard.send.send_replace(Some(Arc::new(result.clone())));
                    return result;
                }
            }
        }
    }

    pub(crate) async fn run(
        self: &Arc<Self>,
        context: Arc<ServerContext>,
        method: Arc<str>,
        lane: Lane,
        params: Value,
        handle: Handler,
    ) -> Reply {
        if matches!(
            method.as_ref(),
            peer_contract::registry::PROJECT_BOT_LIST
                | "project.bot.get"
                | peer_contract::registry::PROJECT_ACCESS_READ
                | peer_contract::registry::READ_DELIVERY_RECEIPT
                | peer_contract::delivery_receipt::MATTER_FOLLOWUP_READ
                | peer_contract::delivery_receipt::STANDALONE_FOLLOWUP_READ
                | peer_contract::delivery_receipt::FOLLOWUP_PLAN
                | peer_contract::delivery_receipt::QUEUE_CHANGE_READ
                | peer_contract::delivery_receipt::READ_MATTER_CONTINUATION
                | peer_contract::registry::WORKER_QUEUE_LIST
        ) {
            // No file-token coalescing: a later get requires its own WAL view.
            // Keep the lane permit with the work even after a timeout or drop.
            let until = peer_store::ReadDeadline::after(std::time::Duration::from_secs(5));
            let observation = tokio::time::timeout_at(until.into(), async {
                let admission = self.admit(lane)?;
                let permit = self.permit(lane).await?;
                let ctx = context.clone();
                tokio::task::spawn_blocking(move || {
                    let _admission = admission;
                    let _permit = permit;
                    let _deadline = peer_store::ReadDeadline::enter(until);
                    if peer_store::ReadDeadline::expired() {
                        return Err(busy());
                    }
                    match method.as_ref() {
                        peer_contract::registry::PROJECT_BOT_LIST => {
                            project_bot_read::prepare_list(&ctx, params)
                        }
                        "project.bot.get" => project_bot_read::prepare_get(&ctx, params),
                        _ => handle(&ctx, params).map(project_bot_read::Observation::plain),
                    }
                })
                .await
                .map_err(|e| RpcError::internal_error(e.to_string()))?
            })
            .await
            .map_err(|_| busy())??;
            return observation.adopt(&context, until);
        }
        let is_replay_projection = method.as_ref()
            == peer_contract::registry::PROJECT_BOT_READ_PROJECTION_V1
            && params.get("afterSeq").is_some_and(|v| !v.is_null());
        if !is_replay_projection
            && matches!(
                method.as_ref(),
                "presence.snapshot"
                    | "project.worktree.listFencedCleanupCandidates"
                    | peer_contract::registry::PROJECT_BOT_READ_PROJECTION_V1
                    | "project.bot.getSession"
            )
        {
            return self
                .run_coalesced_read(&method, context, lane, params, handle)
                .await;
        }
        let admission = Arc::new(self.admit(lane)?);
        let worker_admission = Arc::clone(&admission);
        let write = if matches!(lane, Lane::Write) {
            Some(self.write_key(&params).await)
        } else {
            None
        };
        let permit = self.permit(lane).await?;
        let pool = Arc::clone(self);
        let worker_context = Arc::clone(&context);
        let worker_method = Arc::clone(&method);
        let work = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let _admission = worker_admission;
            let _write = write;
            let Some(key) = read_key(&worker_context.config.data_home, &worker_method, &params)
            else {
                return Work::Done(handle(&worker_context, params));
            };
            let flight = match pool.read_flight(&key) {
                ReadAdmission::Follow(recv) => return Work::Joined(key, params, recv),
                ReadAdmission::Lead(flight) => flight,
            };
            let result = handle(&worker_context, params);
            flight.send.send_replace(Some(Arc::new(result.clone())));
            Work::Done(result)
        })
        .await
        .map_err(|e| RpcError::internal_error(e.to_string()))?;
        match work {
            Work::Done(result) => result,
            Work::Joined(key, params, mut receive) => {
                if receive.borrow().is_none() {
                    let _ = receive.changed().await;
                }
                let answer = receive.borrow().clone();
                let permit = self.permit(lane).await?;
                tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    let _admission = admission;
                    if let Some(answer) = answer
                        && read_key(&context.config.data_home, &method, &params).as_ref()
                            == Some(&key)
                    {
                        return answer.as_ref().clone();
                    }
                    handle(&context, params)
                })
                .await
                .map_err(|e| RpcError::internal_error(e.to_string()))?
            }
        }
    }
}

struct FlightGuard<'a> {
    pool: &'a ProjectIo,
    key: ReadKey,
    send: Flight,
}

impl Drop for FlightGuard<'_> {
    fn drop(&mut self) {
        self.pool
            .reads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.key);
    }
}

enum PresenceAdmission<'a> {
    Lead(PresenceFlightGuard<'a>),
    Follow(watch::Receiver<Option<Arc<Reply>>>),
}

struct PresenceFlightGuard<'a> {
    pool: &'a ProjectIo,
    key: String,
    send: Flight,
}

impl Drop for PresenceFlightGuard<'_> {
    fn drop(&mut self) {
        self.pool
            .presence_flights
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.key);
    }
}

fn read_key(home: &Path, method: &Arc<str>, params: &Value) -> Option<ReadKey> {
    if method.as_ref() != peer_contract::registry::PROJECT_BOT_READ_CONVERSATION
        || params["view"] != "interactions"
        || !params["matterId"].is_null()
    {
        return None;
    }
    let workspace = params["workspaceId"]
        .as_str()
        .filter(|v| is_valid_workspace_id(v))?;
    let profile = BotProfileStore::new(home)
        .read(workspace)
        .filter(|p| p.is_active())?;
    // The physical conversation mtimes cannot validate a logical timeline snapshot.
    if profile.registration_id.is_some() {
        return None;
    }
    let cid = profile.agent_conversation_id.as_deref()?;
    if params["conversationId"]
        .as_str()
        .is_some_and(|requested| requested != cid)
    {
        return None;
    }
    if !is_valid_workspace_id(cid) {
        return None;
    }
    let runtime = home.join("project-runtime").join(workspace);
    let conversations = home.join("conversations");
    let paths = [
        home.join("projects/registry.json"),
        home.join("runtime-instances.json"),
        home.join("projects").join(workspace).join("profile.json"),
        conversations.join("index.jsonl"),
        conversations.join(format!("{cid}.jsonl")),
        conversations.join(format!("{cid}.stream.json")),
        runtime.join("input-queue.jsonl"),
        runtime.join("input-cursor.json"),
        runtime.join("host.lease"),
        runtime.join("turns"),
        runtime.join("recovery.json"),
    ];
    Some(ReadKey {
        method: Arc::clone(method),
        params: params.to_string(),
        conversation: cid.to_owned(),
        scope: paths
            .into_iter()
            .map(|path| {
                fs::symlink_metadata(path)
                    .ok()
                    .map(|meta| peer_store::file_stat_token(&meta))
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;
    use tokio::{sync::oneshot, time::timeout};

    #[tokio::test]
    async fn saturated_background_reads_leave_interactive_and_write_capacity() {
        let io = ProjectIo::default();
        let _first = io.permit(Lane::Background).await.unwrap();
        let _second = io.permit(Lane::Background).await.unwrap();
        let _queued: Vec<_> = (0..32)
            .map(|_| io.admit(Lane::Background).unwrap())
            .collect();
        assert!(io.admit(Lane::Background).is_err());
        assert!(io.admit(Lane::Interactive).is_ok());
        assert!(io.admit(Lane::Write).is_ok());
        assert!(
            timeout(Duration::from_millis(50), io.permit(Lane::Interactive))
                .await
                .unwrap()
                .is_ok()
        );
    }

    #[tokio::test]
    async fn dropping_one_waiter_keeps_the_same_in_flight_result_for_another() {
        let io = ProjectIo::default();
        let key = ReadKey {
            method: "project.bot.readConversation".into(),
            params: "{}".into(),
            conversation: "conversation".into(),
            scope: vec![Some("scope-generation".into())],
        };
        let ReadAdmission::Lead(active) = io.read_flight(&key) else {
            panic!("first caller owns the flight");
        };
        let ReadAdmission::Follow(cancelled) = io.read_flight(&key) else {
            panic!("equivalent waiter joins");
        };
        let ReadAdmission::Follow(mut waiting) = io.read_flight(&key) else {
            panic!("equivalent waiter joins");
        };
        drop(cancelled);
        active
            .send
            .send_replace(Some(Arc::new(Ok(json!({"ok":true})))));
        drop(active);
        waiting.changed().await.unwrap();
        assert!(waiting.borrow().as_ref().unwrap().is_ok());
        assert!(matches!(io.read_flight(&key), ReadAdmission::Lead(_)));
    }

    #[tokio::test]
    async fn pending_writes_follow_their_scope_without_blocking_another_scope() {
        let io = Arc::new(ProjectIo::default());
        let a = json!({"workspaceId":"a"});
        let b = json!({"workspaceId":"b"});
        let first = io.write_key(&a).await;
        let (ready, waiting) = oneshot::channel();
        let another = Arc::clone(&io);
        let queued = tokio::spawn(async move {
            let _ = ready.send(());
            another.write_key(&a).await
        });
        waiting.await.unwrap();
        let _other = timeout(Duration::from_millis(50), io.write_key(&b))
            .await
            .unwrap();
        assert!(!queued.is_finished());
        drop(first);
        let _ordered = timeout(Duration::from_secs(1), queued)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn presence_snapshot_runs_in_background_coalesces_bursts_and_never_starves_interactive() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let (lane, _) = operation("presence.snapshot", &json!({})).expect("presence.snapshot");
        assert!(matches!(lane, Lane::Background));
        let (list_lane, _) =
            operation("project.worktree.listFencedCleanupCandidates", &json!({})).unwrap();
        assert!(matches!(list_lane, Lane::Background));
        assert!(operation("project.worktree.ownerClearFenceAndRemove", &json!({})).is_none());
        let (conv_lane, _) = operation(
            "project.bot.readConversation",
            &json!({"workspaceId": "ws-1", "conversationId": "conv-1", "view": "interactions"}),
        )
        .expect("readConversation interactive");
        assert!(matches!(conv_lane, Lane::Interactive));
        let (older_lane, _) = operation(
            "project.bot.readConversation",
            &json!({"workspaceId": "ws-1", "conversationId": "conv-1", "view": "interactions", "before": "msg-1"}),
        )
        .expect("readConversation pagination");
        assert!(matches!(older_lane, Lane::Background));

        let io = Arc::new(ProjectIo::default());
        let executed = Arc::new(AtomicUsize::new(0));
        let (started_tx, started_rx) = oneshot::channel::<()>();
        let (release_tx, release_rx) = watch::channel(false);

        let leader_io = Arc::clone(&io);
        let leader_exec = Arc::clone(&executed);
        let leader = tokio::spawn(async move {
            let PresenceAdmission::Lead(guard) = leader_io.presence_flight("{}") else {
                panic!("first caller must lead");
            };
            let _admission = leader_io.admit(Lane::Background).unwrap();
            let _permit = leader_io.permit(Lane::Background).await.unwrap();
            leader_exec.fetch_add(1, Ordering::SeqCst);
            let _ = started_tx.send(());
            let mut rx = release_rx;
            while !*rx.borrow() {
                rx.changed().await.unwrap();
            }
            let reply: Reply = Ok(json!({"ok": true, "snapshots": []}));
            guard.send.send_replace(Some(Arc::new(reply.clone())));
            reply
        });

        started_rx.await.unwrap();

        // 64 concurrent followers exceed the 32-slot queue limit yet must join the
        // single in-flight leader without consuming any queue slots or returning busy.
        let mut followers = Vec::new();
        for _ in 0..64 {
            let follower_io = Arc::clone(&io);
            followers.push(tokio::spawn(async move {
                let PresenceAdmission::Follow(mut rx) = follower_io.presence_flight("{}") else {
                    panic!("concurrent callers must coalesce onto active presence flight");
                };
                if rx.borrow().is_none() {
                    let _ = rx.changed().await;
                }
                rx.borrow().clone().expect("leader reply").as_ref().clone()
            }));
        }

        // Interactive foreground reads remain completely uncontested during the burst.
        assert!(io.admit(Lane::Interactive).is_ok());
        assert!(
            timeout(Duration::from_millis(50), io.permit(Lane::Interactive))
                .await
                .unwrap()
                .is_ok()
        );

        release_tx.send_replace(true);
        assert!(leader.await.unwrap().is_ok());
        for task in followers {
            let reply = task.await.unwrap().unwrap();
            assert_eq!(reply["ok"], true);
        }
        assert_eq!(executed.load(Ordering::SeqCst), 1);
    }
}
