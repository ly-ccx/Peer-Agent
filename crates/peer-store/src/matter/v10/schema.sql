CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY, checksum TEXT NOT NULL, applied_at INTEGER NOT NULL) STRICT;
CREATE TABLE data_migration_markers(
 workspace_id TEXT NOT NULL, migration INTEGER NOT NULL, source TEXT NOT NULL,
 snapshot_id TEXT NOT NULL, cursor_json TEXT NOT NULL CHECK(json_valid(cursor_json)),
 digest TEXT NOT NULL, state TEXT NOT NULL CHECK(state IN ('copying','verified','active','quarantined')),
 revision INTEGER NOT NULL DEFAULT 1, updated_at INTEGER NOT NULL,
 PRIMARY KEY(workspace_id,migration,source)) STRICT;
CREATE TABLE legacy_map(
 workspace_id TEXT NOT NULL, kind TEXT NOT NULL, old_key TEXT NOT NULL,
 new_id TEXT, source_digest TEXT NOT NULL, proof_json TEXT NOT NULL CHECK(json_valid(proof_json)),
 disposition TEXT NOT NULL CHECK(disposition IN ('mapped','alias','unknown','archive')),
 PRIMARY KEY(workspace_id,kind,old_key)) STRICT;
CREATE INDEX legacy_reverse ON legacy_map(workspace_id,new_id,kind);
CREATE TABLE workspace_writer(
 workspace_id TEXT PRIMARY KEY, generation INTEGER NOT NULL CHECK(generation>0),
 owner TEXT NOT NULL, lease_until INTEGER NOT NULL, mode TEXT NOT NULL CHECK(mode IN ('paused','active')),
 projection_seq INTEGER NOT NULL DEFAULT 0) STRICT;
CREATE TABLE logical_conversations(
 logical_conversation_id TEXT PRIMARY KEY, workspace_id TEXT NOT NULL REFERENCES workspace_writer,
 bot_id TEXT NOT NULL, next_seq INTEGER NOT NULL DEFAULT 1 CHECK(next_seq>0),
 revision INTEGER NOT NULL DEFAULT 1, quiet_incomplete INTEGER NOT NULL DEFAULT 0 CHECK(quiet_incomplete IN (0,1)), UNIQUE(workspace_id,bot_id),
 UNIQUE(workspace_id,bot_id,logical_conversation_id)) STRICT;
CREATE TABLE conversation_segments(
 logical_conversation_id TEXT NOT NULL REFERENCES logical_conversations, segment_no INTEGER NOT NULL CHECK(segment_no>=0),
 segment_id TEXT NOT NULL UNIQUE, legacy_conversation_id TEXT, manifest_ref TEXT NOT NULL,
 first_seq INTEGER NOT NULL, last_seq INTEGER, digest TEXT, revision INTEGER NOT NULL DEFAULT 1,
 state TEXT NOT NULL CHECK(state IN ('sealed','active','quarantined')),
 PRIMARY KEY(logical_conversation_id,segment_no), CHECK(last_seq IS NULL OR last_seq>=first_seq)) STRICT;
CREATE UNIQUE INDEX one_tail ON conversation_segments(logical_conversation_id) WHERE state='active';
CREATE INDEX segment_lookup ON conversation_segments(logical_conversation_id,legacy_conversation_id,segment_no);
CREATE TABLE matters(
 matter_id TEXT PRIMARY KEY, scope TEXT NOT NULL, owner_bot_id TEXT NOT NULL,
 logical_conversation_id TEXT NOT NULL, number INTEGER NOT NULL CHECK(number>0),
 brief_revision INTEGER NOT NULL CHECK(brief_revision>0), brief_json TEXT NOT NULL CHECK(json_valid(brief_json)),
 status TEXT NOT NULL CHECK(status IN ('pending','in_progress','waiting','delivered','cancelled')),
 delivery_contract TEXT NOT NULL CHECK(delivery_contract IN ('research_report','conditional_fix','code_patch')),
 retry_total INTEGER NOT NULL DEFAULT 0 CHECK(retry_total>=0), retry_idle INTEGER NOT NULL DEFAULT 0 CHECK(retry_idle>=0),
 revision INTEGER NOT NULL DEFAULT 1, changed_at INTEGER NOT NULL,
 created_at INTEGER NOT NULL, activity_seq INTEGER NOT NULL DEFAULT 0,
 waiting_json TEXT CHECK(json_valid(waiting_json)), delivery_json TEXT CHECK(json_valid(delivery_json)),
 cancel_json TEXT CHECK(json_valid(cancel_json)), active_run_id TEXT,
 CHECK((status='waiting')=(waiting_json IS NOT NULL)),
 CHECK(status!='delivered' OR delivery_json IS NOT NULL),
 FOREIGN KEY(matter_id,active_run_id) REFERENCES matter_runs(matter_id,run_id) DEFERRABLE INITIALLY DEFERRED,
 UNIQUE(scope,number), UNIQUE(scope,matter_id),
 FOREIGN KEY(scope,owner_bot_id,logical_conversation_id) REFERENCES logical_conversations(workspace_id,bot_id,logical_conversation_id)) STRICT;
CREATE INDEX matter_lane ON matters(scope,owner_bot_id,status,changed_at DESC,number DESC);
CREATE TABLE matter_runs(
 run_id TEXT PRIMARY KEY, scope TEXT NOT NULL, matter_id TEXT NOT NULL, brief_revision INTEGER NOT NULL,
 session_id TEXT NOT NULL, epoch INTEGER NOT NULL CHECK(epoch>=0), attempt_no INTEGER NOT NULL CHECK(attempt_no>0),
 execution_mode TEXT NOT NULL CHECK(execution_mode IN ('read_only','write')),
 isolation TEXT NOT NULL CHECK(isolation IN ('none','worktree')),
 delivery_contract TEXT NOT NULL CHECK(delivery_contract IN ('research_report','conditional_fix','code_patch')),
 contract_json TEXT NOT NULL CHECK(json_valid(contract_json)), contract_digest TEXT NOT NULL,
 state TEXT NOT NULL CHECK(state IN ('reserved','running','waiting','stopping','settled','effect_unknown')),
 version INTEGER NOT NULL DEFAULT 1, started_at INTEGER, ended_at INTEGER,
 UNIQUE(scope,session_id,epoch,attempt_no), UNIQUE(matter_id,run_id), UNIQUE(matter_id,run_id,epoch),
 UNIQUE(scope,matter_id,brief_revision,run_id,session_id,epoch,attempt_no),
 FOREIGN KEY(scope,matter_id) REFERENCES matters(scope,matter_id),
 FOREIGN KEY(scope,session_id,matter_id) REFERENCES matter_session_owners(scope,session_id,matter_id)) STRICT;
