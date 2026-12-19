//! Resolve v9 keys once, before any v10 rows are exposed. The attached legacy
//! database is the disposable upgraded copy, never the archived source.
use super::{importer::Registration, *};
use std::collections::BTreeSet;

fn candidates<'a>(registrations: &'a [Registration], scope: &str) -> Vec<&'a Registration> {
    registrations
        .iter()
        .filter(|r| match &r.legacy_scope {
            Some(key) => key == scope,
            None => r.scope.workspace_id == scope || r.scope.bot_id == scope,
        })
        .collect()
}

pub(super) fn workspace(registrations: &[Registration], scope: &str) -> String {
    let keys = candidates(registrations, scope)
        .into_iter()
        .map(|r| &r.scope.workspace_id)
        .collect::<BTreeSet<_>>();
    if keys.len() == 1 {
        keys.into_iter().next().unwrap().clone()
    } else {
        scope.to_owned()
    }
}

pub(super) fn owner(
    registrations: &[Registration],
    scope: &str,
    document: &Value,
) -> Option<String> {
    let mut matches = candidates(registrations, scope).into_iter().filter(|r| {
        document
            .get("ownerBotId")
            .is_none_or(|id| id == &r.scope.bot_id)
    });
    let first = matches.next()?;
    (matches.next().is_none() && first.scope.workspace_id == workspace(registrations, scope))
        .then(|| first.scope.bot_id.clone())
}

pub(super) fn prepare(db: &Connection, registrations: Option<&[Registration]>) -> Result<()> {
    db.execute_batch("CREATE TEMP TABLE registered_ids(workspace TEXT,bot TEXT,l TEXT UNIQUE,PRIMARY KEY(workspace,bot)); CREATE TEMP TABLE bindings(matter_id TEXT PRIMARY KEY,workspace TEXT,bot TEXT,number INTEGER);
      CREATE TEMP TABLE remap(old_key TEXT PRIMARY KEY,workspace TEXT);")?;
    let Some(regs) = registrations else {
        db.execute_batch(
            "INSERT INTO bindings SELECT matter_id,scope,scope,number FROM legacy.matters",
        )?;
        for scope in db
            .prepare("SELECT DISTINCT scope FROM legacy.matters")?
            .query_map([], |r| r.get::<_, String>(0))?
        {
            let scope = scope?;
            db.execute(
                "INSERT INTO registered_ids VALUES(?1,?1,?2)",
                params![scope, id()],
            )?;
        }
        return Ok(());
    };
    for reg in regs {
        db.execute(
            "INSERT INTO registered_ids VALUES(?,?,?)",
            params![
                reg.scope.workspace_id,
                reg.scope.bot_id,
                reg.logical_conversation_id
            ],
        )?;
    }
    let mut query = db.prepare("SELECT matter_id,scope,document,number FROM legacy.matters")?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let scope: String = row.get(1)?;
        let doc: Value = serde_json::from_str(&row.get::<_, String>(2)?)?;
        let w = workspace(regs, &scope);
        db.execute(
            "INSERT INTO bindings VALUES(?,?,?,?)",
            params![
                row.get::<_, String>(0)?,
                w,
                owner(regs, &scope, &doc),
                row.get::<_, i64>(3)?
            ],
        )?;
        if w != scope {
            db.execute("INSERT OR IGNORE INTO remap VALUES(?,?)", params![scope, w])?;
        }
    }
    // Number collisions cannot be resolved by re-numbering or choosing a winner.
    db.execute_batch("UPDATE bindings SET bot=NULL WHERE (workspace,number) IN
        (SELECT workspace,number FROM bindings GROUP BY workspace,number HAVING count(*)>1);
      INSERT INTO legacy_map SELECT workspace,'matter',m.matter_id,NULL,sha256(document),document,'unknown'
        FROM legacy.matters m JOIN bindings USING(matter_id) WHERE bot IS NULL;
      DELETE FROM legacy.matters WHERE matter_id IN (SELECT matter_id FROM bindings WHERE bot IS NULL);")?;
    if !db.prepare("SELECT 1 FROM remap")?.exists([])? {
        return Ok(());
    }
    // Retain the largest allocated number when multiple scopes share a workspace.
    db.execute_batch("CREATE TEMP TABLE counters AS SELECT coalesce(workspace,scope) AS target,max(last_number) AS n
        FROM legacy.matter_numbers LEFT JOIN remap ON scope=old_key GROUP BY target;
      DELETE FROM legacy.matter_numbers;
      INSERT INTO legacy.matter_numbers SELECT target,n FROM counters;
      UPDATE legacy.event_waits SET scope=workspace,bot_id=workspace FROM remap
        WHERE scope=old_key AND matter_id IS NOT NULL;
      UPDATE legacy.bot_wait_outbox SET scope=workspace FROM remap WHERE scope=old_key AND wait_id IN
        (SELECT wait_id FROM legacy.event_waits WHERE matter_id IS NOT NULL);")?;
    for table in [
        "matters",
        "matter_session_owners",
        "matter_runs",
        "matter_contracts",
        "matter_reply_repairs",
        "matter_idempotency",
        "control_operations",
        "managed_worktrees",
        "worker_fences",
        "decision_gates",
        "matter_orphan_epochs",
        "matter_successors",
        "matter_dispatch_slots",
        "matter_delivery_candidates",
    ] {
        db.execute_batch(&format!(
            "UPDATE legacy.{table} SET scope=workspace FROM remap WHERE scope=old_key"
        ))?;
    }
    Ok(())
}
