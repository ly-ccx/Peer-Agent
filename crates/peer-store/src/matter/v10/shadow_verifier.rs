//! Offline comparison. Reporting never changes writer eligibility.
use super::{importer::*, legacy_archive::*, *};
use std::{collections::BTreeMap, fs};
#[derive(Debug, Default, Serialize)]
pub struct ShadowVerificationReport {
    pub workspace_id: String,
    pub source_total: i64,
    pub mapped: i64,
    pub alias: i64,
    pub archive: i64,
    pub unknown: i64,
    pub matters: BTreeMap<String, i64>,
    pub statuses: BTreeMap<String, i64>,
    pub results: BTreeMap<String, String>,
    pub activities: i64,
    pub unanswered: i64,
    pub unobserved: i64,
    pub undelivered: i64,
    pub recoverable_inputs: i64,
    pub open_gates: i64,
    pub unknown_operations: i64,
    pub missing_references: i64,
    pub grants: i64,
    pub evidence: i64,
    pub diffs: Vec<String>,
    pub business_diff: usize,
}
impl ShadowVerificationReport {
    pub fn quarantined(&self) -> bool {
        self.unknown > 0 || self.unknown_operations > 0 || !self.diffs.is_empty()
    }
}
fn pairs<T: rusqlite::types::FromSql>(
    db: &Connection,
    sql: &str,
    w: &str,
) -> Result<BTreeMap<String, T>> {
    Ok(db
        .prepare(sql)?
        .query_map([w], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?)
}
impl MatterKernelV10 {
    pub fn verify_shadow(&self, src: &SnapshotSource) -> Result<Vec<ShadowVerificationReport>> {
        let _tx = self.db.unchecked_transaction()?;
        self.verify_shadow_inner(src)
    }
    fn verify_shadow_inner(&self, src: &SnapshotSource) -> Result<Vec<ShadowVerificationReport>> {
        let tx = &self.db;
        let src = src.bound_snapshot(tx)?;
        let archive = self.root.join("legacy_archive");
        let entries: Vec<ArchiveEntry> =
            serde_json::from_slice(&fs::read(archive.join("catalog.json"))?)?;
        let snapshot = fs::read_to_string(archive.join("snapshot"))?;
        let database: Option<String> =
            serde_json::from_slice(&fs::read(archive.join("database.json"))?)?;
        let old = database
            .as_ref()
            .map(|p| {
                if p.len() != 64
                    || !p.bytes().all(|c| c.is_ascii_hexdigit())
                    || file_digest(&archive.join(p))? != *p
                {
                    return Err(Error::DigestConflict);
                }
                Ok::<_, Error>(Connection::open_with_flags(
                    archive.join(p),
                    rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                        | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
                )?)
            })
            .transpose()?;
        let mut reports = vec![];
        for w in tx
            .prepare("SELECT workspace_id FROM workspace_writer ORDER BY workspace_id")?
            .query_map([], |r| r.get::<_, String>(0))?
        {
            let w = w?;
            let count =
                |sql: &str| -> rusqlite::Result<i64> { tx.query_row(sql, [&w], |r| r.get(0)) };
            // Range locators and worktree proofs describe existing sources.
            // Verify them separately so they never inflate source cardinality.
            super::legacy_window::verify_ranges(tx, &w)?;
            let dispositions = pairs::<i64>(
                tx,
                "SELECT disposition,count(*) FROM legacy_map WHERE workspace_id=? AND kind NOT IN ('worktree_resource','failure_range') GROUP BY disposition",
                &w,
            )?;
            let n = |k: &str| dispositions.get(k).copied().unwrap_or(0);
            let mut report = ShadowVerificationReport {
                workspace_id: w.clone(),
                mapped: n("mapped"),
                alias: n("alias"),
                archive: n("archive"),
                unknown: n("unknown"),
                matters: pairs(tx, "SELECT matter_id,number FROM matters WHERE scope=?", &w)?,
                statuses: pairs(tx, "SELECT status,count(*) FROM matters WHERE scope=? GROUP BY status", &w)?,
                results: pairs(tx, "SELECT run_id,evidence_digest FROM matter_results WHERE workspace_id=?", &w)?,
                activities: count("SELECT count(*) FROM matter_activities JOIN matters USING(matter_id) WHERE scope=?")?,
                unanswered: count("SELECT count(*) FROM worker_mailbox b JOIN matters USING(matter_id) WHERE scope=? AND
            kind='question' AND NOT EXISTS(SELECT 1 FROM worker_mailbox a WHERE a.run_id=b.run_id AND
            a.reply_to_seq=b.seq AND a.kind='answer')")?,
                unobserved: count("SELECT count(*) FROM worker_mailbox JOIN matters USING(matter_id) WHERE scope=? AND kind='answer'
            AND json_extract(payload_json,'$.observed') IS NULL")?,
                undelivered: count("SELECT count(*) FROM timeline_outbox JOIN logical_conversations ON
            target_logical_conversation_id=logical_conversation_id WHERE workspace_id=? AND state!='acked'")?,
                recoverable_inputs: count("SELECT count(*) FROM turn_attempts JOIN logical_conversations USING(logical_conversation_id) WHERE
            workspace_id=? AND retryable=1")?,
                open_gates: count("SELECT count(*) FROM decision_gates WHERE scope=? AND status='open'")?,
                unknown_operations: count("SELECT (SELECT count(*) FROM matter_runs WHERE scope=?1 AND state='effect_unknown')+(SELECT
            count(*) FROM turn_attempts JOIN logical_conversations USING(logical_conversation_id) WHERE
            workspace_id=?1 AND state='effect_unknown')+(SELECT count(*) FROM worker_mailbox JOIN matters
            USING(matter_id) WHERE scope=?1 AND state='unknown')")?,
                grants: count("SELECT count(*) FROM matters,json_tree(brief_json) WHERE scope=? AND key='grantId'")?,
                evidence: count("SELECT count(*) FROM matter_results,json_each(verification_json,'$.evidence') WHERE workspace_id=?")?,
                ..Default::default()
            };
            let mut expected = src
                .registrations
                .iter()
                .filter(|r| r.scope.workspace_id == w)
                .count() as i64;
            for (bot, logical_id) in pairs::<String>(
                tx,
                "SELECT bot_id,logical_conversation_id FROM logical_conversations WHERE workspace_id=?",
                &w,
            )? {
                if !src.registrations.iter().any(|r| {
                    r.scope.workspace_id == w
                        && r.scope.bot_id == bot
                        && r.logical_conversation_id == logical_id
                }) {
                    report.diffs.push(format!("registration/{bot}"));
                }
            }
            if let Some(old) = &old {
                let mut keys = vec![];
                for key in old
                    .prepare("SELECT DISTINCT scope FROM matters")?
                    .query_map([], |r| r.get::<_, String>(0))?
                {
                    let key = key?;
                    if bindings::workspace(&src.registrations, &key) == w {
                        keys.push(key)
                    }
                }
                let scopes = json!(keys).to_string();

                let owners = pairs::<String>(
                    tx,
                    "SELECT matter_id,owner_bot_id FROM matters WHERE scope=?",
                    &w,
                )?;
                let mut source=old.prepare("SELECT matter_id,scope,document FROM matters WHERE scope IN (SELECT value FROM json_each(?))")?;
                let mut records = source.query([&scopes])?;
                while let Some(row) = records.next()? {
                    let id: String = row.get(0)?;
                    let scope: String = row.get(1)?;
                    let document = serde_json::from_str(&row.get::<_, String>(2)?)?;
                    if let Some(bot) = bindings::owner(&src.registrations, &scope, &document) {
                        if owners.get(&id) != Some(&bot) {
                            report.diffs.push(format!("owner/{id}"))
                        }
                    } else {
                        report.diffs.push(format!("unbound/{id}"))
                    }
                }
                let original = pairs::<i64>(
                    old,
                    "SELECT matter_id,number FROM matters WHERE scope IN (SELECT value FROM json_each(?))",
                    &scopes,
                )?;
                for id in original.keys().chain(report.matters.keys()) {
                    if original.get(id) != report.matters.get(id) {
                        report.diffs.push(format!("matter/{id}"))
                    }
                }
                if report.statuses
                    != pairs(
                        old,
                        "SELECT status,count(*) FROM matters WHERE scope IN (SELECT value FROM json_each(?)) GROUP BY status",
                        &scopes,
                    )?
                {
                    report.diffs.push("statuses".into())
                }
                let total: i64 = old.query_row("SELECT count(*) FROM matter_activities JOIN matters USING(matter_id) WHERE scope IN (SELECT value FROM json_each(?))", [&scopes], |r| r.get(0))?;
                expected += total;
                if total != report.activities {
                    report.diffs.push("activities".into())
                }
                for table in [
                    "matters",
                    "matter_runs",
                    "matter_contracts",
                    "matter_reply_repairs",
                ] {
                    if old
                        .prepare("SELECT 1 FROM sqlite_schema WHERE name=?")?
                        .exists([table])?
                    {
                        expected += old.query_row(
                            &format!("SELECT count(*) FROM {table} WHERE scope IN (SELECT value FROM json_each(?))"),
                            [&scopes],
                            |r| r.get::<_, i64>(0),
                        )?;
                    }
                }
                expected += old.query_row("SELECT count(*) FROM matter_outbox JOIN matters USING(matter_id) WHERE scope IN (SELECT value FROM json_each(?))", [&scopes], |r| r.get::<_, i64>(0))?;
            }
            let mut message = tx.prepare("SELECT 1 FROM legacy_map a JOIN timeline_outbox t ON t.deterministic_message_id=a.new_id WHERE
            workspace_id=? AND kind='message' AND old_key=? AND source_digest=? AND disposition='mapped' AND
            t.target_logical_conversation_id=? AND a.new_id=? AND
            json_extract(t.payload_json,'$.message')=json(?) AND
            json_extract(t.payload_json,'$.source')=a.proof_json")?;
            let mut physical = std::collections::BTreeSet::new();
            for (f, e) in src
                .files
                .iter()
                .zip(&entries)
                .filter(|(f, _)| f.scope.workspace_id == w)
            {
                expected += 1;
                let key = json!([f.scope, f.kind, f.legacy_key, f.path]).to_string();
                let state: Option<String> = tx
                    .query_row("SELECT disposition FROM legacy_map WHERE workspace_id=? AND kind='source' AND old_key=? AND source_digest=?", params![w, key, e.digest], |r| r.get(0))
                    .optional()?;
                let path = archive.join(&e.digest);
                if state.is_none()
                    || file_digest(&path).ok().as_ref() != Some(&e.digest)
                    || file_digest(&f.path).ok().as_ref() != Some(&e.digest)
                {
                    report.diffs.push(key);
                    report.missing_references += 1;
                    continue;
                }
                use ArchiveRecordKind::*;
                if (matches!(state.as_deref(), Some("mapped" | "alias"))
                    && physical.insert(&f.physical_id))
                    || (e.authorized
                        && matches!(f.kind, Journal | Queue | ExecutionEvidence | AliasEvidence))
                {
                    use std::io::BufRead;
                    for (index, line) in std::io::BufReader::new(fs::File::open(path)?)
                        .lines()
                        .enumerate()
                    {
                        let line = line?;
                        if matches!(f.kind, Root | H | Sibling) {
                            let v: Value = serde_json::from_str(&line)?;
                            let key = json!([
                                w,
                                f.scope.bot_id,
                                f.conversation,
                                v["id"],
                                v.get("original_ordinal")
                                    .cloned()
                                    .unwrap_or_else(|| json!(f.ordinal_base + index as i64))
                            ])
                            .to_string();
                            let l = src.logical(&f.scope)?.to_owned();
                            let anchor = deterministic_message_id(
                                &w,
                                &f.scope.bot_id,
                                &l,
                                "legacy",
                                &key,
                                "history",
                            );
                            if !message.exists(params![
                                w,
                                key,
                                hash(line.as_bytes()),
                                l,
                                anchor,
                                v.to_string()
                            ])? {
                                report.diffs.push(key);
                                report.missing_references += 1;
                            }
                        }
                        expected += 1
                    }
                }
            }
            if entries.len() != src.files.len() {
                report.diffs.push("catalog".into())
            }
            for r in src
                .registrations
                .iter()
                .filter(|r| r.scope.workspace_id == w)
            {
                let l = r.logical_conversation_id.clone();
                let mut segments = tx.prepare("SELECT segment_no,segment_id,first_seq,last_seq,digest FROM conversation_segments WHERE
            logical_conversation_id=? AND state='sealed'")?;
                let mut rows = segments.query([&l])?;
                while let Some(row) = rows.next()? {
                    let no: i64 = row.get(0)?;
                    let path = self
                        .root
                        .join(hash(l.as_bytes()))
                        .join(format!("{no}.jsonl"));
                    let digest: String = row.get(4)?;
                    let manifest = json!([
                        row.get::<_, String>(1)?,
                        no,
                        row.get::<_, i64>(2)?,
                        row.get::<_, i64>(3)?,
                        fs::metadata(&path).map(|m| m.len()).unwrap_or_default(),
                        digest
                    ])
                    .to_string();
                    if file_digest(&path).ok() != Some(digest)
                        || fs::read_to_string(path.with_extension("manifest")).ok()
                            != Some(manifest)
                    {
                        report.diffs.push(format!("segment/{l}/{no}"));
                        report.missing_references += 1;
                    }
                }
                let mut before = None;
                loop {
                    match self.timeline_page_inner(&w, &l, before, 1024) {
                        Ok(page) => {
                            if !page.has_more {
                                break;
                            }
                            before = page.next_before_seq;
                        }
                        Err(_) => {
                            report.diffs.push(format!("timeline/{l}/{before:?}"));
                            report.missing_references += 1;
                            break;
                        }
                    }
                }
            }
            if !tx.prepare("SELECT 1 FROM data_migration_markers WHERE workspace_id=?")?.exists([&w])?
                || tx.prepare("SELECT 1 FROM data_migration_markers WHERE workspace_id=? AND (snapshot_id!=? OR cursor_json!='\"done\"')")?.exists(params![w, snapshot])?
            {
                report.diffs.push("incomplete snapshot".into())
            }
            report.source_total = expected;
            if expected != report.mapped + report.alias + report.archive + report.unknown {
                report.diffs.push("conservation".into())
            }
            report.business_diff = report.diffs.len();
            reports.push(report);
        }
        Ok(reports)
    }
    pub fn verify_and_mark(
        &mut self,
        src: &SnapshotSource,
        now: i64,
    ) -> Result<Vec<ShadowVerificationReport>> {
        let tx = self.db.unchecked_transaction()?;
        let reports = self.verify_shadow_inner(src)?;
        for report in &reports {
            let w = &report.workspace_id;
            if report.quarantined() {
                tx.execute("INSERT INTO data_migration_markers SELECT ?,10,'missing','unknown','null','','quarantined',1,?
            WHERE NOT EXISTS(SELECT 1 FROM data_migration_markers WHERE workspace_id=?)", params![w, now, w])?;
                tx.execute("UPDATE workspace_writer SET mode='paused',generation=generation+1 WHERE workspace_id=? AND mode='active'", [w])?;
            }
            let state = if report.quarantined() {
                "quarantined"
            } else {
                "verified"
            };
            tx.execute("UPDATE data_migration_markers SET state=?1,updated_at=?2,revision=revision+1 WHERE workspace_id=?3
            AND state!=?1 AND (state!='active' OR ?1='quarantined')", params![state, now, w])?;
        }
        tx.commit()?;
        Ok(reports)
    }
}
