//! Snapshot inventory and replay. The temporary generation is unreachable by readers.
use super::*;
use crate::conversation_records::message_id;

fn names(dir: &Path) -> Result<Vec<String>> {
    if files::identity(dir)?.is_none() {
        return Ok(Vec::new());
    }
    let mut result = Vec::new();
    for entry in fs::read_dir(dir).map_err(io)? {
        let entry = entry.map_err(io)?;
        if entry.file_type().map_err(io)?.is_symlink() {
            continue;
        }
        if let Ok(name) = entry.file_name().into_string() {
            result.push(name)
        }
    }
    result.sort();
    Ok(result)
}
fn inventory(root: &Path) -> Result<Vec<(&'static str, String)>> {
    let mut sources = vec![
        ("legacy", "usage/requests.jsonl".into()),
        ("conversation", "conversations/index.jsonl".into()),
    ];
    for dir in ["goal-plans", "goals"] {
        if files::identity(&root.join(dir))?.is_some() {
            sources.push(("goal", format!("{dir}/index.jsonl")));
        }
    }
    for workspace in names(&root.join("project-runtime"))? {
        let rel = format!("project-runtime/{workspace}");
        if root.join(&rel).is_dir() {
            sources.push(("approval", format!("{rel}/approvals.jsonl")));
        }
    }
    for name in names(&root.join("conversations"))? {
        if name == ".usage-ledger-transaction" {
            sources.push(("intent", format!("conversations/{name}")))
        }
        if name != "index.jsonl" && name.ends_with(".jsonl") {
            sources.push(("body", format!("conversations/{name}")))
        }
        if root.join("conversations").join(&name).is_dir() && crate::valid_id(&name, false) {
            for segment in names(&root.join("conversations").join(&name))? {
                if segment.ends_with(".jsonl") {
                    sources.push(("segment", format!("conversations/{name}/{segment}")))
                }
            }
        }
    }
    for name in names(&root.join("usage"))? {
        if name != "requests.jsonl" && monthly::shard(&name) {
            sources.push(("monthly", format!("usage/{name}")))
        }
    }
    for (dir, kind, ext) in [
        ("conversations/.usage-ready", "terminal", ".json"),
        ("usage/outbox", "outbox", ".jsonl"),
    ] {
        if files::identity(&root.join(dir.split('/').next().unwrap()))?.is_none() {
            continue;
        }
        for name in names(&root.join(dir))? {
            if name.ends_with(ext) {
                sources.push((kind, format!("{dir}/{name}")))
            }
        }
    }
    // Entity files are byte ranges, not independently committed streams.
    // fold() validates the digest of every range referenced by commits.jsonl.
    for (kind, dir) in [
        ("conversation_event", "conversation"),
        ("goal_event", "goal"),
    ] {
        let prefix = format!("store-events/{dir}");
        if files::identity(&root.join("store-events"))?.is_some()
            && files::identity(&root.join(&prefix))?.is_some()
        {
            sources.push((kind, format!("{prefix}/commits.jsonl")));
            sources.push(("entity_base", format!("{prefix}/base")));
        }
    }
    Ok(sources)
}
pub(super) fn timestamp(row: &Value) -> i64 {
    ["updatedAt", "createdAt"]
        .iter()
        .find_map(|k| chrono::DateTime::parse_from_rfc3339(row[*k].as_str()?).ok())
        .map_or(0, |t| t.timestamp_millis())
}
pub(super) fn project(
    db: &Connection,
    kind: &str,
    rel: &str,
    row: &Value,
    line: &[u8],
) -> Result<()> {
    let payload = std::str::from_utf8(line.strip_suffix(b"\n").unwrap_or(line)).map_err(|_| BAD)?;
    let workspace = row["workspaceId"]
        .as_str()
        .or(row["workspacePath"].as_str())
        .unwrap_or("_unscoped");
    match kind {
        "conversation" => {
            db.execute(
                "INSERT INTO conversations_index VALUES(?,?,?,?,0,0,?)",
                params![
                    message_id(row)?,
                    workspace,
                    timestamp(row),
                    row["status"] == "active",
                    payload
                ],
            )
            .map_err(sql)?;
        }
        "goal" => {
            let id = row["planId"]
                .as_str()
                .filter(|id| crate::valid_id(id, false))
                .ok_or(BAD)?;
            let changed = db
                .execute(
                    "INSERT OR IGNORE INTO goals_index VALUES(?,?,0,?,?,?)",
                    params![
                        workspace,
                        id,
                        row["status"].as_str().unwrap_or(""),
                        timestamp(row),
                        payload
                    ],
                )
                .map_err(sql)?;
            if changed == 0 {
                let existing: String = db
                    .query_row(
                        "SELECT payload FROM goals_index WHERE workspace=? AND goal_id=?",
                        params![workspace, id],
                        |r| r.get(0),
                    )
                    .map_err(sql)?;
                if existing != payload {
                    return Err(BAD);
                }
            }
        }
        "approval" => {
            crate::approvals::validate(row, (workspace != "_unscoped").then_some(workspace))?;
            if rel.split('/').nth(1) != Some(workspace) {
                return Err(BAD);
            }
            db.execute("INSERT INTO approvals_index VALUES(?,?,1,?,?,?) ON CONFLICT(workspace,approval_id) DO UPDATE SET revision=revision+1,status=excluded.status,updated_at=excluded.updated_at,payload=excluded.payload",params![workspace,row["approvalId"].as_str().ok_or(BAD)?,row["state"].as_str().ok_or(BAD)?,timestamp(row),payload]).map_err(sql)?;
        }
        _ => (),
    }
    Ok(())
}
pub(super) fn build(root: &Path, db: &mut Connection, generation: i64) -> Result<()> {
    let sources = inventory(root)?;
    let intent = crate::usage_ledger::legacy_intent(&root.join("conversations"))?;
    let mut witnesses = Vec::new();
    let mut expected = Counts::default();
    for (kind, rel) in sources {
        let path = root.join(&rel);
        let before = files::identity(&path)?;
        if before.is_none() && kind != "conversation" {
            continue;
        }
        let mut hash = Sha256::new();
        let mut n = 0u64;
        let mut offset = 0u64;
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(sql)?;
        if matches!(kind, "legacy" | "monthly") {
            monthly::catch_up(&tx, &path, rel.rsplit('/').next().ok_or(BAD)?)?;
        }
        if kind == "entity_base" {
            let bytes = files::read(&path, 64)?.ok_or(BAD)?;
            offset = bytes.len() as u64;
            hash.update(bytes);
            n = 1;
        } else if matches!(kind, "terminal" | "intent") {
            let bytes = files::read(&path, log::MAX_BYTES)?.ok_or(BAD)?;
            peer_protocol::decode_json_bounded(&bytes, log::RECORD_LIMITS).map_err(|_| BAD)?;
            offset = bytes.len() as u64;
            hash.update(bytes);
            n = 1;
        } else {
            let body = if kind == "body" {
                tail::start(&tx, &rel, generation)?
            } else {
                None
            };
            let layout = crate::segments::layout(&path)?;
            let mut segment = 0;
            let mut base = 0;
            let mut prior_count = 0;
            log::scan_framed_records(
                &path,
                0,
                log::MAX_BYTES,
                kind == "legacy",
                None,
                |line, row| {
                    hash.update(line);
                    if let Some(row) = row {
                        // Only the unpublished generation is batched. Its markers
                        // stay incomplete until the source witnesses are checked.
                        if n > 0 && n.is_multiple_of(4096) {
                            tx.execute_batch("COMMIT; BEGIN IMMEDIATE;").map_err(sql)?;
                        }
                        n += 1;
                        if let Some(id) = body {
                            if let Some(seal) = layout.as_ref().and_then(|l| l.seals.get(segment))
                                && offset == seal.end
                            {
                                if n - 1 != seal.messages {
                                    return Err(BAD);
                                }
                                tx.execute("UPDATE conversation_segments SET committed_bytes=?,message_count=? WHERE conversation_id=? AND sealed=0",params![offset-base,n-1-prior_count,id]).map_err(sql)?;
                                tail::rotate(&tx, id, seal)?;
                                prior_count = n - 1;
                                base = offset;
                                segment += 1;
                            }
                            tail::insert(&tx, id, n, segment as u64, offset - base, line, &row)?;
                        } else {
                            project(&tx, kind, &rel, &row, line)?;
                            match kind {
                                "goal" => expected.goals += tx.changes() as i64,
                                "conversation" => expected.conversations += 1,
                                "legacy" | "monthly"
                                    if row["usageScope"] == "runtime_turn"
                                        && !monthly::unscoped_legacy(&row) =>
                                {
                                    // A duplicate key can occur in several shards. Count only
                                    // its canonical physical position and require every key.
                                    let mut stmt = tx.prepare_cached("SELECT shard=? AND byte_offset=? FROM usage_dedup WHERE conversation_id=? AND turn_id=?").map_err(sql)?;
                                    let canonical: bool = stmt
                                        .query_row(
                                            params![
                                                rel.rsplit('/').next(),
                                                offset,
                                                row["conversationId"].as_str(),
                                                row["id"].as_str()
                                            ],
                                            |r| r.get(0),
                                        )
                                        .map_err(sql)?;
                                    expected.usage += u64::from(canonical);
                                }
                                _ => {}
                            }
                            if kind == "approval" {
                                approval::remember(
                                    &tx,
                                    rel.split('/').nth(1).ok_or(BAD)?,
                                    row["approvalId"].as_str().ok_or(BAD)?,
                                    offset,
                                    line,
                                )?
                            }
                            if kind == "conversation" {
                                if let Some((intent, present)) = &intent
                                    && intent["conversationId"] == row["id"]
                                {
                                    let mut corrected =
                                        intent[if *present { "after" } else { "before" }].clone();
                                    corrected["id"] = row["id"].clone();
                                    expected.opening += monthly::baseline(&tx, &corrected, root)?;
                                } else {
                                    expected.opening += monthly::baseline(&tx, &row, root)?;
                                }
                            }
                        }
                    }
                    offset += line.len() as u64;
                    Ok(())
                },
            )?;
            if let Some(id) = body {
                tx.execute("UPDATE conversation_segments SET committed_bytes=?,message_count=? WHERE conversation_id=? AND sealed=0",params![offset-base,n-prior_count,id]).map_err(sql)?;
            }
        }
        match kind {
            "conversation" => expected.conversations += entities::replay(&tx, &path)?,
            "goal" => expected.goals += entities::replay(&tx, &path)?,
            _ => {}
        }
        if kind == "body" {
            physical(&tx, &rel, before.as_ref().ok_or(BAD)?)?
        }
        let token = files::fingerprint(std::slice::from_ref(&before));
        tx.execute(
            "INSERT INTO migration_markers VALUES(?,?,?,?,?,?,?,0)",
            params![
                kind,
                rel,
                token,
                generation,
                offset,
                n,
                format!("{:x}", hash.finalize())
            ],
        )
        .map_err(sql)?;
        tx.commit().map_err(sql)?;
        witnesses.push((path, before));
    }
    for (path, version) in witnesses {
        if files::identity(&path)? != version {
            return Err(StoreError::VersionChanged);
        }
    }
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(sql)?;
    expected.verify(&tx, generation)?;
    tx.execute_batch(
        "UPDATE migration_markers SET complete=1;UPDATE schema_meta SET state='ready';",
    )
    .map_err(sql)?;
    tx.commit().map_err(sql)
}