CREATE INDEX active_run ON matter_runs(matter_id,state,epoch,attempt_no);
CREATE TABLE run_resources(
 run_id TEXT PRIMARY KEY REFERENCES matter_runs, resource_revision INTEGER NOT NULL DEFAULT 1,
 worktree_cleanup_state TEXT NOT NULL CHECK(worktree_cleanup_state IN ('none','live','claimed','cleaned','blocked','unknown')),
 receipt_ref TEXT, resource_json TEXT NOT NULL CHECK(json_valid(resource_json))) STRICT;
CREATE TABLE matter_view_meta(matter_id TEXT PRIMARY KEY REFERENCES matters,
 title TEXT NOT NULL, read_cursor INTEGER NOT NULL DEFAULT 0, revision INTEGER NOT NULL DEFAULT 1) STRICT;
CREATE TABLE matter_results(
 result_id TEXT PRIMARY KEY, workspace_id TEXT NOT NULL, matter_id TEXT NOT NULL, brief_revision INTEGER NOT NULL,
 run_id TEXT NOT NULL UNIQUE, session_id TEXT NOT NULL, epoch INTEGER NOT NULL, attempt_no INTEGER NOT NULL,
 evidence_digest TEXT NOT NULL, ended_at INTEGER NOT NULL,
 execution_outcome TEXT NOT NULL CHECK(execution_outcome IN ('completed','failed','cancelled','interrupted','unknown')),
 verification_status TEXT NOT NULL CHECK(verification_status IN ('pending','blocked','passed','rejected','infra_unavailable','skipped','unknown')),
 verification_json TEXT NOT NULL CHECK(json_valid(verification_json)), review_revision INTEGER NOT NULL DEFAULT 1,
 finalization_status TEXT NOT NULL CHECK(finalization_status IN ('pending','running','completed','no_reply','failed','unknown','superseded')),
 finalization_reply_message_id TEXT, finalization_summary TEXT,
 finalization_error_json TEXT CHECK(json_valid(finalization_error_json)),
 timeline_delivery_status TEXT NOT NULL CHECK(timeline_delivery_status IN ('none','pending','acked','dead_letter','unknown')),
 timeline_message_id TEXT, needs_user_action_kind TEXT, needs_user_action_json TEXT CHECK(json_valid(needs_user_action_json)),
 version INTEGER NOT NULL DEFAULT 1,
 CHECK((needs_user_action_kind IS NULL)=(needs_user_action_json IS NULL)),
 CHECK(finalization_status!='completed' OR finalization_reply_message_id IS NOT NULL),
 CHECK(timeline_delivery_status!='acked' OR timeline_message_id IS NOT NULL),
 FOREIGN KEY(workspace_id,matter_id,brief_revision,run_id,session_id,epoch,attempt_no)
 REFERENCES matter_runs(scope,matter_id,brief_revision,run_id,session_id,epoch,attempt_no)) STRICT;
CREATE INDEX result_history ON matter_results(workspace_id,matter_id,brief_revision,ended_at DESC,result_id);
CREATE INDEX action_lane ON matter_results(workspace_id,needs_user_action_kind,matter_id,result_id) WHERE needs_user_action_kind IS NOT NULL;
CREATE TRIGGER frozen_result BEFORE UPDATE OF result_id,workspace_id,matter_id,brief_revision,run_id,session_id,epoch,attempt_no,evidence_digest,ended_at,execution_outcome ON matter_results
 BEGIN SELECT RAISE(ABORT,'immutable_result'); END;
CREATE TRIGGER frozen_run BEFORE UPDATE OF run_id,scope,matter_id,brief_revision,session_id,epoch,attempt_no,execution_mode,isolation,delivery_contract,contract_json,contract_digest ON matter_runs
 BEGIN SELECT RAISE(ABORT,'immutable_run'); END;
CREATE TABLE worker_mailbox(
 matter_id TEXT NOT NULL, run_id TEXT NOT NULL, epoch INTEGER NOT NULL, seq INTEGER NOT NULL CHECK(seq>0),
 kind TEXT NOT NULL CHECK(kind IN ('question','answer','notice','escalation','settled')),
 reply_to_seq INTEGER, idempotency_key TEXT NOT NULL UNIQUE, fingerprint TEXT NOT NULL,
 state TEXT NOT NULL CHECK(state IN ('pending','leased','acked','cancelled','unknown','dead_letter')),
 lease_owner TEXT, lease_until INTEGER, lease_generation INTEGER NOT NULL DEFAULT 0, ack_at INTEGER,
 next_due_at INTEGER NOT NULL, attempts INTEGER NOT NULL DEFAULT 0, version INTEGER NOT NULL DEFAULT 1,
 payload_json TEXT NOT NULL CHECK(json_valid(payload_json)), created_at INTEGER NOT NULL,
 PRIMARY KEY(run_id,epoch,seq), FOREIGN KEY(matter_id,run_id,epoch) REFERENCES matter_runs(matter_id,run_id,epoch),
 FOREIGN KEY(run_id,epoch,reply_to_seq) REFERENCES worker_mailbox(run_id,epoch,seq),
 CHECK(reply_to_seq IS NULL OR reply_to_seq<seq), CHECK(kind!='answer' OR reply_to_seq IS NOT NULL),
 CHECK(state!='leased' OR (lease_owner IS NOT NULL AND lease_until IS NOT NULL)),
 CHECK(state!='acked' OR ack_at IS NOT NULL)) STRICT;
