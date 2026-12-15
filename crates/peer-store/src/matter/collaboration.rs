//! Matter collaboration events, artifact pointers, and run leases (schema v3).

use super::{MatterRead, MatterStore, MatterStoreError, MatterStoreResult, MatterWrite};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

const EVENT_KINDS: &[&str] = &[
    "run_started",
    "progress",
    "question",
    "reply",
    "needs_you",
    "owner_reply",
    "submission",
    "revision_request",
    "handoff_run",
    "resolution",
];
const AUTHOR_ROLES: &[&str] = &["parent_bot", "worker", "owner", "host"];
const WAKE_RETRY_DELAYS_MS: [i64; 2] = [15_000, 60_000];

// Event sequence is authoritative for recorded starts. Initial Run facts
// cover older dispatches without a collaboration start event.
const RUN_EVENT_SUPERSEDED: &str = "
    e.run_id IS NOT NULL AND (
        EXISTS (
            SELECT 1 FROM matter_events s
            WHERE s.matter_id=e.matter_id AND s.seq>e.seq
              AND s.kind IN ('handoff_run','run_started') AND s.run_id<>e.run_id
        ) OR EXISTS (
            SELECT 1 FROM matter_runs s
            WHERE s.matter_id=e.matter_id AND s.session_id<>e.run_id
              AND COALESCE(json_extract(s.document,'$.runId'),s.session_id)<>e.run_id
              AND (s.supersedes_session_id=e.run_id OR (
                    s.follow_up_epoch=0 AND julianday(s.started_at)>julianday(e.created_at)
                    AND NOT EXISTS (
                        SELECT 1 FROM matter_events start
                        WHERE start.matter_id=e.matter_id
                          AND start.kind IN ('handoff_run','run_started')
                          AND start.run_id IN (s.session_id,json_extract(s.document,'$.runId'))
                    )
              ))
        )
    )";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatterEventDraft {
    pub event_id: String,
    pub kind: String,
    pub author_role: String,
    pub author_id: String,
    pub run_id: Option<String>,
    pub reply_to_event_id: Option<String>,
    pub blocking: bool,
    pub body: String,
    pub payload_json: String,
    pub artifact_path: Option<String>,
    pub artifact_sha256: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatterEventRow {
    pub matter_id: String,
    pub seq: i64,
    pub event_id: String,
    pub kind: String,
    pub author_role: String,
    pub author_id: String,
    pub run_id: Option<String>,
    pub reply_to_event_id: Option<String>,
    pub blocking: bool,
    pub body: String,
    pub payload_json: String,
    pub artifact_path: Option<String>,
    pub artifact_sha256: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatterArtifactRecord {
    pub matter_id: String,
    pub kind: String,
    pub run_id: String,
    pub version: i64,
    pub relative_path: String,
    pub sha256: String,
    pub bytes: i64,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatterRunLease {
    pub run_id: String,
    pub matter_id: String,
    pub fencing_token: i64,
    pub follow_up_epoch: u64,
    pub heartbeat_at_ms: i64,
    pub ttl_ms: i64,
    pub state: String,
}

impl MatterWrite<'_> {
    pub fn register_matter_artifact(
        &self,
        record: MatterArtifactRecord,
    ) -> MatterStoreResult<MatterArtifactRecord> {
        validate_artifact(&record)?;
        require_matter(&self.read, &record.matter_id)?;
        self.read.db.execute(
            "INSERT INTO matter_artifacts (
                    matter_id, kind, run_id, version, relative_path, sha256, bytes, created_at
                 ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
                 ON CONFLICT(matter_id, kind, run_id, version) DO UPDATE SET
                    relative_path=excluded.relative_path,
                    sha256=excluded.sha256,
                    bytes=excluded.bytes,
                    created_at=excluded.created_at",
            params![
                record.matter_id,
                record.kind,
                record.run_id,
                record.version,
                record.relative_path,
                record.sha256,
                record.bytes,
                record.created_at,
            ],
        )?;
        Ok(record)
    }

    pub fn append_matter_event(
        &self,
        matter_id: &str,
        draft: MatterEventDraft,
    ) -> MatterStoreResult<MatterEventRow> {
        validate_event(matter_id, &draft)?;
        require_matter(&self.read, matter_id)?;
        let seq: i64 = self.read.db.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM matter_events WHERE matter_id=?1",
            [matter_id],
            |row| row.get(0),
        )?;
        self.read.db.execute(
            "INSERT INTO matter_events (
                matter_id, seq, event_id, kind, author_role, author_id, run_id,
                reply_to_event_id, blocking, body, payload_json, artifact_path,
                artifact_sha256, created_at
             ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
            params![
                matter_id,
                seq,
                draft.event_id,
                draft.kind,
                draft.author_role,
                draft.author_id,
                draft.run_id,
                draft.reply_to_event_id,
                i64::from(draft.blocking),
                draft.body,
                draft.payload_json,
                draft.artifact_path,
                draft.artifact_sha256,
                draft.created_at,
            ],
        )?;
        Ok(MatterEventRow {
            matter_id: matter_id.to_owned(),
            seq,
            event_id: draft.event_id,
            kind: draft.kind,
            author_role: draft.author_role,
            author_id: draft.author_id,
            run_id: draft.run_id,
            reply_to_event_id: draft.reply_to_event_id,
            blocking: draft.blocking,
            body: draft.body,
            payload_json: draft.payload_json,
            artifact_path: draft.artifact_path,
            artifact_sha256: draft.artifact_sha256,
            created_at: draft.created_at,
        })
    }
}