#[derive(Default)]
struct Counts {
    conversations: i64,
    goals: i64,
    usage: u64,
    opening: u64,
}

impl Counts {
    fn verify(&self, db: &Connection, generation: i64) -> Result<()> {
        let valid = db
            .query_row(
                "SELECT
              (SELECT count(*) FROM conversations_index WHERE deleted=0)=?1
              AND (SELECT count(*) FROM goals_index WHERE status<>'__deleted__')=?2
              AND (SELECT count(*) FROM usage_dedup)=?3
              AND (SELECT coalesce(sum(runtime_turn_count),0) FROM conversation_usage_totals)=?4
              AND NOT EXISTS(SELECT 1 FROM migration_markers WHERE generation<>?5)
              AND NOT EXISTS(
                SELECT 1 FROM conversation_segments s LEFT JOIN
                  (SELECT conversation_id,segment,count(*) AS n FROM conversation_tail_index
                   GROUP BY conversation_id,segment) t USING(conversation_id,segment)
                WHERE s.message_count<>coalesce(t.n,0))
              AND NOT EXISTS(SELECT 1 FROM pragma_foreign_key_check)",
                params![
                    self.conversations,
                    self.goals,
                    self.usage,
                    self.usage.checked_add(self.opening).ok_or(BAD)?,
                    generation
                ],
                |r| r.get::<_, bool>(0),
            )
            .map_err(sql)?;
        valid.then_some(()).ok_or(BAD)
    }
}

