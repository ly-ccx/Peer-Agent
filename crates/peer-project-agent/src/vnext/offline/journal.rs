//! Extract only registered Worker exchanges from the validated shared prefix.
//! The original journal and the independent-session projection are never edited.
use super::*;
use peer_runtime::coordination::NativeCoordinationReducer;
use peer_store::CoordinationStore;
use serde_json::json;

// Only the verified shared prefix and a matching closed run can retire
// historical coordination. Never infer closure from file age or a cursor.
fn historical(
    scope: &ArchiveScope,
    item: &Value,
    source: &str,
    db: &rusqlite::Connection,
) -> Option<Value> {
    let matter = item["matterId"].as_str()?;
    let session = item["sessionId"].as_str()?;
    let epoch = item["followUpEpoch"].as_i64()?;
    if item["erased"] == true
        || item
            .get("workspaceId")
            .is_some_and(|w| w != &scope.workspace_id)
    {
        return None;
    }
    let closed = db
        .prepare(
            "SELECT 1 FROM matter_runs r JOIN matters m USING(scope,matter_id)
          WHERE r.scope=? AND r.matter_id=? AND r.session_id=? AND r.follow_up_epoch=?
          AND r.ended_at IS NOT NULL AND m.cancel_settling=0",
        )
        .ok()?
        .exists(rusqlite::params![
            scope.workspace_id,
            matter,
            session,
            epoch
        ])
        .ok()?;
    if !closed {
        return None;
    }
    Some(
        json!({"historical":true,"matter":matter,"session":session,"epoch":epoch,
        "sourceDigest":source,"recordDigest":crate::sha256_json(item),"exchange":item}),
    )
}

fn exchange(
    scope: &ArchiveScope,
    state: &Value,
    item: &Value,
    source: &str,
    db: &rusqlite::Connection,
) -> Option<Value> {
    let session = item["sessionId"].as_str()?;
    let matter = item["matterId"].as_str()?;
    let epoch = item["followUpEpoch"].as_u64()?;
    let (kind, bucket, key) = match item["kind"].as_str()? {
        "question" => ("question", "agentRequests", "requestId"),
        "parent_answer" => ("answer", "agentRequests", "requestId"),
        "notice" => ("notice", "agentMessages", "noticeId"),
        "delivery" => ("delivered", "agentRequests", "requestId"),
        _ => return None,
    };
    let row = &state[bucket][item[key].as_str()?];
    let binding = &row["binding"];
    if binding["workspaceId"] != scope.workspace_id
        || binding["matterId"] != matter
        || binding["sessionId"] != session
        || binding["followUpEpoch"] != epoch
        || row[key] != item[key]
        || item["erased"] == true
    {
        return None;
    }
    let raw:String=db.query_row("SELECT document FROM matter_runs WHERE scope=? AND matter_id=? AND session_id=? AND follow_up_epoch=?",rusqlite::params![scope.workspace_id,matter,session,epoch],|r|r.get(0)).ok()?;
    let run: Value = serde_json::from_str(&raw).ok()?;
    let id = run["runId"].as_str().filter(|s| !s.is_empty())?;
    let attempt = run["attemptNo"].as_u64().filter(|n| *n > 0)?;
    if run["workspaceId"] != scope.workspace_id
        || run["sessionId"] != session
        || run["followUpEpoch"] != epoch
        || !run["planId"].is_string()
        || run["planId"] != binding["planId"]
        || !run["workerConversationId"].is_string()
        || run["workerConversationId"] != binding["workerConversationId"]
    {
        return None;
    }
    let reply = match kind {
        "answer" | "delivered" => {
            let expected = if kind == "answer" {
                "question"
            } else {
                "parent_answer"
            };
            let mut candidates = state["parentCoordination"]["items"]
                .as_object()?
                .values()
                .filter(|v| {
                    v["kind"] == expected
                        && v["requestId"] == item["requestId"]
                        && v["sessionId"] == session
                        && v["followUpEpoch"] == epoch
                        && v["matterId"] == matter
                });
            let target = candidates.next()?["itemId"].as_str()?;
            if candidates.next().is_some() {
                return None;
            }
            Some(target)
        }
        _ => None,
    };
    Some(
        json!({"kind":kind,"sourceSeq":item["seq"].as_str()?.parse::<i64>().ok()?,"eventId":item["itemId"].as_str()?,
        "at":chrono::DateTime::parse_from_rfc3339(item["occurredAt"].as_str()?).ok()?.timestamp_millis(),
        "workId":id,"session":session,"epoch":epoch,"attempt":attempt,"matter":matter,"replyTo":reply,
        "sourceDigest":source,"recordDigest":crate::sha256_json(item),"exchange":item}),
    )
}

