//! ADR 175. Append-only desktop preferences are distinct from immutable
//! attempt identities, message deliveries, and the Worker checkpoint CAS.
use super::{hash, params, OptionalExtension};
use crate::matter::{
    MatterQuery, MatterRead, MatterWrite, MatterStoreError as E, MatterStoreResult as Stored,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerEffortPreference {
    pub revision: u64,
    pub epoch: u64,
    pub effort: String,
}

const METHOD: &str = "worker.effort.set";
fn prefix(key: &str) -> String {
    format!("{METHOD}/{}:", hash(key.as_bytes()))
}
impl MatterQuery<Option<WorkerEffortPreference>> {
    pub fn worker_effort(key: String) -> Self {
        MatterQuery::new(move |read| read.worker_effort(&key))
    }
}

impl MatterRead<'_> {
    fn worker_effort(&self, key: &str) -> Stored<Option<WorkerEffortPreference>> {
        // The composite primary key gives a bounded lookup. No scan of the audit trail.
        let start = prefix(key);
        let row: Option<(String, String, String)> = self
            .db
            .query_row(
                "SELECT operation_id, fingerprint, receipt_json FROM control_operations
            WHERE scope=? AND principal='owner:desktop' AND operation_id>=? AND operation_id<?
            AND method=? AND state='committed' ORDER BY operation_id DESC LIMIT 1",
                params![self.scope, start, format!("{start}~"), METHOD],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((op, digest, raw)) = row else {
            return Ok(None);
        };
        let record: WorkerEffortPreference = serde_json::from_str(&raw).map_err(|_| E::Invalid)?;
        if digest != hash(raw.as_bytes())
            || op != format!("{start}{:020}", record.revision)
            || record.revision == 0
            || record.effort.is_empty()
        {
            return Err(E::Invalid);
        }
        Ok(Some(record))
    }
}
impl MatterWrite<'_> {
    /// A Matter head is checked under the same writer as the preference.
    /// For standalone Workers the caller holds the session transition lock.
    pub fn set_worker_effort(
        &self,
        key: &str,
        session: &str,
        plan: Option<(&str, &str)>,
        epoch: u64,
        expected: u64,
        effort: &str,
    ) -> Stored<WorkerEffortPreference> {
        let fence = self.fence.ok_or(E::Unavailable)?;
        fence.check(self.db).map_err(|_| E::Unavailable)?;
        if session.is_empty() || key.is_empty() || effort.trim().is_empty() || effort.len() > 96 {
            return Err(E::Invalid);
        }
        if let Some((id,generation))=plan && !self.db.prepare(
            "SELECT 1 FROM worker_plan_heads h JOIN matter_runs r USING(run_id)
             JOIN worker_checkpoints c USING(run_id,plan_id)
             JOIN matters m USING(scope,matter_id)
             WHERE r.scope=? AND h.plan_id=? AND r.session_id=? AND r.epoch=?
             AND c.resume_json->>'executionGeneration'=? AND r.brief_revision=m.brief_revision AND r.state NOT IN ('effect_unknown','cancelled')
             AND (m.active_run_id IS NULL OR m.active_run_id=r.run_id)"
        )?.exists(params![self.scope,id,session,epoch,generation])? {
            return Err(E::OperationConflict)
        }
        let current = self.worker_effort(key)?;
        let revision = expected.checked_add(1).ok_or(E::Invalid)?;
        let preference = WorkerEffortPreference {
            revision,
            epoch,
            effort: effort.into(),
        };
        if current.as_ref() == Some(&preference) {
            return Ok(preference);
        }
        if current.as_ref().map_or(0, |p| p.revision) != expected
            || current.is_some_and(|p| p.epoch > epoch)
        {
            return Err(E::OperationConflict);
        }
        let raw = serde_json::to_string(&preference).map_err(|_| E::Invalid)?;
        let op = format!("{}{:020}", prefix(key), revision);
        self.db.execute("INSERT INTO control_operations(scope,principal,operation_id,method,fingerprint,state,subject_id,receipt_json,updated_at_ms)
            VALUES (?,'owner:desktop',?,?,?,'committed',?,?,?)",
            params![self.scope,op,METHOD,hash(raw.as_bytes()),session,raw,fence.now])?;
        Ok(preference)
    }
}

#[test]
fn worker_effort_cas_is_durable_scoped_and_never_admits_a_delivery() {
    use crate::matter::{MatterStore, tests::live};
    let home = tempfile::tempdir().unwrap();
    let store = live(home.path(), &["scope", "other"]);
    let set = |rev, effort: &str| {
        store.write("scope", |tx| {
            tx.set_worker_effort("key", "session", None, 4, rev, effort)
        })
    };
    let high = set(0, "high").unwrap();
    assert_eq!(set(0, "high").unwrap(), high);
    assert!(matches!(set(0, "low"), Err(E::OperationConflict)));
    let low = set(1, "low").unwrap();
    assert_eq!(low.revision, 2);
    assert!(matches!(set(0, "high"), Err(E::OperationConflict)));
    assert!(matches!(
        store.write("scope", |tx| tx.set_worker_effort(
            "key",
            "session",
            Some(("missing", "stale")),
            4,
            2,
            "high"
        )),
        Err(E::OperationConflict)
    ));
    let reopened = MatterStore::new(home.path());
    let read = |scope, key: &str| {
        reopened
            .require(scope, MatterQuery::worker_effort(key.to_owned()))
            .unwrap()
    };
    assert_eq!(read("scope", "key"), Some(low));
    assert_eq!(read("scope", "sibling"), None);
    assert_eq!(read("other", "key"), None);
    assert_eq!(
        reopened
            .require(
                "scope",
                MatterQuery::new(|r| Ok(r.db.query_row(
                    "SELECT count(*) FROM worker_deliveries",
                    [],
                    |r| r.get::<_, i64>(0)
                )?))
            )
            .unwrap(),
        0
    );
}