CREATE UNIQUE INDEX one_answer ON worker_mailbox(run_id,epoch,reply_to_seq) WHERE kind='answer';
CREATE UNIQUE INDEX one_settlement ON worker_mailbox(run_id) WHERE kind='settled';
CREATE INDEX mail_due ON worker_mailbox(state,next_due_at,run_id,epoch,seq);
CREATE INDEX mail_expiry ON worker_mailbox(state,lease_until,run_id);
CREATE TABLE turn_attempts(
 model_turn_id TEXT UNIQUE, attempt_id TEXT PRIMARY KEY, logical_conversation_id TEXT NOT NULL REFERENCES logical_conversations,
 attempt_kind TEXT NOT NULL DEFAULT 'foreground' CHECK(attempt_kind IN ('foreground','background')),
 input_id TEXT, input_ref TEXT, idempotency_key TEXT NOT NULL UNIQUE, fingerprint TEXT NOT NULL,
 parent_attempt_id TEXT UNIQUE, superseded_by_attempt_id TEXT UNIQUE,
 state TEXT NOT NULL CHECK(state IN ('queued','preparing','running','parked','suspended','waiting_children','answered','failed','cancelled','effect_unknown','deferred')),
 failure_stage TEXT, failure_cause_code TEXT, diagnostic_json TEXT CHECK(json_valid(diagnostic_json)),
 user_safe_message TEXT, retryable INTEGER NOT NULL DEFAULT 0 CHECK(retryable IN (0,1)),
 timeline_message_id TEXT, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
 version INTEGER NOT NULL DEFAULT 1, lease_owner TEXT, lease_until INTEGER, lease_generation INTEGER NOT NULL DEFAULT 0,
 UNIQUE(logical_conversation_id,input_id,attempt_id),
 FOREIGN KEY(logical_conversation_id,input_id,parent_attempt_id) REFERENCES turn_attempts(logical_conversation_id,input_id,attempt_id),
 FOREIGN KEY(logical_conversation_id,input_id,superseded_by_attempt_id) REFERENCES turn_attempts(logical_conversation_id,input_id,attempt_id),
 CHECK(state!='failed' OR (failure_stage IS NOT NULL AND failure_cause_code IS NOT NULL AND user_safe_message IS NOT NULL)),
 CHECK((attempt_kind='foreground' AND input_id IS NOT NULL AND input_ref IS NOT NULL)
    OR (attempt_kind='background' AND input_id IS NULL AND input_ref IS NULL AND parent_attempt_id IS NULL
        AND superseded_by_attempt_id IS NULL AND retryable=0 AND state IN ('running','answered','effect_unknown','cancelled','failed','deferred')
        AND (state!='failed' OR (timeline_message_id IS NULL AND diagnostic_json IS NOT NULL AND json_extract(diagnostic_json,'$.retryable') IS 0)))),
 CHECK(state NOT IN ('suspended','waiting_children') OR (attempt_kind='foreground' AND timeline_message_id IS NULL AND lease_owner IS NULL AND lease_until IS NULL AND model_turn_id IS NOT NULL AND retryable=0)),
 CHECK(state!='deferred' OR (attempt_kind='background' AND timeline_message_id IS NULL AND diagnostic_json IS NULL AND failure_stage IS NULL AND failure_cause_code IS NULL AND user_safe_message IS NULL AND retryable=0)),
 CHECK(state!='effect_unknown' OR retryable=0)) STRICT;
CREATE TABLE background_admissions(
 logical_conversation_id TEXT NOT NULL REFERENCES logical_conversations, generation INTEGER NOT NULL CHECK(generation>=0),
 source_event_batch_digest TEXT NOT NULL CHECK(length(source_event_batch_digest)=64),
 binding_digest TEXT NOT NULL CHECK(length(binding_digest)=64),
 attempt_no INTEGER NOT NULL CHECK(attempt_no>0), attempt_id TEXT NOT NULL UNIQUE REFERENCES turn_attempts,
 PRIMARY KEY(logical_conversation_id,generation,source_event_batch_digest,attempt_no)
) STRICT;
CREATE TRIGGER immutable_background_admission BEFORE UPDATE ON background_admissions
 BEGIN SELECT RAISE(ABORT,'immutable_background_admission'); END;
CREATE UNIQUE INDEX one_input ON turn_attempts(logical_conversation_id,input_id) WHERE parent_attempt_id IS NULL;
CREATE INDEX input_due ON turn_attempts(state,created_at,logical_conversation_id,attempt_id);
CREATE INDEX input_lease ON turn_attempts(state,lease_until,attempt_id);
CREATE TABLE timeline_outbox(
 deterministic_message_id TEXT PRIMARY KEY, entity_kind TEXT NOT NULL, entity_id TEXT NOT NULL, purpose TEXT NOT NULL,
 target_logical_conversation_id TEXT NOT NULL REFERENCES logical_conversations, seq INTEGER NOT NULL,
 payload_json TEXT NOT NULL CHECK(json_valid(payload_json)), payload_digest TEXT NOT NULL,
 state TEXT NOT NULL CHECK(state IN ('pending','committed','acked','dead_letter')),
 attempts INTEGER NOT NULL DEFAULT 0, next_due_at INTEGER NOT NULL, last_error_json TEXT CHECK(json_valid(last_error_json)),
 lease_owner TEXT, lease_until INTEGER, lease_generation INTEGER NOT NULL DEFAULT 0, version INTEGER NOT NULL DEFAULT 1,
 UNIQUE(entity_kind,entity_id,purpose), UNIQUE(target_logical_conversation_id,seq)) STRICT;
CREATE INDEX timeline_attention ON timeline_outbox(target_logical_conversation_id,seq DESC)
 WHERE (entity_kind='boundary' OR (entity_kind='input' AND purpose='input' AND json_type(payload_json,'$.matterId') IS NULL)
 OR (entity_kind='attempt' AND purpose='answer') OR entity_kind='digest'
 OR (entity_kind='legacy' AND (payload_json->>'$.message.kind' IN ('agent_reply','user_input','context_boundary')
 OR json_type(payload_json,'$.message.question')='object' OR json_type(payload_json,'$.message.answerTo')='text')));
CREATE INDEX timeline_due ON timeline_outbox(state,next_due_at,target_logical_conversation_id,seq);
CREATE INDEX timeline_expiry ON timeline_outbox(state,lease_until);
CREATE TABLE model_breakers(scope TEXT NOT NULL, provider_ref TEXT NOT NULL, cause_code TEXT NOT NULL,
 generation INTEGER NOT NULL, failures INTEGER NOT NULL, probe_at INTEGER, revision INTEGER NOT NULL,
 PRIMARY KEY(scope,provider_ref,cause_code,generation)) STRICT;