pub(super) fn collect(
    proof: &OfflineIsolation,
    src: &mut SnapshotSource,
) -> Result<Vec<tempfile::TempPath>> {
    let root = proof.home().join("project-runtime");
    let mut files = vec![];
    for r in &src.registrations {
        let w = &r.scope.workspace_id;
        let dir = root.join(w);
        if !dir.join("coordination-v2").try_exists().map_err(invalid)? {
            continue;
        }
        check(&dir)?;
        let mut lines = Vec::new();
        match CoordinationStore::offline_snapshot(proof, w, &NativeCoordinationReducer) {
            Ok(snapshot) => {
                let state = &snapshot.state;
                let db = proof.legacy_journal_source().map_err(invalid)?;
                let mut items: Vec<_> = state["parentCoordination"]["items"]
                    .as_object()
                    .into_iter()
                    .flat_map(|m| m.values())
                    .filter(|item| !item["matterId"].is_null())
                    .collect();
                items.sort_by_key(|i| i["seq"].as_str().and_then(|v| v.parse::<u64>().ok()));
                for item in items {
                    let line = historical(&r.scope,item,&snapshot.hash,&db)
                    .or_else(||exchange(&r.scope, state, item, &snapshot.hash, &db)).unwrap_or_else(
                        || json!({"unknown":crate::sha256_json(item),"sourceDigest":snapshot.hash}),
                    );
                    serde_json::to_writer(&mut lines, &line).map_err(invalid)?;
                    lines.push(b'\n');
                }
                for bucket in ["agentRequests", "agentMessages"] {
                    for row in state[bucket]
                        .as_object()
                        .into_iter()
                        .flat_map(|m| m.values())
                    {
                        if !row["binding"]["matterId"].is_null()
                            || !row["binding"]["targetConversationId"].is_null()
                            || !row["matterId"].is_null()
                        {
                            let item = &state["parentCoordination"]["items"]
                                [row["seq"].as_str().unwrap_or("")];
                            if !item["matterId"].is_string()
                                || item["matterId"] != row["binding"]["matterId"]
                                || item["sessionId"] != row["binding"]["sessionId"]
                            {
                                let binding = &row["binding"];
                                let closed = if item.is_null()
                                    && binding["workspaceId"] == *w
                                    && (row["matterId"].is_null()
                                        || row["matterId"] == binding["matterId"])
                                {
                                    historical(&r.scope, binding, &snapshot.hash, &db)
                                } else {
                                    None
                                };
                                let record=closed.unwrap_or_else(||json!({"unknown":crate::sha256_json(row),"sourceDigest":snapshot.hash}));
                                serde_json::to_writer(&mut lines, &record).map_err(invalid)?;
                                lines.push(b'\n');
                            }
                        }
                    }
                }
            }
            Err(_) => lines.extend_from_slice(b"{\"unknown\":\"unverified_shared_chain\"}\n"),
        }
        if lines.is_empty() {
            continue;
        }
        let key = format!(
            "coordination-{}",
            crate::sha256_json(&json!([w, crate::sha256_hex(&lines)]))
        );
        let path = root.join(&key);
        crate::atomic_write(&path, &lines)?;
        let staged = tempfile::TempPath::try_from_path(&path).map_err(invalid)?;
        src.files.push(blob(r, path, Kind::Journal, &key)?);
        files.push(staged);
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn historical_journal_needs_exact_closed_run_and_owner() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE matters(scope,matter_id,status,cancel_settling);
            CREATE TABLE matter_runs(scope,matter_id,session_id,follow_up_epoch,ended_at);
            INSERT INTO matters VALUES('ws','m','delivered',0);
            INSERT INTO matter_runs VALUES('ws','m','s',1,5);",
        )
        .unwrap();
        let scope = ArchiveScope {
            workspace_id: "ws".into(),
            bot_id: "bot".into(),
        };
        let item = json!({"workspaceId":"ws","matterId":"m","sessionId":"s","followUpEpoch":1});
        assert_eq!(
            historical(&scope, &item, "source", &db).unwrap()["historical"],
            true
        );
        for (key, value) in [
            ("workspaceId", json!("other")),
            ("sessionId", json!("other")),
            ("followUpEpoch", json!(2)),
        ] {
            let mut wrong = item.clone();
            wrong[key] = value;
            assert!(historical(&scope, &wrong, "source", &db).is_none());
        }
        for status in ["pending", "waiting"] {
            db.execute("UPDATE matters SET status=?, cancel_settling=0", [status])
                .unwrap();
            assert!(historical(&scope, &item, "source", &db).is_some());
            db.execute_batch("UPDATE matters SET cancel_settling=1")
                .unwrap();
            assert!(historical(&scope, &item, "source", &db).is_none());
        }
        db.execute_batch(
            "UPDATE matters SET cancel_settling=0; UPDATE matter_runs SET ended_at=NULL",
        )
        .unwrap();
        assert!(historical(&scope, &item, "source", &db).is_none());
    }

    #[test]
    fn journal_proof_rejects_cross_session_epoch_and_missing_attempt() {
        let home = tempfile::tempdir().unwrap();
        let db = rusqlite::Connection::open(home.path().join("runs.sqlite")).unwrap();
        let scope = ArchiveScope {
            workspace_id: "w".into(),
            bot_id: "b".into(),
        };
        db.execute_batch("CREATE TABLE matter_runs(scope TEXT,matter_id TEXT,session_id TEXT,follow_up_epoch INTEGER,document TEXT) STRICT").unwrap();
        let run = json!({"workspaceId":"w","sessionId":"s","followUpEpoch":2,"runId":"run","attemptNo":3,"planId":"plan","workerConversationId":"worker"});
        db.execute(
            "INSERT INTO matter_runs VALUES('w','m','s',2,?)",
            [run.to_string()],
        )
        .unwrap();
        let binding = json!({"workspaceId":"w","matterId":"m","sessionId":"s","followUpEpoch":2,"planId":"plan","workerConversationId":"worker"});
        let state = json!({"agentRequests":{"r":{"binding":binding,"requestId":"r"}}});
        let item = json!({"sessionId":"s","matterId":"m","followUpEpoch":2,"kind":"question","requestId":"r","itemId":"q","seq":"1","occurredAt":"2026-01-01T00:00:00Z"});
        let source = crate::sha256_json(&state);
        let fact = exchange(&scope, &state, &item, &source, &db).unwrap();
        assert_eq!(fact["workId"], "run");
        assert_eq!(fact["attempt"], 3);
        assert_eq!(fact["sourceDigest"], source);
        for field in ["sessionId", "matterId", "followUpEpoch", "requestId"] {
            let mut bad = item.clone();
            bad[field] = json!("forged");
            assert!(exchange(&scope, &state, &bad, &source, &db).is_none());
        }
        db.execute(
            "UPDATE matter_runs SET document=json_remove(document,'$.attemptNo')",
            [],
        )
        .unwrap();
        assert!(exchange(&scope, &state, &item, &source, &db).is_none());
    }
}
