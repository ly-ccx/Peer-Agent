-- Only proven bindings can own a logical conversation.
INSERT INTO workspace_writer(workspace_id,generation,owner,lease_until,mode)
 SELECT DISTINCT workspace,1,'migration',0,'paused' FROM bindings;
INSERT INTO logical_conversations(logical_conversation_id,workspace_id,bot_id)
 SELECT DISTINCT l,workspace,bot FROM bindings JOIN registered_ids USING(workspace,bot);

INSERT INTO matters(matter_id,scope,owner_bot_id,logical_conversation_id,number,brief_revision,brief_json,status,delivery_contract,
 revision,changed_at,created_at,activity_seq,waiting_json,delivery_json,cancel_json)
 SELECT m.matter_id,m.scope,l.bot_id,l.logical_conversation_id,m.number,m.brief_revision,m.document,m.status,
 CASE
   WHEN m.document->>'deliveryContract' IN ('research_report','conditional_fix','code_patch')
     THEN m.document->>'deliveryContract'
   WHEN (m.document->>'executionMode' IN ('read_only_review','read_only_research')
         OR EXISTS(SELECT 1 FROM legacy.matter_runs r WHERE r.matter_id=m.matter_id))
     AND coalesce(m.document->>'executionMode','')!='write'
     AND NOT EXISTS(SELECT 1 FROM legacy.matter_runs r WHERE r.matter_id=m.matter_id AND r.execution_mode='write')
     THEN 'research_report'
   ELSE 'code_patch' END,m.revision,
 round(unixepoch(m.last_effective_change_at,'subsec')*1000),round(unixepoch(m.created_at,'subsec')*1000),
 m.activity_seq,json_extract(document,'$.waiting'),json_extract(document,'$.delivery'),
 json_object('reason',cancel_reason,'settling',cancel_settling)
 FROM legacy.matters m JOIN bindings b USING(matter_id) JOIN logical_conversations l ON l.workspace_id=b.workspace AND l.bot_id=b.bot;
INSERT INTO matter_view_meta(matter_id,title) SELECT matter_id,title FROM legacy.matters;
INSERT INTO legacy_map SELECT scope,'matter',matter_id,matter_id,sha256(document),document,'mapped' FROM legacy.matters;
INSERT INTO legacy_map SELECT m.scope,
 CASE WHEN o.kind IN ('wake','wake_matter_thread') THEN 'wake'
      WHEN o.kind IN ('dispatch_run','stop_run') THEN 'control'
      WHEN o.kind='memory_delivery_candidate' THEN 'memory'
      ELSE 'receipt' END,cast(o.id AS TEXT),
 CASE WHEN o.kind IN ('dispatch_run','stop_run') THEN 'legacy-control-'||o.id
      WHEN o.kind='memory_delivery_candidate' THEN o.activity_id END,sha256(o.payload_json),
 json_object('matter',o.matter_id,'activity',o.activity_id,'kind',o.kind,'state',o.state,'payload',json(o.payload_json)),
 CASE WHEN o.state='settled' OR (o.kind='wake_matter_thread' AND
      (m.status IN ('delivered','cancelled') OR o.payload_json->>'$.wakeRetry.exhausted'=1
      OR o.payload_json->>'$.wakeRetry.status'='exhausted')) THEN 'archive'
      WHEN o.kind='memory_delivery_candidate' AND o.state='pending' THEN 'mapped'
      ELSE 'unknown' END
 FROM legacy.matter_outbox o JOIN matters m USING(matter_id);
INSERT INTO legacy_map SELECT scope,'repair',turn_id,NULL,sha256(turn_id),'{}','unknown' FROM legacy.matter_reply_repairs;
