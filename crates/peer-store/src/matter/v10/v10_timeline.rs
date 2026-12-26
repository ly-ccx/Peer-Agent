use super::*;
use std::{
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
};

pub fn deterministic_message_id(
    workspace: &str,
    bot: &str,
    l: &str,
    kind: &str,
    entity: &str,
    purpose: &str,
) -> String {
    let mut h = Sha256::new();
    h.update(b"peer.timeline.v1");
    for field in [workspace, bot, l, kind, entity, purpose] {
        h.update((field.len() as u64).to_be_bytes());
        h.update(field.as_bytes())
    }
    format!("{:x}", h.finalize())
}
pub(super) fn enqueue(
    db: &Connection,
    f: Fence,
    l: &str,
    kind: &str,
    entity: &str,
    purpose: &str,
    payload: &Value,
) -> Result<String> {
    enqueue_pending(db, (f.workspace, f.now), l, kind, entity, purpose, payload)
}

pub(super) fn enqueue_pending(
    db: &Connection,
    (workspace, now): (&str, i64),
    l: &str,
    kind: &str,
    entity: &str,
    purpose: &str,
    payload: &Value,
) -> Result<String> {
    let body = timeline_bytes::encode(payload)?;
    let (bot, seq): (String, i64) = db.query_row(
        "UPDATE logical_conversations SET next_seq=next_seq+1,revision=revision+1 WHERE
      logical_conversation_id=? AND workspace_id=? AND next_seq<9007199254740991 RETURNING
      bot_id,next_seq-1",
        params![l, workspace],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let message = deterministic_message_id(workspace, &bot, l, kind, entity, purpose);
    db.execute(
        "INSERT INTO
          timeline_outbox(deterministic_message_id,entity_kind,entity_id,purpose,target_logical_conversation_id,seq,payload_json,payload_digest,state,next_due_at)
          VALUES(?,?,?,?,?,?,?,?,'pending',?)",
        params![
            message,
            kind,
            entity,
            purpose,
            l,
            seq,
            body,
            hash(body.as_bytes()),
            now
        ],
    )?;
    Ok(message)
}

struct Item {
    message: String,
    seq: i64,
    digest: String,
    payload: String,
    state: String,
    version: i64,
    due: i64,
}
impl Item {
    fn line(&self, l: &str) -> Result<Vec<u8>> {
        timeline_bytes::line(&self.message, l, self.seq, &self.digest, &self.payload)
    }
}
struct Tail {
    segment: String,
    number: i64,
    first: i64,
    last: i64,
    end: u64,
    revision: i64,
    path: PathBuf,
}
impl Tail {
    fn manifest(&self) -> Result<(String, String)> {
        let digest =
            crate::segments::digest(&self.path, self.end).map_err(|_| Error::DigestConflict)?;
        let body = json!([
            self.segment,
            self.number,
            self.first,
            self.last,
            self.end,
            digest
        ])
        .to_string();
        Ok((digest, body))
    }
}
pub(super) fn locked(root: &Path, l: &str) -> Result<(File, PathBuf)> {
    let dir = root.join(hash(l.as_bytes()));
    fs::create_dir_all(&dir)?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("lock"))?;
    fs2::FileExt::lock_exclusive(&file)?;
    Ok((file, dir))
}
#[derive(PartialEq)]
enum Scan {
    Full,
    Tail,
}

fn scan_active_tail(db: &mut Connection, f: Fence, l: &str, dir: &Path) -> Result<Tail> {
    scan(db, f, l, dir, Scan::Tail)
}

// The unique (segment_id,end_offset) index locates the high water mark without
// counting rows. The outbox sequence at that offset gives the contiguous prefix length.
fn watermark(db: &Connection, segment: &str, l: &str, first: i64) -> Result<(u64, i64)> {
    let last=db.query_row(
        "SELECT i.end_offset,t.seq,t.target_logical_conversation_id,i.payload_digest=t.payload_digest
         FROM message_index i JOIN timeline_outbox t ON t.deterministic_message_id=i.message_id
         WHERE i.segment_id=? ORDER BY i.end_offset DESC LIMIT 1",
        [segment],|r| Ok((r.get::<_,u64>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?,r.get::<_,bool>(3)?))
    ).optional()?;
    match last {
        None => Ok((0, first)),
        Some((end, seq, target, true)) if target == l && seq >= first => {
            Ok((end, seq.checked_add(1).ok_or(Error::DigestConflict)?))
        }
        _ => Err(Error::DigestConflict),
    }
}