CREATE INDEX probe_due ON model_breakers(probe_at) WHERE probe_at IS NOT NULL;
CREATE VIEW matter_contracts AS SELECT scope,run_id,contract_json AS contract,contract_digest AS digest FROM matter_runs;
CREATE TABLE message_index(
 message_id TEXT PRIMARY KEY REFERENCES timeline_outbox,
 segment_id TEXT NOT NULL REFERENCES conversation_segments(segment_id),
 payload_digest TEXT NOT NULL, end_offset INTEGER NOT NULL CHECK(end_offset>0),
 UNIQUE(segment_id,end_offset)) STRICT;
CREATE TRIGGER immutable_activity BEFORE UPDATE ON matter_activities
 BEGIN SELECT RAISE(ABORT,'immutable_activity'); END;
CREATE TABLE review_history(audit_id TEXT PRIMARY KEY,result_id TEXT NOT NULL REFERENCES matter_results,
 review_revision INTEGER NOT NULL,status TEXT NOT NULL,review_json TEXT NOT NULL CHECK(json_valid(review_json)),UNIQUE(result_id,review_revision)) STRICT;
CREATE TABLE effect_proofs(attempt_id TEXT PRIMARY KEY REFERENCES turn_attempts,operation_ref TEXT NOT NULL,
 evidence_ref TEXT NOT NULL,confirmed INTEGER NOT NULL CHECK(confirmed IN (0,1))) STRICT;
CREATE TABLE owner_retry_resets(event_id TEXT PRIMARY KEY REFERENCES matter_events(event_id),
 matter_id TEXT NOT NULL REFERENCES matters, revision INTEGER NOT NULL, UNIQUE(matter_id,revision)) STRICT;
CREATE INDEX timeline_unacked ON timeline_outbox(target_logical_conversation_id,seq) WHERE state!='acked';
CREATE INDEX timeline_durable ON timeline_outbox(target_logical_conversation_id,seq) WHERE state IN ('acked','committed');
CREATE INDEX run_expiry ON matter_run_leases(state,heartbeat_at_ms+ttl_ms);
CREATE INDEX legacy_anchor ON legacy_map(workspace_id,proof_json->>'bot_id',proof_json->>'source_legacy_conversation_id',proof_json->>'original_message_id') WHERE kind='message';

-- Memory collection never participates in the Bot due-work queue.
CREATE TABLE memory_delivery_candidates(
 activity_id TEXT PRIMARY KEY,
 matter_id TEXT NOT NULL,
 payload_json TEXT NOT NULL CHECK(json_valid(payload_json)),
 state TEXT NOT NULL CHECK(state IN ('pending','settled','unknown')),
 FOREIGN KEY(matter_id,activity_id) REFERENCES matter_activities(matter_id,activity_id) ON DELETE CASCADE
) STRICT;

CREATE TABLE finalization_failures(
 result_id TEXT NOT NULL REFERENCES matter_results, version INTEGER NOT NULL,
 error_json TEXT NOT NULL CHECK(json_valid(error_json)), recorded_at INTEGER NOT NULL,
 PRIMARY KEY(result_id,version)) STRICT;
CREATE TABLE execution_requests(
 scope TEXT NOT NULL,principal TEXT NOT NULL DEFAULT 'matter-execution' CHECK(principal='matter-execution'),
 operation_id TEXT NOT NULL,request_json TEXT NOT NULL CHECK(json_valid(request_json)),
 PRIMARY KEY(scope,operation_id),FOREIGN KEY(scope,principal,operation_id)
 REFERENCES control_operations(scope,principal,operation_id) ON DELETE CASCADE) STRICT;

-- The admission commits before the host may perform Git or request approval.
-- An interrupted admission stays unknown and cannot be scheduled or replayed.
CREATE TABLE dispatch_preparations(
 scope TEXT NOT NULL, matter_id TEXT NOT NULL, brief_revision INTEGER NOT NULL,
 principal TEXT NOT NULL DEFAULT 'worker-prepare' CHECK(principal='worker-prepare'),
 operation_id TEXT NOT NULL, session_id TEXT NOT NULL, epoch INTEGER NOT NULL CHECK(epoch>=0),
 attempt_no INTEGER NOT NULL CHECK(attempt_no>0), generation INTEGER NOT NULL,
 state TEXT NOT NULL CHECK(state IN ('unknown','committed','blocked','cancelled','superseded')), run_id TEXT,
 plan_id TEXT, selection_json TEXT CHECK(json_type(selection_json)='object'),
 diagnostic_json TEXT CHECK(json_type(diagnostic_json)='object'),
 CHECK((state IN ('blocked','cancelled','superseded'))=(plan_id IS NOT NULL AND selection_json IS NOT NULL AND diagnostic_json IS NOT NULL)),
 PRIMARY KEY(scope,principal,operation_id), UNIQUE(scope,session_id,epoch,attempt_no),
 CHECK((state='committed')=(run_id IS NOT NULL)),
 FOREIGN KEY(scope,matter_id) REFERENCES matters(scope,matter_id),
 FOREIGN KEY(scope,principal,operation_id) REFERENCES control_operations(scope,principal,operation_id),
 FOREIGN KEY(scope,matter_id,brief_revision,run_id,session_id,epoch,attempt_no)
 REFERENCES matter_runs(scope,matter_id,brief_revision,run_id,session_id,epoch,attempt_no)) STRICT;
CREATE UNIQUE INDEX one_unresolved_preparation ON dispatch_preparations(scope,matter_id) WHERE state='unknown';
CREATE TABLE worker_checkpoints(
 run_id TEXT PRIMARY KEY REFERENCES matter_runs(run_id), plan_id TEXT NOT NULL,
 version INTEGER NOT NULL CHECK(version>0), resume_json TEXT NOT NULL CHECK(json_type(resume_json)='object'),
 progress_json TEXT NOT NULL CHECK(json_type(progress_json)='object'), updated_at INTEGER NOT NULL,
 UNIQUE(plan_id,run_id)) STRICT;
CREATE TABLE worker_plan_heads(
 plan_id TEXT PRIMARY KEY, run_id TEXT NOT NULL UNIQUE,
 FOREIGN KEY(plan_id,run_id) REFERENCES worker_checkpoints(plan_id,run_id)) STRICT;
CREATE UNIQUE INDEX current_selection ON dispatch_preparations(plan_id) WHERE state IN ('blocked','cancelled');

