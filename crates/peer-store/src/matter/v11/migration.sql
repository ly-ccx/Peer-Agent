-- ADR 175 controlled v11 incremental migration.
-- Preserves crates/peer-store/src/matter/v10/schema.sql with zero byte changes.

CREATE TABLE worker_delivery_heads(
    scope TEXT NOT NULL,
    target_kind TEXT NOT NULL CHECK(target_kind IN ('matter_run','standalone_worker','main_chat')),
    target_id TEXT NOT NULL,
    matter_id TEXT,
    run_id TEXT,
    session_id TEXT,
    current_epoch INTEGER NOT NULL DEFAULT 0 CHECK(current_epoch>=0),
    state TEXT NOT NULL CHECK(state IN ('idle','running','waiting_question','stopping','settled','effect_unknown','superseded')),
    engine_kind TEXT NOT NULL CHECK(engine_kind IN ('peer','codex','claude_code','acp')),
    supports_mid_turn_steer INTEGER NOT NULL DEFAULT 0 CHECK(supports_mid_turn_steer IN (0,1)),
    active_turn_id TEXT,
    pending_approval INTEGER NOT NULL DEFAULT 0 CHECK(pending_approval IN (0,1)),
    next_seq INTEGER NOT NULL DEFAULT 1 CHECK(next_seq>0),
    superseded_by_run_id TEXT,
    version INTEGER NOT NULL DEFAULT 1 CHECK(version>0),
    updated_at INTEGER NOT NULL,
    PRIMARY KEY(scope, target_kind, target_id),
    CHECK((target_kind='matter_run' AND matter_id IS NOT NULL AND run_id IS NOT NULL)
       OR (target_kind!='matter_run' AND matter_id IS NULL))
) STRICT;

CREATE TABLE worker_deliveries(
    delivery_id TEXT PRIMARY KEY,
    scope TEXT NOT NULL,
    target_kind TEXT NOT NULL CHECK(target_kind IN ('matter_run','standalone_worker','main_chat')),
    target_id TEXT NOT NULL,
    matter_id TEXT,
    run_id TEXT,
    seq INTEGER NOT NULL CHECK(seq>0),
    priority_rank INTEGER NOT NULL DEFAULT 0,
    sender_kind TEXT NOT NULL CHECK(sender_kind IN ('parent_bot','user','system')),
    sender_ref TEXT NOT NULL,
    intent TEXT NOT NULL CHECK(intent IN ('followup','steer','amend','supplement')),
    body_text TEXT NOT NULL CHECK(length(CAST(body_text AS BLOB))<=200000),
    body_sha256 TEXT NOT NULL CHECK(length(body_sha256)=64),
    attachments_json TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(attachments_json) AND json_type(attachments_json)='array'),
    delivery_status TEXT NOT NULL CHECK(delivery_status IN ('queued','claimed','steered_live','delivered','cancelled','failed')),
    delivery_mode TEXT CHECK(delivery_mode IS NULL OR delivery_mode IN ('steered_live','queued_turn_boundary','queued_for_next_turn','resumed_in_place','continued_with_context_handoff')),
    target_epoch INTEGER NOT NULL DEFAULT 0 CHECK(target_epoch>=0),
    acked_turn_id TEXT,
    coalesced_into_id TEXT,
    linked_event_id TEXT,
    ack_unknown_risk INTEGER NOT NULL DEFAULT 0 CHECK(ack_unknown_risk IN (0,1)),
    interrupt_requested INTEGER NOT NULL DEFAULT 0 CHECK(interrupt_requested IN (0,1)),
    claim_owner TEXT,
    claim_lease_until INTEGER,
    version INTEGER NOT NULL DEFAULT 1 CHECK(version>0),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE(scope, target_kind, target_id, seq),
    CHECK((target_kind='matter_run' AND matter_id IS NOT NULL AND run_id IS NOT NULL)
       OR (target_kind!='matter_run' AND matter_id IS NULL)),
    CHECK(delivery_status!='claimed' OR (claim_owner IS NOT NULL AND claim_lease_until IS NOT NULL))
) STRICT;

CREATE INDEX idx_deliveries_queued ON worker_deliveries(scope, target_kind, target_id, priority_rank DESC, seq ASC)
    WHERE delivery_status='queued';
CREATE INDEX idx_deliveries_claimed_expiry ON worker_deliveries(delivery_status, claim_lease_until)
    WHERE delivery_status='claimed';

CREATE TRIGGER validate_matter_run_delivery BEFORE INSERT ON worker_deliveries
WHEN NEW.target_kind='matter_run'
 AND NOT EXISTS(SELECT 1 FROM matter_runs r WHERE r.scope=NEW.scope AND r.matter_id=NEW.matter_id AND r.run_id=NEW.run_id)
BEGIN
    SELECT RAISE(ABORT, 'invalid_matter_run_delivery');
END;

CREATE TABLE worker_epoch_results(
    result_id TEXT PRIMARY KEY,
    scope TEXT NOT NULL,
    matter_id TEXT NOT NULL,
    run_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    target_epoch INTEGER NOT NULL CHECK(target_epoch>=1),
    triggered_by TEXT NOT NULL CHECK(triggered_by IN ('user_direct_followup','parent_followup','queue_drain','system_recovery')),
    source_delivery_ids_json TEXT NOT NULL CHECK(json_valid(source_delivery_ids_json) AND json_type(source_delivery_ids_json)='array'),
    evidence_digest TEXT NOT NULL,
    execution_outcome TEXT NOT NULL CHECK(execution_outcome IN ('completed','failed','cancelled','interrupted','unknown')),
    report_artifact_path TEXT,
    report_artifact_sha256 TEXT,
    delivery_mode TEXT NOT NULL CHECK(delivery_mode IN ('steered_live','queued_turn_boundary','queued_for_next_turn','resumed_in_place','continued_with_context_handoff')),
    parent_notified INTEGER NOT NULL DEFAULT 0 CHECK(parent_notified IN (0,1)),
    ended_at INTEGER NOT NULL,
    UNIQUE(run_id, target_epoch),
    FOREIGN KEY(matter_id, run_id) REFERENCES matter_runs(matter_id, run_id)
) STRICT;

CREATE INDEX idx_worker_epoch_results_matter ON worker_epoch_results(scope, matter_id, target_epoch DESC, ended_at DESC);

CREATE TRIGGER validate_worker_epoch_result BEFORE INSERT ON worker_epoch_results
WHEN NOT EXISTS(
    SELECT 1 FROM matter_runs r
    WHERE r.scope=NEW.scope AND r.matter_id=NEW.matter_id AND r.run_id=NEW.run_id AND r.session_id=NEW.session_id
)
BEGIN
    SELECT RAISE(ABORT, 'invalid_worker_epoch_result');
END;

CREATE TRIGGER frozen_worker_epoch_result BEFORE UPDATE OF
    result_id, scope, matter_id, run_id, session_id, target_epoch, triggered_by,
    source_delivery_ids_json, evidence_digest, execution_outcome,
    report_artifact_path, report_artifact_sha256, delivery_mode, ended_at
ON worker_epoch_results
BEGIN
    SELECT RAISE(ABORT, 'immutable_worker_epoch_result');
END;
