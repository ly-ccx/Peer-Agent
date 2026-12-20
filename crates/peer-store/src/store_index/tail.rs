//! Offset projection. A candidate location never authorizes recovery: reread
//! exact bytes under the same history witness, then verify the terminal fact.
use super::*;
use crate::{
    ConversationStore, HistorySnapshot,
    conversation_records::{ConversationRecords, message_id},
};
use std::collections::{BTreeSet, HashMap};
use std::io::{Read, Seek, SeekFrom};

#[cfg(test)]
thread_local! {pub(super) static READS:std::cell::RefCell<Vec<(u64,usize)>>=const{std::cell::RefCell::new(Vec::new())};}

pub(super) fn start<'a>(db: &Connection, rel: &'a str, generation: i64) -> Result<Option<&'a str>> {
    let id = rel
        .strip_prefix("conversations/")
        .and_then(|s| s.strip_suffix(".jsonl"))
        .ok_or(BAD)?;
    let inserted=db.execute("INSERT INTO conversation_segments SELECT conversation_id,0,?,0,0,0,? FROM conversations_index WHERE conversation_id=?",params![rel,generation,id]).map_err(sql)?;
    Ok((inserted == 1).then_some(id))
}
pub(super) fn rotate(db: &Connection, id: &str, seal: &crate::segments::Seal) -> Result<()> {
    let cold = format!("conversations/{id}/seg-{:06}.jsonl", seal.number);
    let hot = format!("conversations/{id}/active.jsonl");
    if db.execute("UPDATE conversation_segments SET relative_path=?,sealed=1 WHERE conversation_id=? AND segment=? AND sealed=0 AND committed_bytes=?",params![cold,id,seal.number-1,seal.end-seal.start]).map_err(sql)?!=1{return Err(BAD)}
    db.execute(
        "INSERT INTO conversation_segments SELECT ?,?,?,0,0,0,generation FROM schema_meta",
        params![id, seal.number, hot],
    )
    .map_err(sql)?;
    Ok(())
}
fn eligible(message: &Value) -> bool {
    let meta = &message["meta"];
    meta["inputAdmissionHeld"] != true
        && meta["inputAutoRetryHeld"] != true
        && meta["httpStatus"] != 429
        && !meta["errorCode"].as_str().is_some_and(|code| {
            matches!(
                code,
                "model_auth_rejected"
                    | "codex_unauthorized"
                    | "claude_unauthorized"
                    | "runtime_acp_auth_required"
                    | "codex_usage_limit"
                    | "claude_usage_limit"
                    | "config_lock_busy"
                    | "account_db_busy"
                    | "account_version_changed"
                    | "frozen_account_changed"
                    | "account_state_unavailable"
            ) || code.contains("rate_limit")
        })
}
fn settlement(row: &Value) -> Option<(&str, &str, &str)> {
    let turn = row["turnId"].as_str().unwrap_or("");
    let anchor = match row["replyTo"].as_array().map(Vec::as_slice) {
        Some([a]) => a.as_str()?,
        None | Some([])
            if !turn.is_empty()
                && row["turnKind"].is_null()
                && row["kind"] == "system_card"
                && row["card"] == "agent_unavailable"
                && eligible(row) =>
        {
            return Some(("", turn, "legacy"));
        }
        _ => return None,
    };
    if !anchor.starts_with("input-") {
        return None;
    }
    let outcome = match (row["kind"].as_str(), row["card"].as_str()) {
        (Some("agent_turn"), _) if row["turnKind"] == "user" => {
            match row["meta"]["diagnosticTiming"]["outcome"].as_str()? {
                o @ ("done" | "stopped") => o,
                "error" if !turn.is_empty() => "error",
                _ => return None,
            }
        }
        (Some("system_card"), Some("agent_stopped")) if row["turnKind"] != "wake" => "stopped",
        (Some("system_card"), Some("agent_unavailable"))
            if row["turnKind"] == "user" && eligible(row) =>
        {
            "unavailable"
        }
        _ => return None,
    };
    Some((anchor, turn, outcome))
}
pub(super) fn insert(
    db: &Connection,
    id: &str,
    seq: u64,
    segment: u64,
    offset: u64,
    line: &[u8],
    row: &Value,
) -> Result<()> {
    db.prepare_cached("INSERT INTO conversation_tail_index VALUES(?,?,?,?,?,?,?,?)")
        .map_err(sql)?
        .execute(params![
            id,
            seq,
            segment,
            message_id(row)?,
            row["kind"].as_str().unwrap_or(""),
            offset,
            line.len(),
            format!("{:x}", Sha256::digest(line))
        ])
        .map_err(sql)?;
    if let Some((anchor, turn, outcome)) = settlement(row) {
        db.execute("INSERT INTO input_settlement VALUES(?,?,?,?,?) ON CONFLICT(conversation_id,input_id,attempt_turn_id) DO UPDATE SET terminal_seq=excluded.terminal_seq,outcome=excluded.outcome WHERE input_settlement.outcome='error'",params![id,anchor,turn,seq,outcome]).map_err(sql)?;
    }
    Ok(())
}
struct Tail<'a> {
    records: ConversationRecords<'a>,
    index: Index,
    file: crate::segments::Reader,
    end: u64,
    count: u64,
}
impl<'a> Tail<'a> {
    fn open(store: &ConversationStore, id: &'a str) -> Result<Self> {
        if !crate::valid_id(id, false) {
            return Err(StoreError::InvalidInput);
        }
        let mut index = open(store.directory.parent().ok_or(BAD)?)?;
        let records = ConversationRecords::open_for_read(&store.directory, id)?;
        if records.marker.is_some() {
            return Err(StoreError::VersionChanged);
        }
        let rel = format!("conversations/{id}.jsonl");
        if !matches(&index.0, &rel, &records.body_version)? {
            catch_up(&mut index.0, &records, &rel)?;
        }
        let (file, identity) =
            files::open_logical(&records.body, u64::MAX)?.ok_or(StoreError::HistoryMissing)?;
        let (end,count)=index.0.query_row("SELECT committed_bytes,message_count FROM conversation_segments WHERE conversation_id=? AND sealed=0",[id],|r|Ok((r.get::<_,u64>(0)?,r.get::<_,u64>(1)?))).map_err(sql)?;
        let (end, count) = match &file {
            crate::segments::Reader::Single(_) => (end, count),
            crate::segments::Reader::Segmented { layout, .. } => (
                end.checked_add(layout.prefix()).ok_or(BAD)?,
                count.checked_add(layout.base_count()).ok_or(BAD)?,
            ),
        };
        if end != identity.size
            || records.indexed_count(count)? != count
            || records.body_version.as_ref() != Some(&identity)
        {
            return Err(StoreError::CommitUncertain);
        }
        Ok(Self {
            records,
            index,
            file,
            end,
            count,
        })
    }
    fn rows(
        &mut self,
        query: &str,
        args: impl rusqlite::Params,
        budget: usize,
    ) -> Result<(Vec<Value>, u64)> {
        let mut stmt = self.index.0.prepare(query).map_err(sql)?;
        let mut cursor = stmt.query(args).map_err(sql)?;
        let mut entries = Vec::new();
        let mut used = 0usize;
        let mut first = self.count + 1;
        while let Some(r) = cursor.next().map_err(sql)? {
            let (seq, relative, len, hash, segment): (u64, u64, usize, String, usize) = (
                r.get(0).map_err(sql)?,
                r.get(1).map_err(sql)?,
                r.get(2).map_err(sql)?,
                r.get(3).map_err(sql)?,
                r.get(4).map_err(sql)?,
            );
            let (start, end) = match &self.file {
                crate::segments::Reader::Single(_) if segment == 0 => (0, self.end),
                crate::segments::Reader::Segmented { layout, .. }
                    if segment == layout.seals.len() =>
                {
                    (layout.prefix(), self.end)
                }
                crate::segments::Reader::Segmented { layout, .. } => {
                    let seal = layout.seals.get(segment).ok_or(BAD)?;
                    (seal.start, seal.end)
                }
                _ => return Err(BAD),
            };
            let offset = start.checked_add(relative).ok_or(BAD)?;
            if len == 0
                || len > log::MAX_BYTES + 1
                || offset.checked_add(len as u64).is_none_or(|n| n > end)
            {
                return Err(BAD);
            }
            used = used
                .checked_add(len - 1)
                .filter(|n| *n <= budget)
                .ok_or(StoreError::HistoryLimit)?;
            entries.push((segment, offset, len, hash));
            first = seq;
        }
        entries.reverse();
        let mut rows = Vec::with_capacity(entries.len());
        let mut ranges = entries.as_slice();
        while let Some(&(segment, offset, len, _)) = ranges.first() {
            let mut size = len;
            let mut count = 1;
            while let Some(&(next, pos, len, _)) = ranges.get(count) {
                if next != segment || pos != offset + size as u64 || size + len > log::MAX_BYTES {
                    break;
                }
                size += len;
                count += 1;
            }
            self.file.seek(SeekFrom::Start(offset)).map_err(io)?;
            let mut bytes = vec![0; size];
            self.file.read_exact(&mut bytes).map_err(io)?;
            #[cfg(test)]
            READS.with(|reads| reads.borrow_mut().push((offset, size)));
            for (_, pos, len, hash) in &ranges[..count] {
                let start = (*pos - offset) as usize;
                let line = &bytes[start..start + len];
                if line.last() != Some(&b'\n') || format!("{:x}", Sha256::digest(line)) != *hash {
                    return Err(BAD);
                }
                let row = peer_protocol::decode_json_bounded(&line[..len - 1], log::RECORD_LIMITS)
                    .map_err(|_| BAD)?
                    .value;
                rows.push(row);
            }
            ranges = &ranges[count..];
        }
        self.records.check()?;

        Ok((rows, first))
    }
}
pub(crate) fn exact(store: &ConversationStore, id: &str, key: &str) -> Result<HistorySnapshot> {
    let mut tail = Tail::open(store, id)?;
    let (rows,_)=tail.rows("SELECT seq,byte_offset,byte_len,sha256,segment FROM conversation_tail_index WHERE conversation_id=? AND message_id=? LIMIT 2",params![id,key],usize::MAX)?;
    if rows.len() > 1 || rows.iter().any(|r| r["id"] != key) {
        return Err(BAD);
    }
    Ok(tail.records.snapshot(rows))
}
pub(crate) fn kind(
    store: &ConversationStore,
    id: &str,
    kind: &str,
    n: usize,
    budget: usize,
) -> Result<Vec<Value>> {
    let mut tail = Tail::open(store, id)?;
    let (rows,_)=tail.rows("SELECT seq,byte_offset,byte_len,sha256,segment FROM conversation_tail_index WHERE conversation_id=? AND kind=? ORDER BY seq DESC LIMIT ?",params![id,kind,n],budget)?;
    if rows.iter().any(|r| r["kind"] != kind) {
        return Err(BAD);
    }
    Ok(rows)
}
impl ConversationStore {
    /// Return only the receipts needed by the host's existing settlement fold.
    pub fn input_receipts(
        &self,
        id: &str,
        attempts: &HashMap<String, Option<String>>,
    ) -> Result<Vec<Value>> {
        let mut tail = Tail::open(self, id)?;
        let mut keys = BTreeSet::new();
        for (anchor, turn) in attempts {
            let mut stmt=tail.index.0.prepare_cached("SELECT terminal_seq,attempt_turn_id,outcome FROM input_settlement WHERE conversation_id=?1 AND input_id=?2 AND (?3 IS NULL OR attempt_turn_id=?3)").map_err(sql)?;
            let mut rows = stmt.query(params![id, anchor, turn]).map_err(sql)?;
            while let Some(r) = rows.next().map_err(sql)? {
                let seq: u64 = r.get(0).map_err(sql)?;
                keys.insert(seq);
                if r.get::<_,String>(2).map_err(sql)?=="error" && let Some(other)=tail.index.0.query_row("SELECT terminal_seq FROM input_settlement WHERE conversation_id=? AND input_id='' AND attempt_turn_id=?",params![id,r.get::<_,String>(1).map_err(sql)?],|r|r.get::<_,u64>(0)).optional().map_err(sql)?{keys.insert(other);}
            }
        }
        let mut receipts = Vec::new();
        for seq in keys {
            let (rows,_)=tail.rows("SELECT seq,byte_offset,byte_len,sha256,segment FROM conversation_tail_index WHERE conversation_id=? AND seq=?",params![id,seq],log::MAX_BYTES)?;
            if rows.len() != 1 {
                return Err(BAD);
            }
            receipts.extend(rows);
        }
        tail.records.check()?;
        Ok(receipts)
    }
}