/// Host evidence used when reclaiming an expired execution lease.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunLeaseExpiry {
    Live,
    Unstarted,
    Interrupted,
}

impl MatterStore {
    pub fn append_matter_event(
        &self,
        scope: &str,
        matter_id: &str,
        draft: MatterEventDraft,
    ) -> MatterStoreResult<MatterEventRow> {
        self.write(scope, |tx| tx.append_matter_event(matter_id, draft))
    }

    pub fn list_matter_events(
        &self,
        scope: &str,
        matter_id: &str,
        after_seq: i64,
        limit: u32,
    ) -> MatterStoreResult<Vec<MatterEventRow>> {
        self.read(scope, |read| {
            read.ok_or(MatterStoreError::NotFound)?
                .list_matter_events(matter_id, after_seq, limit)
        })
    }

    pub fn register_matter_artifact(
        &self,
        scope: &str,
        record: MatterArtifactRecord,
    ) -> MatterStoreResult<MatterArtifactRecord> {
        self.write(scope, |tx| tx.register_matter_artifact(record))
    }

    pub fn latest_matter_artifacts(
        &self,
        scope: &str,
        matter_id: &str,
    ) -> MatterStoreResult<Vec<MatterArtifactRecord>> {
        self.read(scope, |read| {
            read.ok_or(MatterStoreError::NotFound)?
                .latest_matter_artifacts(matter_id)
        })
    }

    pub fn latest_matter_event_seq(&self, scope: &str, matter_id: &str) -> MatterStoreResult<i64> {
        self.read(scope, |read| {
            read.ok_or(MatterStoreError::NotFound)?
                .latest_matter_event_seq(matter_id)
        })
    }

    pub fn has_matter_submission(
        &self,
        scope: &str,
        matter_id: &str,
        run_id: &str,
    ) -> MatterStoreResult<bool> {
        self.read(scope, |read| {
            read.ok_or(MatterStoreError::NotFound)?
                .has_matter_submission(matter_id, run_id)
        })
    }

    pub fn max_artifact_version(
        &self,
        scope: &str,
        matter_id: &str,
        kind: &str,
        run_id: &str,
    ) -> MatterStoreResult<i64> {
        self.read(scope, |read| {
            read.ok_or(MatterStoreError::NotFound)?
                .max_artifact_version(matter_id, kind, run_id)
        })
    }

    pub fn acquire_run_lease(
        &self,
        scope: &str,
        matter_id: &str,
        run_id: &str,
        now_ms: i64,
    ) -> MatterStoreResult<MatterRunLease> {
        self.acquire_run_lease_inner(scope, matter_id, run_id, now_ms, None)
    }

    /// The dossier's Run dispatch can leave lease creation to the Worker. It
    /// must link the current episode first, and cannot revive an expired lease.
    pub fn acquire_worker_run_lease(
        &self,
        scope: &str,
        matter_id: &str,
        run_id: &str,
        epoch: u64,
        now_ms: i64,
    ) -> MatterStoreResult<MatterRunLease> {
        self.acquire_run_lease_inner(scope, matter_id, run_id, now_ms, Some(epoch))
    }

