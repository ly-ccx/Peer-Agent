use super::*;
use crate::matter::v10::alias_proof::*;
fn text<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str()
        .filter(|s| !s.is_empty())
        .ok_or(Error::Unknown)
}
fn num(v: &Value, k: &str) -> Result<i64> {
    v[k].as_i64().ok_or(Error::Unknown)
}
fn run(db: &Connection, s: &ArchiveScope, v: &Value) -> Result<String> {
    db.query_row(
        "SELECT r.run_id FROM matter_runs r JOIN matters m USING(matter_id) WHERE r.scope=? AND
            m.owner_bot_id=? AND r.matter_id=? AND session_id=? AND epoch=? AND attempt_no=?",
        params![
            s.workspace_id,
            s.bot_id,
            text(v, "matter")?,
            text(v, "session")?,
            num(v, "epoch")?,
            num(v, "attempt")?
        ],
        |r| r.get(0),
    )
    .optional()?
    .ok_or(Error::Unknown)
}
fn execution(db: &Connection, s: &ArchiveScope, v: &Value) -> Result<String> {
    let r = run(db, s, v)?;
    let ended = num(v, "endedAt")?;
    let outcome = text(v, "outcome")?;
    let report = text(v, "reportDigest")?;
    let mut refs: Vec<String> = serde_json::from_value(v["evidence"].clone())?;
    refs.sort();
    refs.dedup();
    if refs.is_empty()
        || refs.iter().any(String::is_empty)
        || !matches!(
            outcome,
            "completed" | "failed" | "cancelled" | "interrupted"
        )
    {
        return Err(Error::Unknown);
    }
    let digest = hash(&serde_json::to_vec(&(
        report,
        &v["commits"],
        refs,
        outcome,
    ))?);
    let result = hash(json!([r, ended, digest]).to_string().as_bytes());
    let verification = text(v, "verification")?;
    if !matches!(
        verification,
        "passed" | "rejected" | "blocked" | "infra_unavailable" | "skipped" | "pending" | "unknown"
    ) {
        return Err(Error::Unknown);
    }
    let n = db.execute(
        "INSERT INTO matter_results(result_id,workspace_id,matter_id,brief_revision,run_id,session_id,epoch,attempt_no,evidence_digest,ended_at,execution_outcome,verification_status,verification_json,review_revision,finalization_status,timeline_delivery_status)
 SELECT ?,scope,matter_id,brief_revision,run_id,session_id,epoch,attempt_no,?,ended_at,?,?,?,?,'unknown','unknown' FROM matter_runs WHERE run_id=? AND ended_at=? AND started_at=? AND brief_revision=? AND state='settled' ON CONFLICT(run_id) DO NOTHING",
        params![
            result,
            digest,
            outcome,
            verification,
            v.to_string(),
            num(v, "verificationRevision")?,
            r,
            ended,
            num(v, "startedAt")?,
            num(v, "briefRevision")?
        ],
    )?;
    if n != 1 {
        return Err(Error::Unknown);
    }
    Ok(result)
}
fn alias(db: &Connection, s: &ArchiveScope, p: &Value, archive: &Path) -> Result<String> {
    let AliasDecision::Canonical { canonical, alias } = prove_maintenance_alias(p) else {
        return Err(Error::Unknown);
    };
    let a = &p["first"];
    let x = &a["execution"];
    if x["workspace"] != s.workspace_id || x["bot"] != s.bot_id {
        return Err(Error::Unknown);
    }
    let r = run(db, s, x)?;
    let w = &s.workspace_id;
    let m = text(x, "matter")?;
    for (id, activity) in [(canonical, a), (alias, &p["second"])] {
        if !db
            .prepare("SELECT 1 FROM legacy_map k JOIN matter_activities a ON a.activity_id=k.proof_json->>'activity'
            WHERE k.kind='wake' AND k.workspace_id=? AND old_key=? AND a.matter_id=? AND a.seq=?
            AND a.kind='run_settled' AND json(a.payload_json)=json(?)")?
            .exists(params![w, id.to_string(), m, num(activity, "seq")?,activity["execution"].to_string()])?
        {
            return Err(Error::Unknown);
        }
    }
    if db
        .prepare(
            "SELECT 1 FROM matter_activities WHERE matter_id=? AND seq>? AND seq<? AND seq!=?",
        )?
        .exists(params![
            m,
            num(a, "seq")?,
            num(&p["second"], "seq")?,
            num(&p["gc"], "seq")?
        ])?
    {
        return Err(Error::Unknown);
    }
    let reply = &a["reply"];
    let card = &a["card"];
    let anchor: String = db
        .query_row(
            "SELECT new_id FROM legacy_map WHERE workspace_id=? AND kind='message' AND proof_json->>'bot_id'=?
            AND proof_json->>'source_legacy_conversation_id'=? AND proof_json->>'original_message_id'=? AND
            proof_json->>'original_ordinal'=?",
            params![
                w,
                s.bot_id,
                text(card, "conversation")?,
                text(card, "id")?,
                num(card, "ordinal")?
            ],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(Error::Unknown)?;
    let archived = open_read_only(archive).map_err(|_| Error::Unknown)?;
    let page = archived
        .read_legacy_matter_thread(s, m, Some(text(reply, "id")?), None, 1)
        .map_err(|_| Error::Unknown)?;
    if page.messages.first() != Some(reply) {
        return Err(Error::Unknown);
    }
    let original: String = db.query_row(
        "SELECT payload_json FROM timeline_outbox WHERE deterministic_message_id=?",
        [&anchor],
        |r| r.get(0),
    )?;
    if serde_json::from_str::<Value>(&original)?["message"]["card"] != *card {
        return Err(Error::Unknown);
    }
    let gc: String = db
        .query_row(
            "SELECT payload_json FROM matter_activities WHERE matter_id=? AND seq=?",
            params![m, num(&p["gc"], "seq")?],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(Error::Unknown)?;
    if serde_json::from_str::<Value>(&gc)? != p["gc"] {
        return Err(Error::Unknown);
    }
    let wake: String = db.query_row(
        "SELECT proof_json FROM legacy_map WHERE workspace_id=? AND kind='wake' AND old_key=?",
        params![w, canonical.to_string()],
        |r| r.get(0),
    )?;
    if serde_json::from_str::<Value>(&wake)?["payload"] != a["wake"] {
        return Err(Error::Unknown);
    }
    let result = execution(db, s, x)?;
    one(db.execute(
        "UPDATE matter_results SET
            finalization_status='completed',finalization_reply_message_id=?,finalization_summary=?,timeline_delivery_status='acked',timeline_message_id=?
            WHERE run_id=?",
        params![text(reply, "id")?, text(reply, "summary")?, anchor, r],
    )?)?;
    db.execute(
        "UPDATE legacy_map SET disposition=CASE old_key WHEN ? THEN 'mapped' ELSE 'alias' END,new_id=? WHERE
            workspace_id=? AND kind='wake' AND old_key IN (?,?)",
        params![
            canonical.to_string(),
            result,
            w,
            canonical.to_string(),
            alias.to_string()
        ],
    )?;
    for (activity, disposition) in [(a, "mapped"), (&p["second"], "alias")] {
        one(db.execute(
            "UPDATE legacy_map SET new_id=?2,source_digest=?3,disposition=?4 WHERE workspace_id=?1 AND
            kind='activity' AND old_key=(SELECT activity_id FROM matter_activities WHERE matter_id=?5 AND
            seq=?6)",
            params![
                w,
                result,
                hash(activity.to_string().as_bytes()),
                disposition,
                m,
                num(activity, "seq")?
            ],
        )?)?;
    }
    Ok(result)
}
fn attempt(db: &Connection, s: &ArchiveScope, v: &Value, key: &str) -> Result<String> {
    let id = hash(key.as_bytes());
    let state = match text(v, "state")? {
        "unexecuted" | "failed" => "failed",
        a @ ("answered" | "cancelled") => a,
        _ => "effect_unknown",
    };
    let retryable = v["state"] == "unexecuted"
        || (state == "failed" && v["retryable"].as_bool().unwrap_or(false));
    let failed = state == "failed";
    let time = num(v, "at")?;
    db.execute(
        "INSERT INTO
            turn_attempts(attempt_id,logical_conversation_id,input_id,input_ref,idempotency_key,fingerprint,state,failure_stage,failure_cause_code,diagnostic_json,user_safe_message,retryable,created_at,updated_at,model_turn_id)
            VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
        params![
            id,
            db.query_row("SELECT logical_conversation_id FROM logical_conversations WHERE workspace_id=? AND bot_id=?",params![s.workspace_id,s.bot_id],|r|r.get::<_,String>(0))?,
            text(v, "inputId")?,
            text(v, "inputRef")?,
            id,
            hash(v.to_string().as_bytes()),
            state,
            failed.then(|| v["stage"].as_str().unwrap_or("unknown")),
            failed.then(|| v["cause"].as_str().unwrap_or("UNKNOWN")),
            v.to_string(),
            failed.then_some("消息已保留"),
            retryable,
            time,
            time,
            v["turn"].as_str()
        ],
    )?;
    // An old locator is not authority to send its contents to a newly configured engine.
    crate::matter::v10::attempts::save_admission(db, &id, None)?;
    Ok(id)
}
fn journal(db: &Connection, s: &ArchiveScope, v: &Value, key: &str) -> Result<String> {
    let r = run(db, s, v)?;
    let epoch = num(v, "epoch")?;
    let time = num(v, "at")?;
    let kind = text(v, "kind")?;
    let target = |id: &str| -> Result<i64> {
        db.query_row(
            "SELECT seq FROM worker_mailbox WHERE run_id=? AND epoch=? AND payload_json->>'eventId'=? AND
            payload_json->>'workId'=? AND payload_json->>'sourceSeq'<?",
            params![r, epoch, id, text(v, "workId")?, num(v, "sourceSeq")?],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(Error::Unknown)
    };
    let reply = v["replyTo"].as_str().map(target).transpose()?;
    if kind == "gate" {
        if !db.prepare("SELECT 1 FROM decision_gates WHERE scope=? AND matter_id=? AND gate_id=? AND status=?")?.exists(params![
            s.workspace_id,
            text(v, "matter")?,
            text(v, "gateId")?,
            text(v, "status")?
        ])? {
            return Err(Error::Unknown);
        }
        return Ok(text(v, "gateId")?.into());
    }
    if matches!(kind, "delivered" | "observed") {
        let seq = reply.ok_or(Error::Unknown)?;
        one(db.execute(
            "UPDATE worker_mailbox SET
            state='acked',ack_at=coalesce(ack_at,?),payload_json=json_set(payload_json,?,?) WHERE run_id=? AND
            epoch=? AND seq=?",
            params![time, format!("$.{kind}"), time, r, epoch, seq],
        )?)?;
        return Ok(json!([r, epoch, seq]).to_string());
    }
    if !matches!(kind, "answer" | "question" | "notice") || kind == "answer" && reply.is_none() {
        return Err(Error::Unknown);
    }
    if let Some(seq) = reply
        && db.execute("UPDATE worker_mailbox SET state='acked',ack_at=coalesce(ack_at,?) WHERE run_id=? AND epoch=? AND
            seq=? AND kind='question'", params![time, r, epoch, seq])? != 1
    {
        return Err(Error::Unknown);
    }
    let seq: i64 = db.query_row(
        "SELECT coalesce(max(seq),0)+1 FROM worker_mailbox WHERE run_id=? AND epoch=?",
        params![r, epoch],
        |row| row.get(0),
    )?;
    let done: bool = db.query_row("SELECT status IN ('delivered','cancelled') OR active_run_id IS NOT ? FROM matters WHERE matter_id=?", params![r, text(v, "matter")?], |row| row.get(0))?;
    db.execute(
        "INSERT INTO
            worker_mailbox(matter_id,run_id,epoch,seq,kind,reply_to_seq,idempotency_key,fingerprint,state,next_due_at,payload_json,created_at)
            VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
        params![
            text(v, "matter")?,
            r,
            epoch,
            seq,
            kind,
            reply,
            hash(key.as_bytes()),
            hash(v.to_string().as_bytes()),
            if done { "cancelled" } else { "pending" },
            time,
            v.to_string(),
            time
        ],
    )?;
    Ok(json!([r, epoch, seq]).to_string())
}
pub(super) fn import_facts(
    db: &Connection,
    s: &ArchiveScope,
    archive: &Path,
    src: &SnapshotSource,
    entries: &[ArchiveEntry],
) -> Result<()> {
    let queue = queue::QueueProof::load(db, s, archive, src, entries)?;
    let mut facts = vec![];
    for (f, e) in src.files.iter().zip(entries).filter(|(f, e)| {
        e.authorized
            && f.scope == *s
            && matches!(f.kind, Queue | Journal | ExecutionEvidence | AliasEvidence)
    }) {
        for (i, line) in BufReader::new(File::open(archive.join(&e.digest))?)
            .lines()
            .enumerate()
        {
            let line = line?;
            let v: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
            facts.push((
                v["sourceSeq"].as_i64(),
                f.kind,
                json!([s, f.legacy_key, i]).to_string(),
                line,
                v,
            ));
        }
    }
    let mut events = BTreeMap::new();
    let mut sequences = BTreeMap::new();
    for (seq, kind, _, _, v) in &facts {
        if *kind == Journal {
            *events
                .entry(json!([v["workId"], v["epoch"], v["eventId"]]).to_string())
                .or_insert(0) += 1;
            *sequences
                .entry((v["workId"].to_string(), v["epoch"].as_i64(), *seq))
                .or_insert(0) += 1;
        }
    }
    facts.sort_by_key(|x| x.0);
    for (_, kind, key, line, v) in facts {
        db.execute_batch("SAVEPOINT fact")?;
        let result = match kind {
            Journal if v["historical"] == true => {
                let verified = db.prepare(
                    "SELECT 1 FROM matter_runs r JOIN matters m USING(scope,matter_id)
                     WHERE r.scope=? AND m.owner_bot_id=? AND r.matter_id=? AND r.session_id=? AND r.epoch=?
                     AND r.ended_at IS NOT NULL AND r.state='settled'
                     AND coalesce(m.cancel_json->>'settling',0)=0"
                )?.exists(params![s.workspace_id,s.bot_id,v["matter"].as_str(),v["session"].as_str(),v["epoch"].as_i64()])?;
                if verified && v["sourceDigest"].is_string() && v["recordDigest"].is_string() {
                    Ok(None)
                } else {
                    Err(Error::Unknown)
                }
            }
            Journal
                if v["eventId"].is_string()
                    && v["workId"].is_string()
                    && v["sourceSeq"].is_i64()
                    && events[&json!([v["workId"], v["epoch"], v["eventId"]]).to_string()] == 1
                    && sequences[&(
                        v["workId"].to_string(),
                        v["epoch"].as_i64(),
                        v["sourceSeq"].as_i64(),
                    )] == 1 =>
            {
                journal(db, s, &v, &key).map(Some)
            }
            Queue if let Some(q) = &queue => q
                .normalized(&v)
                .and_then(|row| row.map(|row| attempt(db, s, &row, &key)).transpose()),
            Queue if v["conversationKind"] == "direct" => attempt(db, s, &v, &key).map(Some),
            ExecutionEvidence => execution(db, s, &v).map(Some),
            AliasEvidence => alias(db, s, &v, archive).map(Some),
            _ => Err(Error::Unknown),
        };
        let (mapped, state) = match result {
            Ok(None) => (None, "archive"),
            Ok(Some(id)) => (Some(id), "mapped"),
            Err(Error::Unknown | Error::Invalid | Error::Conflict) => {
                db.execute_batch("ROLLBACK TO fact")?;
                (None, "unknown")
            }
            Err(Error::Sql(rusqlite::Error::SqliteFailure(e, _)))
                if e.code == rusqlite::ErrorCode::ConstraintViolation =>
            {
                db.execute_batch("ROLLBACK TO fact")?;
                (None, "unknown")
            }
            Err(e) => return Err(e),
        };
        db.execute_batch("RELEASE fact")?;
        db.execute(
            "INSERT INTO legacy_map VALUES(?,?,?,?,?,?,?)",
            params![
                s.workspace_id,
                format!("{kind:?}"),
                key,
                mapped,
                hash(line.as_bytes()),
                if kind == Queue {
                    json!({"locator":key,"digest":hash(line.as_bytes())}).to_string()
                } else {
                    v.to_string()
                },
                state
            ],
        )?;
    }
    // Archiving a closed run grants no cleanup authority. Unproven worktree
    // writes still need the independent stop and ownership proof in import_resources.
    db.execute(
        "UPDATE legacy_map AS l SET disposition=CASE
            WHEN r.state!='settled' OR coalesce(l.proof_json->>'$.unknownOutcome',0)=1
                 OR coalesce(l.proof_json->>'$.effectUnknown',0)=1 THEN 'unknown'
            WHEN EXISTS (SELECT 1 FROM matter_results t WHERE t.run_id=r.run_id) THEN 'mapped'
            WHEN NOT (r.execution_mode='write' AND r.isolation='worktree' AND r.contract_json!='{}')
                 OR l.proof_json->>'$.deliveryBinding.worktreeCleanup.status'='cleaned'
                 OR (json_type(l.proof_json,'$.verificationV2')='object'
                     AND l.proof_json->>'$.hostStatus' IN ('result_ready','verification_failed')
                     AND EXISTS (SELECT 1 FROM matter_artifacts a WHERE a.matter_id=r.matter_id
                         AND a.kind='report' AND a.run_id IN (r.session_id,r.run_id))) THEN 'archive'
            ELSE 'unknown' END
         FROM matter_runs r WHERE l.kind='run' AND l.disposition='mapped' AND l.workspace_id=?
            AND r.scope=l.workspace_id AND r.run_id=l.new_id
            AND (r.state='effect_unknown' OR r.ended_at IS NOT NULL)",
        [&s.workspace_id],
    )?;
    Ok(())
}