/// Called by the maintenance owner. Replacement or shrinkage invalidates the
/// projection; never replay a shortened shard onto its previous contributions.
pub(super) fn refresh(root: &Path, db: &mut Connection) -> Result<bool> {
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(sql)?;
    if tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM migration_markers WHERE complete=0)",
            [],
            |r| r.get::<_, bool>(0),
        )
        .map_err(sql)?
    {
        return Ok(false);
    }
    if !current(root, &tx)? {
        return Ok(false);
    }
    let usage = root.join("usage");
    let names = names(&usage)?;
    {
        let mut stmt = tx.prepare("SELECT shard FROM usage_cursor").map_err(sql)?;
        let mut cursor = stmt.query([]).map_err(sql)?;
        while let Some(row) = cursor.next().map_err(sql)? {
            if !names.contains(&row.get::<_, String>(0).map_err(sql)?) {
                return Err(StoreError::HistoryMissing);
            }
        }
    }
    for name in names.into_iter().filter(|name| monthly::shard(name)) {
        match monthly::catch_up(&tx, &usage.join(&name), &name) {
            Ok(_) => (),
            Err(StoreError::VersionChanged) => return Ok(false),
            Err(error) => return Err(error),
        }
    }
    tx.commit().map_err(sql)?;
    Ok(true)
}

