//! Account generations outlive the disposable usage index. Only verified
//! provider account IDs can establish a reusable scope. Email is never used.
use crate::{ModelConfigStore, files};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use std::{path::Path, time::Duration};
use uuid::Uuid;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountGeneration {
    pub account_scope: String,
    pub account_usage_revision: String,
}

pub struct OfficialSnapshotKey<'a> {
    pub channel: &'a str,
    pub mode: &'a str,
    pub scope: &'a str,
    pub revision: &'a str,
}

pub struct UsageAccounts {
    db: Connection,
}
impl UsageAccounts {
    pub fn open(home: &Path) -> Result<Self> {
        let path = home.canonicalize()?.join("usage-accounts.sqlite");
        let db = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.busy_timeout(Duration::from_secs(2))?;
        db.execute_batch("PRAGMA trusted_schema=OFF;
          CREATE TABLE IF NOT EXISTS scopes(instance TEXT,channel TEXT,account TEXT,scope TEXT NOT NULL,PRIMARY KEY(instance,channel,account));
          CREATE TABLE IF NOT EXISTS generations(instance TEXT,channel TEXT,scope TEXT,stamp TEXT,revision TEXT,PRIMARY KEY(instance,channel));
          CREATE TABLE IF NOT EXISTS samples(instance TEXT,channel TEXT,scope TEXT,revision TEXT,window TEXT,unit TEXT,reset TEXT,
            observed INTEGER,used INTEGER,PRIMARY KEY(instance,channel,scope,revision,window,unit,reset));
          CREATE TABLE IF NOT EXISTS interruptions(instance TEXT,channel TEXT,scope TEXT,revision TEXT,
            attempt TEXT,observed INTEGER,receipt TEXT,PRIMARY KEY(instance,channel,scope,revision,attempt));
          CREATE TABLE IF NOT EXISTS official_usage_snapshots(
            channel TEXT, mode TEXT, scope TEXT NOT NULL, revision TEXT NOT NULL,
            observed INTEGER NOT NULL, observation TEXT NOT NULL, PRIMARY KEY(channel,mode));")?;
        Ok(Self { db })
    }
    pub fn source_revision(home: &Path) -> Result<String> {
        Ok(files::fingerprint(&[
            files::identity(&home.join("llm-providers.json"))?,
            // Metadata only. The credential helper atomically replaces this file
            // on credential mutation, including mutations made by other hosts.
            files::identity(&home.join("credentials.vault.json"))?,
        ]))
    }
    pub fn peer_channel(
        &mut self,
        home: &Path,
        channel: &str,
    ) -> Result<Option<AccountGeneration>> {
        let guard = ModelConfigStore::new(home).begin(Duration::from_secs(2), None)?;
        let config = &guard.snapshot().value;
        let target = config["channels"].as_array().and_then(|list| {
            list.iter()
                .find(|v| v["id"] == channel || v["groupId"] == channel)
        });
        let account = target
            .and_then(|v| v["oauthAccountId"].as_str())
            .filter(|id| !id.is_empty() && id.len() <= 256);
        let stamp = Self::source_revision(home)?;
        let generation = self.observe("local:peer", channel, account, &stamp)?;
        guard.finish()?;
        Ok(generation)
    }
    /// Cache entries are disposable projections. Scope/revision are opaque local
    /// identity, never a credential or a claimed upstream account ID.
    pub fn official_snapshot(
        &self,
        key: OfficialSnapshotKey<'_>,
    ) -> Result<Option<(i64, serde_json::Value)>> {
        let row: Option<(i64, String)> = self
            .db
            .query_row(
                "SELECT observed,observation FROM official_usage_snapshots
             WHERE channel=?1 AND mode=?2 AND scope=?3 AND revision=?4",
                params![key.channel, key.mode, key.scope, key.revision],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        Ok(row.and_then(|(at, value)| serde_json::from_str(&value).ok().map(|value| (at, value))))
    }

    pub fn save_official_snapshot(
        &mut self,
        home: &Path,
        stamp: &str,
        key: OfficialSnapshotKey<'_>,
        observed: i64,
        observation: &serde_json::Value,
    ) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if Self::source_revision(home)? != stamp {
            return Err(crate::StoreError::VersionChanged.into());
        }
        tx.execute(
            "INSERT INTO official_usage_snapshots VALUES(?1,?2,?3,?4,?5,?6)
             ON CONFLICT(channel,mode) DO UPDATE SET scope=excluded.scope,
             revision=excluded.revision, observed=excluded.observed, observation=excluded.observation
             WHERE official_usage_snapshots.revision != excluded.revision
                OR official_usage_snapshots.observed <= excluded.observed",
            params![key.channel, key.mode, key.scope, key.revision, observed, serde_json::to_string(observation)?],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The directory read is bounded and version checked. It never waits for a
    /// writer's lock. The caller fences publication against both source files.
    pub fn snapshot_channel(
        &mut self,
        home: &Path,
        channel: &str,
        stamp: &str,
    ) -> Result<(Option<AccountGeneration>, bool)> {
        let config = ModelConfigStore::new(home).read()?.value;
        let row = config["channels"].as_array().and_then(|list| {
            list.iter()
                .find(|v| v["id"] == channel || v["groupId"] == channel)
        });
        let account = row
            .and_then(|v| v["oauthAccountId"].as_str())
            .filter(|id| !id.is_empty() && id.len() <= 256);
        let api_binding = row
            .is_some_and(|v| v["authMethod"] == "api_key" && v["apiKeyConfigured"] == true)
            && std::fs::symlink_metadata(home.join("credentials.vault.json"))
                .is_ok_and(|meta| meta.is_file());
        let generation = match account {
            // Keep the guarded generation writer used by run admission; known
            // current generations need only a SQLite read.
            Some(_) => match self.db.query_row(
                "SELECT scope,revision FROM generations WHERE instance='local:peer' AND channel=?1 AND stamp=?2",
                params![channel, stamp],
                |r| Ok(AccountGeneration { account_scope: r.get(0)?, account_usage_revision: r.get(1)? }),
            ).optional()? {
                Some(generation) => Some(generation),
                None => self.peer_channel(home, channel)?,
            },
            None => {
                let has_generation: bool = self.db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM generations WHERE instance='local:peer' AND channel=?1)",
                    [channel], |r| r.get(0),
                )?;
                if has_generation { self.peer_channel(home, channel)? } else { None }
            }
        };
        if Self::source_revision(home)? != stamp {
            return Err(crate::StoreError::VersionChanged.into());
        }
        Ok((generation, api_binding))
    }

    fn observe(
        &mut self,
        instance: &str,
        channel: &str,
        account: Option<&str>,
        stamp: &str,
    ) -> Result<Option<AccountGeneration>> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(account) = account else {
            tx.execute(
                "DELETE FROM generations WHERE instance=?1 AND channel=?2",
                params![instance, channel],
            )?;
            tx.commit()?;
            return Ok(None);
        };
        tx.execute(
            "INSERT OR IGNORE INTO scopes VALUES(?1,?2,?3,?4)",
            params![instance, channel, account, Uuid::new_v4().to_string()],
        )?;
        let scope: String = tx.query_row(
            "SELECT scope FROM scopes WHERE instance=?1 AND channel=?2 AND account=?3",
            params![instance, channel, account],
            |r| r.get(0),
        )?;
        tx.execute(
            "INSERT INTO generations VALUES(?1,?2,?3,?4,?5) ON CONFLICT(instance,channel)
            DO UPDATE SET scope=excluded.scope,stamp=excluded.stamp,revision=excluded.revision
            WHERE scope!=excluded.scope OR stamp!=excluded.stamp",
            params![instance, channel, scope, stamp, Uuid::new_v4().to_string()],
        )?;
        let revision = tx.query_row(
            "SELECT revision FROM generations WHERE instance=?1 AND channel=?2",
            params![instance, channel],
            |r| r.get(0),
        )?;
        tx.commit()?;
        Ok(Some(AccountGeneration {
            account_scope: scope,
            account_usage_revision: revision,
        }))
    }