-- A paired review never replaces the primary pointer. Both identities are
-- immutable, including the two attempt numbers and their shared revision.
CREATE TABLE frozen_review_pairs(
 scope TEXT NOT NULL, matter_id TEXT PRIMARY KEY, brief_revision INTEGER NOT NULL,
 primary_run TEXT NOT NULL, primary_session TEXT NOT NULL, primary_epoch INTEGER NOT NULL, primary_attempt INTEGER NOT NULL,
 review_run TEXT NOT NULL UNIQUE, review_session TEXT NOT NULL, review_epoch INTEGER NOT NULL, review_attempt INTEGER NOT NULL,
 baseline TEXT NOT NULL CHECK(length(baseline) IN (40,64) AND baseline NOT GLOB '*[^0-9a-f]*'),
 primary_path TEXT NOT NULL, review_path TEXT NOT NULL,
 CHECK(primary_path<>review_path AND length(primary_path)>0 AND length(review_path)>0 AND primary_run<>review_run AND primary_session<>review_session),
 FOREIGN KEY(scope,matter_id,brief_revision,primary_run,primary_session,primary_epoch,primary_attempt)
 REFERENCES matter_runs(scope,matter_id,brief_revision,run_id,session_id,epoch,attempt_no),
 FOREIGN KEY(scope,matter_id,brief_revision,review_run,review_session,review_epoch,review_attempt)
 REFERENCES matter_runs(scope,matter_id,brief_revision,run_id,session_id,epoch,attempt_no)) STRICT;
CREATE TRIGGER freeze_review_pair BEFORE UPDATE ON frozen_review_pairs BEGIN SELECT RAISE(ABORT,'immutable_review_pair'); END;
CREATE TRIGGER validate_review_pair BEFORE INSERT ON frozen_review_pairs
WHEN NOT EXISTS(SELECT 1 FROM matters m JOIN matter_runs p ON m.active_run_id=p.run_id
 JOIN matter_runs r ON r.run_id=NEW.review_run JOIN run_resources x ON x.run_id=p.run_id JOIN run_resources y ON y.run_id=r.run_id
 WHERE m.scope=NEW.scope AND m.matter_id=NEW.matter_id AND m.brief_revision=NEW.brief_revision AND p.run_id=NEW.primary_run
 AND p.execution_mode='write' AND p.isolation='worktree' AND p.state IN ('reserved','running','waiting')
 AND r.execution_mode='read_only' AND r.isolation='worktree' AND r.state='reserved'
 AND r.contract_json->>'kind'='review' AND r.contract_json->>'read_only'=1 AND r.contract_json->>'base_ref'=NEW.baseline
 AND x.resource_json->>'$.deliveryBinding.worktreePath'=NEW.primary_path AND y.resource_json->>'$.deliveryBinding.worktreePath'=NEW.review_path
 AND y.resource_json->>'$.deliveryBinding.baselineCommit'=NEW.baseline AND y.resource_json->>'$.deliveryBinding.readOnlyReview'=1
 AND x.worktree_cleanup_state='live' AND y.worktree_cleanup_state='live')
BEGIN SELECT RAISE(ABORT,'invalid_review_pair'); END;
CREATE VIEW authorized_run_slots AS
 SELECT r.* FROM matter_runs r JOIN matters m USING(scope,matter_id,brief_revision)
 WHERE r.run_id=m.active_run_id OR EXISTS(
 SELECT 1 FROM frozen_review_pairs p WHERE p.scope=r.scope AND p.matter_id=r.matter_id AND p.brief_revision=r.brief_revision
 AND p.primary_run=m.active_run_id AND p.review_run=r.run_id AND p.review_session=r.session_id
 AND p.review_epoch=r.epoch AND p.review_attempt=r.attempt_no);

-- A context boundary changes the native session, never the logical address.
CREATE TABLE foreground_boundaries(
 logical_conversation_id TEXT NOT NULL REFERENCES logical_conversations,
 generation INTEGER NOT NULL CHECK(generation>0),
 boundary_id TEXT NOT NULL UNIQUE,
 first_seq INTEGER NOT NULL CHECK(first_seq>0),
 reason TEXT NOT NULL CHECK(reason IN ('reset','handoff','admission')),
 runtime_json TEXT CHECK(json_valid(runtime_json)),
 operation_key TEXT NOT NULL UNIQUE,
 request_digest TEXT NOT NULL,
 created_at INTEGER NOT NULL,
 PRIMARY KEY(logical_conversation_id,generation),
 CHECK(reason='reset' OR runtime_json IS NOT NULL)) STRICT;

-- A retry inherits the original admission by (L, input), never by the active session.
CREATE TABLE input_admissions(
 logical_conversation_id TEXT NOT NULL,
 input_id TEXT NOT NULL,
 original_attempt_id TEXT NOT NULL UNIQUE,
 input_ref TEXT NOT NULL,
 generation INTEGER NOT NULL CHECK(generation>=0),
 binding_json TEXT CHECK(json_valid(binding_json)),
 PRIMARY KEY(logical_conversation_id,input_id),
 FOREIGN KEY(logical_conversation_id,input_id,original_attempt_id)
 REFERENCES turn_attempts(logical_conversation_id,input_id,attempt_id)) STRICT;
CREATE TRIGGER immutable_input_admission BEFORE UPDATE ON input_admissions
 BEGIN SELECT RAISE(ABORT,'immutable_input_admission'); END;

-- An owner decision is not a Worker question or a delivery result.
CREATE TABLE gate_continuation(
 gate_id TEXT NOT NULL REFERENCES decision_gates, gate_version INTEGER NOT NULL,
 matter_id TEXT NOT NULL REFERENCES matters, run_id TEXT NOT NULL,
 state TEXT NOT NULL CHECK(state IN ('pending','leased','committed','unknown')),
 next_due_at INTEGER NOT NULL, lease_owner TEXT, lease_until INTEGER,
 lease_generation INTEGER NOT NULL DEFAULT 0, version INTEGER NOT NULL DEFAULT 1,
 PRIMARY KEY(gate_id,gate_version),
 CHECK((state='leased')=(lease_until IS NOT NULL AND lease_owner IS NOT NULL))) STRICT;
CREATE INDEX gate_due ON gate_continuation(state,next_due_at,gate_id);
CREATE INDEX gate_expiry ON gate_continuation(state,lease_until,gate_id);
CREATE UNIQUE INDEX one_leased_gate ON gate_continuation(matter_id) WHERE state='leased';
CREATE VIEW current_gate_run AS
 SELECT g.gate_id,g.version AS gate_version,r.run_id,r.matter_id,r.scope,m.owner_bot_id,m.logical_conversation_id
 FROM decision_gates g JOIN authorized_run_slots r ON r.scope=g.scope AND r.matter_id=g.matter_id AND r.run_id=g.created_by_run_id
 JOIN matters m ON m.scope=r.scope AND m.matter_id=r.matter_id
 WHERE g.status='answered' AND m.status IN ('pending','waiting','in_progress')
 AND r.state IN ('running','waiting');

