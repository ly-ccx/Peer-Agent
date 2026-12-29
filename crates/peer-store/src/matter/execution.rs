use super::*;
impl MatterRead<'_> {
    pub fn execution_contract(&self, run: &str) -> MatterStoreResult<Option<Value>> {
        let record: Option<(String, String)> = self
            .db
            .query_row(
                "SELECT contract_json,contract_digest FROM run_documents WHERE scope=?1 AND (run_id=?2 OR session_id=?2) ORDER BY (run_id=?2) DESC,epoch DESC,attempt_no DESC LIMIT 1",
                params![self.scope, run],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        Ok(record.and_then(|(body, digest)| {
            if digest == format!("{:x}", Sha256::digest(body.as_bytes())) {
                serde_json::from_str(&body).ok()
            } else {
                None
            }
        }))
    }
    /// Called only by the local owner adapter. Quarantined bytes are never
    /// part of a run document, diagnostic, artifact index or export.
    pub fn isolated_output(
        &self,
        matter: &str,
        run: &str,
        epoch: u64,
    ) -> MatterStoreResult<String> {
        self.run(matter, run, epoch)?;
        let (body,digest):(String,String)=self.db.query_row(
            "SELECT body,digest FROM matter_delivery_candidates WHERE scope=? AND run_id=? AND epoch=?
             AND kind IN ('error_stub_rejected','delivery_error_suspected') ORDER BY token DESC LIMIT 1",
            params![self.scope,run,epoch],|r|Ok((r.get(0)?,r.get(1)?))
        ).optional()?.ok_or(MatterStoreError::NotFound)?;
        if format!("{:x}", Sha256::digest(body.as_bytes())) != digest {
            return Err(MatterStoreError::Unavailable);
        }
        Ok(body)
    }

    pub fn handoff_lease_fence(
        &self,
        matter: &str,
        run: &str,
    ) -> MatterStoreResult<Option<(i64, u64)>> {
        Ok(self.db.query_row("SELECT fencing_token,follow_up_epoch FROM matter_run_leases l
            WHERE l.matter_id=? AND l.run_id=? AND EXISTS(SELECT 1 FROM matters WHERE scope=? AND matter_id=l.matter_id)",
            params![matter,run,self.scope],|row|Ok((row.get(0)?,row.get(1)?))).optional()?)
    }

    pub fn pending_handoffs(&self) -> MatterStoreResult<Vec<Value>> {
        // Closing a Matter can leave the handoff in its historical brief.
        // Only an already activated successor may still need its final receipt.
        let mut stmt = self.db.prepare(
            "SELECT json_extract(document,'$.pendingHandoff.request') FROM matter_documents
             WHERE scope=? AND json_type(document,'$.pendingHandoff')='object'
               AND ((status NOT IN ('delivered','cancelled') AND cancel_settling=0)
                    OR json_extract(document,'$.pendingHandoff.phase')='activated')",
        )?;
        documents(stmt.query_map([self.scope], |row| row.get(0))?)
    }

    pub fn staged_delivery(
        &self,
        run: &str,
        epoch: u64,
        token: i64,
    ) -> MatterStoreResult<Option<String>> {
        let record:Option<(String,String)>=self.db.query_row("SELECT body,digest FROM matter_delivery_candidates WHERE scope=? AND run_id=? AND epoch=? AND token=? AND kind='explicit'",params![self.scope,run,epoch,token],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        record
            .map(|(body, digest)| {
                if digest == format!("{:x}", Sha256::digest(body.as_bytes())) {
                    Ok(body)
                } else {
                    Err(MatterStoreError::Unavailable)
                }
            })
            .transpose()
    }
}
impl MatterWrite<'_> {
    pub fn stage_delivery(
        &self,
        run: &str,
        epoch: u64,
        token: i64,
        kind: &str,
        body: &str,
    ) -> MatterStoreResult<bool> {
        Ok(self.db.execute(
            "INSERT OR IGNORE INTO matter_delivery_candidates VALUES(?,?,?,?,?,?,?)",
            params![
                self.scope,
                run,
                epoch,
                token,
                kind,
                body,
                format!("{:x}", Sha256::digest(body.as_bytes()))
            ],
        )? == 1)
    }
    pub fn consume_repair(&self, turn: &str) -> MatterStoreResult<bool> {
        let fence = self.fence.ok_or(MatterStoreError::Unavailable)?;
        if turn.is_empty() {
            return Err(MatterStoreError::Invalid);
        }
        let digest = format!("{:x}", Sha256::digest(turn.as_bytes()));
        Ok(self.db.execute(
            "INSERT INTO control_operations VALUES(?1,'reply-repair',?2,'consume_repair',?3,'committed',?2,'{}',?4)
             ON CONFLICT(scope,principal,operation_id) DO NOTHING",
            params![self.scope,turn,digest,fence.now],
        )? == 1)
    }
    pub fn advance_successor(
        &self,
        previous: &str,
        op: &str,
        phase: &str,
        next: Option<&str>,
    ) -> MatterStoreResult<bool> {
        let changed = match phase {
            "prepared" => self.db.execute(
                "INSERT OR IGNORE INTO matter_successors VALUES(?,?,?,'prepared',NULL)",
                params![self.scope, previous, op],
            )?,
            "abort" => self.db.execute(
                "DELETE FROM matter_successors WHERE scope=? AND previous=? AND operation=? AND phase='prepared'",
                params![self.scope, previous, op],
            )?,
            "abort_stopping_old" => self.db.execute(
                "DELETE FROM matter_successors WHERE scope=? AND previous=? AND operation=? AND phase='stopping_old' AND successor IS NULL",
                params![self.scope, previous, op],
            )?,
            "stopping_old" | "activated" => {
                let expected=if phase=="activated" {"stopping_old"} else {"prepared"};
                if (phase=="activated")!=next.is_some() {return Err(MatterStoreError::Invalid)}
                self.db.execute(
                    "UPDATE matter_successors SET phase=?,successor=?
                     WHERE scope=? AND previous=? AND operation=? AND phase=?",
                    params![phase, next, self.scope, previous, op,expected],
                )?
            }
            _ => return Err(MatterStoreError::Invalid),
        };
        Ok(changed == 1)
    }
    pub fn reserve_dispatch(
        &self,
        key: &str,
        op: &str,
        fingerprint: &str,
    ) -> MatterStoreResult<Option<Value>> {
        self.db.execute("DELETE FROM matter_dispatch_slots WHERE scope=?1 AND anchor_key=?2 AND run_id IS NOT NULL
          AND EXISTS(SELECT 1 FROM matter_runs r WHERE r.scope=?1 AND r.session_id=matter_dispatch_slots.run_id)
          AND NOT EXISTS(SELECT 1 FROM matter_runs r WHERE r.scope=?1 AND r.session_id=matter_dispatch_slots.run_id AND r.state!='settled')
          AND NOT EXISTS(SELECT 1 FROM matter_successors s WHERE s.scope=?1 AND s.previous=matter_dispatch_slots.run_id AND s.phase!='activated')",params![self.scope,key])?;
        if self.db.query_row("SELECT EXISTS(SELECT 1 FROM matter_dispatch_slots WHERE scope=? AND operation=? AND (anchor_key!=? OR fingerprint!=?))",params![self.scope,op,key,fingerprint],|r|r.get::<_,bool>(0))?{
           return Err(MatterStoreError::OperationConflict)
        }
        if self.db.execute(
            "INSERT OR IGNORE INTO matter_dispatch_slots(scope,anchor_key,operation,fingerprint) VALUES(?,?,?,?)",
            params![self.scope, key, op,fingerprint],
        )? == 1
        {
            return Ok(None);
        }
        let (owner, receipt): (String, Option<String>) = self.db.query_row(
            "SELECT operation,receipt FROM matter_dispatch_slots WHERE scope=? AND anchor_key=?",
            params![self.scope, key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(Some(
            receipt
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_else(|| serde_json::json!({"operationId":owner,"pending":true})),
        ))
    }
    pub fn finish_dispatch(&self, key: &str, op: &str, receipt: &Value) -> MatterStoreResult<()> {
        self.db.execute("UPDATE matter_dispatch_slots SET run_id=?,receipt=? WHERE scope=? AND anchor_key=? AND operation=?",params![receipt["runId"].as_str(),encode(receipt)?,self.scope,key,op])?;
        Ok(())
    }
}
