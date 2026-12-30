-- A delivery head never grants a run slot. Read the exact authorized
-- physical predecessor and frozen worker contract again under the writer.
SELECT a.brief_revision, a.contract_json, a.contract_digest, c.resume_json, x.resource_json,
       l.logical_conversation_id,c.progress_json->>'workerTurnLimit',r.finalization_status
FROM authorized_run_slots a
JOIN matters m USING(scope,matter_id,brief_revision)
JOIN logical_conversations l ON l.workspace_id=m.scope AND l.bot_id=m.owner_bot_id
 AND l.logical_conversation_id=m.logical_conversation_id
JOIN worker_checkpoints c USING(run_id)
JOIN worker_plan_heads h USING(plan_id,run_id)
JOIN run_resources x USING(run_id)
JOIN matter_results r ON r.workspace_id=m.scope AND r.matter_id=m.matter_id
 AND r.brief_revision=m.brief_revision AND r.run_id=a.run_id AND r.session_id=a.session_id
 AND r.epoch=a.epoch AND r.attempt_no=a.attempt_no
JOIN dispatch_preparations p ON p.scope=m.scope AND p.matter_id=m.matter_id
 AND p.brief_revision=m.brief_revision AND p.run_id=a.run_id AND p.session_id=a.session_id
 AND p.epoch=a.epoch AND p.attempt_no=a.attempt_no AND p.state='committed'
WHERE a.scope=?1 AND a.matter_id=?2 AND a.session_id=?3 AND a.run_id=?4 AND a.epoch=?5
 AND h.plan_id=?6 AND c.version=?7 AND m.active_run_id=a.run_id
 AND a.state='settled' AND a.ended_at IS NOT NULL AND r.execution_outcome!='unknown'
 AND r.verification_status NOT IN ('pending','unknown') AND length(r.evidence_digest)>0
 AND c.resume_json->>'parentConversationId'=l.logical_conversation_id
 AND length(trim(c.resume_json->>'workerConversationId'))>0
 AND c.resume_json->>'$.runtimeAdmission.generation'=c.resume_json->>'executionGeneration'
 AND c.resume_json->>'$.runtimeAdmission.epoch'=a.epoch
 AND c.resume_json->>'$.runtimeAdmission.identity.runId'=c.plan_id
 AND c.resume_json->>'$.runtimeAdmission.identity.runRuntimeKind'=c.resume_json->>'$.workerRuntimeSelection.binding.kind'
 AND c.resume_json->>'$.runtimeAdmission.identity.instanceConfigFingerprint'=c.resume_json->>'$.workerRuntimeSelection.fingerprint' AND c.progress_json->>'supersededBy' IS NULL
 AND x.worktree_cleanup_state=CASE WHEN a.isolation='worktree' THEN 'live' ELSE 'none' END
 AND m.status NOT IN ('cancelled','delivered') AND m.waiting_json IS NULL
 AND coalesce(m.cancel_json->>'settling',0)=0
 AND NOT EXISTS(SELECT 1 FROM matter_run_leases v WHERE v.matter_id=m.matter_id AND v.state='active')
 AND NOT EXISTS(SELECT 1 FROM review_leases v WHERE v.matter_id=m.matter_id AND v.state IN ('active','leased','unknown'))
 AND NOT EXISTS(SELECT 1 FROM decision_gates v WHERE v.matter_id=m.matter_id AND v.status='open')
 AND NOT EXISTS(SELECT 1 FROM matter_runs v WHERE v.scope=m.scope AND v.matter_id=m.matter_id
     AND (v.state!='settled' OR (v.session_id=a.session_id AND v.epoch>a.epoch)))
 AND NOT EXISTS(SELECT 1 FROM dispatch_preparations v WHERE v.scope=m.scope AND v.matter_id=m.matter_id
     AND (v.state='unknown' OR (v.session_id=a.session_id AND v.epoch>a.epoch)))