-- A reply closes a foreground question at admission, before a host consumes it.
CREATE TABLE foreground_answers(
 logical_conversation_id TEXT NOT NULL,
 question_id TEXT NOT NULL CHECK(length(question_id)>0),
 input_id TEXT NOT NULL,
 PRIMARY KEY(logical_conversation_id,question_id),
 UNIQUE(logical_conversation_id,input_id),
 FOREIGN KEY(logical_conversation_id,input_id) REFERENCES input_admissions) STRICT;
CREATE TRIGGER immutable_foreground_answer BEFORE UPDATE ON foreground_answers
 BEGIN SELECT RAISE(ABORT,'immutable_foreground_answer'); END;

-- A model turn remains the permanent parent of its private records even after a slice change.
CREATE TABLE execution_turns(
 attempt_id TEXT NOT NULL REFERENCES turn_attempts,
 turn_id TEXT PRIMARY KEY,
 UNIQUE(attempt_id,turn_id)
) STRICT;
CREATE TRIGGER remember_initial_turn AFTER INSERT ON turn_attempts WHEN NEW.model_turn_id IS NOT NULL
 BEGIN INSERT INTO execution_turns VALUES(NEW.attempt_id,NEW.model_turn_id); END;
CREATE TRIGGER remember_next_turn AFTER UPDATE OF model_turn_id ON turn_attempts
 WHEN NEW.model_turn_id IS NOT NULL AND OLD.model_turn_id IS NOT NEW.model_turn_id
 BEGIN INSERT INTO execution_turns VALUES(NEW.attempt_id,NEW.model_turn_id); END;
-- Host-only recovery data. No message index, public cursor or outbox entry.
CREATE TABLE foreground_execution_records(
 logical_conversation_id TEXT NOT NULL REFERENCES logical_conversations,
 generation INTEGER NOT NULL CHECK(generation>=0),
 attempt_id TEXT NOT NULL REFERENCES turn_attempts,
 turn_id TEXT NOT NULL,
 record_id TEXT NOT NULL CHECK(length(record_id)>0),
 digest TEXT NOT NULL CHECK(length(digest)=64),
 record_json TEXT CHECK(record_json IS NULL OR json_valid(record_json)),
 memory_tokens TEXT NOT NULL CHECK(json_valid(memory_tokens) AND json_type(memory_tokens)='array'),
 FOREIGN KEY(attempt_id,turn_id) REFERENCES execution_turns(attempt_id,turn_id),
 PRIMARY KEY(logical_conversation_id,generation,attempt_id,turn_id,record_id)
) STRICT;
CREATE TABLE foreground_execution_state(
 logical_conversation_id TEXT NOT NULL REFERENCES logical_conversations,
 generation INTEGER NOT NULL CHECK(generation>=0),
 attempt_no INTEGER NOT NULL CHECK(attempt_no>0),
 attempt_id TEXT NOT NULL REFERENCES turn_attempts,
 turn_id TEXT NOT NULL UNIQUE,
 revision INTEGER NOT NULL CHECK(revision>0),
 phase TEXT NOT NULL CHECK(phase IN ('running','closed','unknown')),
 coordination_json TEXT NOT NULL CHECK(json_valid(coordination_json)),
 UNIQUE(attempt_id,turn_id),
 FOREIGN KEY(attempt_id,turn_id) REFERENCES execution_turns(attempt_id,turn_id),
 PRIMARY KEY(logical_conversation_id,generation,attempt_no,turn_id)
) STRICT;

CREATE TABLE foreground_children(
 logical_conversation_id TEXT NOT NULL, input_id TEXT NOT NULL, attempt_id TEXT NOT NULL,
 generation INTEGER NOT NULL, session_id TEXT NOT NULL, epoch INTEGER NOT NULL CHECK(epoch>=0),
 worker_id TEXT NOT NULL, plan_id TEXT NOT NULL,
 PRIMARY KEY(attempt_id,session_id), UNIQUE(logical_conversation_id,session_id,epoch),
 FOREIGN KEY(logical_conversation_id,input_id,attempt_id) REFERENCES turn_attempts(logical_conversation_id,input_id,attempt_id)
) STRICT;
CREATE TRIGGER immutable_child BEFORE UPDATE ON foreground_children
 BEGIN SELECT RAISE(ABORT,'immutable_child'); END;
CREATE TABLE child_replies(
 parent TEXT PRIMARY KEY REFERENCES turn_attempts(attempt_id),
 background TEXT NOT NULL REFERENCES background_admissions(attempt_id),
 message_id TEXT NOT NULL
) STRICT;
CREATE TRIGGER immutable_child_reply BEFORE UPDATE ON child_replies
 BEGIN SELECT RAISE(ABORT,'immutable_child_reply'); END;
CREATE TABLE foreground_user_stops(
 logical_conversation_id TEXT NOT NULL, input_id TEXT NOT NULL, attempt_id TEXT PRIMARY KEY,
 original_turn_id TEXT NOT NULL, turn_id TEXT NOT NULL UNIQUE, card_id TEXT NOT NULL UNIQUE,
 FOREIGN KEY(logical_conversation_id,input_id,attempt_id) REFERENCES turn_attempts(logical_conversation_id,input_id,attempt_id),
 FOREIGN KEY(attempt_id,original_turn_id) REFERENCES execution_turns(attempt_id,turn_id),
 FOREIGN KEY(attempt_id,turn_id) REFERENCES foreground_execution_state(attempt_id,turn_id)
) STRICT;
CREATE TRIGGER immutable_user_stop BEFORE UPDATE ON foreground_user_stops
 BEGIN SELECT RAISE(ABORT,'immutable_user_stop'); END;
