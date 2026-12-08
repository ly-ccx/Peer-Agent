//! Matter collaboration events, artifact pointers, and run leases (schema v3).

use super::{MatterRead, MatterStore, MatterStoreError, MatterStoreResult};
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
    pub heartbeat_at_ms: i64,
    pub ttl_ms: i64,
    pub state: String,
}

impl MatterStore {
    pub fn append_matter_event(
        &self,
        scope: &str,
        matter_id: &str,
        draft: MatterEventDraft,
    ) -> MatterStoreResult<MatterEventRow> {
        validate_event(matter_id, &draft)?;
        self.write(scope, |tx| {
            require_matter(&tx.read, matter_id)?;
            let seq: i64 = tx.read.db.query_row(
                "SELECT COALESCE(MAX(seq), 0) + 1 FROM matter_events WHERE matter_id=?1",
                [matter_id],
                |row| row.get(0),
            )?;
            tx.read.db.execute(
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
        })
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
        validate_artifact(&record)?;
        self.write(scope, |tx| {
            require_matter(&tx.read, &record.matter_id)?;
            tx.read.db.execute(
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
        })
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
        if !valid_token(matter_id) || !valid_token(run_id) {
            return Err(MatterStoreError::Invalid);
        }
        self.write(scope, |tx| {
            require_matter(&tx.read, matter_id)?;
            let existing = load_lease(tx.read.db, run_id)?;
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
                    run_id, matter_id, fencing_token, heartbeat_at_ms, ttl_ms, state, updated_at
                 ) VALUES (?1,?2,?3,?4,60000,'active',?5)
                 ON CONFLICT(run_id) DO UPDATE SET
                    matter_id=excluded.matter_id,
                    fencing_token=excluded.fencing_token,
                    heartbeat_at_ms=excluded.heartbeat_at_ms,
                    ttl_ms=excluded.ttl_ms,
                    state='active',
                    updated_at=excluded.updated_at",
                params![run_id, matter_id, token, heartbeat, now_ms.to_string()],
            )?;
            Ok(MatterRunLease {
                run_id: run_id.to_owned(),
                matter_id: matter_id.to_owned(),
                fencing_token: token,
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
            if lease.fencing_token != token || lease.state != "active" {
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
        self.write("", |tx| {
            let changed = tx.read.db.execute(
                "UPDATE matter_run_leases
                 SET state='expired', updated_at=?1
                 WHERE state='active' AND heartbeat_at_ms + ttl_ms <= ?2",
                params![now_ms.to_string(), now_ms],
            )?;
            Ok(changed as u64)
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
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn open_collaboration_events(&self, matter_id: &str) -> MatterStoreResult<Vec<Value>> {
        if self.version < 3 || require_matter(self, matter_id).is_err() {
            return Ok(Vec::new());
        }
        let mut statement = self.db.prepare(
            "SELECT e.kind, e.seq, e.blocking, e.event_id
             FROM matter_events e
             WHERE e.matter_id=?1 AND e.blocking=1
               AND e.kind IN ('question','needs_you','revision_request')
               AND NOT EXISTS (
                   SELECT 1 FROM matter_events r
                   WHERE r.matter_id=e.matter_id AND r.reply_to_event_id=e.event_id
                     AND r.kind IN ('reply','owner_reply','resolution')
               )
             ORDER BY e.seq DESC
             LIMIT 20",
        )?;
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
            "SELECT matter_id, fencing_token, heartbeat_at_ms, ttl_ms, state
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
                })
            },
        )
        .optional()?)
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

fn posix_relative(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.contains(':')
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}
