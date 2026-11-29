//! Typed native APIs for the remaining device-owned records.
use super::{
    DbResult, MemoryGovernance, Result, admit_ref, epoch, from_json, insert_link, safe_id,
    safe_identity, safe_json,
};
use peer_protocol::memory::{MemoryErrorCode as Code, MemoryRef, MemoryRevision, MemoryScopeKey};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::Value;
use time::{Date, Duration as CivilDuration, format_description::well_known::Iso8601};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateChannel {
    Explicit,
    Verification,
    Preference,
}
impl CandidateChannel {
    fn as_str(self) -> &'static str {
        match self {
            Self::Explicit => "A",
            Self::Verification => "B",
            Self::Preference => "C",
        }
    }
}
impl TryFrom<String> for CandidateChannel {
    type Error = Code;
    fn try_from(value: String) -> Result<Self> {
        match value.as_str() {
            "A" => Ok(Self::Explicit),
            "B" => Ok(Self::Verification),
            "C" => Ok(Self::Preference),
            _ => Err(Code::MemoryGovernanceUnavailable),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateState {
    Queued,
    Paused,
    Pending,
    Conflict,
    Accepted,
    Rejected,
    Invalid,
}

pub struct CandidateRecord {
    pub scope: MemoryScopeKey,
    pub id: String,
    pub revision: u64,
    pub user_key: String,
    pub preference_key: Option<String>,
    pub channel: CandidateChannel,
    pub state: CandidateState,
    pub payload: Option<Value>,
    pub refs: Vec<MemoryRef>,
    pub created_ms: i64,
    pub updated_ms: i64,
}

pub struct PreferenceSuppression {
    pub user_key: String,
    pub preference_key: String,
    pub rejected_day: Date,
    pub candidate_revision: u64,
    pub operation_id: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct SnapshotPayload {
    pub refs: Vec<MemoryRef>,
    pub data: Value,
}

pub struct SnapshotRecord {
    pub id: String,
    pub workspace: MemoryScopeKey,
    pub plan_id: String,
    pub session_id: String,
    pub revocation_epoch: u64,
    pub payload: SnapshotPayload,
    pub created_ms: i64,
}

pub struct MigrationProgress {
    pub scope: MemoryScopeKey,
    pub source_key: String,
    pub source_sha: MemoryRevision,
    pub next_offset: u64,
    pub phase: String,
    pub receipt: Option<Value>,
}

impl MemoryGovernance {
    pub fn save_candidate(
        &self,
        record: &CandidateRecord,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<()> {
        self.save_candidate_with_identities(record, &[], cancelled)
    }

    pub fn save_compatibility_candidate(
        &self,
        record: &CandidateRecord,
        identities: &[String],
    ) -> Result<()> {
        if record.state != CandidateState::Pending || identities.is_empty() {
            return Err(Code::NotEligible);
        }
        self.save_candidate_with_identities(record, identities, &|| false)
    }

    fn save_candidate_with_identities(
        &self,
        record: &CandidateRecord,
        identities: &[String],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<()> {
        safe_id(&record.id)?;
        safe_identity(&record.user_key)?;
        if let Some(preference_key) = &record.preference_key {
            safe_identity(preference_key)?;
        }
        if record.revision == 0 || record.updated_ms < record.created_ms {
            return Err(Code::InvalidRevision);
        }
        let state =
            serde_json::to_value(record.state).map_err(|_| Code::MemoryGovernanceUnavailable)?;
        let state = state.as_str().ok_or(Code::MemoryGovernanceUnavailable)?;
        let payload = record.payload.as_ref().map(safe_json).transpose()?;
        let refs = safe_json(&record.refs)?;
        let key = scope_owner_key(&record.scope, &record.id)?;
        self.write(cancelled, |tx| {
            for identity in identities {
                self.admit_compatibility_identity(tx, &record.scope, identity)?;
            }
            self.check_sources(tx, &record.scope, &record.refs)?;
            let changes = tx.execute(
                "INSERT INTO candidates VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
                 ON CONFLICT(scope_key,candidate_id) DO UPDATE SET revision=excluded.revision,
                 state=excluded.state,payload=excluded.payload,source_refs=excluded.source_refs,updated_ms=excluded.updated_ms
                 WHERE excluded.revision > candidates.revision AND excluded.updated_ms>=candidates.updated_ms
                 AND excluded.user_key=candidates.user_key AND excluded.channel=candidates.channel
                 AND excluded.preference_key IS candidates.preference_key",
                params![record.scope.as_str(), record.id, record.revision, record.user_key,
                    record.preference_key, record.channel.as_str(), state, payload, refs, record.created_ms, record.updated_ms],
            )?;
            if changes != 1 {
                return Err(Code::RevisionConflict.into());
            }
            replace_links(tx, "candidate", &key, &record.refs)
        })
    }

    pub fn candidate(&self, scope: &MemoryScopeKey, id: &str) -> Result<Option<CandidateRecord>> {
        safe_id(id)?;
        self.read(|conn| {
            type CandidateRow = (u64, String, Option<String>, String, String, Option<Vec<u8>>, Vec<u8>, i64, i64);
            let row: Option<CandidateRow> = conn.query_row(
                "SELECT revision,user_key,preference_key,channel,state,payload,source_refs,created_ms,updated_ms
                 FROM candidates WHERE scope_key=?1 AND candidate_id=?2",
                params![scope.as_str(), id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?,
                    row.get(5)?, row.get(6)?, row.get(7)?, row.get(8)?)),
            ).optional()?;
            row.map(|(revision, user_key, preference_key, channel, state, payload, refs, created_ms, updated_ms)| Ok(CandidateRecord {
                scope: scope.clone(), id: id.into(), revision, user_key, preference_key,
                channel: CandidateChannel::try_from(channel)?,
                state: serde_json::from_value(Value::String(state)).map_err(|_| Code::MemoryGovernanceUnavailable)?,
                payload: payload.as_deref().map(from_json).transpose()?, refs: from_json(&refs)?,
                created_ms, updated_ms,
            })).transpose()
        })
    }

    pub fn remove_candidate(
        &self,
        scope: &MemoryScopeKey,
        id: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<bool> {
        safe_id(id)?;
        let key = scope_owner_key(scope, id)?;
        self.write(cancelled, |tx| {
            let changed = tx.execute(
                "DELETE FROM candidates WHERE scope_key=?1 AND candidate_id=?2",
                params![scope.as_str(), id],
            )?;
            replace_links(tx, "candidate", &key, &[])?;
            Ok(changed != 0)
        })
    }

    pub fn suppress_preference(
        &self,
        rejection: &PreferenceSuppression,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Date> {
        safe_identity(&rejection.user_key)?;
        safe_identity(&rejection.preference_key)?;
        safe_id(&rejection.operation_id)?;
        if rejection.candidate_revision == 0 {
            return Err(Code::InvalidRevision);
        }
        let until = rejection
            .rejected_day
            .checked_add(CivilDuration::days(30))
            .ok_or(Code::InvalidRevision)?;
        let rejected_day = civil_day(rejection.rejected_day)?;
        let until_day = civil_day(until)?;
        self.write(cancelled, |tx| {
            let changed = tx.execute(
                "INSERT INTO suppression VALUES (?1,?2,?3,?4,?5,?6)
                 ON CONFLICT(user_key,preference_key) DO UPDATE SET rejected_day=excluded.rejected_day,
                 until_day=excluded.until_day,candidate_revision=excluded.candidate_revision,operation_id=excluded.operation_id
                 WHERE excluded.candidate_revision>suppression.candidate_revision AND excluded.rejected_day>=suppression.rejected_day",
                params![rejection.user_key, rejection.preference_key, rejected_day, until_day,
                    rejection.candidate_revision, rejection.operation_id],
            )?;
            if changed != 1 {
                return Err(Code::RevisionConflict.into());
            }
            Ok(until)
        })
    }

    pub fn preference_is_suppressed(
        &self,
        user_key: &str,
        preference_key: &str,
        day: Date,
    ) -> Result<bool> {
        safe_identity(user_key)?;
        safe_identity(preference_key)?;
        let day = civil_day(day)?;
        self.read(|conn| Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM suppression WHERE user_key=?1 AND preference_key=?2 AND rejected_day<=?3 AND ?3<until_day)",
            params![user_key, preference_key, day], |row| row.get(0),
        )?))
    }

    pub fn freeze_snapshot(
        &self,
        snapshot: &SnapshotRecord,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<()> {
        let workspace = snapshot
            .workspace
            .workspace_id()
            .ok_or(Code::InvalidScope)?;
        for id in [&snapshot.id, &snapshot.plan_id, &snapshot.session_id] {
            safe_id(id)?;
        }
        let payload = safe_json(&snapshot.payload)?;
        self.write(cancelled, |tx| {
            self.check_sources(tx, &snapshot.workspace, &snapshot.payload.refs)?;
            if epoch(tx, &snapshot.workspace)? != snapshot.revocation_epoch {
                return Err(Code::RevisionConflict.into());
            }
            let changed = tx.execute(
                "INSERT INTO snapshots VALUES (?1,?2,?3,?4,?5,?6,?7) ON CONFLICT DO NOTHING",
                params![
                    snapshot.id,
                    workspace,
                    snapshot.plan_id,
                    snapshot.session_id,
                    snapshot.revocation_epoch,
                    payload,
                    snapshot.created_ms
                ],
            )?;
            if changed != 1 {
                return Err(Code::RevisionConflict.into());
            }
            replace_links(tx, "snapshot", &snapshot.id, &snapshot.payload.refs)
        })
    }

    pub fn snapshot(&self, scope: &MemoryScopeKey, id: &str) -> Result<Option<SnapshotRecord>> {
        safe_id(id)?;
        let workspace = scope.workspace_id().ok_or(Code::InvalidScope)?;
        self.read(|conn| {
            let row: Option<(String, String, u64, Vec<u8>, i64)> = conn
                .query_row(
                    "SELECT plan_id,session_id,revocation_epoch,frozen_payload,created_ms
                 FROM snapshots WHERE snapshot_id=?1 AND workspace_id=?2",
                    params![id, workspace],
                    |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            row.get(4)?,
                        ))
                    },
                )
                .optional()?;
            row.map(
                |(plan_id, session_id, revocation_epoch, payload, created_ms)| {
                    Ok(SnapshotRecord {
                        id: id.into(),
                        workspace: scope.clone(),
                        plan_id,
                        session_id,
                        revocation_epoch,
                        payload: from_json(&payload)?,
                        created_ms,
                    })
                },
            )
            .transpose()
        })
    }

    pub fn remove_snapshot(
        &self,
        scope: &MemoryScopeKey,
        id: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<bool> {
        safe_id(id)?;
        let workspace = scope.workspace_id().ok_or(Code::InvalidScope)?;
        self.write(cancelled, |tx| {
            let changes = tx.execute(
                "DELETE FROM snapshots WHERE snapshot_id=?1 AND workspace_id=?2",
                params![id, workspace],
            )?;
            if changes != 0 {
                replace_links(tx, "snapshot", id, &[])?;
            }
            Ok(changes != 0)
        })
    }

    pub fn save_migration(
        &self,
        checkpoint: &MigrationProgress,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<()> {
        safe_identity(&checkpoint.source_key)?;
        safe_id(&checkpoint.phase)?;
        let payload = checkpoint.receipt.as_ref().map(safe_json).transpose()?;
        self.write(cancelled, |tx| {
            let changes = tx.execute(
                "INSERT INTO migration_state VALUES (?1,?2,?3,?4,?5,?6)
                 ON CONFLICT(scope_key,source_key) DO UPDATE SET next_offset=excluded.next_offset,
                 phase=excluded.phase,receipt=excluded.receipt WHERE excluded.source_sha=migration_state.source_sha
                 AND excluded.next_offset>=migration_state.next_offset",
                params![checkpoint.scope.as_str(), checkpoint.source_key, checkpoint.source_sha.as_str(),
                        checkpoint.next_offset, checkpoint.phase, payload],
            )?;
            if changes != 1 {
                return Err(Code::RevisionConflict.into());
            }
            Ok(())
        })
    }

    pub fn migration(
        &self,
        scope: &MemoryScopeKey,
        source_key: &str,
    ) -> Result<Option<MigrationProgress>> {
        safe_identity(source_key)?;
        self.read(|conn| {
            let row: Option<(String, u64, String, Option<Vec<u8>>)> = conn.query_row(
                "SELECT source_sha,next_offset,phase,receipt FROM migration_state WHERE scope_key=?1 AND source_key=?2",
                params![scope.as_str(), source_key], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?)),
            ).optional()?;
            row.map(|(sha, next_offset, phase, receipt)| Ok(MigrationProgress {
                scope: scope.clone(), source_key: source_key.into(),
                source_sha: MemoryRevision::try_from(sha).map_err(|_| Code::MemoryGovernanceUnavailable)?,
                next_offset, phase, receipt: receipt.as_deref().map(from_json).transpose()?,
            })).transpose()
        })
    }

    pub fn linked_owners(&self, reference: &MemoryRef) -> Result<Vec<(String, String)>> {
        safe_id(&reference.id)?;
        self.read(|conn| {
            let mut stmt = conn.prepare("SELECT owner_kind,owner_key FROM memory_links WHERE scope_key=?1 AND id=?2 AND revision=?3 ORDER BY owner_kind,owner_key")?;
            let rows = stmt.query_map(params![reference.scope_key.as_str(), reference.id, reference.revision.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)))?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    pub(super) fn check_sources<'a>(
        &self,
        conn: &Connection,
        scope: &MemoryScopeKey,
        refs: impl IntoIterator<Item = &'a MemoryRef>,
    ) -> DbResult<()> {
        for reference in refs {
            if &reference.scope_key != scope {
                return Err(Code::InvalidScope.into());
            }
            safe_id(&reference.id)?;
            admit_ref(conn, reference, &self.purge_token(scope, &reference.id))?;
        }
        Ok(())
    }
}

fn replace_links(tx: &Transaction<'_>, kind: &str, key: &str, refs: &[MemoryRef]) -> DbResult<()> {
    tx.execute(
        "DELETE FROM memory_links WHERE owner_kind=?1 AND owner_key=?2",
        params![kind, key],
    )?;
    for reference in refs {
        insert_link(tx, kind, key, reference)?;
    }
    Ok(())
}

fn scope_owner_key(scope: &MemoryScopeKey, id: &str) -> Result<String> {
    serde_json::to_string(&(scope.as_str(), id)).map_err(|_| Code::MemoryGovernanceUnavailable)
}

fn civil_day(date: Date) -> Result<String> {
    let value = date
        .format(&Iso8601::DATE)
        .map_err(|_| Code::InvalidRevision)?;
    if value.len() != 10 {
        return Err(Code::InvalidRevision);
    }
    Ok(value)
}