fn scan(db: &mut Connection, f: Fence, l: &str, dir: &Path, mode: Scan) -> Result<Tail> {
    f.check(db)?;
    let mut q = db.prepare("SELECT segment_no,segment_id,first_seq,last_seq,digest,state,conversation_segments.revision FROM
      conversation_segments JOIN logical_conversations USING(logical_conversation_id) WHERE
      workspace_id=? AND logical_conversation_id=? ORDER BY segment_no")?;
    let mut rows = q.query(params![f.workspace, l])?;
    let mut expected = 1;
    let mut number = 0;
    let mut active = None;
    let mut missing = Vec::new();
    let mut lookup = db.prepare(
        "SELECT deterministic_message_id,timeline_outbox.payload_digest,segment_id,end_offset FROM
      timeline_outbox LEFT JOIN message_index ON message_id=deterministic_message_id WHERE
      target_logical_conversation_id=? AND seq=? AND (message_id IS NULL OR
      message_index.payload_digest=timeline_outbox.payload_digest)",
    )?;
    while let Some(row) = rows.next()? {
        let segment: String = row.get(1)?;
        let first: i64 = row.get(2)?;
        let state: String = row.get(5)?;
        if active.is_some()
            || number != row.get::<_, i64>(0)?
            || first != expected
            || state == "quarantined"
        {
            return Err(Error::DigestConflict);
        }
        if mode == Scan::Tail && state == "sealed" {
            let last = row.get::<_, Option<i64>>(3)?.ok_or(Error::DigestConflict)?;
            if last < first || row.get::<_, Option<String>>(4)?.is_none() {
                return Err(Error::DigestConflict);
            }
            expected = last.checked_add(1).ok_or(Error::DigestConflict)?;
            number += 1;
            continue;
        }
        let path = dir.join(format!("{number}.jsonl"));
        let mut end = 0;
        if mode == Scan::Tail {
            (end, expected) = watermark(db, &segment, l, first)?;
        }
        let length = match fs::metadata(&path) {
            Ok(meta) => meta.len(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && state == "active" => 0,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(Error::DigestConflict);
            }
            Err(e) => return Err(e.into()),
        };
        if length < end {
            return Err(Error::DigestConflict);
        }
        if length > end {
            let mut file = File::open(&path)?;
            file.seek(SeekFrom::Start(end))?;
            let mut reader = BufReader::new(file);
            let mut bytes = vec![];
            loop {
                bytes.clear();
                if (&mut reader)
                    .take(timeline_bytes::MAX_LINE + 1)
                    .read_until(b'\n', &mut bytes)?
                    == 0
                {
                    break;
                }
                if bytes.len() as u64 > timeline_bytes::MAX_LINE {
                    return Err(Error::DigestConflict);
                }
                if !bytes.ends_with(b"\n") {
                    if state != "active" || path.with_extension("manifest").try_exists()? {
                        return Err(Error::DigestConflict);
                    }
                    let mut damaged = File::create_new(dir.join(format!("{}.partial", id())))?;
                    damaged.write_all(&bytes)?;
                    damaged.sync_all()?;
                    crate::platform::sync_dir(dir)?;
                    let writer = OpenOptions::new().write(true).open(&path)?;
                    writer.set_len(end)?;
                    writer.sync_all()?;
                    break;
                }
                end += bytes.len() as u64;
                let (message, digest, indexed, offset): (
                    String,
                    String,
                    Option<String>,
                    Option<u64>,
                ) = lookup
                    .query_row(params![l, expected], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                    })
                    .optional()?
                    .ok_or(Error::DigestConflict)?;
                timeline_bytes::verify(&bytes, &message, l, expected, &digest)?;
                if indexed
                    .as_ref()
                    .is_some_and(|s| s != &segment || offset != Some(end))
                {
                    return Err(Error::DigestConflict);
                }
                if indexed.is_none() {
                    missing.push((message, segment.clone(), digest, end));
                }
                expected += 1;
            }
        }
        let tail = Tail {
            segment,
            number,
            first,
            last: expected - 1,
            end,
            revision: row.get(6)?,
            path,
        };
        if state == "sealed" {
            let (digest, body) = tail.manifest()?;
            if row.get::<_, i64>(3)? != tail.last
                || row.get::<_, String>(4)? != digest
                || fs::read_to_string(tail.path.with_extension("manifest"))? != body
            {
                return Err(Error::DigestConflict);
            }
        } else {
            active = Some(tail)
        }
        number += 1;
    }
    let tail = active.ok_or(Error::Corrupt)?;
    drop(rows);
    drop(q);
    drop(lookup);
    // A persisted offset beyond EOF indicates data loss, never an empty tail.
    if db
        .prepare(
            "SELECT 1 FROM timeline_outbox WHERE target_logical_conversation_id=?
        AND seq>=? AND state IN ('acked','committed')",
        )?
        .exists(params![l, expected])?
    {
        return Err(Error::DigestConflict);
    }
    if !missing.is_empty() {
        if tail.end > 0 {
            OpenOptions::new()
                .write(true)
                .open(&tail.path)?
                .sync_data()?;
        }
        crate::platform::sync_dir(dir)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        f.check(&tx)?;
        for (message, segment, digest, end) in missing {
            tx.execute(
                "INSERT INTO message_index VALUES(?,?,?,?)",
                params![message, segment, digest, end],
            )?;
        }
        tx.commit()?;
    }
    Ok(tail)
}
impl MatterKernelV10 {
    /// Cold audit checks sealed bytes and manifests and rebuilds missing index entries.
    pub fn verify_all_segments(&mut self, f: Fence, l: &str) -> Result<()> {
        let (_lock, dir) = locked(&self.root, l)?;
        scan(&mut self.db, f, l, &dir, Scan::Full)?;
        Ok(())
    }
    fn rotate(&mut self, f: Fence, l: &str, t: &Tail) -> Result<()> {
        if t.last < t.first {
            return Err(Error::Conflict);
        }
        let (digest, body) = t.manifest()?;
        let manifest = t.path.with_extension("manifest");
        if manifest.try_exists()? {
            if fs::read_to_string(&manifest)? != body {
                return Err(Error::DigestConflict);
            }
        } else {
            let dir = manifest.parent().ok_or(Error::Invalid)?;
            let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
            tmp.write_all(body.as_bytes())?;
            tmp.as_file().sync_all()?;
            tmp.persist_noclobber(&manifest).map_err(|e| e.error)?;
            crate::platform::sync_dir(dir)?;
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        f.check(&tx)?;
        one(tx.execute("UPDATE conversation_segments SET state='sealed',digest=?,last_seq=?,revision=revision+1 WHERE
          segment_id=? AND revision=? AND state='active'", params![digest, t.last, t.segment, t.revision])?)?;
        tx.execute("INSERT INTO
          conversation_segments(logical_conversation_id,segment_no,segment_id,manifest_ref,first_seq,state)
          VALUES(?,?,?,'manifest',?,'active')", params![l, t.number + 1, id(), t.last + 1])?;
        f.advance(&tx)?;
        tx.commit()?;
        Ok(())
    }
    pub fn seal_and_rotate_segment(&mut self, f: Fence, l: &str) -> Result<()> {
        let (_lock, dir) = locked(&self.root, l)?;
        let tail = scan_active_tail(&mut self.db, f, l, &dir)?;
        if self.db.prepare("SELECT 1 FROM timeline_outbox WHERE target_logical_conversation_id=? AND seq<=? AND
          state!='acked'")?.exists(params![l, tail.last])? {
            return Err(Error::Conflict);
        }
        self.rotate(f, l, &tail)
    }
    pub fn commit_next_timeline_item(&mut self, f: Fence, l: &str) -> Result<Option<String>> {
        self.append(f, l, false)
    }
    /// Exercise durable append recovery before the index and receipt transactions.
    #[cfg(any(test, feature = "test-fixtures"))]
    pub fn interrupt_after_timeline_sync(&mut self, f: Fence, l: &str) -> Result<Option<String>> {
        self.append(f, l, true)
    }
    pub(super) fn append(&mut self, f: Fence, l: &str, interrupt: bool) -> Result<Option<String>> {
        let (_lock, dir) = locked(&self.root, l)?;
        f.check(&self.db)?;
        let Some(item) = self
            .db
            .query_row("SELECT deterministic_message_id,seq,payload_digest,payload_json,state,version,CASE WHEN state='committed' THEN lease_until ELSE next_due_at END FROM
              timeline_outbox JOIN logical_conversations ON
              target_logical_conversation_id=logical_conversation_id WHERE workspace_id=? AND
              logical_conversation_id=? AND state!='acked' ORDER BY seq LIMIT 1", params![f.workspace, l], |r| {
                Ok(Item {
                    message: r.get(0)?,
                    seq: r.get(1)?,
                    digest: r.get(2)?,
                    payload: r.get(3)?,
                    state: r.get(4)?,
                    version: r.get(5)?,
                    due: r.get::<_,Option<i64>>(6)?.unwrap_or(f.now),
                })
            })
            .optional()?
        else {
            return Ok(None);
        };
        if item.state == "dead_letter" {
            return Err(Error::DeadLetter);
        }
        if item.due > f.now {
            return Ok(None);
        }
        let result = self.persist(f, l, &dir, &item, interrupt);
        if let Err(e) = &result
            && matches!(e, Error::DigestConflict | Error::Io(_) | Error::Corrupt)
        {
            let tx = self
                .db
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            f.check(&tx)?;
            let (state, version): (String, i64) = tx.query_row(
                "SELECT state,version FROM timeline_outbox WHERE deterministic_message_id=?",
                [&item.message],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let permanent = !matches!(e, Error::Io(_));
            let dead: bool = tx.query_row(
                "UPDATE timeline_outbox SET state=CASE WHEN ? OR attempts>=2 THEN 'dead_letter' ELSE 'pending'
                  END,attempts=attempts+1,version=version+1,next_due_at=?,last_error_json=? WHERE
                  deterministic_message_id=? AND version=? AND state=? RETURNING state='dead_letter'",
                params![
                    permanent,
                    f.now + 1000,
                    json!({"cause":if permanent{"digest_conflict"}else{"io"}}).to_string(),
                    item.message,
                    version,
                    state
                ],
                |r| r.get(0),
            )?;
            if dead {
                tx.execute("UPDATE matter_results SET timeline_delivery_status='dead_letter',version=version+1 WHERE
                  finalization_reply_message_id=? AND timeline_delivery_status='pending'", [&item.message])?;
            }
            f.advance(&tx)?;
            tx.commit()?;
        }
        result.map(|_| Some(item.message))
    }
    fn persist(
        &mut self,
        f: Fence,
        l: &str,
        dir: &Path,
        item: &Item,
        interrupt: bool,
    ) -> Result<()> {
        let bytes = item.line(l)?;
        let mut tail = scan_active_tail(&mut self.db, f, l, dir)?;
        if tail.path.with_extension("manifest").try_exists()? {
            self.rotate(f, l, &tail)?;
            tail = scan_active_tail(&mut self.db, f, l, dir)?;
        }
        // An unacknowledged item before the active range is a recovery case:
        // verify its sealed source (including aliases) before repairing the receipt.
        if item.seq < tail.first {
            tail = scan(&mut self.db, f, l, dir, Scan::Full)?;
        }
        let append = tail.last == item.seq - 1 && item.state == "pending";
        if append {
            f.check(&self.db)?;
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&tail.path)?;
            file.write_all(&bytes)?;
            file.sync_data()?;
            crate::platform::sync_dir(dir)?;
            let mut physical = File::open(&tail.path)?;
            let end = tail
                .end
                .checked_add(bytes.len() as u64)
                .ok_or(Error::DigestConflict)?;
            if physical.metadata()?.len() != end {
                return Err(Error::DigestConflict);
            }
            timeline_bytes::read(
                &mut physical,
                tail.end,
                end,
                &item.message,
                l,
                item.seq,
                &item.digest,
            )?;
            tail.end = end;
        } else if tail.last < item.seq
            || !self
                .db
                .prepare("SELECT 1 FROM message_index WHERE message_id=? AND payload_digest=?")?
                .exists(params![item.message, item.digest])?
        {
            return Err(Error::DigestConflict);
        }
        if interrupt {
            return Err(Error::Unknown);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        f.check(&tx)?;
        if append {
            tx.execute(
                "INSERT INTO message_index VALUES(?,?,?,?)",
                params![item.message, tail.segment, item.digest, tail.end],
            )?;
        }
        one(tx.execute("UPDATE timeline_outbox SET state='committed',version=version+1 WHERE deterministic_message_id=?
          AND version=? AND state=?", params![item.message, item.version, item.state])?)?;
        tx.commit()?;
        if item.seq >= tail.first {
            let end:u64=self.db.query_row(
                "SELECT end_offset FROM message_index WHERE message_id=? AND segment_id=? AND payload_digest=?",
                params![item.message,tail.segment,item.digest],|r|r.get(0))?;
            let start = end
                .checked_sub(bytes.len() as u64)
                .ok_or(Error::DigestConflict)?;
            let mut file = File::open(&tail.path)?;
            if file.metadata()?.len() != tail.end || end > tail.end || (append && end != tail.end) {
                return Err(Error::DigestConflict);
            }
            file.seek(SeekFrom::Start(start))?;
            let mut stored = vec![0; bytes.len()];
            file.read_exact(&mut stored)?;
            if stored != bytes {
                return Err(Error::DigestConflict);
            }
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        f.check(&tx)?;
        one(tx.execute("UPDATE timeline_outbox SET state='acked',version=version+1 WHERE deterministic_message_id=? AND
          version=? AND state='committed'", params![item.message, item.version + 1])?)?;
        tx.execute(
            "UPDATE matter_results SET
          timeline_delivery_status='acked',timeline_message_id=?,version=version+1 WHERE
          finalization_reply_message_id=? AND timeline_delivery_status='pending'",
            params![item.message, item.message],
        )?;
        // Input acknowledgement is proved by input_ref + message_index.
        // Only the fenced answer transaction may seal timeline_message_id.
        f.advance(&tx)?;
        tx.commit()?;
        Ok(())
    }
    pub fn replay_dead_letter(
        &mut self,
        op: Operation,
        message: &str,
        version: i64,
    ) -> Result<String> {
        self.write_tx(op, "replay", None, (message, version), |db| {
            one(db.execute(
                "UPDATE timeline_outbox SET state='pending',next_due_at=?,attempts=0,version=version+1 WHERE
                  deterministic_message_id=? AND version=? AND state='dead_letter' AND
                  target_logical_conversation_id IN (SELECT logical_conversation_id FROM logical_conversations WHERE
                  workspace_id=?)",
                params![op.fence.now, message, version, op.fence.workspace],
            )?)?;
            db.execute("UPDATE matter_results SET timeline_delivery_status='pending',version=version+1 WHERE
              finalization_reply_message_id=? AND timeline_delivery_status='dead_letter'", [message])?;
            Ok(message.into())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeline_lock_uses_read_write_handle_for_cross_platform_exclusive_locking() {
        let dir = tempfile::tempdir().unwrap();
        let (guard, scoped_dir) = locked(dir.path(), "logical-conv-lock-test").unwrap();
        let probe = OpenOptions::new()
            .read(true)
            .write(true)
            .open(scoped_dir.join("lock"))
            .unwrap();
        assert!(
            fs2::FileExt::try_lock_exclusive(&probe).is_err(),
            "active timeline lock must exclude concurrent lockers"
        );
        drop(guard);
        fs2::FileExt::try_lock_exclusive(&probe).expect("lock must release when guard drops");
    }
}
