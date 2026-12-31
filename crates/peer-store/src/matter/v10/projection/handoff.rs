//! A page limits IO, never the conversation handed to another model.
//! Pin one WAL snapshot and use the normal verified timeline decoder.
use super::*;

/// The marker, inherited public history and the rows it covers belong to
/// one snapshot. Do not mix a newer handoff with an older visibility range.
pub struct HandoffHistory<T> {
    pub rows: Vec<T>,
    pub marker: Option<(i64, Value)>,
    pub prior: Option<peer_protocol::runtime_harness::ContextHandoffPack>,
}

impl MatterKernelV10 {
    /// A completed turn may still be in the durable outbox. Advance only
    /// through the frozen source range with the normal fenced appender.
    /// Never substitute an unverified payload or expose a partial prefix.
    pub fn prepare_handoff_history(
        &mut self,
        fence: Fence,
        bot: &str,
        logical: &str,
        generation: i64,
        before: Option<&str>,
    ) -> Result<()> {
        let h = foreground::head(&self.db, fence.workspace, bot, logical)?;
        if h.generation != generation {
            return Err(Error::Fenced);
        }
        let end = handoff_end(&self.db, logical, &h, before)?;
        // Capture a finite upper bound, even when new inputs keep arriving.
        let count: i64 = self.db.query_row(
            "SELECT count(*) FROM timeline_outbox WHERE target_logical_conversation_id=?
             AND seq<? AND state!='acked'",
            params![logical, end],
            |r| r.get(0),
        )?;
        for _ in 0..count {
            if !self
                .db
                .prepare(
                    "SELECT 1 FROM timeline_outbox WHERE target_logical_conversation_id=?
                 AND seq>=? AND seq<? AND state NOT IN ('committed','acked')",
                )?
                .exists(params![logical, h.first_seq, end])?
            {
                break;
            }
            if self.commit_next_timeline_item(fence, logical)?.is_none() {
                break;
            }
        }
        Ok(())
    }

    pub fn read_handoff_history<T>(
        &self,
        w: &str,
        bot: &str,
        logical: &str,
        generation: i64,
        before: Option<&str>,
        mut project: impl FnMut(Value) -> Result<Option<T>>,
    ) -> Result<HandoffHistory<T>> {
        let tx = self.db.unchecked_transaction()?;
        let head = foreground::head(&tx, w, bot, logical)?;
        if head.generation != generation {
            return Err(Error::Fenced);
        }
        let mut cursor = before.map(str::to_owned);
        let mut end = handoff_end(&tx, logical, &head, before)?;
        // A preview must not publish pending data. A contiguous tail of
        // verified, never-claimed draft inputs is outside public history;
        // handoff_queue still fences it for admission and explicit discard.
        if before.is_none() {
            let queue = crate::matter::v10::handoff::inspect(&tx, logical, &head)?;
            if !queue.discardable.is_empty() {
                let mut tail = tx.prepare(
                    "SELECT t.seq,a.attempt_id,a.version,t.deterministic_message_id
                     FROM timeline_outbox t JOIN turn_attempts a ON
                       a.logical_conversation_id=t.target_logical_conversation_id AND a.input_ref=t.deterministic_message_id
                     WHERE t.target_logical_conversation_id=?1 AND t.seq>=?2 AND t.seq<?3
                       AND t.state='pending' AND a.state='queued' ORDER BY t.seq DESC")?;
                let mut queued = tail.query(params![logical, head.first_seq, end])?;
                while let Some(item) = queued.next()? {
                    let seq: i64 = item.get(0)?;
                    if seq != end - 1 || !queue.discardable.contains(&(item.get(1)?, item.get(2)?))
                    {
                        break;
                    }
                    end = seq;
                    cursor = Some(item.get(3)?);
                }
            }
        }
        let marker = tx
            .query_row(
                "SELECT t.seq,r.record_json,r.digest FROM foreground_execution_records r
             JOIN turn_attempts a USING(logical_conversation_id,attempt_id)
             JOIN input_admissions i USING(logical_conversation_id,input_id)
             JOIN timeline_outbox t ON t.deterministic_message_id=i.input_ref
               AND t.target_logical_conversation_id=i.logical_conversation_id
             WHERE i.logical_conversation_id=?1 AND i.generation=?2 AND r.generation=?2
               AND i.binding_json->>'bot'=?3 AND t.seq>=?4 AND t.seq<?5
               AND a.state='answered' AND a.attempt_kind='foreground'
               AND json_type(t.payload_json,'$.matterId') IS NULL
               AND r.record_json->>'kind'='context_compaction'
             ORDER BY t.seq DESC, r.rowid DESC LIMIT 1",
                params![logical, generation, bot, head.first_seq, end],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?
            .map(|(seq, raw, digest)| -> Result<_> {
                if hash(raw.as_bytes()) != digest {
                    return Err(Error::DigestConflict);
                }
                let value: Value = serde_json::from_str(&raw)?;
                if !value["_compaction"].is_object() {
                    return Err(Error::Corrupt);
                }
                Ok((seq, value))
            })
            .transpose()?;
        let mut kept = Vec::new();
        while end > head.first_seq {
            let n = (end - head.first_seq).min(100) as usize;
            let page = self.conversation_window_in(&tx, w, bot, logical, cursor.as_deref(), n)?;
            if page.messages.is_empty() {
                return Err(Error::Corrupt);
            }
            for row in page.messages.into_iter().rev() {
                let seq = row["seq"].as_i64().ok_or(Error::Corrupt)?;
                // A page of committed rows may skip a pending answer. Check
                // continuity by sequence, including the last and first row.
                if seq != end - 1 {
                    return Err(Error::Conflict);
                }
                end = seq;
                let id = row["id"].as_str().ok_or(Error::Corrupt)?;
                cursor = Some(id.to_owned());
                if !row["payload"]["matterId"].is_null()
                    || row["entityKind"] == "input" && row["executed"] != true
                {
                    continue;
                }
                if let Some(value) = project(row)? {
                    kept.push(value);
                }
            }
            if !page.has_more && end > head.first_seq {
                return Err(Error::Conflict);
            }
        }
        kept.reverse();
        Ok(HandoffHistory {
            rows: kept,
            marker,
            prior: head.runtime.and_then(|r| r.pack),
        })
    }
}

fn handoff_end(
    tx: &Connection,
    logical: &str,
    h: &ForegroundHead,
    before: Option<&str>,
) -> Result<i64> {
    let Some(id) = before else {
        return Ok(h.next_seq);
    };
    let end: i64 = tx.query_row(
        "SELECT seq FROM timeline_outbox WHERE target_logical_conversation_id=? AND deterministic_message_id=?",
        params![logical,id], |r| r.get(0))?;
    if end < h.first_seq || end >= h.next_seq {
        return Err(Error::Fenced);
    }
    Ok(end)
}