CREATE TABLE foreground_slices(
 logical_conversation_id TEXT NOT NULL, input_id TEXT NOT NULL, attempt_id TEXT NOT NULL,
 lease_generation INTEGER NOT NULL CHECK(lease_generation>0),
 original_turn_id TEXT NOT NULL, turn_id TEXT NOT NULL UNIQUE,
 checkpoint_digest TEXT NOT NULL CHECK(length(checkpoint_digest)=64),
 PRIMARY KEY(attempt_id,lease_generation),
 FOREIGN KEY(logical_conversation_id,input_id,attempt_id) REFERENCES turn_attempts(logical_conversation_id,input_id,attempt_id),
 FOREIGN KEY(attempt_id,original_turn_id) REFERENCES execution_turns(attempt_id,turn_id),
 FOREIGN KEY(attempt_id,turn_id) REFERENCES foreground_execution_state(attempt_id,turn_id)
) STRICT;
CREATE TRIGGER immutable_slice BEFORE UPDATE ON foreground_slices
 BEGIN SELECT RAISE(ABORT,'immutable_slice'); END;
CREATE TABLE foreground_approvals(
 attempt_id TEXT NOT NULL REFERENCES turn_attempts,
 turn_id TEXT NOT NULL REFERENCES foreground_execution_state(turn_id),
 tool_call_id TEXT NOT NULL, approval_id TEXT NOT NULL UNIQUE,
 prepared_revision INTEGER NOT NULL, prepared_digest TEXT NOT NULL CHECK(length(prepared_digest)=64),
 phase TEXT NOT NULL CHECK(phase IN ('parked','resumed','dispatched','closed','yielded','unknown')),
 version INTEGER NOT NULL DEFAULT 1,
 reissuable INTEGER NOT NULL CHECK(reissuable IN (0,1) AND (phase<>'yielded' OR reissuable=1)),
 FOREIGN KEY(attempt_id,turn_id) REFERENCES foreground_execution_state(attempt_id,turn_id),
 PRIMARY KEY(attempt_id,turn_id,tool_call_id)
) STRICT;
CREATE UNIQUE INDEX foreground_active_slot ON turn_attempts(logical_conversation_id)
 WHERE attempt_kind='foreground' AND state IN ('preparing','running');

CREATE TABLE historical_session_claims(
 scope TEXT NOT NULL, session_id TEXT NOT NULL, matter_id TEXT NOT NULL,
 epoch INTEGER NOT NULL CHECK(epoch>=0), plan_id TEXT NOT NULL CHECK(length(plan_id)>0),
 anchor_id TEXT NOT NULL CHECK(length(anchor_id)>0),
 source_digest TEXT NOT NULL CHECK(length(source_digest)=64 AND source_digest NOT GLOB '*[^0-9a-f]*'),
 PRIMARY KEY(scope,session_id), UNIQUE(scope,plan_id),
 FOREIGN KEY(scope,session_id,matter_id) REFERENCES matter_session_owners(scope,session_id,matter_id)) STRICT;
CREATE INDEX historical_by_matter ON historical_session_claims(scope,matter_id,session_id);
CREATE TRIGGER historical_claim_immutable BEFORE UPDATE ON historical_session_claims
 BEGIN SELECT RAISE(ABORT,'immutable historical source'); END;
CREATE TRIGGER historical_claim_no_run BEFORE INSERT ON matter_runs
 WHEN EXISTS(SELECT 1 FROM historical_session_claims WHERE scope=NEW.scope AND session_id=NEW.session_id)
 BEGIN SELECT RAISE(ABORT,'historical session is read only'); END;
CREATE TRIGGER historical_claim_no_preparation BEFORE INSERT ON dispatch_preparations
 WHEN EXISTS(SELECT 1 FROM historical_session_claims WHERE scope=NEW.scope AND session_id=NEW.session_id)
 BEGIN SELECT RAISE(ABORT,'historical session is read only'); END;

CREATE TABLE review_leases(
 result_id TEXT NOT NULL REFERENCES matter_results, operation_id TEXT NOT NULL,
 matter_id TEXT NOT NULL REFERENCES matters, review_revision INTEGER NOT NULL,
 verifier_id TEXT NOT NULL UNIQUE, owner TEXT NOT NULL, generation INTEGER NOT NULL,
 request_digest TEXT NOT NULL, lease_until INTEGER NOT NULL,
 state TEXT NOT NULL CHECK(state IN ('leased','unknown','completed')),
 receipt_json TEXT CHECK(json_valid(receipt_json)),
 PRIMARY KEY(result_id,operation_id), CHECK((state='completed')=(receipt_json IS NOT NULL))) STRICT;
CREATE UNIQUE INDEX review_inflight ON review_leases(result_id) WHERE state!='completed';
CREATE INDEX review_expiry ON review_leases(lease_until) WHERE state='leased';

CREATE TABLE bus_quiet_sources(
 workspace_id TEXT NOT NULL, bot_id TEXT NOT NULL, logical_conversation_id TEXT NOT NULL,
 batch_digest TEXT NOT NULL CHECK(length(batch_digest)=64),
 child_id TEXT NOT NULL, private_turn TEXT NOT NULL, turn_digest TEXT NOT NULL CHECK(length(turn_digest)=64),
 public_id TEXT NOT NULL UNIQUE CHECK(public_id<>private_turn AND public_id<>child_id),
 occurred_at INTEGER NOT NULL,
 PRIMARY KEY(logical_conversation_id,batch_digest), UNIQUE(child_id,private_turn),
 FOREIGN KEY(workspace_id,bot_id,logical_conversation_id) REFERENCES logical_conversations(workspace_id,bot_id,logical_conversation_id)
) STRICT;
CREATE INDEX bus_quiet_window ON bus_quiet_sources(logical_conversation_id,occurred_at DESC,public_id);
CREATE TRIGGER immutable_bus_quiet BEFORE UPDATE ON bus_quiet_sources
 BEGIN SELECT RAISE(ABORT,'immutable quiet source'); END;
CREATE TABLE foreground_artifacts(
 workspace_id TEXT NOT NULL,
 logical_conversation_id TEXT NOT NULL REFERENCES logical_conversations,
 generation INTEGER NOT NULL CHECK(generation>=0),
 attempt_id TEXT NOT NULL,
 turn_id TEXT NOT NULL,
 tool_call_id TEXT NOT NULL CHECK(length(tool_call_id)>0),
 artifact_id TEXT PRIMARY KEY,
 content_digest TEXT NOT NULL CHECK(length(content_digest)=64),
 format TEXT NOT NULL CHECK(format IN ('json','utf8')),
 byte_len INTEGER NOT NULL CHECK(byte_len>=0),
 commit_state TEXT NOT NULL CHECK(commit_state IN ('pending','committed','revoked','pending_revoked')),
 UNIQUE(attempt_id,turn_id,tool_call_id),
 FOREIGN KEY(attempt_id,turn_id) REFERENCES foreground_execution_state(attempt_id,turn_id)
) STRICT;
CREATE INDEX foreground_artifact_lookup ON foreground_artifacts(logical_conversation_id,generation,content_digest);

