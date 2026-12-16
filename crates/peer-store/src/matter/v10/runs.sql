-- Freeze legacy identities and evidence without manufacturing terminal results.
INSERT INTO legacy_map
 SELECT scope,'run',json_array(session_id,follow_up_epoch),sha256(json_array(scope,session_id,follow_up_epoch,coalesce(document->>'attemptNo',1))),
 sha256(document),document,'mapped' FROM legacy.matter_runs;
INSERT INTO matter_runs(run_id,scope,matter_id,brief_revision,session_id,epoch,attempt_no,execution_mode,isolation,
 delivery_contract,contract_json,contract_digest,state,started_at,ended_at)
 SELECT l.new_id,r.scope,r.matter_id,coalesce(r.document->>'briefRevision',m.brief_revision),r.session_id,r.follow_up_epoch,coalesce(r.document->>'attemptNo',1),
 CASE r.execution_mode WHEN 'write' THEN 'write' ELSE 'read_only' END,
 CASE r.git_isolation WHEN 'worktree' THEN 'worktree' ELSE 'none' END,
 CASE
   WHEN c.contract->>'deliveryContract' IN ('research_report','conditional_fix','code_patch')
     THEN c.contract->>'deliveryContract'
   WHEN r.execution_mode!='write' THEN 'research_report'
   WHEN m.brief_json->>'deliveryContract' IN ('research_report','conditional_fix','code_patch')
     THEN m.delivery_contract
   ELSE 'code_patch' END,coalesce(c.contract,'{}'),coalesce(c.digest,sha256('{}')),
 CASE WHEN c.contract IS NULL THEN 'effect_unknown' WHEN r.ended_at IS NOT NULL THEN 'settled'
 WHEN r.state IN ('reserved','running','waiting','stopping') THEN r.state ELSE 'effect_unknown' END,
 round(unixepoch(r.started_at,'subsec')*1000),round(unixepoch(r.ended_at,'subsec')*1000)
 FROM legacy.matter_runs r JOIN matters m USING(matter_id)
 JOIN legacy_map l ON l.workspace_id=r.scope AND l.kind='run' AND l.old_key=json_array(r.session_id,r.follow_up_epoch)
 LEFT JOIN legacy.matter_contracts c ON c.scope=r.scope AND c.run_id=coalesce(r.document->>'runId',r.session_id);
INSERT INTO legacy_map SELECT scope,'contract',run_id,NULL,digest,json_object('contract',contract),
 CASE WHEN EXISTS(SELECT 1 FROM matter_runs r WHERE r.scope=c.scope AND r.contract_digest=c.digest)
 THEN 'archive' ELSE 'unknown' END FROM legacy.matter_contracts c;
INSERT INTO run_resources(run_id,worktree_cleanup_state,resource_json)
 SELECT new_id,'unknown',proof_json FROM legacy_map WHERE kind='run';
UPDATE matters AS m SET active_run_id=(SELECT r.run_id FROM matter_runs r WHERE r.matter_id=m.matter_id
 AND r.session_id=m.brief_json->>'activeRunId' ORDER BY r.epoch DESC LIMIT 1);
UPDATE legacy_map SET disposition='unknown' WHERE kind='matter' AND new_id IN
 (SELECT matter_id FROM matters WHERE brief_json->>'activeRunId' IS NOT NULL AND active_run_id IS NULL);
WITH retries AS (
 SELECT e.matter_id,e.seq,e.payload_json->>'$.retryBaseline.code' AS code
 FROM matter_events e WHERE (e.kind='handoff_run' OR (e.kind='revision_request' AND e.author_role='parent_bot'))
 AND coalesce(e.payload_json->>'staleRunReply',0)!=1
 AND NOT EXISTS(SELECT 1 FROM matter_events o WHERE o.matter_id=e.matter_id AND o.seq>e.seq AND o.author_role='owner')
 AND NOT EXISTS(SELECT 1 FROM matter_activities a WHERE a.matter_id=e.matter_id AND a.actor_kind='user'
 AND a.seq>e.payload_json->>'$.retryBaseline.activitySeq')
), history AS (
 SELECT *,lead(code) OVER(PARTITION BY matter_id ORDER BY seq) AS next_code FROM retries
)
UPDATE matters AS m SET retry_total=(SELECT count(*) FROM history WHERE matter_id=m.matter_id),
 retry_idle=(SELECT count(*) FROM history WHERE matter_id=m.matter_id AND seq>coalesce(
 (SELECT max(seq) FROM history WHERE matter_id=m.matter_id AND next_code IS NOT NULL AND code IS NOT next_code),0));

-- Old dispatch rows are intent, never proof that starting or stopping is safe.
INSERT INTO control_operations(scope,principal,operation_id,method,fingerprint,state,subject_id,receipt_json,updated_at_ms)
 SELECT m.scope,'legacy-migration','legacy-control-'||o.id,o.kind,
 sha256(json_array(o.kind,o.matter_id,o.activity_id,o.payload_json)),
 CASE WHEN o.state='pending' THEN 'pending' ELSE 'unknown' END,
 m.matter_id,NULL,m.changed_at
 FROM legacy.matter_outbox o JOIN matters m USING(matter_id)
 WHERE o.kind IN ('dispatch_run','stop_run') AND o.state!='settled';
INSERT INTO memory_delivery_candidates
 SELECT o.activity_id,o.matter_id,o.payload_json,
 CASE WHEN o.state IN ('pending','settled') THEN o.state ELSE 'unknown' END
 FROM legacy.matter_outbox o JOIN matters m USING(matter_id) WHERE o.kind='memory_delivery_candidate';
