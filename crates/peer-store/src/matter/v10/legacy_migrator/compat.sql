-- Read-only wire projection. Revision, status, and owner come from the
-- current normalized row, even when an older brief contains those fields.
CREATE TEMP TABLE IF NOT EXISTS caller(bot TEXT);
CREATE TEMP VIEW IF NOT EXISTS matter_documents AS
SELECT m.*,coalesce(m.cancel_json->>'settling',0) AS cancel_settling,coalesce(m.brief_json->>'needsYou',0) AS needs_you,
       strftime('%Y-%m-%dT%H:%M:%fZ',m.changed_at/1000.0,'unixepoch') AS last_effective_change_at,
       coalesce(m.delivery_json->>'deliveredAt', strftime('%Y-%m-%dT%H:%M:%fZ',m.changed_at/1000.0,'unixepoch')) AS delivered_at,
       m.waiting_json->>'$.source.kind' AS wake_source_kind,m.waiting_json->>'$.source.ref' AS wake_source_ref,
       json_set(m.brief_json,'$.matterId',m.matter_id,'$.workspaceId',m.scope,'$.number',m.number,
         '$.title',coalesce(v.title,m.brief_json->>'title'),'$.status',m.status,'$.revision',m.revision,
         '$.briefRevision',m.brief_revision,'$.deliveryContract',m.delivery_contract,
         '$.activeRunId',m.active_run_id,'$.waiting',json(m.waiting_json),'$.delivery',json(m.delivery_json),
         '$.updatedAt',strftime('%Y-%m-%dT%H:%M:%fZ',m.changed_at/1000.0,'unixepoch'),
         '$.lastEffectiveChangeAt',strftime('%Y-%m-%dT%H:%M:%fZ',m.changed_at/1000.0,'unixepoch')) AS document
 FROM main.matters m LEFT JOIN main.matter_view_meta v USING(matter_id)
 WHERE NOT EXISTS(SELECT 1 FROM caller) OR m.owner_bot_id=(SELECT bot FROM caller);
