//! Install the replay fence first. A retry uses the same HMAC and journal
//! identity, including after physical removal of the last source document.
use super::*;

impl MemoryGovernance {
    pub fn purged_ids<'a>(
        root: &Path,
        scope: &MemoryScopeKey,
        key: &[u8; 32],
        ids: impl Iterator<Item = &'a str>,
    ) -> Result<std::collections::HashSet<String>> {
        Self::with_existing_reader(root, |conn| {
            let tx = conn.unchecked_transaction()?;
            let mut denied = std::collections::HashSet::new();
            for id in ids {
                if purged(&tx, scope, &purge_token(key, scope, id))? {
                    denied.insert(id.to_owned());
                }
            }
            Ok(denied)
        })?
        .ok_or(Code::MemoryGovernanceUnavailable)
    }

    pub fn begin_purge(
        &self,
        scope: &MemoryScopeKey,
        id: &str,
        at: i64,
        sources: &[String],
    ) -> Result<()> {
        safe_id(id)?;
        let token = self.purge_token(scope, id);
        let op = format!("purge-{}", MemoryRevision::from_bytes(&token).as_str());
        self.write(&|| false, |tx| {
            for source in sources {
                let key = self.purge_token(scope, &format!("replay:{source}"));
                tx.execute(
                    "INSERT OR IGNORE INTO purged_refs VALUES(?,?)",
                    params![scope.as_str(), key],
                )?;
            }
            if tx.execute(
                "INSERT OR IGNORE INTO purged_refs VALUES(?,?)",
                params![scope.as_str(), token],
            )? != 0
            {
                advance_epoch(tx, scope)?;
            }
            tx.execute(
                "INSERT OR IGNORE INTO
                 audit_log(operation_id,step,scope_key,kind,actor_ref,target_id,state,occurred_ms)
                 VALUES(?,0,?,'purge','local-user',?,'prepared',?)",
                params![op, scope.as_str(), id, at],
            )?;
            Ok(())
        })
    }

    pub fn admits_source_event(&self, scope: &MemoryScopeKey, source: &str) -> Result<bool> {
        self.read(|c| {
            Ok(!purged(
                c,
                scope,
                &self.purge_token(scope, &format!("replay:{source}")),
            )?)
        })
    }

    pub fn pending_purges(home: &Path, scope: &MemoryScopeKey) -> Result<Vec<String>> {
        Ok(Self::with_existing_reader(home, |c| {
            let mut q = c.prepare(
                "SELECT target_id FROM audit_log WHERE scope_key=? AND kind='purge' AND
                 state='prepared' ORDER BY occurred_ms",
            )?;
            Ok(q.query_map([scope.as_str()], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?)
        })?
        .unwrap_or_default())
    }

    pub fn finish_purge(&self, scope: &MemoryScopeKey, id: &str) -> Result<()> {
        let token = self.purge_token(scope, id);
        let op = format!("purge-{}", MemoryRevision::from_bytes(&token).as_str());
        self.write(&|| false, |tx| {
            if !purged(tx,scope,&token)? {
                return Err(Code::NotEligible.into());
            }
            tx.execute_batch("CREATE TEMP TABLE owners AS SELECT owner_kind,owner_key FROM memory_links WHERE 0;")?;
            tx.execute("INSERT INTO owners SELECT DISTINCT owner_kind,owner_key FROM memory_links WHERE
                 scope_key=? AND id=?",params![scope.as_str(),id])?;
            // Older review records can carry the learned reference inside their
            // typed result without a reverse link (including project-to-global promotion).
            tx.execute("INSERT INTO owners SELECT 'candidate',json_array(scope_key,candidate_id) FROM
                 candidates WHERE CASE WHEN json_valid(CAST(payload AS TEXT)) THEN
                 json_extract(CAST(payload AS TEXT),'$.learned.scopeKey')=? AND
                 json_extract(CAST(payload AS TEXT),'$.learned.id')=? ELSE 0 END",params![scope.as_str(),id])?;
            // Migration mappings contain exact IDs and file names. Keep their
            // original offsets for historical accounting but remove locators.
            let migrations = tx.prepare("SELECT source_key, receipt FROM migration_state WHERE scope_key=? AND receipt IS NOT
                 NULL")?
                .query_map([scope.as_str()], |row| Ok((row.get::<_,String>(0)?, row.get::<_,Vec<u8>>(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (source, bytes) in migrations {
                let mut receipt: serde_json::Value = from_json(&bytes)?;
                let mut changed = false;
                for line in receipt["lines"].as_array_mut().into_iter().flatten() {
                    if line["legacyId"] == id || line["targetRef"]["id"] == id {
                        if let Some(fields) = line.as_object_mut() {
                            for key in ["legacyId","targetRef","targetFilename","legacyRevision","legacyStatus","previousOffset","aliases"] {
                                fields.remove(key);
                            }
                        }
                        line["safeStatus"] = "purged".into();
                        changed = true;
                    }
                }
                if changed {
                    tx.execute("UPDATE migration_state SET receipt=? WHERE scope_key=? AND source_key=?",params![safe_json(&receipt)?,scope.as_str(),source])?;
                }
            }
            // Guide CAS remains a committed host write. Only a matching
            // preimage is discarded; rollback cannot restore the erased line.
            tx.execute("UPDATE audit_log SET prior_image=NULL WHERE scope_key=? AND kind='markdown_write'
                 AND json_extract(CAST(safe_receipt AS TEXT),'$.name')='MEMORY.md' AND
                 instr(CAST(prior_image AS TEXT),?)>0",params![scope.as_str(),format!("· `{id}`")])?;
            // Retain opaque replay fences for linked queue identities as well.
            let candidates=tx.prepare("SELECT scope_key,candidate_id FROM candidates WHERE
                 json_array(scope_key,candidate_id) IN(SELECT owner_key FROM owners WHERE
                 owner_kind='candidate') OR (scope_key=? AND candidate_id=?)")?.query_map(params![scope.as_str(),id],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
            for (owner,candidate) in candidates{
                let owner=MemoryScopeKey::try_from(owner)?;
                tx.execute("INSERT OR IGNORE INTO purged_refs VALUES(?,?)",params![owner.as_str(),self.purge_token(&owner,&candidate)])?;
            }
            tx.execute("DELETE FROM snapshots WHERE snapshot_id IN(SELECT owner_key FROM owners WHERE
                 owner_kind='snapshot')",[])?;
            tx.execute("DELETE FROM candidates WHERE (scope_key=?1 AND candidate_id=?2) OR
                 json_array(scope_key,candidate_id) IN(SELECT owner_key FROM owners WHERE
                 owner_kind='candidate') OR candidate_id IN(SELECT owner_key FROM owners WHERE
                 owner_kind='draft')",params![scope.as_str(),id])?;
            tx.execute("DELETE FROM audit_log WHERE operation_id!=?3 AND ((scope_key=?1 AND target_id=?2) OR
                 ('memory-write:'||operation_id||':'||step) IN(SELECT owner_key FROM owners WHERE
                 owner_kind='audit'))",params![scope.as_str(),id,op])?;
            tx.execute("DELETE FROM memory_links WHERE (scope_key=? AND id=?) OR (owner_kind,owner_key)
                 IN(SELECT * FROM owners)",params![scope.as_str(),id])?;
            tx.execute("DELETE FROM revoked_versions WHERE scope_key=? AND id=?",params![scope.as_str(),id])?;
            tx.execute("UPDATE audit_log SET kind='purged', state='prepared', target_id=NULL WHERE
                 operation_id=? AND step=0", [&op])?;
            Ok(())
        })?;
        self.compact_purges(scope)
    }

    pub fn requires_purge_compaction(home: &Path, scope: &MemoryScopeKey) -> Result<bool> {
        Ok(Self::with_existing_reader(home, |c| {
            Ok(c.query_row(
                "SELECT EXISTS(SELECT 1 FROM audit_log WHERE scope_key=? AND kind='purged' AND
                 state='prepared')",
                [scope.as_str()],
                |r| r.get(0),
            )?)
        })?
        .unwrap_or(false))
    }

    pub fn compact_purges(&self, scope: &MemoryScopeKey) -> Result<()> {
        self.read(|conn| {
            let checkpoint = || -> DbResult<()> {
                let busy: i64 =
                    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
                if busy != 0 {
                    return Err(OperationError::Busy);
                }
                Ok(())
            };
            checkpoint()?;
            conn.execute_batch("PRAGMA secure_delete=ON; VACUUM")?;
            checkpoint()
        })?;
        self.write(&|| false, |tx| {
            tx.execute(
                "UPDATE audit_log SET state='committed' WHERE scope_key=? AND kind='purged' AND
                 state='prepared'",
                [scope.as_str()],
            )?;
            Ok(())
        })
    }
}
