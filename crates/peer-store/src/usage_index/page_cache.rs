//! Bound retained serialized bytes, independent of the shape of a usage fact.
use super::*;
use std::{collections::VecDeque, sync::Mutex};
type Key = [u8; 32];
static CACHE: Mutex<VecDeque<(Key, Vec<u8>)>> = Mutex::new(VecDeque::new());

pub(super) fn install(tx: &Connection) -> Result<()> {
    tx.execute_batch("CREATE TABLE IF NOT EXISTS usage_revision(id INTEGER PRIMARY KEY CHECK(id=1),epoch BLOB NOT NULL,revision INTEGER NOT NULL);
    INSERT OR IGNORE INTO usage_revision VALUES(1,randomblob(16),0);
    CREATE INDEX IF NOT EXISTS usage_turn ON observations(source,event,stream);
    CREATE INDEX IF NOT EXISTS usage_page ON observations(source,fact->>'at' DESC,stream,event);
    CREATE INDEX IF NOT EXISTS usage_at ON observations(fact->>'at');")?;
    for op in ["INSERT", "DELETE", "UPDATE"] {
        tx.execute_batch(&format!("CREATE TRIGGER IF NOT EXISTS usage_change_{op} AFTER {op} ON observations BEGIN UPDATE usage_revision SET revision=revision+1 WHERE id=1; END;"))?;
    }
    Ok(())
}

pub(super) fn keys(
    tx: &Connection,
    kind: Source,
    q: &Filter,
    from: &Option<String>,
    until: &Option<String>,
) -> Result<(Key, Key)> {
    let (epoch, rev): (Vec<u8>, i64) = tx.query_row(
        "SELECT epoch,revision FROM usage_revision WHERE id=1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    // Distinct moving window ends above the last observation select the same rows.
    let upper = if let Some(end) = until {
        let later: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM observations WHERE fact->>'at'>=?1)",
            [end],
            |r| r.get(0),
        )?;
        later.then_some(end)
    } else {
        None
    };
    let digest = Sha256::digest(serde_json::to_vec(&(
        epoch,
        rev,
        kind.name(),
        &q.runtime_kind,
        &q.bot_id,
        &q.matter_id,
        &q.workspace_id,
        &q.group_id,
        &q.account_scope,
        &q.account_usage_revision,
        from,
        upper,
    ))?);
    let page = Sha256::digest(serde_json::to_vec(&(digest.as_slice(), q.offset, q.limit))?);
    Ok((digest.into(), page.into()))
}
pub(super) fn get(key: Key) -> Option<serde_json::Value> {
    let mut cache = CACHE.lock().ok()?;
    let i = cache.iter().position(|(k, _)| *k == key)?;
    let item = cache.remove(i)?;
    let result = serde_json::from_slice(&item.1).ok();
    cache.push_front(item);
    result
}
pub(super) fn put(key: Key, value: &serde_json::Value) {
    let Ok(bytes) = serde_json::to_vec(value) else {
        return;
    };
    if bytes.len() > 512 * 1024 {
        return;
    }
    if let Ok(mut cache) = CACHE.lock() {
        cache.retain(|(k, _)| *k != key);
        cache.push_front((key, bytes));
        while cache.len() > 64
            || cache.iter().map(|(_, v)| v.capacity()).sum::<usize>() > 3 * 1024 * 1024
        {
            cache.pop_back();
        }
    }
}
