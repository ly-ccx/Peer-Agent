//! An IMMEDIATE transaction serializes consumers across processes. JSONL commits
//! first. If the process stops there, the next writer imports the unindexed suffix.
use super::*;
use crate::store_index::{self, sql};
use rusqlite::{Connection, OptionalExtension, params};
use std::io::{Seek, SeekFrom};

pub(crate) fn shard(name: &str) -> bool {
    if name == "requests.jsonl" {
        return true;
    }
    let Some(month) = name
        .strip_prefix("requests-")
        .and_then(|s| s.strip_suffix(".jsonl"))
    else {
        return false;
    };
    month.len() == 7
        && month.is_ascii()
        && month.as_bytes()[4] == b'-'
        && month[..4].bytes().all(|b| b.is_ascii_digit())
        && &month[..4] != "0000"
        && matches!(
            &month[5..],
            "01" | "02" | "03" | "04" | "05" | "06" | "07" | "08" | "09" | "10" | "11" | "12"
        )
}
fn amount(v: &Value) -> Result<DecimalAmount> {
    match v {
        Value::Number(n) => DecimalAmount::from_number(n),
        Value::String(s) => DecimalAmount::parse(s),
        Value::Null => Some(DecimalAmount::ZERO),
        _ => None,
    }
    .ok_or_else(invalid)
}
fn costs(usage: &mut Value, row: &Value) -> Result<()> {
    let requests = row["requestBreakdown"]
        .as_array()
        .filter(|v| !v.is_empty())
        .map_or(std::slice::from_ref(row), Vec::as_slice);
    for request in requests {
        let (currency, cost) = if let Some(currency) = request["currency"]
            .as_str()
            .filter(|_| !request["estimatedCost"].is_null())
        {
            (currency, &request["estimatedCost"])
        } else if !request["estimatedCostUsd"].is_null() {
            ("USD", &request["estimatedCostUsd"])
        } else {
            continue;
        };
        let basis = request["costBasis"]
            .as_str()
            .or(row["costBasis"].as_str())
            .unwrap_or("api_actual");
        let bucket = &mut usage["costByBasis"][basis][currency];
        *bucket = json!(
            amount(bucket)?
                .checked_add(amount(cost)?)
                .ok_or_else(invalid)?
        );
    }
    Ok(())
}
fn totals(db: &Connection, id: &str) -> Result<Option<Value>> {
    db.query_row("SELECT runtime_turn_count,lifetime_usage FROM conversation_usage_totals WHERE conversation_id=?",[id],|r|Ok((r.get::<_,u64>(0)?,r.get::<_,String>(1)?))).optional().map_err(sql)?.map(|(n,s)|{
        let usage:Value=serde_json::from_str(&s).map_err(|_|invalid())?;
        Ok(json!({"runtimeTurnCount":n,"lifetimeUsage":usage}))
    }).transpose()
}
pub(crate) fn apply(home: &Path, metadata: &mut Value) {
    apply_all(home, std::slice::from_mut(metadata))
}
pub(crate) fn apply_all(home: &Path, rows: &mut [Value]) {
    let Ok(index) = store_index::open(home) else {
        return;
    };
    for metadata in rows {
        if let Some(id) = metadata["id"].as_str()
            && let Ok(Some(mut value)) = totals(&index.0, id)
        {
            for key in ["runtimeTurnCount", "lifetimeUsage"] {
                metadata[key] = value[key].take();
            }
        }
    }
}
fn save(db: &Connection, id: &str, meta: &Value, at: i64) -> Result<()> {
    db.execute("INSERT INTO conversation_usage_totals VALUES(?,?,?,?) ON CONFLICT(conversation_id) DO UPDATE SET runtime_turn_count=excluded.runtime_turn_count,lifetime_usage=excluded.lifetime_usage,last_event_ms=max(last_event_ms,excluded.last_event_ms)",params![id,integer(&meta["runtimeTurnCount"])?,meta["lifetimeUsage"].to_string(),at]).map_err(sql)?;
    Ok(())
}
// Legacy snapshots already include detailed turns. Admit only a compatible,
// dominating opening balance, before processing any monthly increment.
pub(crate) fn baseline(db: &Connection, meta: &Value, root: &Path) -> Result<u64> {
    let id = meta["id"].as_str().ok_or_else(invalid)?;
    if meta["lifetimeUsage"].is_null() && meta["runtimeTurnCount"].is_null() {
        return Ok(0);
    }
    let Some(current) = totals(db, id)? else {
        if integer(&meta["runtimeTurnCount"])? > 0 || meta["lifetimeUsage"].is_object() {
            freeze(root, id, meta, &Value::Null)?;
        }
        save(db, id, meta, 0)?;
        return integer(&meta["runtimeTurnCount"]);
    };
    let mut opening = counters(meta);
    if integer(&opening["runtimeTurnCount"])? <= integer(&current["runtimeTurnCount"])? {
        return Ok(0);
    }
    let old = &current["lifetimeUsage"];
    for (model, entry) in old["byModel"].as_object().ok_or_else(invalid)? {
        for key in AMOUNTS.into_iter().chain(["requestCount"]) {
            if integer(&opening["lifetimeUsage"]["byModel"][model][key])? < integer(&entry[key])? {
                return Err(StoreError::UsageConflict);
            }
        }
    }
    for key in AMOUNTS {
        if integer(&opening["lifetimeUsage"][key])? < integer(&old[key])? {
            return Err(StoreError::UsageConflict);
        }
    }
    if opening["lifetimeUsage"]["costByBasis"].is_null() && !old["costByBasis"].is_null() {
        opening["lifetimeUsage"]["costByBasis"] = old["costByBasis"].clone()
    }
    freeze(root, id, &opening, &current)?;
    save(db, id, &opening, 0)?;
    Ok(integer(&opening["runtimeTurnCount"])? - integer(&current["runtimeTurnCount"])?)
}
pub(super) fn known(db: &Connection, row: &Value, digest: &str) -> Result<bool> {
    let stored = db
        .query_row(
            "SELECT sha256 FROM usage_dedup WHERE conversation_id=? AND turn_id=?",
            params![row["conversationId"].as_str(), row["id"].as_str()],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(sql)?;
    match stored {
        Some(hash) if hash != digest => Err(StoreError::UsageConflict),
        Some(_) => Ok(true),
        None => Ok(false),
    }
}
/// Older global rows have no conversation key. Keep the source and
/// attribute it only in aggregate activity, never to a conversation.
pub(crate) fn unscoped_legacy(row: &Value) -> bool {
    row["usageScope"] == "runtime_turn"
        && row["conversationId"].is_null()
        && row.get("schemaVersion").is_none_or(|v| v == 1)
        && row["id"].as_str().is_some_and(|s| !s.trim().is_empty())
        && row["at"]
            .as_str()
            .is_some_and(|s| chrono::DateTime::parse_from_rfc3339(s).is_ok())
        && row["providerRequestCount"].as_u64().is_some_and(|n| n > 0)
        && row["inputTokens"].is_u64()
        && row["outputTokens"].is_u64()
}
fn project(db: &Connection, name: &str, offset: u64, row: &Value) -> Result<()> {
    // Validate old channel spellings on read without relaxing the writer.
    let validated = crate::usage_queries::legacy_acp_receipt(row).unwrap_or_else(|| row.clone());
    let event = outbox::ready(validated)?;
    let hash = stable_json_digest(row).map_err(|_| invalid())?;
    if known(db, row, &hash)? {
        return Ok(());
    }
    let id = row["conversationId"].as_str().ok_or_else(invalid)?;
    db.execute(
        "INSERT INTO usage_dedup VALUES(?,?,?,?,?)",
        params![id, row["id"].as_str(), name, offset, hash],
    )
    .map_err(sql)?;
    let mut total = next(&totals(db, id)?.unwrap_or_default(), row)?;
    let provider = row["modelProviderId"].as_str().unwrap_or("unknown");
    if row["estimatedCostUsd"].is_null()
        && total["lifetimeUsage"]["byModel"][provider]["estimatedCostUsd"].as_f64() == Some(0.0)
    {
        total["lifetimeUsage"]["byModel"][provider]["estimatedCostUsd"] = Value::Null;
    }
    costs(&mut total["lifetimeUsage"], row)?;
    save(
        db,
        id,
        &total,
        event["ended_at_ms"].as_i64().ok_or_else(invalid)?,
    )
}
fn boundary(path: &Path, end: u64) -> Result<(String, String)> {
    let (mut file, meta) = files::open(path, u64::MAX)?.ok_or(StoreError::VersionChanged)?;
    let n = end.min(4096);
    let mut buf = vec![0; n as usize];
    file.seek(SeekFrom::Start(end - n))
        .and_then(|_| file.read_exact(&mut buf))
        .map_err(|_| StoreError::VersionChanged)?;
    Ok((
        format!("{}:{}", meta.dev, meta.ino),
        format!("{:x}", Sha256::digest(buf)),
    ))
}
fn cursor(db: &Connection, path: &Path, name: &str, end: u64) -> Result<()> {
    let (key, hash) = boundary(path, end)?;
    db.execute(
        "INSERT OR REPLACE INTO usage_cursor VALUES(?,?,?,?)",
        params![name, key, end, hash],
    )
    .map_err(sql)?;
    Ok(())
}
pub(crate) fn catch_up(db: &Connection, path: &Path, name: &str) -> Result<u64> {
    let mut offset = 0;
    if let Some((key, end, hash)) = db
        .query_row(
            "SELECT file_id,next_offset,boundary_sha256 FROM usage_cursor WHERE shard=?",
            [name],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, u64>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )
        .optional()
        .map_err(sql)?
    {
        if boundary(path, end)? != (key, hash) {
            return Err(StoreError::VersionChanged);
        }
        offset = end;
    }
    let start = offset;
    let version = log::scan_framed_records(path, start, ROW_BYTES, true, None, |line, row| {
        if let Some(row) = row {
            if row["usageScope"] == "runtime_turn" && !unscoped_legacy(&row) {
                project(db, name, offset, &row)?
            } else if name != "requests.jsonl" && !unscoped_legacy(&row) {
                return Err(invalid());
            }
        }
        offset += line.len() as u64;
        Ok(())
    })?;
    if offset != start {
        cursor(db, path, name, offset)?
    }
    if version.is_some_and(|m| m.size != offset) && name != "requests.jsonl" {
        return Err(StoreError::CommitUncertain);
    }
    Ok(offset)
}
pub(super) fn settle(root: &Path, event: &Value) -> Result<()> {
    let mut db = store_index::open(root)?;
    let tx =
        db.0.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(sql)?;
    let time =
        chrono::DateTime::from_timestamp_millis(event["ended_at_ms"].as_i64().ok_or_else(invalid)?)
            .ok_or_else(invalid)?;
    let name = time.format("requests-%Y-%m.jsonl").to_string();
    if !shard(&name) {
        return Err(invalid());
    }
    let path = root.join("usage").join(&name);
    let offset = catch_up(&tx, &path, &name)?;
    let row = &event["ledger_row"];
    if !known(&tx, row, &stable_json_digest(row).map_err(|_| invalid())?)? {
        let line = log::encode_record(row)?;
        let before = files::identity(&path)?;
        if before.as_ref().map_or(0, |v| v.size) != offset {
            return Err(StoreError::VersionChanged);
        }
        log::append_fact(&path, &line, before)?;
        project(&tx, &name, offset, row)?;
        cursor(&tx, &path, &name, offset + line.len() as u64)?;
    }
    tx.commit().map_err(sql)
}

/// Retain both witnesses and the actual unmatched contribution. A later
/// incompatible legacy source cannot silently revise a frozen opening balance.
fn freeze(root: &Path, id: &str, snapshot: &Value, details: &Value) -> Result<()> {
    let mut models = json!({});
    if let Some(by_model) = snapshot["lifetimeUsage"]["byModel"].as_object() {
        for (model, values) in by_model {
            let mut delta = json!({});
            for field in AMOUNTS.into_iter().chain(["requestCount"]) {
                delta[field] = json!(
                    integer(&values[field])?
                        .checked_sub(integer(&details["lifetimeUsage"]["byModel"][model][field])?)
                        .ok_or(StoreError::UsageConflict)?
                );
            }
            models[model] = delta;
        }
    }
    let opening = json!({"conversationId":id,"snapshot":counters(snapshot),"replayed":details,"byModel":models,
        "turns":integer(&snapshot["runtimeTurnCount"])?.checked_sub(integer(&details["runtimeTurnCount"])?).ok_or(StoreError::UsageConflict)?});
    let usage = log::directory(&root.join("usage"))?;
    let dir = log::directory(&usage.join("opening"))?;
    let file = dir.join(format!("{:x}.json", Sha256::digest(id.as_bytes())));
    if let Some(bytes) = files::read(&file, log::MAX_BYTES)? {
        if !equal(&decode(&bytes, log::MAX_BYTES)?, &opening)? {
            return Err(StoreError::UsageConflict);
        }
    } else {
        log::replace(&file, &encode(&opening, log::MAX_BYTES)?, None)?;
    }
    Ok(())
}
