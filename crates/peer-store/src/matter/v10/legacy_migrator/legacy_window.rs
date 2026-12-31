//! Immutable legacy display ranges. Raw messages and their individual anchors remain intact.
mod denials;
mod handoff;
use super::*;
pub(in crate::matter::v10) use denials::protected_stop;

pub fn host_failure_window_key(row: &Value) -> Option<String> {
    if row["kind"] != "system_card"
        || row["card"] != "agent_unavailable"
        || !row["turnKind"].is_null()
    {
        return None;
    }
    let [card] = row["cards"].as_array()?.as_slice() else {
        return None;
    };
    if card["kind"] != "agent_unavailable" {
        return None;
    }
    let [anchor] = row["replyTo"].as_array()?.as_slice() else {
        return None;
    };
    let anchor = anchor.as_str().filter(|anchor| !anchor.trim().is_empty())?;
    let code = row["meta"]["errorCode"]
        .as_str()
        .filter(|code| !code.trim().is_empty())?;
    Some(json!([anchor, "agent_unavailable", code]).to_string())
}

pub fn breaks_host_failure_run(row: &Value) -> bool {
    // The legacy host wrote a synthetic 0 ms error turn after each
    // fallback card. An actual user attempt can end a run even if it
    // finishes without a public reply.
    row["kind"] == "agent_turn"
        && row["turnKind"] == "user"
        && (row["runtimeIdentity"].is_object()
            || row["traceRef"].is_string()
            || row["rounds"]
                .as_array()
                .is_some_and(|rounds| !rounds.is_empty())
            || row["publicUpdates"]
                .as_array()
                .is_some_and(|updates| !updates.is_empty())
            || row["meta"]["diagnosticTiming"]["outcome"]
                .as_str()
                .is_some_and(|outcome| outcome != "error")
            || row["meta"]["diagnosticTiming"]["durationMs"]
                .as_u64()
                .is_some_and(|duration| duration > 0))
}

#[derive(Serialize, serde::Deserialize)]
struct Edge {
    seq: i64,
    id: String,
    digest: String,
    time: String,
}

#[derive(Serialize, serde::Deserialize)]
struct Range {
    logical: String,
    source: String,
    key_digest: String,
    first: Edge,
    last: Edge,
    count: i64,
}

fn locator(l: &str, seq: i64) -> String {
    format!("{}:{seq:020}", hash(l.as_bytes()))
}

impl Range {
    fn persist_or_verify(self, tx: &Connection, w: &str, verify: bool) -> Result<i64> {
        if self.count < 2 {
            return Ok(0);
        }
        let raw = serde_json::to_string(&self)?;
        if verify {
            if !tx.prepare_cached("SELECT 1 FROM legacy_map WHERE workspace_id=? AND kind='failure_range' AND old_key=? AND new_id=? AND source_digest=? AND proof_json=? AND disposition='mapped'")?.exists(params![w,locator(&self.logical,self.first.seq),self.last.id,hash(raw.as_bytes()),raw])?{return Err(Error::DigestConflict)}
            return Ok(1);
        }
        tx.execute(
            "INSERT INTO legacy_map VALUES(?,'failure_range',?,?,?,?,'mapped')",
            params![
                w,
                locator(&self.logical, self.first.seq),
                self.last.id,
                hash(raw.as_bytes()),
                raw
            ],
        )?;
        Ok(1)
    }
}

// Called once, in the final offline segment transaction, after all interrupted
// batches have resumed. A group can straddle any number of physical segments.
pub(in crate::matter::v10) fn seal_ranges(tx: &Connection, w: &str, l: &str) -> Result<()> {
    ranges(tx, w, l, false).map(|_| ())
}

pub(in crate::matter::v10) fn verify_ranges(tx: &Connection, w: &str) -> Result<()> {
    let mut verified = 0;
    for l in tx
        .prepare("SELECT logical_conversation_id FROM logical_conversations WHERE workspace_id=?")?
        .query_map([w], |r| r.get::<_, String>(0))?
    {
        verified += ranges(tx, w, &l?, true)?;
    }
    if verified
        != tx.query_row(
            "SELECT count(*) FROM legacy_map WHERE workspace_id=? AND kind='failure_range'",
            [w],
            |r| r.get::<_, i64>(0),
        )?
    {
        return Err(Error::Corrupt);
    }
    Ok(())
}

