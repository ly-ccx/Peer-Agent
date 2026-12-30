-- Only the old two-write path could claim the next epoch without its
-- mandatory preparation, physical run, plan head, attempt and lease.
SELECT d.delivery_id,d.body_text,d.body_sha256,d.sender_ref,o.operation_id,d.version
FROM worker_deliveries d
JOIN worker_delivery_heads h USING(scope,target_kind,target_id)
JOIN worker_scheduler_slots s USING(scope,target_kind,target_id)
JOIN authorized_run_slots r ON r.run_id=d.run_id AND r.scope=d.scope AND r.matter_id=d.matter_id
JOIN matters m ON m.scope=r.scope AND m.matter_id=r.matter_id AND m.active_run_id=r.run_id
JOIN worker_checkpoints c ON c.run_id=r.run_id
JOIN worker_plan_heads p ON p.run_id=r.run_id AND p.plan_id=c.plan_id
JOIN control_operations o ON o.scope=d.scope AND o.principal=d.sender_ref AND o.subject_id=d.run_id
 AND o.method='project.worker.send' AND o.state='committed' AND o.receipt_json->>'deliveryId'=d.delivery_id
WHERE r.run_id=?1 AND r.state='settled' AND r.ended_at IS NOT NULL
 AND c.resume_json->>'$.runtimeAdmission.epoch'=r.epoch
 AND c.resume_json->>'$.runtimeAdmission.generation'=c.resume_json->>'executionGeneration'
 AND c.resume_json->>'$.runtimeAdmission.identity.attemptId'=c.resume_json->>'initialAttemptId'
 AND c.resume_json->>'parentConversationId'=m.logical_conversation_id
 AND c.resume_json->>'workerConversationId'=r.session_id
 AND d.target_kind='matter_run' AND d.target_id=r.session_id AND d.sender_kind='parent_bot'
 AND d.sender_ref='bot:'||m.scope||':'||m.logical_conversation_id
 AND d.intent='followup' AND d.delivery_status='claimed' AND d.delivery_mode='resumed_in_place'
 AND d.claim_owner LIKE 'supervisor:%' AND d.claim_lease_until<=?2
 AND d.version=1 AND d.updated_at=d.created_at AND d.attachments_json='[]'
 AND d.interrupt_requested=0 AND d.ack_unknown_risk=0
 AND d.acked_turn_id IS NULL AND d.coalesced_into_id IS NULL AND d.linked_event_id IS NULL
 AND d.target_epoch=r.epoch+1 AND h.current_epoch=d.target_epoch
 AND h.run_id=r.run_id AND h.session_id=r.session_id AND h.matter_id=r.matter_id
 AND h.state='running' AND h.next_seq=d.seq+1 AND h.active_turn_id IS NULL
 AND h.pending_approval=0 AND h.superseded_by_run_id IS NULL
 AND s.slot_phase='streaming_or_tools' AND s.drain_policy='auto' AND s.active_turn_id IS NULL
 AND s.has_visible_text=0 AND s.owner_epoch IS NULL
 AND o.receipt_json->>'ok'=1 AND o.receipt_json->>'operationId'=o.operation_id
 AND o.receipt_json->>'outcome'='resumed_in_place' AND o.receipt_json->>'targetKind'=d.target_kind
 AND o.receipt_json->>'targetId'=d.target_id AND o.receipt_json->>'targetEpoch'=d.target_epoch
 AND o.receipt_json->>'queueSeq'=d.seq AND o.receipt_json->>'nativeSessionId'=r.session_id
 AND EXISTS(SELECT 1 FROM matter_run_leases l WHERE l.run_id=r.run_id AND l.follow_up_epoch=r.epoch AND l.state='released')
 AND NOT EXISTS(SELECT 1 FROM worker_epoch_results x WHERE x.scope=r.scope AND x.session_id=r.session_id AND x.target_epoch>r.epoch)
 AND NOT EXISTS(SELECT 1 FROM worker_fences f WHERE f.scope=r.scope AND f.session_id=r.session_id AND f.follow_up_epoch>r.epoch)
 AND NOT EXISTS(SELECT 1 FROM dispatch_preparations a WHERE a.scope=r.scope AND a.session_id=r.session_id AND a.epoch>r.epoch)
 AND NOT EXISTS(SELECT 1 FROM matter_runs n WHERE n.scope=r.scope AND n.session_id=r.session_id AND n.epoch>r.epoch)
 AND NOT EXISTS(SELECT 1 FROM worker_deliveries n WHERE n.scope=d.scope AND n.target_id=d.target_id
   AND n.target_kind=d.target_kind AND n.delivery_id<>d.delivery_id AND (n.target_epoch>=d.target_epoch OR n.delivery_status IN ('claimed','queued')))