    /// Keep a recovery pointer only for the generation that actually dispatched
    /// the turn. History, Evidence and pending tool outcomes stay with its owner.
    pub fn record_interruption(
        &self,
        channel: &str,
        identity: &peer_protocol::runtime_harness::RuntimeFrozenIdentity,
        receipt: &serde_json::Value,
        observed: i64,
    ) -> Result<bool> {
        let changed = self.db.execute(
            "INSERT INTO interruptions
            SELECT instance,channel,scope,revision,?5,?6,?7 FROM generations
            WHERE instance=?1 AND channel=?2 AND scope=?3 AND revision=?4
            ON CONFLICT(instance,channel,scope,revision,attempt) DO UPDATE SET
            observed=excluded.observed,receipt=excluded.receipt WHERE excluded.observed>=observed",
            params![
                identity.runtime_instance_id,
                channel,
                identity.account_scope,
                identity.account_usage_revision,
                identity.attempt_id,
                observed,
                serde_json::to_string(receipt)?
            ],
        )?;
        Ok(changed == 1)
    }
    pub fn interruptions(
        &self,
        channel: &str,
        g: &AccountGeneration,
    ) -> Result<Vec<serde_json::Value>> {
        let mut stmt = self.db.prepare("SELECT i.receipt FROM interruptions i JOIN generations g USING(instance,channel,scope,revision)
            WHERE i.instance='local:peer' AND i.channel=?1 AND i.scope=?2 AND i.revision=?3
            ORDER BY i.observed DESC, i.attempt LIMIT 50")?;
        let mut receipts = Vec::new();
        for row in stmt.query_map(
            params![channel, g.account_scope, g.account_usage_revision],
            |r| r.get::<_, String>(0),
        )? {
            receipts.push(serde_json::from_str(&row?)?);
        }
        Ok(receipts)
    }

    /// Accept one official percentage observation. Use only consecutive samples
    /// for the same window incarnation. Recheck generation under the write lock.
    pub fn subscription_sample(
        &mut self,
        channel: &str,
        g: &AccountGeneration,
        window: &str,
        reset: &str,
        at: i64,
        used: u8,
    ) -> Result<Option<serde_json::Value>> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let scope = &g.account_scope;
        let rev = &g.account_usage_revision;
        let current: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM generations WHERE instance='local:peer'
             AND channel=?1 AND scope=?2 AND revision=?3)",
            params![channel, scope, rev],
            |row| row.get(0),
        )?;
        if !current {
            return Err("account_changed".into());
        }
        let valid_until = chrono::DateTime::parse_from_rfc3339(reset)
            .ok()
            .map(|d| d.timestamp());
        if used > 100 || valid_until.is_none_or(|end| end <= at) {
            return Ok(None);
        }
        let prev: Option<(i64, u8)> = tx.query_row(
            "SELECT observed,CAST(used AS INTEGER) FROM samples WHERE instance='local:peer'
             AND channel=?1 AND scope=?2 AND revision=?3 AND window=?4 AND unit='percent' AND reset=?5",
            params![channel, scope, rev, window, reset],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional()?;
        if prev.is_some_and(|(t, _)| t >= at) {
            return Ok(None);
        }
        tx.execute(
            "INSERT OR REPLACE INTO samples VALUES('local:peer',?1,?2,?3,?4,'percent',?5,?6,?7)",
            params![channel, scope, rev, window, reset, at, used],
        )?;
        tx.commit()?;
        let Some((previous_at, previous_used)) = prev else {
            return Ok(None);
        };
        let elapsed = at.saturating_sub(previous_at);
        if elapsed > 1200 || used <= previous_used {
            return Ok(None);
        }
        let projected =
            at.saturating_add(elapsed * i64::from(100 - used) / i64::from(used - previous_used));
        if valid_until.is_none_or(|end| projected >= end) {
            return Ok(None);
        }
        Ok(Some(serde_json::json!({
            "kind": "prediction", "sampleStart": previous_at, "sampleEnd": at, "estimatedLimitAt": projected
        })))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn official_cache_survives_reopen_only_for_the_same_binding_revision() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("llm-providers.json"), serde_json::json!({
            "version":2,"models":[],"channels":[{"id":"go","authMethod":"api_key","apiKeyConfigured":true}]
        }).to_string()).unwrap();
        let vault = root.join("credentials.vault.json");
        std::fs::write(&vault, "synthetic first vault revision").unwrap();
        let first = UsageAccounts::source_revision(root).unwrap();
        let key = |revision| OfficialSnapshotKey {
            channel: "go",
            mode: "both",
            scope: "binding",
            revision,
        };
        let observation = serde_json::json!({"windows":[{"id":"weekly","remainingPercent":37}]});
        {
            let mut db = UsageAccounts::open(root).unwrap();
            assert_eq!(
                db.snapshot_channel(root, "go", &first).unwrap(),
                (None, true)
            );
            db.save_official_snapshot(root, &first, key(&first), 100, &observation)
                .unwrap();
        }
        let mut db = UsageAccounts::open(root).unwrap();
        assert_eq!(
            db.official_snapshot(key(&first)).unwrap(),
            Some((100, observation.clone()))
        );
        std::fs::write(vault, "synthetic changed vault revision").unwrap();
        let next = UsageAccounts::source_revision(root).unwrap();
        assert_ne!(first, next);
        assert!(db.official_snapshot(key(&next)).unwrap().is_none());
        db.save_official_snapshot(root, &next, key(&next), 101, &observation)
            .unwrap();
        assert!(
            db.save_official_snapshot(root, &first, key(&first), 102, &observation)
                .is_err()
        );
        assert_eq!(
            db.official_snapshot(key(&next)).unwrap(),
            Some((101, observation))
        );
        assert!(db.official_snapshot(key(&first)).unwrap().is_none());
    }

    #[test]
    fn changed_account_or_revision_discards_late_samples_after_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = UsageAccounts::open(dir.path()).unwrap();
        let a = db
            .observe("local:peer", "c", Some("a"), "1")
            .unwrap()
            .unwrap();
        assert!(
            db.subscription_sample("c", &a, "5h", "1970-01-01T00:15:00Z", 1, 5)
                .unwrap()
                .is_none()
        );
        assert!(
            db.subscription_sample("c", &a, "5h", "1970-01-01T00:15:00Z", 11, 15)
                .unwrap()
                .is_some()
        );
        let frozen:peer_protocol::runtime_harness::RuntimeFrozenIdentity=serde_json::from_value(serde_json::json!({
            "runRuntimeKind":"peer","runtimeInstanceId":"local:peer","runId":"run","turnId":"turn","attemptId":"att",
            "accountScope":a.account_scope,"accountUsageRevision":a.account_usage_revision
        })).unwrap();
        let recovery = serde_json::json!({"conversationId":"work","worktreeId":"tree","kind":"quota_exhausted"});
        assert!(db.record_interruption("c", &frozen, &recovery, 12).unwrap());
        drop(db);
        let mut db = UsageAccounts::open(dir.path()).unwrap();
        assert_eq!(db.interruptions("c", &a).unwrap(), vec![recovery.clone()]);
        let b = db
            .observe("local:peer", "c", Some("b"), "2")
            .unwrap()
            .unwrap();
        assert_ne!(a, b);
        assert!(!db.record_interruption("c", &frozen, &recovery, 22).unwrap());
        assert!(db.interruptions("c", &a).unwrap().is_empty());
        assert!(db.interruptions("c", &b).unwrap().is_empty());
        assert!(
            db.subscription_sample("c", &a, "5h", "1970-01-01T00:15:00Z", 21, 30)
                .is_err()
        );
        assert!(
            db.subscription_sample("c", &b, "5h", "1970-01-01T00:15:00Z", 21, 30)
                .unwrap()
                .is_none()
        );
        let b2 = db
            .observe("local:peer", "c", Some("b"), "3")
            .unwrap()
            .unwrap();
        assert_eq!(b.account_scope, b2.account_scope);
        assert_ne!(b.account_usage_revision, b2.account_usage_revision);
        assert!(
            db.subscription_sample("c", &b, "5h", "1970-01-01T00:15:00Z", 31, 50)
                .is_err()
        );
    }
}