CREATE TEMP VIEW IF NOT EXISTS run_documents AS
SELECT r.*,r.rowid AS rowid,r.epoch AS follow_up_epoch,
 json_set(CASE WHEN x.worktree_cleanup_state='cleaned'
      THEN json_set(x.resource_json,'$.deliveryBinding.worktreeCleanup',json(x.resource_json->'worktreeLifecycle'->'worktreeCleanup'))
      ELSE coalesce(x.resource_json,'{}') END,'$.matterId',r.matter_id,'$.sessionId',r.session_id,
   '$.runId',r.run_id,'$.followUpEpoch',r.epoch,'$.attemptNo',r.attempt_no,'$.briefRevision',r.brief_revision,
   '$.executionMode',CASE WHEN r.execution_mode='write' THEN 'write'
     WHEN r.contract_json->>'kind'='review' OR r.contract_json->>'executionMode'='read_only_review' THEN 'read_only_review' ELSE 'read_only_research' END,
   '$.isolation',r.isolation,'$.deliveryContract',r.delivery_contract,
   '$.state',CASE r.state WHEN 'reserved' THEN 'queued' WHEN 'effect_unknown' THEN 'unknown'
       ELSE r.state END,
   '$.supersedesSessionId',coalesce(c.resume_json->>'supersedes',x.resource_json->>'supersedesSessionId'),
   '$.workerEvents',json(coalesce(c.progress_json->'workerEvents','[]')),
   '$.liveIsolationLost',json(CASE WHEN x.worktree_cleanup_state='cleaned' THEN 'true' ELSE 'false' END),
   '$.engine',coalesce(c.resume_json->>'$.workerRuntimeSelection.manifestId',x.resource_json->>'engine'),
   '$.model',coalesce(c.resume_json->>'$.workerRuntimeSelection.binding.model',x.resource_json->>'model'),
   '$.effort',coalesce(c.resume_json->>'$.workerRuntimeSelection.binding.effort',x.resource_json->>'effort'),
   '$.workerTitle',coalesce(nullif(trim(x.resource_json->>'workerTitle'),''),nullif(trim(c.resume_json->>'workerTitle'),''),nullif(trim(x.resource_json->>'title'),'')),
   '$.rawInstruction',coalesce(nullif(trim(c.resume_json->>'instruction'),''),nullif(trim(x.resource_json->>'instruction'),'')),
   '$.startedAt',CASE WHEN r.started_at>0 THEN strftime('%Y-%m-%dT%H:%M:%fZ',r.started_at/1000.0,'unixepoch') END,
   '$.endedAt',CASE WHEN r.ended_at>0 THEN strftime('%Y-%m-%dT%H:%M:%fZ',r.ended_at/1000.0,'unixepoch') END,
   '$.acceptance',json((SELECT receipt_json FROM control_operations WHERE scope=r.scope AND principal='worker-accept'
       AND operation_id=t.result_id AND subject_id=r.run_id AND state='committed')),
   '$.workerConversationId',c.resume_json->>'workerConversationId','$.planId',coalesce(c.plan_id,x.resource_json->>'planId'),'$.resultId',t.result_id,'$.resultRevision',t.result_id,'$.resultVersion',t.version,
   '$.resultAt',strftime('%Y-%m-%dT%H:%M:%fZ',t.ended_at/1000.0,'unixepoch'),
   '$.failureCode',CASE WHEN r.state='settled' THEN (SELECT c.receipt_json->>'$[1].failure_code'
      FROM control_operations c WHERE c.scope=r.scope AND c.principal='worker-terminal' AND c.method='termination'
      AND c.subject_id=r.matter_id AND c.state='committed' AND c.receipt_json->>'$[0].run'=r.run_id
      AND c.receipt_json->>'$[0].version'=r.version-1) END,
   '$.failureReasonCode',CASE WHEN r.state='settled' THEN (SELECT c.receipt_json->>'$[1].checkout_failure'
      FROM control_operations c WHERE c.scope=r.scope AND c.principal='worker-terminal' AND c.method='termination'
      AND c.subject_id=r.matter_id AND c.state='committed' AND c.receipt_json->>'$[0].run'=r.run_id
      AND c.receipt_json->>'$[0].version'=r.version-1) END,
   '$.failureStage',CASE WHEN r.state='effect_unknown' THEN 'outcome_unknown' WHEN r.state='settled' THEN (SELECT CASE WHEN c.receipt_json->>'$[1].checkout_failure' IS NOT NULL THEN 'preflight' END
      FROM control_operations c WHERE c.scope=r.scope AND c.principal='worker-terminal' AND c.method='termination'
      AND c.subject_id=r.matter_id AND c.state='committed' AND c.receipt_json->>'$[0].run'=r.run_id
      AND c.receipt_json->>'$[0].version'=r.version-1) END,
   '$.hostStatus',CASE WHEN t.execution_outcome='completed' AND t.verification_status IN ('blocked','rejected','infra_unavailable') THEN 'verification_failed'
     WHEN t.execution_outcome='completed' THEN 'result_ready' WHEN t.execution_outcome IS NOT NULL THEN t.execution_outcome
     WHEN r.state='settled' AND EXISTS(SELECT 1 FROM legacy_map l WHERE l.kind='run' AND l.workspace_id=r.scope AND l.new_id=r.run_id AND l.disposition='archive')
       THEN (SELECT l.proof_json->>'terminal_status' FROM legacy_map l WHERE l.kind='worktree_resource' AND l.workspace_id=r.scope AND l.old_key=r.run_id)
     WHEN r.state='settled' AND EXISTS(SELECT 1 FROM worker_fences f WHERE f.scope=r.scope AND f.run_id=r.run_id AND f.session_id=r.session_id AND f.follow_up_epoch=r.epoch AND f.fenced=0 AND f.proof_ref LIKE 'worker-stop:%') THEN 'cancelled'
     WHEN r.state='settled' AND r.started_at IS NULL THEN
        (SELECT CASE WHEN c.receipt_json->>'$[1].kind'='LaunchFailed' THEN 'failed' ELSE 'cancelled' END FROM control_operations c
         WHERE c.scope=r.scope AND c.principal='worker-terminal' AND c.subject_id=r.matter_id AND c.state='committed' AND c.receipt_json->>'$[0].run'=r.run_id)
     WHEN r.state='running' AND (SELECT e.kind FROM matter_events e WHERE e.matter_id=r.matter_id
       AND e.run_id=r.run_id AND e.kind IN ('submission','revision_request','run_started')
       AND coalesce(e.payload_json->>'late',0)=0 ORDER BY e.seq DESC LIMIT 1)='submission' THEN 'result_ready'
     WHEN r.state='running' AND c.progress_json->>'phase'='verifying' THEN 'verifying'
     WHEN r.state='waiting' AND m.waiting_json->>'run'=r.run_id THEN 'waiting_agent'
     WHEN r.state='effect_unknown' THEN 'awaiting_outcome' ELSE coalesce(x.resource_json->>'hostStatus',r.state) END,
   '$.replyMessageId',CASE WHEN t.timeline_delivery_status='acked' AND EXISTS(SELECT 1 FROM message_index i WHERE i.message_id=t.finalization_reply_message_id) THEN t.finalization_reply_message_id END,
   '$.finalizationStartedAt',CASE WHEN t.finalization_status='running' THEN
       (SELECT a.created_at FROM matter_activities a JOIN worker_mailbox b ON b.run_id=r.run_id AND b.epoch=r.epoch AND b.kind='settled'
       WHERE a.matter_id=r.matter_id AND b.state='leased' AND a.projection_kind IN ('claim_task_turn','claim_finalization')
       AND a.payload_json->>'runId'=r.run_id AND a.payload_json->>'epoch'=r.epoch AND a.payload_json->>'leaseGeneration'=b.lease_generation
       ORDER BY a.seq DESC LIMIT 1) END,
   '$.finalizationSummary',t.finalization_summary,'$.finalizationFailure',json(t.finalization_error_json),
   '$.executionOutcome',t.execution_outcome,'$.verificationStatus',t.verification_status,
   '$.finalizationStatus',t.finalization_status,'$.timelineDeliveryStatus',t.timeline_delivery_status) AS document
 FROM main.matter_runs r JOIN matter_documents m USING(matter_id)
 LEFT JOIN main.run_resources x USING(run_id) LEFT JOIN main.matter_results t USING(run_id) LEFT JOIN main.worker_checkpoints c USING(run_id);
