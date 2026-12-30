-- A terminal failed reporting turn can explain an expired unknown mail.
-- This excludes any report still in flight, superseded or already published.
SELECT t.payload_json,t.payload_digest,b.seq
FROM worker_mailbox b
JOIN matter_results x ON x.run_id=b.run_id AND x.matter_id=b.matter_id AND x.epoch=b.epoch
JOIN matters m ON m.matter_id=b.matter_id AND m.scope=x.workspace_id
JOIN timeline_outbox t ON t.target_logical_conversation_id=m.logical_conversation_id
 AND t.entity_kind='input' AND t.purpose='input'
 AND t.payload_json->>'surface'='autonomous_wake'
 AND t.payload_json->>'sourceMailboxRunId'=b.run_id
 AND t.payload_json->>'sourceMailboxEpoch'=b.epoch
 AND t.payload_json->>'sourceMailboxSeq'=b.seq
JOIN turn_attempts a ON a.input_ref=t.deterministic_message_id
 AND a.logical_conversation_id=t.target_logical_conversation_id
WHERE b.run_id=?1 AND b.kind='settled' AND b.state='unknown' AND b.ack_at IS NULL
 AND b.lease_generation>0 AND (b.lease_until IS NULL OR b.lease_until<=?2)
 AND b.payload_json->>'result'=x.result_id
 AND x.finalization_status IN ('running','unknown','failed') AND x.finalization_reply_message_id IS NULL
 AND x.timeline_delivery_status='none' AND x.timeline_message_id IS NULL
 AND t.payload_json->>'sourceMatterId'=b.matter_id AND t.payload_json->>'sourceRunId'=b.run_id
 AND t.payload_json->>'sourceLeaseGeneration'=b.lease_generation
 AND t.payload_json->>'sourceResultId'=x.result_id AND t.payload_json->>'sourceResultVersion'=x.version
 AND t.payload_json->>'sourceEvidenceDigest'=x.evidence_digest
 AND t.payload_json->>'input'=a.input_id AND t.state='acked'
 AND a.attempt_kind='foreground' AND a.state='failed'
 AND a.superseded_by_attempt_id IS NULL AND a.timeline_message_id IS NULL
 AND a.lease_owner IS NULL AND a.lease_until IS NULL
 AND NOT EXISTS(SELECT 1 FROM turn_attempts other
     WHERE other.logical_conversation_id=a.logical_conversation_id
       AND (other.input_ref=a.input_ref OR other.input_id=a.input_id OR other.parent_attempt_id=a.attempt_id)
       AND other.attempt_id<>a.attempt_id)
 AND NOT EXISTS(SELECT 1 FROM effect_proofs WHERE attempt_id=a.attempt_id AND confirmed=0)
 AND NOT EXISTS(SELECT 1 FROM foreground_approvals WHERE attempt_id=a.attempt_id AND phase IN ('open','approved','unknown'))
 AND NOT EXISTS(SELECT 1 FROM external_protocol_approvals WHERE attempt_id=a.attempt_id AND phase IN ('open','approved','unknown'))
 AND NOT EXISTS(SELECT 1 FROM timeline_outbox other WHERE other.target_logical_conversation_id=t.target_logical_conversation_id
     AND other.payload_json->>'sourceMailboxRunId'=b.run_id AND other.payload_json->>'sourceMailboxEpoch'=b.epoch
     AND other.payload_json->>'sourceMailboxSeq'=b.seq AND other.deterministic_message_id<>t.deterministic_message_id)