    fn acquire_run_lease_inner(
        &self,
        scope: &str,
        matter_id: &str,
        run_id: &str,
        now_ms: i64,
        worker_epoch: Option<u64>,
    ) -> MatterStoreResult<MatterRunLease> {
        if !valid_token(matter_id) || !valid_token(run_id) {
            return Err(MatterStoreError::Invalid);
        }
        self.write(scope, |tx| {
            require_matter(&tx.read, matter_id)?;
            let existing = load_lease(tx.read.db, run_id)?;
            if let Some(epoch) = worker_epoch {
                let run = tx.run(matter_id, run_id, epoch)?;
                let current: u64 = tx.read.db.query_row(
                    "SELECT MAX(follow_up_epoch) FROM matter_runs
                     WHERE matter_id=?1 AND scope=?2 AND session_id=?3",
                    params![matter_id, scope, run_id],
                    |row| row.get(0),
                )?;
                if epoch != current || !matches!(run["state"].as_str(), Some("queued" | "running"))
                {
                    return Err(MatterStoreError::Invalid);
                }
                if let Some(lease) = &existing {
                    if lease.matter_id != matter_id {
                        return Err(MatterStoreError::Invalid);
                    }
                    if lease.state == "active"
                        && lease.heartbeat_at_ms.saturating_add(lease.ttl_ms) > now_ms
                    {
                        return Err(MatterStoreError::SessionOwned);
                    }
                    if lease.state != "released" {
                        return Err(MatterStoreError::Invalid);
                    }
                }
            }
            let (token, heartbeat) = match existing {
                Some(lease)
                    if lease.state == "active" && lease.heartbeat_at_ms + lease.ttl_ms > now_ms =>
                {
                    return Err(MatterStoreError::SessionOwned);
                }
                Some(lease) => (lease.fencing_token.saturating_add(1), now_ms),
                None => (1, now_ms),
            };
            tx.read.db.execute(
                "INSERT INTO matter_run_leases (
                    run_id, matter_id, fencing_token, heartbeat_at_ms, ttl_ms, state, updated_at, follow_up_epoch
                 ) VALUES (?1,?2,?3,?4,60000,'active',?5,?6)
                 ON CONFLICT(run_id) DO UPDATE SET
                    matter_id=excluded.matter_id,
                    fencing_token=excluded.fencing_token,
                    heartbeat_at_ms=excluded.heartbeat_at_ms,
                    ttl_ms=excluded.ttl_ms,
                    state='active',
                    updated_at=excluded.updated_at,
                    follow_up_epoch=excluded.follow_up_epoch",
                params![run_id, matter_id, token, heartbeat, now_ms.to_string(), worker_epoch.unwrap_or_default()],
            )?;
            Ok(MatterRunLease {
                run_id: run_id.to_owned(),
                matter_id: matter_id.to_owned(),
                fencing_token: token,
                follow_up_epoch: worker_epoch.unwrap_or_default(),
                heartbeat_at_ms: heartbeat,
                ttl_ms: 60_000,
                state: "active".to_owned(),
            })
        })
    }

    pub fn heartbeat_run_lease(
        &self,
        scope: &str,
        run_id: &str,
        token: i64,
        now_ms: i64,
    ) -> MatterStoreResult<MatterRunLease> {
        self.write(scope, |tx| {
            let lease = load_lease(tx.read.db, run_id)?.ok_or(MatterStoreError::NotFound)?;
            require_matter(&tx.read, &lease.matter_id)?;
            if lease.fencing_token != token
                || lease.state != "active"
                || lease.heartbeat_at_ms.saturating_add(lease.ttl_ms) <= now_ms
            {
                return Err(MatterStoreError::Invalid);
            }
            tx.read.db.execute(
                "UPDATE matter_run_leases SET heartbeat_at_ms=?1, updated_at=?2 WHERE run_id=?3",
                params![now_ms, now_ms.to_string(), run_id],
            )?;
            Ok(MatterRunLease {
                heartbeat_at_ms: now_ms,
                ..lease
            })
        })
    }

    pub fn release_run_lease(
        &self,
        scope: &str,
        run_id: &str,
        token: i64,
        now_ms: i64,
    ) -> MatterStoreResult<()> {
        self.write(scope, |tx| {
            let lease = load_lease(tx.read.db, run_id)?.ok_or(MatterStoreError::NotFound)?;
            require_matter(&tx.read, &lease.matter_id)?;
            if lease.fencing_token != token {
                return Err(MatterStoreError::Invalid);
            }
            tx.read.db.execute(
                "UPDATE matter_run_leases SET state='released', updated_at=?1 WHERE run_id=?2",
                params![now_ms.to_string(), run_id],
            )?;
            Ok(())
        })
    }

    /// Expires this database's active run leases only. It never opens
    /// `execution-resources.sqlite`.
    pub fn reclaim_expired_run_leases(&self, now_ms: i64) -> MatterStoreResult<u64> {
        let ended_at = epoch_ms_to_iso(now_ms);
        Ok(self
            .reclaim_expired_run_leases_with_filter(None, now_ms, &ended_at, |_| {
                RunLeaseExpiry::Interrupted
            })?
            .len() as u64)
    }

    /// Reclaims expired active run leases (filtered by optional `scope` and a
    /// caller-supplied execution evidence so this store never opens
    /// `execution-resources.sqlite`). For any `matter_runs` row still in
    /// `running`, atomically transitions it to `state: "unknown"` /
    /// `hostStatus: "interrupted"` with `endedAt`, appends a host Matter event,
    /// clears `in_progress` when no other run is active, and enqueues a
    /// `wake_matter_thread` outbox intent.
    pub fn reclaim_expired_run_leases_with_filter(
        &self,
        scope: Option<&str>,
        now_ms: i64,
        ended_at: &str,
        mut classify: impl FnMut(&MatterRunLease) -> RunLeaseExpiry,
    ) -> MatterStoreResult<Vec<MatterRunLease>> {
        self.write(scope.unwrap_or(""), |tx| {
            let candidates = {
                let mut stmt = tx.read.db.prepare(
                    "SELECT l.run_id, l.matter_id, l.fencing_token, l.heartbeat_at_ms, l.ttl_ms, l.state, m.scope, l.follow_up_epoch
                     FROM matter_run_leases l
                     LEFT JOIN matters m ON m.matter_id = l.matter_id
                     WHERE l.state='active' AND l.heartbeat_at_ms + l.ttl_ms <= ?1
                       AND (?2 IS NULL OR m.scope = ?2)",
                )?;
                let rows = stmt.query_map(params![now_ms, scope], |row| {
                    Ok((
                        MatterRunLease {
                            run_id: row.get(0)?,
                            matter_id: row.get(1)?,
                            fencing_token: row.get(2)?,
                            heartbeat_at_ms: row.get(3)?,
                            ttl_ms: row.get(4)?,
                            state: row.get(5)?,
                            follow_up_epoch: row.get(7)?,
                        },
                        row.get::<_, Option<String>>(6)?,
                    ))
                })?;
                rows.collect::<Result<Vec<_>, _>>()?
            };

            let mut reclaimed = Vec::new();
            for (mut lease, matter_scope) in candidates {
                let expiry = classify(&lease);
                if expiry == RunLeaseExpiry::Live {
                    continue;
                }
                let updated_lease = tx.read.db.execute(
                    "UPDATE matter_run_leases
                     SET state='expired', updated_at=?1
                     WHERE run_id=?2 AND state='active'",
                    params![now_ms.to_string(), lease.run_id],
                )?;
                if updated_lease == 0 {
                    continue;
                }
                lease.state = "expired".to_owned();
                if expiry == RunLeaseExpiry::Unstarted {
                    reclaimed.push(lease);
                    continue;
                }

                let running_rows: Vec<(String, u64, String)> = {
                    let mut stmt = tx.read.db.prepare(
                        "SELECT scope, follow_up_epoch, document
                         FROM matter_runs
                         WHERE matter_id=?1 AND session_id=?2 AND state='running'
                           AND follow_up_epoch=?3",
                    )?;
                    let rows = stmt.query_map(params![lease.matter_id, lease.run_id, lease.follow_up_epoch], |row| {
                        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                    })?;
                    rows.collect::<Result<Vec<_>, _>>()?
                };

                for (run_scope, epoch, document_json) in running_rows {
                    let mut run_doc: Value = serde_json::from_str(&document_json)?;
                    run_doc["state"] = json!("unknown");
                    run_doc["hostStatus"] = json!("interrupted");
                    if run_doc.get("endedAt").is_none_or(Value::is_null) {
                        run_doc["endedAt"] = json!(ended_at);
                    }
                    let encoded_run = serde_json::to_string(&run_doc)?;
                    tx.read.db.execute(
                        "UPDATE matter_runs
                         SET document=?1
                         WHERE scope=?2 AND matter_id=?3 AND session_id=?4 AND follow_up_epoch=?5",
                        params![encoded_run, run_scope, lease.matter_id, lease.run_id, epoch],
                    )?;

                    if tx.read.version >= 3 && matter_scope.is_some() {
                        let event_id = format!(
                            "lease-expired-{}-{}",
                            lease.run_id, lease.fencing_token
                        );
                        let exists: bool = tx.read.db.query_row(
                            "SELECT EXISTS(SELECT 1 FROM matter_events WHERE event_id=?1)",
                            params![event_id],
                            |row| row.get(0),
                        )?;
                        if !exists {
                            let seq: i64 = tx.read.db.query_row(
                                "SELECT COALESCE(MAX(seq), 0) + 1 FROM matter_events WHERE matter_id=?1",
                                params![lease.matter_id],
                                |row| row.get(0),
                            )?;
                            let payload_json = json!({
                                "reason": "run_lease_expired",
                                "runId": lease.run_id,
                                "fencingToken": lease.fencing_token,
                                "endedAt": ended_at,
                            })
                            .to_string();
                            tx.read.db.execute(
                                "INSERT INTO matter_events (
                                    matter_id, seq, event_id, kind, author_role, author_id, run_id,
                                    reply_to_event_id, blocking, body, payload_json, artifact_path,
                                    artifact_sha256, created_at
                                 ) VALUES (?1,?2,?3,'progress','host','host',?4,NULL,0,?5,?6,NULL,NULL,?7)",
                                params![
                                    lease.matter_id,
                                    seq,
                                    event_id,
                                    lease.run_id,
                                    "Worker lease expired before completion; execution interrupted.",
                                    payload_json,
                                    ended_at,
                                ],
                            )?;
                        }
                    }

                    let matter_row: Option<String> = tx
                        .read
                        .db
                        .query_row(
                            "SELECT document FROM matters
                             WHERE scope=?1 AND matter_id=?2
                               AND status NOT IN ('delivered','cancelled')",
                            params![run_scope, lease.matter_id],
                            |row| row.get(0),
                        )
                        .optional()?;
                    if let Some(matter_json) = matter_row {
                        let mut doc: Value = serde_json::from_str(&matter_json)?;
                        if doc["activeRunId"].as_str() == Some(lease.run_id.as_str())
                            && let Some(object) = doc.as_object_mut()
                        {
                            object.remove("activeRunId");
                        }
                        let has_other_running: bool = tx.read.db.query_row(
                            "SELECT EXISTS(SELECT 1 FROM matter_runs
                             WHERE scope=?1 AND matter_id=?2 AND state='running')",
                            params![run_scope, lease.matter_id],
                            |row| row.get(0),
                        )?;
                        if doc["status"] == "in_progress" && !has_other_running {
                            doc["status"] = json!("pending");
                            if let Some(object) = doc.as_object_mut() {
                                object.remove("waiting");
                            }
                        }
                        let next_rev = doc["revision"].as_u64().unwrap_or(1).saturating_add(1);
                        doc["revision"] = json!(next_rev);
                        doc["updatedAt"] = json!(ended_at);
                        doc["lastEffectiveChangeAt"] = json!(ended_at);

                        let activity_seq: u64 = tx.read.db.query_row(
                            "UPDATE matters
                             SET activity_seq=activity_seq+1, document=?1
                             WHERE scope=?2 AND matter_id=?3
                             RETURNING activity_seq",
                            params![serde_json::to_string(&doc)?, run_scope, lease.matter_id],
                            |row| row.get(0),
                        )?;
                        let activity_id = format!(
                            "lease-expired-{}-{}-{}",
                            lease.run_id, epoch, lease.fencing_token
                        );
                        let operation_id = format!(
                            "lease-expired:{}:{}:{}",
                            lease.run_id, epoch, lease.fencing_token
                        );
                        tx.read.db.execute(
                            "INSERT OR IGNORE INTO matter_activities (
                                activity_id, matter_id, seq, kind, actor_kind, body,
                                payload_json, operation_id, created_at
                             ) VALUES (?1,?2,?3,'status_changed','host','',?4,?5,?6)",
                            params![
                                activity_id,
                                lease.matter_id,
                                activity_seq,
                                encoded_run,
                                operation_id,
                                ended_at,
                            ],
                        )?;
                        let wake_payload = json!({
                            "sessionId": lease.run_id,
                            "followUpEpoch": epoch,
                            "status": "interrupted",
                            "wakeKind": "worker_lease_expired",
                            "reason": "run_lease_expired",
                            "endedAt": ended_at,
                        })
                        .to_string();
                        tx.read.db.execute(
                            "INSERT INTO matter_outbox(matter_id, activity_id, kind, payload_json)
                             VALUES (?1, ?2, 'wake_matter_thread', ?3)
                             ON CONFLICT DO NOTHING",
                            params![lease.matter_id, activity_id, wake_payload],
                        )?;
                    }
                }

                reclaimed.push(lease);
            }
            Ok(reclaimed)
        })
    }

    /// Bounded exponential backoff for `wake_matter_thread` outbox intents:
    /// failure 1 -> +15s, failure 2 -> +60s, failure 3 -> exhausted (`state = 'unknown'`).
    pub fn record_wake_outbox_failure(
        &self,
        scope: &str,
        outbox_ids: &[i64],
        now_ms: i64,
        reason: &str,
        turn_id: Option<&str>,
    ) -> MatterStoreResult<Vec<(String, u64)>> {
        if outbox_ids.is_empty() {
            return Ok(Vec::new());
        }
        self.write(scope, |tx| {
            let mut updated = Vec::new();
            for &id in outbox_ids {
                let row: Option<(String, String, u64)> = tx
                    .read
                    .db
                    .query_row(
                        "SELECT o.payload_json, o.matter_id, m.revision
                         FROM matter_outbox o
                         JOIN matters m USING (matter_id)
                         WHERE m.scope=?1 AND o.id=?2
                           AND o.kind='wake_matter_thread' AND o.state='pending'",
                        params![scope, id],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                    )
                    .optional()?;
                let Some((payload_json, matter, revision)) = row else {
                    continue;
                };
                let mut payload: Value = serde_json::from_str(&payload_json)?;
                let attempts = payload["wakeRetry"]["attempts"].as_u64().unwrap_or(0) as usize;
                let next_attempt_ms = WAKE_RETRY_DELAYS_MS
                    .get(attempts)
                    .map(|delay| now_ms.saturating_add(*delay));
                let next_attempts = attempts.saturating_add(1);
                let exhausted = next_attempt_ms.is_none();
                let mut history = payload["wakeRetry"]["history"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                history.push(json!({
                    "turnId":turn_id, "error":reason,
                    "attemptMs":now_ms, "nextAttemptMs":next_attempt_ms,
                }));
                let retry = &mut payload["wakeRetry"];
                if !retry.is_object() {
                    *retry = json!({});
                }
                retry["history"] = json!(history);
                retry["manualRetryCount"] = json!(retry["manualRetryCount"].as_u64().unwrap_or(0));
                retry["attempts"] = json!(next_attempts);
                retry["nextAttemptMs"] = json!(next_attempt_ms);
                retry["exhausted"] = json!(exhausted);
                retry["status"] = json!(if exhausted { "exhausted" } else { "backoff" });
                retry["lastError"] = json!(reason);
                retry["lastAttemptMs"] = json!(now_ms);
                let next_state = if exhausted { "unknown" } else { "pending" };
                let changed = tx.read.db.execute(
                    "UPDATE matter_outbox SET state=?1, payload_json=?2
                     WHERE id=?3 AND state='pending'",
                    params![next_state, serde_json::to_string(&payload)?, id],
                )?;
                if changed > 0 {
                    updated.push((matter, revision));
                }
            }
            Ok(updated)
        })
    }
}