fn ranges(tx: &Connection, w: &str, l: &str, verify: bool) -> Result<i64> {
    let mut count = 0;
    let mut q=tx.prepare("SELECT seq,deterministic_message_id,payload_json,payload_digest FROM timeline_outbox
        WHERE target_logical_conversation_id=? AND entity_kind='legacy' AND purpose='history' ORDER BY seq")?;
    let mut rows = q.query([l])?;
    let mut group: Option<Range> = None;
    while let Some(row) = rows.next()? {
        let raw: String = row.get(2)?;
        let digest: String = row.get(3)?;
        if hash(raw.as_bytes()) != digest {
            return Err(Error::DigestConflict);
        }
        let p: Value = serde_json::from_str(&raw)?;
        let m = &p["message"];
        let source = p["source"]["source_legacy_conversation_id"]
            .as_str()
            .ok_or(Error::Corrupt)?;
        let key = host_failure_window_key(m).map(|s| hash(s.as_bytes()));
        if let Some(g) = group.as_ref()
            && (g.source != source
                || breaks_host_failure_run(m)
                || (m["kind"] != "agent_turn" && key.as_ref() != Some(&g.key_digest)))
            && let Some(old) = group.take()
        {
            count += old.persist_or_verify(tx, w, verify)?;
        }
        if let Some(key_digest) = key {
            let edge = Edge {
                seq: row.get(0)?,
                id: row.get(1)?,
                digest,
                time: m["createdAt"].as_str().unwrap_or_default().to_owned(),
            };
            if let Some(g) = group.as_mut() {
                g.last = edge;
                g.count += 1;
            } else {
                group = Some(Range {
                    logical: l.into(),
                    source: source.into(),
                    key_digest,
                    first: Edge {
                        seq: edge.seq,
                        id: edge.id.clone(),
                        digest: edge.digest.clone(),
                        time: edge.time.clone(),
                    },
                    last: edge,
                    count: 1,
                });
            }
        }
    }
    if let Some(g) = group {
        count += g.persist_or_verify(tx, w, verify)?;
    }
    Ok(count)
}

pub struct InteractionSnapshot<'a> {
    tx: rusqlite::Transaction<'a>,
    workspace: String,
    bot: String,
    logical: String,
    before: i64,
    root: PathBuf,
}
impl MatterKernelV10 {
    pub fn interaction_snapshot(
        &self,
        w: &str,
        bot: &str,
        l: &str,
        before: Option<&str>,
    ) -> Result<InteractionSnapshot<'_>> {
        let tx = self.db.unchecked_transaction()?;
        crate::matter::erasure::check_pending(&tx).map_err(|_| Error::Fenced)?;
        super::foreground::head(&tx, w, bot, l)?;
        let mut snap = InteractionSnapshot {
            tx,
            workspace: w.into(),
            bot: bot.into(),
            logical: l.into(),
            before: i64::MAX,
            root: self.root.clone(),
        };
        if let Some(id) = before {
            let row = snap.message(id)?;
            let seq = row["seq"].as_i64().ok_or(Error::Corrupt)?;
            snap.before = snap.range(&row)?.map_or(seq, |g| g.first.seq);
        }
        Ok(snap)
    }
}
impl InteractionSnapshot<'_> {
    pub fn hidden_internal_input_refs(
        &self,
        refs: &[String],
    ) -> Result<std::collections::HashSet<String>> {
        super::autonomous::query_hidden_internal_input_refs(&self.tx, &self.logical, refs)
    }

    /// Stable across cursors. The window validator remains query-specific.
    pub fn source_revision(&self) -> Result<String> {
        let revision:String=self.tx.query_row("SELECT json_array(l.logical_conversation_id,l.revision,l.next_seq,w.generation,w.projection_seq)
          FROM logical_conversations l JOIN workspace_writer w USING(workspace_id)
          WHERE l.workspace_id=? AND l.bot_id=? AND l.logical_conversation_id=?",params![self.workspace,self.bot,self.logical],|r|r.get(0))?;
        Ok(hash(revision.as_bytes()))
    }

    pub fn message(&self, id: &str) -> Result<Value> {
        indexed_message(&self.tx, &self.root, &self.logical, id)
    }
    /// Read-only references from an imported main conversation. Never use
    /// these as live worker, task-delivery or memory-promotion credentials.
    pub fn legacy_query_turns(&self, refs: &[String]) -> Result<Vec<Value>> {
        if refs.is_empty() || refs.len() > 100 {
            return Err(Error::Invalid);
        }
        let mut q=self.tx.prepare_cached("SELECT t.deterministic_message_id,m.source_digest,m.proof_json
          FROM timeline_outbox t JOIN legacy_map m ON m.new_id=t.deterministic_message_id AND m.kind='message'
          AND m.workspace_id=?1 AND m.disposition='mapped' AND m.old_key=t.entity_id
          WHERE t.target_logical_conversation_id=?2 AND t.entity_kind='legacy' AND t.purpose='history'
          AND m.proof_json->>'bot_id'=?3 AND t.payload_json->>'$.message.kind'='agent_turn'
          AND EXISTS (SELECT 1 FROM legacy_map s WHERE s.workspace_id=?1 AND s.kind='source' AND s.new_id=?2
          AND s.disposition='mapped' AND s.proof_json->>'$[0].scope.bot_id'=?3
          AND s.proof_json->>'$[0].conversation'=m.proof_json->>'source_legacy_conversation_id'
          AND s.proof_json->>'$[0].kind' IN ('Root','H') AND s.proof_json->>'$[1].digest'=s.source_digest)
          AND EXISTS (SELECT 1 FROM json_each(t.payload_json,'$.message.segments') seg
          JOIN json_each(?4) r ON r.value='tool-result://'||(seg.value->>'toolCallId')
          WHERE seg.value->>'type'='tool-call') LIMIT 101")?;
        let mut rows = q.query(params![
            self.workspace,
            self.logical,
            self.bot,
            json!(refs).to_string()
        ])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let item = self.message(&r.get::<_, String>(0)?)?;
            let payload = &item["payload"];
            let message = &payload["message"];
            if out.len() == 100
                || payload["source"] != serde_json::from_str::<Value>(&r.get::<_, String>(2)?)?
                || message["id"] != payload["source"]["original_message_id"]
                || hash(message.to_string().as_bytes()) != r.get::<_, String>(1)?
            {
                return Err(Error::DigestConflict);
            }
            out.push(message.clone());
        }
        Ok(out)
    }
    fn range(&self, row: &Value) -> Result<Option<Range>> {
        if row["entityKind"] != "legacy" {
            return Ok(None);
        }
        let seq = row["seq"].as_i64().ok_or(Error::Corrupt)?;
        let mut q=self.tx.prepare_cached("SELECT old_key,new_id,source_digest,proof_json,disposition FROM legacy_map
            WHERE workspace_id=? AND kind='failure_range' AND old_key BETWEEN ? AND ? ORDER BY old_key DESC LIMIT 1")?;
        let mut rows = q.query(params![
            self.workspace,
            locator(&self.logical, 0),
            locator(&self.logical, seq)
        ])?;
        let Some(r) = rows.next()? else {
            return Ok(None);
        };
        let raw: String = r.get(3)?;
        if hash(raw.as_bytes()) != r.get::<_, String>(2)? {
            return Err(Error::DigestConflict);
        }
        let g: Range = serde_json::from_str(&raw)?;
        if g.logical != self.logical
            || locator(&g.logical, g.first.seq) != r.get::<_, String>(0)?
            || g.last.id != r.get::<_, String>(1)?
            || r.get::<_, String>(4)? != "mapped"
            || g.count < 2
            || g.last.seq <= g.first.seq
        {
            return Err(Error::Corrupt);
        }
        if seq > g.last.seq {
            return Ok(None);
        }
        if row["payload"]["source"]["source_legacy_conversation_id"] != g.source {
            return Err(Error::Fenced);
        }
        for e in [&g.first, &g.last] {
            let m = self.message(&e.id)?;
            if m["seq"] != e.seq
                || m["digest"] != e.digest
                || m["entityKind"] != "legacy"
                || m["payload"]["source"]["source_legacy_conversation_id"] != g.source
                || host_failure_window_key(&m["payload"]["message"])
                    .is_none_or(|k| hash(k.as_bytes()) != g.key_digest)
            {
                return Err(Error::DigestConflict);
            }
        }
        Ok(Some(g))
    }
    pub fn seek_before(&mut self, seq: u64) -> Result<()> {
        self.before = i64::try_from(seq).map_err(|_| Error::Invalid)?;
        if self.before <= 0 {
            return Err(Error::Invalid);
        }
        Ok(())
    }
    /// Only first admissions that have not yet reached the public segment
    /// need an echo. Retries keep the already delivered anchor.
    pub fn pending_inputs(&self) -> Result<(Vec<Value>, usize, u32)> {
        let mut q=self.tx.prepare("SELECT a.input_id,t.payload_json,t.payload_digest,count(*) OVER()
        FROM turn_attempts a JOIN timeline_outbox t ON t.target_logical_conversation_id=a.logical_conversation_id AND t.deterministic_message_id=a.input_ref
        WHERE a.logical_conversation_id=? AND a.attempt_kind='foreground' AND a.state IN ('queued','preparing','running','failed','effect_unknown') AND a.parent_attempt_id IS NULL
        AND t.entity_kind='input' AND t.purpose='input' AND t.state NOT IN ('committed','acked')
        AND coalesce(t.payload_json->>'surface','') NOT IN ('decision_gate','autonomous_wake')
        ORDER BY t.seq DESC LIMIT 50")?;
        let mut rows = q.query([&self.logical])?;
        let mut inputs = Vec::new();
        let mut total = 0;
        while let Some(r) = rows.next()? {
            let raw: String = r.get(1)?;
            if hash(raw.as_bytes()) != r.get::<_, String>(2)? {
                return Err(Error::DigestConflict);
            }
            let p: Value = serde_json::from_str(&raw)?;
            let expected_input: String = r.get(0)?;
            let m = if p["message"].is_object() {
                let m = &p["message"];
                if m["inputId"] != expected_input
                    || m["role"] != "user"
                    || m["kind"] != "user_input"
                {
                    return Err(Error::Corrupt);
                }
                m.clone()
            } else if p["input"] == expected_input && p["text"].is_string() {
                json!({
                    "inputId": expected_input,
                    "role": "user",
                    "kind": "user_input",
                    "content": p["text"],
                    "createdAt": p["createdAt"],
                    "surface": p["surface"].as_str().unwrap_or("desktop"),
                })
            } else {
                return Err(Error::Corrupt);
            };
            inputs.push(m);
            total = r.get(3)?;
        }
        inputs.reverse();
        let blocked=self.tx.query_row("SELECT count(*) FROM turn_attempts a WHERE logical_conversation_id=? AND attempt_kind='foreground' AND state='failed' AND retryable=1 AND failure_cause_code='MODEL_LOAD_FAILED' AND superseded_by_attempt_id IS NULL AND NOT EXISTS(SELECT 1 FROM turn_attempts n WHERE n.parent_attempt_id=a.attempt_id)",[&self.logical],|r|r.get(0))?;
        Ok((inputs, total, blocked))
    }
    pub fn previous_raw(&mut self) -> Result<Option<Value>> {
        let id:Option<String>=self.tx.prepare_cached("SELECT deterministic_message_id FROM timeline_outbox INDEXED BY timeline_durable
            WHERE target_logical_conversation_id=? AND seq<? AND state IN ('acked','committed') ORDER BY seq DESC LIMIT 1")?
            .query_row(params![self.logical,self.before],|r|r.get(0)).optional()?;
        let Some(id) = id else { return Ok(None) };
        let row = self.message(&id)?;
        self.before = row["seq"].as_i64().ok_or(Error::Corrupt)?;
        Ok(Some(row))
    }
    pub fn previous(&mut self) -> Result<Option<Value>> {
        let Some(mut row) = self.previous_raw()? else {
            return Ok(None);
        };
        let id = row["id"].as_str().ok_or(Error::Corrupt)?;
        if let Some(g) = self.range(&row)? {
            if g.last.id != id {
                return Err(Error::Corrupt);
            }
            self.before = g.first.seq;
            row["collapsedDuplicates"] = json!({"count":g.count,"firstAt":g.first.time,"lastAt":g.last.time,"firstId":g.first.id});
        }
        if row["entityKind"] == "attempt" && row["purpose"] == "answer" {
            super::direct_quote::attach_retry_preview(&self.tx, &self.logical, &mut row)?;
        }
        Ok(Some(row))
    }
    pub fn linked_turn(&self, row: &Value) -> Result<Option<Value>> {
        if row["entityKind"] != "legacy" {
            return Ok(None);
        }
        let p = &row["payload"];
        let Some(id) = p["message"]["turnId"].as_str() else {
            return Ok(None);
        };
        let source = p["source"]["source_legacy_conversation_id"]
            .as_str()
            .ok_or(Error::Corrupt)?;
        let mut q=self.tx.prepare_cached("SELECT new_id FROM legacy_map WHERE workspace_id=? AND kind='message' AND disposition='mapped'
            AND proof_json->>'bot_id'=? AND proof_json->>'source_legacy_conversation_id'=? AND proof_json->>'original_message_id'=? LIMIT 2")?;
        let mut rows = q.query(params![self.workspace, self.bot, source, id])?;
        let Some(r) = rows.next()? else {
            return Ok(None);
        };
        let anchor: String = r.get(0)?;
        if rows.next()?.is_some() {
            return Err(Error::Fenced);
        }
        let turn = self.message(&anchor)?;
        let p = &turn["payload"];
        if p["source"]["source_legacy_conversation_id"] != source
            || p["source"]["original_message_id"] != id
        {
            return Err(Error::Fenced);
        }
        Ok((p["message"]["kind"] == "agent_turn").then_some(turn))
    }
}

/// Read a single indexed fact under the caller's existing read or write fence.
pub(in crate::matter::v10) fn indexed_message(
    tx: &Connection,
    root: &std::path::Path,
    logical: &str,
    id: &str,
) -> Result<Value> {
    let mut q=tx.prepare_cached("SELECT t.seq,t.entity_kind,t.entity_id,t.purpose,t.payload_json,t.payload_digest,i.payload_digest,s.segment_no,i.end_offset,
            coalesce((SELECT max(end_offset) FROM message_index p WHERE p.segment_id=i.segment_id AND p.end_offset<i.end_offset),0)
            FROM timeline_outbox t JOIN message_index i ON i.message_id=t.deterministic_message_id
            JOIN conversation_segments s ON s.segment_id=i.segment_id AND s.logical_conversation_id=t.target_logical_conversation_id
            WHERE t.deterministic_message_id=? AND t.target_logical_conversation_id=? AND t.state IN ('acked','committed')")?;
    let mut rows = q.query(params![id, logical])?;
    let r = rows.next()?.ok_or(Error::Fenced)?;
    let raw: String = r.get(4)?;
    let digest = hash(raw.as_bytes());
    if digest != r.get::<_, String>(5)? || digest != r.get::<_, String>(6)? {
        return Err(Error::DigestConflict);
    }
    let path = root
        .join(hash(logical.as_bytes()))
        .join(format!("{}.jsonl", r.get::<_, i64>(7)?));
    let mut item = timeline_bytes::read(
        &mut std::fs::File::open(path)?,
        r.get(9)?,
        r.get(8)?,
        id,
        logical,
        r.get(0)?,
        &digest,
    )?;
    item["entityKind"] = json!(r.get::<_, String>(1)?);
    item["entityId"] = json!(r.get::<_, String>(2)?);
    item["purpose"] = json!(r.get::<_, String>(3)?);
    super::projection::attach_failure_origin(tx, logical, &mut item)?;
    Ok(item)
}