pub(super) fn current(root: &Path, db: &Connection) -> Result<bool> {
    for rel in ["conversations/index.jsonl", "goal-plans/index.jsonl"] {
        let version = files::identity(&root.join(rel))?;
        if version.is_some() && !matches(db, rel, &version)? {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
#[test]
fn readiness_rejects_inconsistent_counts_and_watermarks() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(include_str!("schema.sql")).unwrap();
    let expected = Counts::default();
    expected.verify(&db, 1).unwrap();
    for statement in [
        "INSERT INTO conversations_index VALUES ('c','w',0,0,0,0,'{}')",
        "INSERT INTO goals_index VALUES('w','g',1,'open',0,'{}')",
        "INSERT INTO usage_dedup VALUES('c','t','shard',0,printf('%064d',0))",
        "INSERT INTO conversation_usage_totals VALUES('c',1,'{}',0)",
        "INSERT INTO migration_markers VALUES('s','path','file',2,0,0,printf('%064d',0),0)",
        "INSERT INTO conversations_index VALUES ('c','w',0,0,0,1,'{}');
         INSERT INTO conversation_segments VALUES('c',0,'body',0,1,1,1)",
    ] {
        db.execute_batch("SAVEPOINT damage").unwrap();
        db.execute_batch(statement).unwrap();
        assert_eq!(expected.verify(&db, 1), Err(BAD), "{statement}");
        db.execute_batch("ROLLBACK TO damage; RELEASE damage")
            .unwrap();
    }
}