impl MatterRead<'_> {
    pub fn list_matter_events(
        &self,
        matter_id: &str,
        after_seq: i64,
        limit: u32,
    ) -> MatterStoreResult<Vec<MatterEventRow>> {
        if self.version < 3 {
            return Ok(Vec::new());
        }
        require_matter(self, matter_id)?;
        let mut statement = self.db.prepare(
            "SELECT seq, event_id, kind, author_role, author_id, run_id, reply_to_event_id,
                    blocking, body, payload_json, artifact_path, artifact_sha256, created_at
             FROM matter_events
             WHERE matter_id=?1 AND seq>?2
             ORDER BY seq
             LIMIT ?3",
        )?;
        let rows = statement.query_map(params![matter_id, after_seq, limit], |row| {
            matter_event_row(matter_id, row)
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn matter_event(
        &self,
        matter_id: &str,
        event_ref: &str,
    ) -> MatterStoreResult<Option<MatterEventRow>> {
        if self.version < 3 {
            return Ok(None);
        }
        require_matter(self, matter_id)?;
        let seq = event_ref
            .parse::<i64>()
            .ok()
            .filter(|seq| seq.to_string() == event_ref);
        Ok(self
            .db
            .query_row(
                "SELECT seq, event_id, kind, author_role, author_id, run_id, reply_to_event_id,
                        blocking, body, payload_json, artifact_path, artifact_sha256, created_at
                 FROM matter_events
                 WHERE matter_id=?1 AND (event_id=?2 OR seq=?3)
                 ORDER BY (event_id=?2) DESC LIMIT 1",
                params![matter_id, event_ref, seq],
                |row| matter_event_row(matter_id, row),
            )
            .optional()?)
    }

    pub fn run_event_superseded(&self, matter_id: &str, seq: i64) -> MatterStoreResult<bool> {
        if self.version < 3 {
            return Ok(false);
        }
        require_matter(self, matter_id)?;
        Ok(self.db.query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM matter_events e
                 WHERE e.matter_id=?1 AND e.seq=?2 AND ({RUN_EVENT_SUPERSEDED}))"
            ),
            params![matter_id, seq],
            |row| row.get(0),
        )?)
    }

    /// Legacy cancellations recorded the Run in the resolution event before
    /// the Matter document gained a durable cleanup target.
    pub fn last_cancelled_run(&self, matter_id: &str) -> MatterStoreResult<Option<String>> {
        if self.version < 3 {
            return Ok(None);
        }
        require_matter(self, matter_id)?;
        Ok(self
            .db
            .query_row(
                "SELECT run_id FROM matter_events WHERE matter_id=?1 AND kind='resolution'
             AND json_extract(payload_json,'$.outcome')='cancelled'
             ORDER BY seq DESC LIMIT 1",
                params![matter_id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
    }

    pub fn open_collaboration_events(&self, matter_id: &str) -> MatterStoreResult<Vec<Value>> {
        if self.version < 3 || require_matter(self, matter_id).is_err() {
            return Ok(Vec::new());
        }
        let mut statement = self.db.prepare(&format!(
            "SELECT e.kind, e.seq, e.blocking, e.event_id
             FROM matter_events e
             WHERE e.matter_id=?1 AND e.blocking=1
               AND e.kind IN ('question','needs_you','revision_request')
               AND NOT EXISTS (
                   SELECT 1 FROM matter_events r
                   WHERE r.matter_id=e.matter_id
                     AND r.reply_to_event_id IN (e.event_id,CAST(e.seq AS TEXT))
                     AND r.kind IN ('reply','owner_reply','resolution')
                     AND json_extract(r.payload_json,'$.staleRunReply') IS NOT 1
               )
               AND NOT (e.kind IN ('question','revision_request') AND ({RUN_EVENT_SUPERSEDED}))
             ORDER BY e.seq DESC
             LIMIT 20"
        ))?;
        let rows = statement.query_map(params![matter_id], |row| {
            Ok(json!({
                "kind": row.get::<_, String>(0)?,
                "seq": row.get::<_, i64>(1)?,
                "blocking": row.get::<_, i64>(2)? != 0,
                "eventId": row.get::<_, String>(3)?,
            }))
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn open_worker_question(
        &self,
        matter: &str,
        run: &str,
        epoch: u64,
    ) -> MatterStoreResult<Option<String>> {
        if self.version < 3 {
            return Ok(None);
        }
        require_matter(self, matter)?;
        Ok(self
            .db
            .query_row(
                "SELECT e.event_id FROM matter_events e
             WHERE e.matter_id=?1 AND e.run_id=?2 AND e.kind='question'
               AND e.author_role='worker' AND e.blocking=1
               AND COALESCE(json_extract(e.payload_json,'$.followUpEpoch'),0)=?3
               AND NOT EXISTS (
                   SELECT 1 FROM matter_events r
                   WHERE r.matter_id=e.matter_id
                     AND r.reply_to_event_id IN (e.event_id,CAST(e.seq AS TEXT))
                     AND r.kind IN ('reply','owner_reply','resolution')
                     AND json_extract(r.payload_json,'$.staleRunReply') IS NOT 1
               )
             ORDER BY e.seq DESC LIMIT 1",
                params![matter, run, epoch],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn latest_matter_artifacts(
        &self,
        matter_id: &str,
    ) -> MatterStoreResult<Vec<MatterArtifactRecord>> {
        if self.version < 3 {
            return Ok(Vec::new());
        }
        require_matter(self, matter_id)?;
        let mut statement = self.db.prepare(
            "SELECT a.kind, a.run_id, a.version, a.relative_path, a.sha256, a.bytes, a.created_at
             FROM matter_artifacts a
             WHERE a.matter_id=?1
               AND a.rowid = (
                   SELECT MAX(b.rowid) FROM matter_artifacts b
                   WHERE b.matter_id=a.matter_id AND b.kind=a.kind
               )",
        )?;
        let rows = statement.query_map(params![matter_id], |row| {
            Ok(MatterArtifactRecord {
                matter_id: matter_id.to_owned(),
                kind: row.get(0)?,
                run_id: row.get(1)?,
                version: row.get(2)?,
                relative_path: row.get(3)?,
                sha256: row.get(4)?,
                bytes: row.get(5)?,
                created_at: row.get(6)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn latest_matter_event_seq(&self, matter_id: &str) -> MatterStoreResult<i64> {
        if self.version < 3 {
            return Ok(0);
        }
        require_matter(self, matter_id)?;
        self.db
            .query_row(
                "SELECT COALESCE(MAX(seq), 0) FROM matter_events WHERE matter_id=?1",
                [matter_id],
                |row| row.get(0),
            )
            .map_err(Into::into)
    }

    pub fn worker_run_lease_is_current(
        &self,
        matter: &str,
        run: &str,
        epoch: u64,
        token: i64,
        now_ms: i64,
    ) -> MatterStoreResult<bool> {
        require_matter(self, matter)?;
        Ok(load_lease(self.db, run)?.is_some_and(|lease| {
            lease.matter_id == matter
                && lease.follow_up_epoch == epoch
                && lease.fencing_token == token
                && lease.state == "active"
                && lease.heartbeat_at_ms.saturating_add(lease.ttl_ms) > now_ms
        }))
    }

    pub fn worker_submission(
        &self,
        matter: &str,
        run: &str,
        epoch: u64,
    ) -> MatterStoreResult<Option<Value>> {
        if self.version < 3 {
            return Ok(None);
        }
        require_matter(self, matter)?;
        let receipt: Option<String> = self
            .db
            .query_row(
                "SELECT json_extract(payload_json, '$.deliveryReceipt')
               FROM matter_events
              WHERE matter_id=?1 AND run_id=?2 AND kind='submission'
                AND json_extract(payload_json, '$.followUpEpoch')=?3
              ORDER BY seq DESC LIMIT 1",
                params![matter, run, epoch],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten();
        receipt
            .map(|value| serde_json::from_str(&value).map_err(Into::into))
            .transpose()
    }

    pub fn has_matter_submission(&self, matter_id: &str, run_id: &str) -> MatterStoreResult<bool> {
        if self.version < 3 {
            return Ok(false);
        }
        require_matter(self, matter_id)?;
        let found: Option<i64> = self
            .db
            .query_row(
                "SELECT 1 FROM matter_events
                 WHERE matter_id=?1 AND kind='submission' AND run_id=?2
                 LIMIT 1",
                params![matter_id, run_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    pub fn max_artifact_version(
        &self,
        matter_id: &str,
        kind: &str,
        run_id: &str,
    ) -> MatterStoreResult<i64> {
        if self.version < 3 {
            return Ok(0);
        }
        require_matter(self, matter_id)?;
        self.db
            .query_row(
                "SELECT COALESCE(MAX(version), 0) FROM matter_artifacts
                 WHERE matter_id=?1 AND kind=?2 AND run_id=?3",
                params![matter_id, kind, run_id],
                |row| row.get(0),
            )
            .map_err(Into::into)
    }
}

fn require_matter(read: &MatterRead<'_>, matter_id: &str) -> MatterStoreResult<()> {
    let found: Option<i64> = read
        .db
        .query_row(
            "SELECT 1 FROM matters WHERE scope=?1 AND matter_id=?2",
            params![read.scope, matter_id],
            |row| row.get(0),
        )
        .optional()?;
    found.map(|_| ()).ok_or(MatterStoreError::NotFound)
}

fn load_lease(
    db: &rusqlite::Connection,
    run_id: &str,
) -> MatterStoreResult<Option<MatterRunLease>> {
    Ok(db
        .query_row(
            "SELECT matter_id, fencing_token, heartbeat_at_ms, ttl_ms, state, follow_up_epoch
             FROM matter_run_leases WHERE run_id=?1",
            [run_id],
            |row| {
                Ok(MatterRunLease {
                    run_id: run_id.to_owned(),
                    matter_id: row.get(0)?,
                    fencing_token: row.get(1)?,
                    heartbeat_at_ms: row.get(2)?,
                    ttl_ms: row.get(3)?,
                    state: row.get(4)?,
                    follow_up_epoch: row.get(5)?,
                })
            },
        )
        .optional()?)
}

fn matter_event_row(matter_id: &str, row: &rusqlite::Row<'_>) -> rusqlite::Result<MatterEventRow> {
    Ok(MatterEventRow {
        matter_id: matter_id.to_owned(),
        seq: row.get(0)?,
        event_id: row.get(1)?,
        kind: row.get(2)?,
        author_role: row.get(3)?,
        author_id: row.get(4)?,
        run_id: row.get(5)?,
        reply_to_event_id: row.get(6)?,
        blocking: row.get::<_, i64>(7)? != 0,
        body: row.get(8)?,
        payload_json: row.get(9)?,
        artifact_path: row.get(10)?,
        artifact_sha256: row.get(11)?,
        created_at: row.get(12)?,
    })
}

fn validate_event(matter_id: &str, draft: &MatterEventDraft) -> MatterStoreResult<()> {
    if !valid_token(matter_id)
        || !valid_token(&draft.event_id)
        || !valid_token(&draft.author_id)
        || !EVENT_KINDS.contains(&draft.kind.as_str())
        || !AUTHOR_ROLES.contains(&draft.author_role.as_str())
        || draft.body.is_empty()
        || draft.body.len() > crate::matter_files::MAX_MATTER_ARTIFACT_BYTES as usize
        || draft.created_at.is_empty()
        || serde_json::from_str::<Value>(&draft.payload_json).is_err()
        || draft.run_id.as_deref().is_some_and(|id| !valid_token(id))
        || draft
            .reply_to_event_id
            .as_deref()
            .is_some_and(|id| !valid_token(id))
        || draft
            .artifact_path
            .as_deref()
            .is_some_and(|path| !posix_relative(path))
    {
        return Err(MatterStoreError::Invalid);
    }
    Ok(())
}

fn validate_artifact(record: &MatterArtifactRecord) -> MatterStoreResult<()> {
    if !valid_token(&record.matter_id)
        || !valid_token(&record.kind)
        || !(record.run_id.is_empty() || valid_token(&record.run_id))
        || record.version < 1
        || record.bytes < 0
        || record.sha256.len() != 64
        || !record.sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
        || !posix_relative(&record.relative_path)
        || record.created_at.is_empty()
    {
        return Err(MatterStoreError::Invalid);
    }
    Ok(())
}

fn valid_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 160
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b':'))
}

fn epoch_ms_to_iso(now_ms: i64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp_millis(now_ms)
        .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_else(|| now_ms.to_string())
}

fn posix_relative(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.contains(':')
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

impl MatterRead<'_> {
    pub fn replaced_retry(&self, matter: &str) -> MatterStoreResult<Option<Value>> {
        Ok(self.db.query_row(
            "SELECT o.id,o.activity_id,o.payload_json
             FROM matter_outbox o JOIN matters m USING(matter_id)
             WHERE m.scope=? AND o.matter_id=? AND o.kind='wake_matter_thread' AND o.state='settled'
               AND json_extract(o.payload_json,'$.wakeKind')='session_ended'
               AND (json_extract(o.payload_json,'$.settlementReason')='superseded'
                 OR (json_extract(o.payload_json,'$.wakeRetry.manualRetryCount')>0
                     AND json_extract(o.payload_json,'$.wakeRetry.attempts')=0
                     AND json_extract(o.payload_json,'$.wakeRetry.status')='pending'))
             ORDER BY o.id DESC LIMIT 1",
            params![self.scope,matter],|r|{
                let payload:Value=serde_json::from_str(&r.get::<_,String>(2)?).map_err(|e|rusqlite::Error::FromSqlConversionFailure(2,rusqlite::types::Type::Text,Box::new(e)))?;
                Ok(json!({
                    "outboxId":r.get::<_,i64>(0)?, "eventId":format!("matter-wake-{}",r.get::<_,String>(1)?),
                    "sessionId":payload["sessionId"], "followUpEpoch":payload["followUpEpoch"],
                    "resultRevision":payload["resultRevision"],"manualRetries":payload["wakeRetry"]["manualRetryCount"].as_u64().unwrap_or_default()
                }))
            }).optional()?)
    }

    pub fn exhausted_threads(&self) -> MatterStoreResult<Vec<String>> {
        let mut q = self.db.prepare(
            "SELECT DISTINCT o.matter_id FROM matter_outbox o JOIN matters m USING(matter_id)
             WHERE m.scope=? AND o.kind='wake_matter_thread' AND o.state='unknown'
               AND json_extract(o.payload_json,'$.wakeRetry.exhausted')=1",
        )?;
        Ok(q.query_map([self.scope], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn terminal_wake_id(&self, matter: &str, activity: &str) -> MatterStoreResult<i64> {
        Ok(self.db.query_row(
            "SELECT o.id FROM matter_outbox o JOIN matters m USING(matter_id)
             WHERE m.scope=? AND o.matter_id=? AND o.activity_id=? AND o.kind='wake_matter_thread'",
            params![self.scope, matter, activity],
            |r| r.get(0),
        )?)
    }
}

impl MatterWrite<'_> {
    pub fn settle_superseded_wake(&self, id: i64) -> MatterStoreResult<()> {
        self.db.execute(
            "UPDATE matter_outbox SET state='settled',payload_json=json_set(payload_json,'$.settlementReason','superseded')
             WHERE id=? AND kind='wake_matter_thread' AND state='pending' AND EXISTS(
                SELECT 1 FROM matters m WHERE m.scope=? AND m.matter_id=matter_outbox.matter_id)",
            params![id,self.scope],
        )?;
        Ok(())
    }

    pub fn archive_failed_review(
        &self,
        matter: &str,
        id: i64,
        review: &Value,
    ) -> MatterStoreResult<()> {
        if self.db.execute(
            "UPDATE matter_outbox SET payload_json=json_insert(
                json_insert(payload_json,'$.wakeRetry.failedReviews',json_array()),
                '$.wakeRetry.failedReviews[#]',json(?))
             WHERE id=? AND matter_id=? AND EXISTS(
                SELECT 1 FROM matters m WHERE m.scope=? AND m.matter_id=matter_outbox.matter_id)",
            params![review.to_string(), id, matter, self.scope],
        )? != 1
        {
            return Err(MatterStoreError::Unavailable);
        }
        Ok(())
    }

    /// The caller checks the latest run and reply receipts in this same immediate
    /// transaction. A previous manual request cannot consume a later exhaustion.
    pub fn retry_terminal_wake(
        &self,
        matter: &str,
        id: i64,
        manual: u64,
        at: i64,
    ) -> MatterStoreResult<bool> {
        let changed = self.db.execute(
            "UPDATE matter_outbox SET state='pending',payload_json=json_set(payload_json,
               '$.wakeRetry.history',coalesce(json_extract(payload_json,'$.wakeRetry.history'),
                   json_array(json_extract(payload_json,'$.wakeRetry'))),
               '$.wakeRetry.manualRetryCount',?1+1,'$.wakeRetry.exhausted',json('false'),
               '$.wakeRetry.attempts',0,'$.wakeRetry.status','pending','$.wakeRetry.nextAttemptMs',?2)
             WHERE id=?3 AND matter_id=?4 AND kind='wake_matter_thread' AND (
                 (state='unknown' AND json_extract(payload_json,'$.wakeRetry.exhausted')=1)
                 OR (state='settled' AND ?1>=1 AND json_extract(payload_json,'$.wakeKind')='session_ended'
                     AND json_extract(payload_json,'$.wakeRetry.attempts')=0
                     AND json_extract(payload_json,'$.wakeRetry.status')='pending'
                     AND EXISTS(SELECT 1 FROM matters m WHERE m.matter_id=?4 AND m.scope=?5
                       AND json_extract(m.document,'$.activeRunId')=json_extract(payload_json,'$.sessionId')
                       AND json_extract(m.document,'$.candidateReview.phase')='review_failed'
                       AND json_extract(m.document,'$.candidateReview.candidate.runId')=json_extract(payload_json,'$.sessionId')
                       AND json_extract(m.document,'$.candidateReview.candidate.followUpEpoch')=json_extract(payload_json,'$.followUpEpoch')
                       AND json_extract(m.document,'$.candidateReview.candidate.resultRevision')=json_extract(payload_json,'$.resultRevision'))))
               AND coalesce(json_extract(payload_json,'$.wakeRetry.manualRetryCount'),0)=?1
               AND EXISTS(SELECT 1 FROM matters WHERE scope=?5 AND matter_id=?4)",
            params![manual,at,id,matter,self.scope],
        )?;
        Ok(changed == 1)
    }
}