fn signature(id: &str, epoch: &str, seq: u64) -> String {
    use hmac::{Hmac, Mac};
    static SECRET: std::sync::LazyLock<[u8; 16]> =
        std::sync::LazyLock::new(|| *uuid::Uuid::new_v4().as_bytes());
    let mut mac = Hmac::<Sha256>::new_from_slice(&*SECRET).expect("valid HMAC key");
    mac.update(id.as_bytes());
    mac.update(epoch.as_bytes());
    mac.update(&seq.to_be_bytes());
    format!("p1.{seq}.{:x}", mac.finalize().into_bytes())
}
pub(crate) fn page(
    store: &ConversationStore,
    id: &str,
    before: Option<&str>,
    limit: usize,
) -> Result<(Vec<Value>, Option<String>)> {
    let mut tail = Tail::open(store, id)?;
    let epoch = tail
        .index
        .0
        .query_row(
            "SELECT generation FROM conversation_segments WHERE conversation_id=? AND segment=0",
            [id],
            |r| r.get::<_, i64>(0),
        )
        .map_err(sql)?
        .to_string();
    let end = match before {
        None => tail.count + 1,
        Some(token) if token.starts_with("p1.") => {
            let seq = token
                .split('.')
                .nth(1)
                .and_then(|s| s.parse::<u64>().ok())
                .ok_or(StoreError::InvalidInput)?;
            if seq > tail.count + 1 || token != signature(id, &epoch, seq) {
                return Err(StoreError::InvalidInput);
            }
            seq
        }
        Some(key) => {
            let mut stmt=tail.index.0.prepare("SELECT seq FROM conversation_tail_index WHERE conversation_id=? AND message_id=? LIMIT 2").map_err(sql)?;
            let mut matches = stmt.query(params![id, key]).map_err(sql)?;
            let seq = matches
                .next()
                .map_err(sql)?
                .ok_or(StoreError::NotFound)?
                .get(0)
                .map_err(sql)?;
            if matches.next().map_err(sql)?.is_some() {
                return Err(BAD);
            }
            seq
        }
    };
    let floor = match &tail.file {
        crate::segments::Reader::Single(_) => 0,
        crate::segments::Reader::Segmented { layout, .. } => {
            let target = layout
                .seals
                .partition_point(|s| s.messages < end.saturating_sub(1));
            let oldest = target.saturating_sub(if target == layout.seals.len() { 2 } else { 1 });
            oldest
                .checked_sub(1)
                .map_or(0, |i| layout.seals[i].messages)
        }
    };
    let (rows,first)=tail.rows("SELECT seq,byte_offset,byte_len,sha256,segment FROM conversation_tail_index WHERE conversation_id=? AND seq<? AND seq>? ORDER BY seq DESC LIMIT ?",params![id,end,floor,limit.min(100)],usize::MAX)?;
    if rows.len() as u64 != (end - 1 - floor).min(limit.min(100) as u64) {
        return Err(BAD);
    }
    Ok((
        rows,
        (first > 1 && first < end).then(|| signature(id, &epoch, first)),
    ))
}