CREATE TABLE secondary_read_approvals(
 workspace_id TEXT NOT NULL, bot_id TEXT NOT NULL, logical_conversation_id TEXT NOT NULL REFERENCES logical_conversations,
 generation INTEGER NOT NULL CHECK(generation>=0), attempt_id TEXT NOT NULL, turn_id TEXT NOT NULL,
 tool_call_id TEXT NOT NULL, dispatch_id TEXT NOT NULL, scope_digest TEXT NOT NULL CHECK(length(scope_digest)=64),
 approval_id TEXT PRIMARY KEY CHECK(length(approval_id)>0), host_owner TEXT NOT NULL,
 writer_generation INTEGER NOT NULL, lease_epoch INTEGER NOT NULL,
 phase TEXT NOT NULL CHECK(phase IN ('open','approved','denied','closed','unknown')),
 FOREIGN KEY(attempt_id,turn_id) REFERENCES foreground_execution_state(attempt_id,turn_id),
 UNIQUE(attempt_id,turn_id,tool_call_id,dispatch_id,scope_digest)
) STRICT;
CREATE UNIQUE INDEX secondary_read_open ON secondary_read_approvals(attempt_id) WHERE phase='open';
CREATE INDEX secondary_read_unresolved ON secondary_read_approvals(workspace_id,attempt_id) WHERE phase!='closed';
CREATE TRIGGER revoke_unconfirmed_read AFTER UPDATE OF state ON turn_attempts
 WHEN NEW.state='effect_unknown' AND EXISTS(SELECT 1 FROM secondary_read_approvals WHERE attempt_id=NEW.attempt_id AND phase!='closed')
 BEGIN
 UPDATE secondary_read_approvals SET phase='unknown' WHERE attempt_id=NEW.attempt_id AND phase!='closed';
 UPDATE foreground_execution_state SET phase='unknown' WHERE attempt_id=NEW.attempt_id AND phase='running';
 END;
CREATE TABLE external_protocol_approvals(
 protocol TEXT NOT NULL CHECK(protocol IN ('acp','codex','claude')),
 workspace_id TEXT NOT NULL, bot_id TEXT NOT NULL, logical_conversation_id TEXT NOT NULL REFERENCES logical_conversations,
 generation INTEGER NOT NULL CHECK(generation>=0), attempt_id TEXT NOT NULL, turn_id TEXT NOT NULL,
 request_digest TEXT NOT NULL CHECK(length(request_digest)=length(protocol)+65 AND substr(request_digest,1,length(protocol)+1)=protocol||':'), binding_digest TEXT NOT NULL CHECK(length(binding_digest)=64), scope_digest TEXT NOT NULL CHECK(length(scope_digest)=64),
 approval_id TEXT PRIMARY KEY CHECK(length(approval_id)>0), host_owner TEXT NOT NULL,
 writer_generation INTEGER NOT NULL, lease_epoch INTEGER NOT NULL,
 phase TEXT NOT NULL CHECK(phase IN ('open','approved','denied','closed','unknown')),
 FOREIGN KEY(attempt_id,turn_id) REFERENCES foreground_execution_state(attempt_id,turn_id),
 UNIQUE(attempt_id,turn_id,request_digest)
) STRICT;
CREATE UNIQUE INDEX external_protocol_open ON external_protocol_approvals(attempt_id) WHERE phase='open';
CREATE INDEX external_protocol_unresolved ON external_protocol_approvals(workspace_id,attempt_id) WHERE phase!='closed';
CREATE TRIGGER revoke_unconfirmed_protocol AFTER UPDATE OF state ON turn_attempts
 WHEN NEW.state='effect_unknown' AND EXISTS(SELECT 1 FROM external_protocol_approvals WHERE attempt_id=NEW.attempt_id AND phase!='closed')
 BEGIN
 UPDATE external_protocol_approvals SET phase='unknown' WHERE attempt_id=NEW.attempt_id AND phase!='closed';
 UPDATE foreground_execution_state SET phase='unknown' WHERE attempt_id=NEW.attempt_id AND phase='running';
 END;
CREATE TRIGGER external_only_park BEFORE INSERT ON foreground_approvals
 WHEN EXISTS(SELECT 1 FROM external_protocol_approvals WHERE attempt_id=NEW.attempt_id OR approval_id=NEW.approval_id)
 BEGIN SELECT RAISE(ABORT,'external approval cannot park'); END;
CREATE TRIGGER external_only_read BEFORE INSERT ON secondary_read_approvals
 WHEN EXISTS(SELECT 1 FROM external_protocol_approvals WHERE attempt_id=NEW.attempt_id OR approval_id=NEW.approval_id)
 BEGIN SELECT RAISE(ABORT,'external approval cannot use secondary read'); END;

CREATE TABLE worker_question_gates(
 gate_id TEXT PRIMARY KEY REFERENCES decision_gates,
 scope TEXT NOT NULL, bot_id TEXT NOT NULL, logical_conversation_id TEXT NOT NULL,
 matter_id TEXT NOT NULL, brief_revision INTEGER NOT NULL, run_id TEXT NOT NULL,
 session_id TEXT NOT NULL, epoch INTEGER NOT NULL, attempt_no INTEGER NOT NULL,
 question_seq INTEGER NOT NULL, writer_generation INTEGER NOT NULL CHECK(writer_generation>0),
 UNIQUE(run_id,epoch,question_seq),
 FOREIGN KEY(scope,bot_id,logical_conversation_id) REFERENCES logical_conversations(workspace_id,bot_id,logical_conversation_id),
 FOREIGN KEY(scope,matter_id,brief_revision,run_id,session_id,epoch,attempt_no)
 REFERENCES matter_runs(scope,matter_id,brief_revision,run_id,session_id,epoch,attempt_no),
 FOREIGN KEY(run_id,epoch,question_seq) REFERENCES worker_mailbox(run_id,epoch,seq)) STRICT;
CREATE TRIGGER freeze_question_gate BEFORE UPDATE ON worker_question_gates
 BEGIN SELECT RAISE(ABORT,'immutable question gate'); END;
