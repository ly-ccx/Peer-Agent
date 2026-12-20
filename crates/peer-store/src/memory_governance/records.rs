//! Typed native APIs for the remaining device-owned records.
use super::{
    DbResult, MemoryGovernance, Result, admit_ref, epoch, from_json, insert_link, purged, safe_id,
    safe_identity, safe_json,
};
use peer_protocol::memory::{MemoryErrorCode as Code, MemoryRef, MemoryRevision, MemoryScopeKey};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::Value;
use time::{Date, Duration as CivilDuration, format_description::well_known::Iso8601};

type LegacyPageUsage = std::collections::BTreeMap<MemoryRef, (u64, Option<i64>, u64)>;
type RetrievalUsage = std::collections::BTreeMap<(String, String), (u64, Option<i64>)>;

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
            if purged(tx,&record.scope,&self.purge_token(&record.scope,&record.id))? {
                return Err(Code::Purged.into());
            }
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

    pub fn record_attribution(
        &self,
        reference: &MemoryRef,
        turn: &str,
        event: &str,
        at: i64,
    ) -> Result<()> {
        safe_identity(turn)?;
        if !matches!(
            event,
            "auto_injected"
                | "explicit_read"
                | "learned"
                | "user_corrected"
                | "cited"
                | "confirmed"
        ) {
            return Err(Code::NotEligible);
        }
        let op = MemoryRevision::from_bytes(&safe_json(&(reference, turn, event))?);
        self.write(&||false,|tx|{
            self.check_sources(tx,&reference.scope_key,[reference])?;
            tx.execute("INSERT OR IGNORE INTO audit_log (operation_id,step,scope_key,kind,actor_ref,target_id,new_revision,state,occurred_ms) VALUES (?1,0,?2,?3,?4,?5,?6,'committed',?7)",params![op.as_str(),reference.scope_key.as_str(),event,turn,reference.id,reference.revision.as_str(),at])?;
            insert_link(tx,"audit",&super::journal_key(op.as_str(),0),reference)
        })
    }

    pub fn was_learned(&self, reference: &MemoryRef, turn: &str) -> Result<bool> {
        self.read(|conn|Ok(conn.query_row("SELECT EXISTS(SELECT 1 FROM audit_log WHERE scope_key=?1 AND target_id=?2 AND new_revision=?3 AND actor_ref=?4 AND kind='learned' AND state='committed')",params![reference.scope_key.as_str(),reference.id,reference.revision.as_str(),turn],|r|r.get(0))?))
    }
    pub fn confirmations(&self, reference: &MemoryRef) -> Result<u64> {
        self.read(|conn|Ok(conn.query_row("SELECT COUNT(DISTINCT actor_ref) FROM audit_log WHERE scope_key=?1 AND target_id=?2 AND new_revision=?3 AND kind='confirmed' AND state='committed'",params![reference.scope_key.as_str(),reference.id,reference.revision.as_str()],|row|row.get(0))?))
    }

    pub fn usage(&self, reference: &MemoryRef) -> Result<(u64, Option<i64>, u64)> {
        self.read(|conn|{
            self.check_sources(conn,&reference.scope_key,[reference])?;
            Ok(conn.query_row("SELECT COUNT(DISTINCT CASE WHEN kind IN ('auto_injected','explicit_read','cited') THEN actor_ref END),MAX(CASE WHEN kind IN ('auto_injected','explicit_read','cited') THEN occurred_ms END),COUNT(DISTINCT CASE WHEN kind='user_corrected' THEN actor_ref END) FROM audit_log WHERE scope_key=?1 AND target_id=?2 AND new_revision=?3 AND state='committed'",params![reference.scope_key.as_str(),reference.id,reference.revision.as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?)
        })
    }

    /// Select the curator's own channel before limiting, so unrelated proposals cannot starve it.
    pub fn verification_queue(&self, scope: &MemoryScopeKey, limit: usize) -> Result<Vec<String>> {
        self.read(|conn| {
            let mut stmt = conn.prepare("SELECT candidate_id FROM candidates WHERE scope_key=?1 AND channel='B' AND state='queued' AND (json_extract(CAST(payload AS TEXT),'$.sourceKind')='episode' OR (json_extract(CAST(payload AS TEXT),'$.sourceKind')='matter_delivery' AND json_extract(CAST(payload AS TEXT),'$.trust')='verified')) ORDER BY updated_ms,candidate_id LIMIT ?2")?;
            Ok(stmt.query_map(params![scope.as_str(),limit.min(256)],|r|r.get(0))?.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn turn_attributions(
        &self,
        scope: &MemoryScopeKey,
        turn: &str,
    ) -> Result<Vec<(String, MemoryRef)>> {
        self.read(|conn| {
            let mut stmt = conn.prepare("SELECT kind,target_id,new_revision FROM audit_log WHERE actor_ref=?1 AND scope_key=?2 AND state='committed' AND kind IN ('auto_injected','explicit_read','user_corrected') ORDER BY kind,target_id")?;
            let mut result = Vec::new();
            for row in stmt.query_map(params![turn,scope.as_str()],|r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?)))? {
                let (kind,id,sha)=row?;
                let reference=MemoryRef{scope_key:scope.clone(),id,revision:MemoryRevision::try_from(sha)?};
                if self.check_sources(conn,scope,[&reference]).is_ok() {result.push((kind,reference));}
            }
            Ok(result)
        })
    }

    pub fn candidate_ids(
        &self,
        scope: &MemoryScopeKey,
        state: CandidateState,
        limit: usize,
    ) -> Result<Vec<String>> {
        let state = serde_json::to_value(state).map_err(|_| Code::MemoryGovernanceUnavailable)?;
        self.read(|conn|{
            let mut stmt=conn.prepare("SELECT candidate_id FROM candidates WHERE scope_key=?1 AND state=?2 ORDER BY updated_ms,candidate_id LIMIT ?3")?;
            Ok(stmt.query_map(params![scope.as_str(),state.as_str(),limit.min(256)],|r|r.get(0))?.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn candidate(&self, scope: &MemoryScopeKey, id: &str) -> Result<Option<CandidateRecord>> {
        safe_id(id)?;
        self.read(|conn| self.read_candidate(conn, scope, id))
    }

    fn read_candidate(
        &self,
        conn: &Connection,
        scope: &MemoryScopeKey,
        id: &str,
    ) -> DbResult<Option<CandidateRecord>> {
        type CandidateRow = (
            u64,
            String,
            Option<String>,
            String,
            String,
            Option<Vec<u8>>,
            Vec<u8>,
            i64,
            i64,
        );
        let row: Option<CandidateRow> = conn.query_row(
                "SELECT revision,user_key,preference_key,channel,state,payload,source_refs,created_ms,updated_ms
                 FROM candidates WHERE scope_key=?1 AND candidate_id=?2",
                params![scope.as_str(), id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?,
                    row.get(5)?, row.get(6)?, row.get(7)?, row.get(8)?)),
            ).optional()?;
        row.map(
            |(
                revision,
                user_key,
                preference_key,
                channel,
                state,
                payload,
                refs,
                created_ms,
                updated_ms,
            )| {
                let refs: Vec<MemoryRef> = from_json(&refs)?;
                self.check_sources(conn, scope, &refs)?;
                Ok(CandidateRecord {
                    scope: scope.clone(),
                    id: id.into(),
                    revision,
                    user_key,
                    preference_key,
                    channel: CandidateChannel::try_from(channel)?,
                    state: serde_json::from_value(Value::String(state))
                        .map_err(|_| Code::MemoryGovernanceUnavailable)?,
                    payload: payload.as_deref().map(from_json).transpose()?,
                    refs,
                    created_ms,
                    updated_ms,
                })
            },
        )
        .transpose()
    }

    /// Count every reviewable candidate while materializing just the first page.
    /// The count and rows use the same suppression and live source checks.
    pub fn pending_review_page<T>(
        &self,
        scope: &MemoryScopeKey,
        day: Date,
        project: impl Fn(&CandidateRecord) -> Option<T>,
    ) -> Result<(usize, Vec<T>)> {
        let day = civil_day(day)?;
        self.read(|conn| {
            let tx = conn.unchecked_transaction()?;
            let mut q = tx.prepare("SELECT candidate_id FROM candidates c WHERE scope_key=?1 AND state='pending'
                AND NOT EXISTS(SELECT 1 FROM suppression s WHERE s.user_key=c.user_key AND s.preference_key=c.preference_key
                    AND s.rejected_day<=?2 AND ?2<s.until_day) ORDER BY updated_ms,candidate_id")?;
            let mut count = 0;
            let mut page = Vec::new();
            for id in q.query_map(params![scope.as_str(),day], |row| row.get::<_,String>(0))? {
                let id = id?;
                safe_id(&id)?;
                if let Some(record) = self.read_candidate(&tx, scope, &id)?
                    && let Some(row) = project(&record) {
                    count += 1;
                    if page.len() < 128 { page.push(row); }
                }
            }
            Ok((count, page))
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

fn read_usage(conn: &Connection, scope: &MemoryScopeKey) -> DbResult<RetrievalUsage> {
    let mut query = conn.prepare(
        "SELECT target_id, new_revision, COUNT(DISTINCT actor_ref), MAX(occurred_ms)
        FROM audit_log WHERE scope_key=? AND state='committed'
        AND kind IN ('auto_injected','explicit_read','cited') GROUP BY target_id, new_revision",
    )?;
    let rows = query.query_map([scope.as_str()], |row| {
        Ok(((row.get(0)?, row.get(1)?), (row.get(2)?, row.get(3)?)))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

impl MemoryGovernance {
    pub fn retrieval_usage(&self, scope: &MemoryScopeKey) -> Result<RetrievalUsage> {
        self.read(|conn| read_usage(conn, scope))
    }

    pub fn existing_retrieval_usage(
        root: &std::path::Path,
        scope: &MemoryScopeKey,
    ) -> Result<RetrievalUsage> {
        Ok(Self::with_existing_reader(root, |conn| read_usage(conn, scope))?.unwrap_or_default())
    }

    /// Read the management page in one SQLite snapshot. Reopening governance
    /// and resolving the device key for every row can monopolize the host.
    pub fn legacy_page_usage(&self, references: &[MemoryRef]) -> Result<LegacyPageUsage> {
        self.read(|conn| {
            let tx = conn.unchecked_transaction()?;
            let mut usage = LegacyPageUsage::new();
            let mut by_scope = std::collections::BTreeMap::new();
            for r in references {
                by_scope
                    .entry(&r.scope_key)
                    .or_insert_with(Vec::new)
                    .push(r);
            }
            for (scope, refs) in by_scope {
                let fenced = epoch(&tx, scope)? != 0;
                let mut query = tx.prepare(
                    "SELECT target_id, new_revision,
                        COUNT(DISTINCT CASE WHEN kind!='user_corrected' THEN actor_ref END),
                        MAX(CASE WHEN kind!='user_corrected' THEN occurred_ms END),
                        COUNT(DISTINCT CASE WHEN kind='user_corrected' THEN actor_ref END)
                    FROM audit_log WHERE scope_key=? AND state='committed'
                    AND kind IN ('auto_injected','explicit_read','cited','user_corrected')
                    GROUP BY target_id,new_revision",
                )?;
                let counted = query
                    .query_map([scope.as_str()], |row| {
                        Ok((
                            (row.get::<_, String>(0)?, row.get::<_, String>(1)?),
                            (
                                row.get::<_, u64>(2)?,
                                row.get::<_, Option<i64>>(3)?,
                                row.get::<_, u64>(4)?,
                            ),
                        ))
                    })?
                    .collect::<rusqlite::Result<std::collections::BTreeMap<_, _>>>()?;
                for r in refs {
                    if fenced
                        && (super::identity_revoked(&tx, scope, &r.id)?
                            || super::retired_legacy_revision(&tx, r)?
                            || purged(&tx, scope, &self.purge_token(scope, &r.id))?)
                    {
                        continue;
                    }
                    let stats = counted
                        .get(&(r.id.clone(), r.revision.as_str().into()))
                        .copied()
                        .unwrap_or_default();
                    usage.insert(r.clone(), stats);
                }
            }
            Ok(usage)
        })
    }

    pub fn last_consolidation(&self, scope: &MemoryScopeKey) -> Result<Option<(i64, usize)>> {
        self.read(|c| {
            Ok(c.query_row(
                "SELECT occurred_ms,CAST(safe_receipt AS INTEGER) FROM audit_log WHERE scope_key=?
                 AND kind='consolidation' ORDER BY occurred_ms DESC LIMIT 1",
                [scope.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
        })
    }
    pub fn complete_consolidation(
        &self,
        scope: &MemoryScopeKey,
        batch: &str,
        at: i64,
        count: usize,
    ) -> Result<()> {
        self.write(&|| false, |t| {t.execute("INSERT INTO
                 audit_log(operation_id,step,scope_key,kind,actor_ref,batch_id,state,occurred_ms,safe_receipt)
                 VALUES(?,0,?,'consolidation','maintenance',?,'committed',?,?)",params![format!("done-{batch}"),scope.as_str(),batch,at,count])?;Ok(())})
    }
    pub fn record_expiry(&self, r: &MemoryRef, batch: &str, at: i64, prior: &Value) -> Result<()> {
        let op = format!(
            "expired-{}",
            MemoryRevision::from_bytes(&safe_json(r)?).as_str()
        );
        self.write(&|| false, |t| {
            self.check_sources(t,&r.scope_key,[r])?;
            t.execute("INSERT OR IGNORE INTO
                 audit_log(operation_id,step,scope_key,kind,actor_ref,target_id,prior_revision,batch_id,state,occurred_ms,prior_image)
                 VALUES(?,0,?,'expire','maintenance',?,?,?,'committed',?,?)",params![op,r.scope_key.as_str(),r.id,r.revision.as_str(),batch,at,safe_json(prior)?])?;
            insert_link(t,"audit",&super::journal_key(&op,0),r)
        })
    }
}
