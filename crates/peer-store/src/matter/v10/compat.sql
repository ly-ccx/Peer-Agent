-- Read-only wire projection. Revision, status, and owner come from the
-- current normalized row, even when an older brief contains those fields.
CREATE TEMP TABLE IF NOT EXISTS caller(bot TEXT);
CREATE TEMP VIEW IF NOT EXISTS matter_documents AS
SELECT m.*,coalesce(m.cancel_json->>'settling',0) AS cancel_settling,coalesce(m.brief_json->>'needsYou',0) AS needs_you,
       strftime('%Y-%m-%dT%H:%M:%fZ',m.changed_at/1000.0,'unixepoch') AS last_effective_change_at,
       m.delivery_json->>'deliveredAt' AS delivered_at,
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
 json_set(coalesce(x.resource_json,'{}'),'$.matterId',r.matter_id,'$.sessionId',r.session_id,
   '$.runId',r.run_id,'$.followUpEpoch',r.epoch,'$.attemptNo',r.attempt_no,'$.briefRevision',r.brief_revision,
   '$.executionMode',CASE WHEN r.execution_mode='write' THEN 'write'
     WHEN r.contract_json->>'executionMode'='read_only_review' THEN 'read_only_review' ELSE 'read_only_research' END,
   '$.isolation',r.isolation,'$.deliveryContract',r.delivery_contract,
   '$.state',CASE r.state WHEN 'reserved' THEN 'queued' WHEN 'effect_unknown' THEN 'unknown'
       WHEN 'settled' THEN coalesce(t.execution_outcome,'unknown') ELSE r.state END,
   '$.startedAt',strftime('%Y-%m-%dT%H:%M:%fZ',r.started_at/1000.0,'unixepoch'),
   '$.endedAt',strftime('%Y-%m-%dT%H:%M:%fZ',r.ended_at/1000.0,'unixepoch'),
   '$.executionOutcome',t.execution_outcome,'$.verificationStatus',t.verification_status,
   '$.finalizationStatus',t.finalization_status,'$.timelineDeliveryStatus',t.timeline_delivery_status) AS document
 FROM main.matter_runs r JOIN matter_documents m USING(matter_id)
 LEFT JOIN main.run_resources x USING(run_id) LEFT JOIN main.matter_results t USING(run_id);