CREATE TEMP VIEW IF NOT EXISTS execution_intents AS
 SELECT c.rowid AS id,c.scope,c.subject_id AS matter_id,c.operation_id AS activity_id,
 c.method AS kind,CASE c.state WHEN 'committed' THEN 'settled' ELSE c.state END AS state,
 x.request_json AS payload_json FROM control_operations c
 JOIN execution_requests x USING(scope,principal,operation_id)
 JOIN matter_documents m ON m.scope=c.scope AND m.matter_id=c.subject_id;

CREATE TEMP VIEW IF NOT EXISTS legacy_run_reads AS
 SELECT scope,matter_id,state,session_id,follow_up_epoch,rowid,document FROM run_documents
 UNION ALL
 SELECT p.scope,p.matter_id,CASE p.state WHEN 'cancelled' THEN 'settled' ELSE 'blocked' END,p.session_id,p.epoch,p.rowid,
 json_object('matterId',p.matter_id,'sessionId',p.session_id,'workspaceId',p.scope,'followUpEpoch',p.epoch,
   'planId',p.plan_id,'briefRevision',p.brief_revision,'preparationAttempt',p.attempt_no,
   'executionMode',p.selection_json->>'executionMode','role','worker','hostStatus',p.state,'phase',p.state,
   'state',CASE p.state WHEN 'cancelled' THEN 'settled' ELSE 'blocked' END,
   'failureCode',CASE WHEN p.state='blocked' THEN p.diagnostic_json->>'reasonCode' END,
   'blockReason',CASE WHEN p.state='blocked' THEN p.diagnostic_json->>'reasonCode' END,
   'deliveryBinding',json_object('requestedIsolation',p.selection_json->>'requestedIsolation','isolationDiagnostic',json(p.diagnostic_json)))
 FROM dispatch_preparations p JOIN matter_documents m USING(scope,matter_id)
 WHERE p.state IN ('blocked','cancelled');