/// A crash between the durable body+metadata commit and projection publication
/// leaves a suffix. Accept it only on the same physical source and verify the
/// last known line before admitting anything beyond that boundary.
fn catch_up(db: &mut Connection, records: &ConversationRecords<'_>, rel: &str) -> Result<()> {
    let version = records
        .body_version
        .as_ref()
        .ok_or(StoreError::HistoryMissing)?;
    let id = records.id;
    let physical = format!("{}:{}", version.dev, version.ino);
    if version.ino==0 || !db.query_row("SELECT file_id=? FROM migration_markers WHERE source_kind='body_identity' AND relative_path=?",params![physical,rel],|r|r.get::<_,bool>(0)).map_err(sql)?{return Err(StoreError::VersionChanged)}
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(sql)?;
    let (segment,bytes,count)=tx.query_row("SELECT segment,committed_bytes,message_count FROM conversation_segments WHERE conversation_id=? AND sealed=0",[id],|r|Ok((r.get::<_,u64>(0)?,r.get::<_,u64>(1)?,r.get::<_,u64>(2)?))).map_err(sql)?;
    let layout = crate::segments::layout(&records.body)?;
    let base = layout.as_ref().map_or(0, |l| l.prefix());
    let rows = layout.as_ref().map_or(0, |l| l.base_count());
    let mut end = base.checked_add(bytes).ok_or(BAD)?;
    let mut seq = rows.checked_add(count).ok_or(BAD)?;
    if segment != layout.as_ref().map_or(0, |l| l.seals.len() as u64)
        || version.size <= end
        || count == 0
    {
        return Err(StoreError::VersionChanged);
    }
    let (len, digest): (u64, String) = tx
        .query_row(
            "SELECT byte_len,sha256 FROM conversation_tail_index WHERE conversation_id=? AND seq=?",
            params![id, seq],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(sql)?;
    if len > log::MAX_BYTES as u64 + 1 {
        return Err(BAD);
    }
    let mut file = files::open_logical(&records.body, u64::MAX)?.ok_or(BAD)?.0;
    file.seek(SeekFrom::Start(end.checked_sub(len).ok_or(BAD)?))
        .map_err(io)?;
    let mut last = vec![0; len as usize];
    file.read_exact(&mut last).map_err(io)?;
    if format!("{:x}", Sha256::digest(&last)) != digest {
        return Err(StoreError::VersionChanged);
    }
    log::scan_records_from(&records.body, end, None, |line, row| {
        if let Some(row) = row {
            seq += 1;
            insert(&tx, id, seq, segment, end - base, line, &row)?;
        }
        end += line.len() as u64;
        last.clear();
        last.extend_from_slice(line);
        Ok(())
    })?;
    if records.indexed_count(seq)? != seq || version.size != end {
        return Err(StoreError::CommitUncertain);
    }
    records.check()?;
    tx.execute("UPDATE conversation_segments SET message_count=?,committed_bytes=? WHERE conversation_id=? AND sealed=0",params![seq-rows,end-base,id]).map_err(sql)?;
    advance(&tx, rel, records.body_version.clone(), seq, &last)?;
    tx.commit().map_err(sql)
}
pub(crate) fn append_state(
    store: &ConversationStore,
    id: &str,
    key: &str,
    limit: usize,
) -> Result<(u64, Option<Value>, crate::conversation_records::RecentRows)> {
    let mut tail = Tail::open(store, id)?;
    let (mut duplicates,_)=tail.rows("SELECT seq,byte_offset,byte_len,sha256,segment FROM conversation_tail_index WHERE conversation_id=? AND message_id=? LIMIT 2",params![id,key],usize::MAX)?;
    if duplicates.len() > 1 || duplicates.iter().any(|r| r["id"] != key) {
        return Err(BAD);
    }
    let (rows,_)=tail.rows("SELECT seq,byte_offset,byte_len,sha256,segment FROM conversation_tail_index WHERE conversation_id=? ORDER BY seq DESC LIMIT ?",params![id,limit],log::MAX_BYTES)?;
    if rows.len() != limit.min(tail.count as usize) {
        return Err(BAD);
    }
    let mut recent = crate::conversation_records::RecentRows::new(limit, log::MAX_BYTES);
    for row in rows {
        let len = log::encode_record(&row)?.len();
        recent.push(row, len)
    }
    Ok((tail.count, duplicates.pop(), recent))
}
