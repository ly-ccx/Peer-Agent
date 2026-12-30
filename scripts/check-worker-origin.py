"""Static tripwires for the isolated launch candidate. Reads only named source files."""
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
RUNTIME = ROOT / "crates/peer-runtime/src"
AGENT = ROOT / "crates/peer-project-agent/src/supervisor"
STORE = ROOT / "crates/peer-store/src/matter"
RPC = ROOT / "crates/peer-core-rpc/src"
UI = ROOT / "apps/desktop-nsh/src"


def ordered(path, *tokens, absent=()):
    source = path.read_text(encoding="utf-8")
    cursor = 0
    for token in tokens:
        offset = source.find(token, cursor)
        if offset < 0:
            raise SystemExit(f"{path.name}: missing or out of order: {token}")
        cursor = offset + len(token)
    for token in absent:
        if token in source:
            raise SystemExit(f"{path.name}: forbidden: {token}")
    print(path.relative_to(ROOT), len(tokens), "required", len(absent), "excluded")


ordered(RUNTIME / "manifest/instances.rs", "fn change_catalog", "DirectoryLock::",
        "self.read_catalog()?", "expected.is_none()", "check_revision(&snapshot",
        "change(&mut snapshot", "state.sync(", ".checked_add(1)", "self.publish_catalog(")
ordered(RUNTIME / "manifest/instances/origin.rs", "fn decode(", "legacy(path)?",
        "let observed = witness", "!= Some(&observed)", "getrandom::fill", "!self.used.insert",
        '#[cfg(any(test, feature = "test-fixtures", feature = "local-acceptance"))]', "fn create_isolated_worker_root",
        "fs::DirBuilder::new()", "builder.mode(0o700)", "builder.create(home)",
        "snapshot.revision != 0", "origins.fresh()?", "store.publish_catalog(", "fn publish_catalog", "MAX_STORE_BYTES", "lock.replace_file(",
        "lock.check_owned()", "fn register_worker_start", "self.change_catalog(",
        "origins.selection(", "origins.fresh()?", "origins.starts.push(",
        "fn check_worker_start", "s.execution != start.execution")
ordered(AGENT / "plan_dispatch.rs", "resolve_worker_selection_for_isolation(",
        "selection.origin.is_some()", "fresh_followup_attachments.is_some()",
        'origin["workerRuntimeSelection"] = json!(selection)')
ordered(AGENT / "runtime_identity.rs", ".bind_worker_origin(", "fn begin_worker_start",
        'source["initialAttemptId"]', 'source["pendingSteerSeq"]', ".registered_bot_parent(",
        'source["parentConversationId"]', ".register_worker_start(", "fn recheck_worker_start",
        ".check_worker_start(", "fn worker_runtime_identity", 'entry["launchRef"]')
ordered(AGENT / "delegated_exec.rs", "self.register_episode(", "self.begin_worker_start(",
        "HookPhase::PreDispatch", "self.run_external_worker(", "self.worker_runtime_identity(",
        "self.recheck_worker_start(", "if isolated_start", "actor.boundary_handoff(",
        "if !isolated_start", "settle_or_drain_worker(")
ordered(AGENT / "external_worker.rs", "self.recheck_worker_start(", "ResumeChoice::Fresh",
        "let mut freeze", "identity.attempt_id != frozen.attempt_id", "live_worker_pipe()",
        'admission["localPipeRef"]', "self.write_plan(&latest)", ".run_with_steer(")
ordered(RUNTIME / "harness/process.rs", "fn live_worker_pipe", "Arc::ptr_eq", "let [root]",
        "root.reaped", "worker_boot_id()?", "worker_process_identity(root.pid)?", "root.pipe")
ordered(RUNTIME / "harness/worker.rs", "fn run_with_steer", "if steer_rx.is_some()",
        'return Err("worker_delivery_unconfirmed")', "self.codex(",
        absent=("deferred_steers", "CodexOperation::Steer", "cmd.ack_tx.send("))
ordered(AGENT / "delivery.rs", "fn dispatch_steer_ticket", "false", "fn reject_unbound_worker_write",
        "requires_worker_origin()", "fn guard_worker_send", "self.reject_unbound_worker_write(",
        "fn deliver_worker_message", "self.route_worker_message(", "fn route_worker_message",
        "self.guard_worker_send(",
        "validate_delivery_security(", 'get("origin").is_some()', "worker_delivery_unconfirmed",
        "return self.reserve_matter_followup(", "if desktop.is_some()", "verify_active_worker(",
        "enqueue_with_count(", "fn execute_worker_queue_action", "self.reject_unbound_worker_write(", "let row_version", "mod u13_settlement;")
ordered(AGENT / "delivery/u13_settlement.rs", "fn n5_current_writer_claim",
        "initialize_workspace(", "steer_live_ticket: true", "DeliveryStatus::Claimed",
        "SteerReceipt::NotDispatched", "DeliveryStatus::Queued", "SteerReceipt::Accepted")
ordered(STORE / "v11/delivery/main_chat_tests.rs", "fn r02_active_turn_claim",
        "StreamingOrTools", "SteerLiveTicket", "DeliveryStatus::Claimed",
        "SteerReceipt::NotDispatched", "SteerReceipt::NotDispatched", "DeliveryStatus::Queued",
        "claimed.version + 1", "count_queued_for_target", "SteerReceipt::Accepted")
ordered(ROOT / "crates/peer-protocol/src/delivery_receipt.rs", "fn legacy_write",
        "WORKER_DELIVERY_SEND", "WORKER_QUEUE_ACTION")
for path in (RPC / "server.rs", RPC / "local_client/mod.rs"):
    ordered(path, "delivery_receipt::legacy_write(method)", "UPGRADE_REQUIRED")
ordered(RPC / "delivery_receipt.rs", "receipt_negotiated()", "read_strict_with_revision",
        "authorized()?", "read_original_attempt(", "authorized()? != before",
        "QueueObservation::Unknown", absent=("actor_for(", "read_current_queue("))
ordered(RPC / "worker_delivery_rpc.rs", "fn handle_list", "read_strict_with_revision",
        "profile.is_active()", "current().ok_or_else", ".list_worker_queue(", "current().as_ref()")
ordered(STORE / "v10/actor/send_record.rs", "fn read_original_attempt", "fn lookup",
        "RoPool::route_until(home, deadline)", "k.read_versioned", "desktop_admission_in_tx",
        "if include_current", "fn read_current_queue", "RoPool::route_until(home,until)",
        "state_revision>0", "projection.slot.state_revision = 0")
ordered(UI / "state/send_check.rs", "fn restore(", "Read::Confirmed", "page.reset_required",
        "AttemptState::EffectUnknown", "a.parent_attempt_id.is_some()",
        "a.superseded_by_attempt_id.is_some()", "ambiguous.contains(",
        "fn still_pending", "fn reconcile", "rpc.read_delivery_receipt(", "r.matches(&q)",
        absent=("submit_input(", "worker_delivery_send(", "retry_delivery(", "std::fs::"))
ordered(UI / "state/ordered.rs", "fn publish_baseline", "reads::Read::Pending(id)",
        "s.projections.insert(", "ticket.is_some() && super::send_check::restore(",
        "super::send_check::reconcile(")
ordered(UI / "state/worker_queue.rs", "fn unavailable(", "row.state_revision != requested_revision",
        "row.needs_refresh = true", "fn hydrate_worker_queue", "rpc.worker_queue_list(",
        "bridge.current_reader(", "registration.is_none()", "store.unavailable(")
print("Source checks only. No build, execution, dispatch, acceptance or recovery verified.")
