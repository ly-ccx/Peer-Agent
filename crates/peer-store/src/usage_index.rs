//! Rebuildable accounting projection. Only bounded, normalized usage facts and
//! hashed source identities enter SQLite. A scan owns the cursor transaction.
mod facts;
mod source;

use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::Path,
    time::Duration,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const BATCH: u64 = 4 * 1024 * 1024;
const LINE: usize = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Peer,
    Codex,
    #[serde(rename = "claude_code")]
    Claude,
}
impl Source {
    fn name(self) -> &'static str {
        match self {
            Self::Peer => "peer",
            Self::Codex => "codex",
            Self::Claude => "claude_code",
        }
    }
    fn directories(self) -> &'static [&'static str] {
        match self {
            Self::Peer => &["usage"],
            Self::Codex => &[".codex", "sessions"],
            Self::Claude => &[".claude", "projects"],
        }
    }
}
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Coverage {
    pub files: usize,
    pub scanned_bytes: u64,
    pub damaged_lines: u64,
    pub gaps: u64,
    pub partial: bool,
}
pub struct UsageIndex {
    db: Connection,
}
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Filter {
    pub runtime_kind: Option<String>,
    pub bot_id: Option<String>,
    pub matter_id: Option<String>,
    pub workspace_id: Option<String>,
    pub group_id: Option<String>,
    pub account_scope: Option<String>,
    pub account_usage_revision: Option<String>,
    pub from: Option<String>,
    pub until: Option<String>,
    pub offset: u32,
    pub limit: Option<u32>,
}
#[derive(Default, Deserialize, Serialize)]
struct Cursor {
    device: u64,
    inode: u64,
    generation: u64,
    offset: u64,
    skip_to: u64,
    prefix: String,
    boundary: String,
    #[serde(default)]
    codex_totals: Option<[u64; 3]>,
    damaged: u64,
    gaps: u64,
}
fn sample(file: &mut File, end: u64, first: bool) -> Result<String> {
    let length = end.min(128);
    file.seek(SeekFrom::Start(if first { 0 } else { end - length }))?;
    let mut bytes = [0; 128];
    file.read_exact(&mut bytes[..length as usize])?;
    Ok(format!("{:x}", Sha256::digest(&bytes[..length as usize])))
}
impl UsageIndex {
    pub fn open(data_home: &Path) -> Result<Self> {
        let dir = data_home.canonicalize()?.join("usage");
        fs::create_dir_all(&dir)?;
        crate::path_dev_ino(&dir)?;
        let db = Connection::open_with_flags(
            dir.join("runtime-usage.sqlite"),
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.busy_timeout(Duration::from_secs(2))?;
        db.execute_batch("PRAGMA trusted_schema=OFF;
            CREATE TABLE IF NOT EXISTS cursors(stream TEXT PRIMARY KEY,source TEXT NOT NULL,state TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS observations(stream TEXT NOT NULL,source TEXT NOT NULL,event TEXT NOT NULL,fact TEXT NOT NULL,
               PRIMARY KEY(stream,event));
            CREATE INDEX IF NOT EXISTS observations_protocol_key ON observations(source,json_extract(fact,'$.upstreamKey'));")?;
        db.execute_batch(
            "BEGIN IMMEDIATE;
            DELETE FROM observations WHERE source='codex' AND event='cumulative';
            DELETE FROM cursors WHERE source='codex' AND json_type(state,'$.codex_totals') IS NULL;
            COMMIT;",
        )?;
        Ok(Self { db })
    }

    /// Base is the local data home for Peer, or the OS user's home for an
    /// explicitly requested CLI. Subdirectories and log formats are fixed.
    pub fn refresh(&mut self, base: &Path, kind: Source) -> Result<Coverage> {
        let base = base.canonicalize()?;
        let mut root = base.clone();
        let mut relative_root = std::path::PathBuf::new();
        for part in kind.directories() {
            root.push(part);
            relative_root.push(part);
            crate::path_dev_ino(&root)?;
        }
        let files = source::discover(&root, kind)?;
        let mut seen = std::collections::HashSet::new();
        let mut coverage = Coverage::default();
        let mut remaining = 128 * 1024 * 1024;
        for rel in files {
            let stream = format!(
                "{:x}",
                Sha256::digest(root.join(&rel).as_os_str().as_encoded_bytes())
            );
            seen.insert(stream.clone());
            let (mut file, identity) = match source::open(&base, &relative_root.join(&rel)) {
                Ok(v) => v,
                Err(_) => {
                    coverage.gaps += 1;
                    coverage.partial = true;
                    continue;
                }
            };
            coverage.files += 1;
            loop {
                let budget = remaining.min(BATCH);
                if budget == 0 {
                    coverage.partial = true;
                    break;
                }
                let (bytes, done, trailing, damaged, gaps) =
                    self.scan(&mut file, identity, &stream, kind, budget)?;
                remaining -= bytes;
                coverage.scanned_bytes += bytes;
                if done || bytes == 0 {
                    coverage.partial |= trailing || damaged > 0 || gaps > 0;
                    coverage.damaged_lines += damaged;
                    coverage.gaps += gaps;
                    break;
                }
            }
        }
        let mut old = self
            .db
            .prepare("SELECT stream FROM cursors WHERE source=?1")?;
        for stream in old.query_map([kind.name()], |row| row.get::<_, String>(0))? {
            if !seen.contains(&stream?) {
                coverage.gaps += 1;
                coverage.partial = true;
            }
        }
        Ok(coverage)
    }

    fn scan(
        &mut self,
        file: &mut File,
        identity: (u64, u64),
        stream: &str,
        kind: Source,
        budget: u64,
    ) -> Result<(u64, bool, bool, u64, u64)> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let size = file.metadata()?.len();
        let saved: Option<String> = tx
            .query_row("SELECT state FROM cursors WHERE stream=?1", [stream], |r| {
                r.get(0)
            })
            .optional()?;
        let mut c = match saved {
            Some(s) => serde_json::from_str::<Cursor>(&s)?,
            None => Cursor::default(),
        };
        let end = c.offset.max(c.skip_to);
        if !c.prefix.is_empty()
            && (identity != (c.device, c.inode)
                || size < end
                || sample(file, c.offset, true)? != c.prefix
                || sample(file, end, false)? != c.boundary)
        {
            tx.execute("DELETE FROM observations WHERE stream=?1", [stream])?;
            c = Cursor {
                generation: c.generation + 1,
                gaps: c.gaps + 1,
                ..Cursor::default()
            };
        }
        (c.device, c.inode) = identity;
        let start = c.offset.max(c.skip_to);
        file.seek(SeekFrom::Start(start))?;
        let mut position = start;
        let mut line = Vec::new();
        let mut skipping = c.skip_to > c.offset;
        let mut reader =
            BufReader::with_capacity(64 * 1024, (&mut *file).take((size - start).min(budget)));
        let mut upsert = tx.prepare_cached(
            "INSERT INTO observations(stream,source,event,fact) VALUES (?1,?2,?3,?4)
            ON CONFLICT(stream,event) DO UPDATE SET fact=excluded.fact",
        )?;
        loop {
            let buf = reader.fill_buf()?;
            if buf.is_empty() {
                break;
            }
            let nl = buf.iter().position(|b| *b == b'\n');
            let take = nl.unwrap_or(buf.len());
            if !skipping {
                if line.len() + take > LINE {
                    skipping = true;
                    line.clear();
                } else {
                    line.extend_from_slice(&buf[..take]);
                }
            }
            let consumed = take + usize::from(nl.is_some());
            reader.consume(consumed);
            position += consumed as u64;
            if nl.is_none() {
                continue;
            }
            if skipping {
                c.damaged += 1;
            } else if !line.is_empty() {
                match serde_json::from_slice(&line)
                    .map_err(|_| ())
                    .and_then(|v| facts::project(kind, &v))
                {
                    Ok(Some(mut f)) => {
                        let key = if kind == Source::Codex {
                            let totals = [f.input_tokens, f.cache_read_tokens, f.output_tokens];
                            match c.codex_totals.replace(totals) {
                                Some(previous)
                                    if previous.iter().zip(totals).all(|(a, b)| *a <= b) =>
                                {
                                    f.input_tokens -= previous[0];
                                    f.cache_read_tokens -= previous[1];
                                    f.output_tokens -= previous[2];
                                    (previous != totals)
                                        .then(|| format!("{}:{position}", c.generation))
                                }
                                _ => {
                                    c.gaps += 1;
                                    None
                                }
                            }
                        } else {
                            Some(serde_json::to_string(&(&f.conversation_id, &f.event_id))?)
                        };
                        if let Some(key) = key {
                            upsert.execute(params![
                                stream,
                                kind.name(),
                                key,
                                serde_json::to_string(&f)?
                            ])?;
                        }
                    }
                    Ok(None) => (),
                    Err(()) => c.damaged += 1,
                }
            }
            c.offset = position;
            c.skip_to = 0;
            skipping = false;
            line.clear();
        }
        drop(upsert);
        if skipping {
            c.skip_to = position;
        }
        c.prefix = sample(file, c.offset, true)?;
        c.boundary = sample(file, c.offset.max(c.skip_to), false)?;
        let state = serde_json::to_string(&c)?;
        tx.execute("INSERT INTO cursors(stream,source,state) VALUES(?1,?2,?3) ON CONFLICT(stream) DO UPDATE SET state=excluded.state",
            params![stream,kind.name(),state])?;
        tx.commit()?;
        Ok((
            position - start,
            position == size,
            c.offset < size,
            c.damaged,
            c.gaps,
        ))
    }

    pub fn page(&self, kind: Source, q: &Filter) -> Result<serde_json::Value> {
        let limit = q.limit.unwrap_or(100);
        if !(1..=500).contains(&limit) {
            return Err("invalid usage page".into());
        }
        const MATCHED:&str = "WITH ranked AS (
            SELECT stream,event,fact,row_number() OVER (
              PARTITION BY coalesce(json_extract(fact,'$.upstreamKey'),stream||':'||event)
              ORDER BY fact->>'at' DESC,stream,event) AS ordinal
            FROM observations observed WHERE source=?1
            AND (source='peer' OR json_extract(fact,'$.upstreamKey') IS NULL OR NOT EXISTS (
              SELECT 1 FROM observations native WHERE native.source='peer' AND
              json_extract(native.fact,'$.upstreamKey')=json_extract(observed.fact,'$.upstreamKey')))),
            matched AS (SELECT * FROM ranked WHERE ordinal=1
            AND (?2 IS NULL OR fact->>'runtimeKind'=?2) AND (?3 IS NULL OR fact->>'botId'=?3)
            AND (?4 IS NULL OR fact->>'matterId'=?4) AND (?5 IS NULL OR fact->>'workspaceId'=?5)
            AND (?6 IS NULL OR fact->>'groupId'=?6) AND (?7 IS NULL OR fact->>'accountScope'=?7)
            AND (?8 IS NULL OR fact->>'accountUsageRevision'=?8) AND (?9 IS NULL OR fact->>'at'>=?9)
            AND (?10 IS NULL OR fact->>'at'<?10))";
        let date = |input: &Option<String>| -> Result<Option<String>> {
            input
                .as_ref()
                .map(|s| {
                    Ok(chrono::DateTime::parse_from_rfc3339(s)?
                        .to_utc()
                        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
                })
                .transpose()
        };
        let from = date(&q.from)?;
        let until = date(&q.until)?;
        let tx = self.db.unchecked_transaction()?;
        let filters = params![
            kind.name(),
            q.runtime_kind,
            q.bot_id,
            q.matter_id,
            q.workspace_id,
            q.group_id,
            q.account_scope,
            q.account_usage_revision,
            from,
            until
        ];
        let totals: String=tx.query_row(&format!("{MATCHED} SELECT json_object(
            'observations',count(*),'turns',sum(fact->>'turns'),'providerRequestCount',sum(fact->>'providerRequestCount'),
            'unknownRequestCounts',count(*)-count(fact->>'providerRequestCount'),'detailCount',sum(fact->>'detailCount'),
            'missingPrices',sum(fact->>'missingPrices'),'inputTokens',sum(fact->>'inputTokens'),
            'outputTokens',sum(fact->>'outputTokens'),'cacheReadTokens',sum(fact->>'cacheReadTokens'),
            'cacheWriteTokens',sum(fact->>'cacheWriteTokens'),'from',min(fact->>'at'),'until',max(fact->>'at')
            ) FROM matched"),filters,|row|row.get(0))?;
        let mut stmt=tx.prepare(&format!("{MATCHED} SELECT fact FROM matched ORDER BY fact->>'at' DESC,stream,event LIMIT ?11 OFFSET ?12"))?;
        let mut result = Vec::new();
        for row in stmt.query_map(
            params![
                kind.name(),
                q.runtime_kind,
                q.bot_id,
                q.matter_id,
                q.workspace_id,
                q.group_id,
                q.account_scope,
                q.account_usage_revision,
                from,
                until,
                limit + 1,
                q.offset
            ],
            |row| row.get::<_, String>(0),
        )? {
            result.push(serde_json::from_str::<serde_json::Value>(&row?)?);
        }
        drop(stmt);
        tx.commit()?;
        let totals: serde_json::Value = serde_json::from_str(&totals)?;
        let more = result.len() > limit as usize;
        result.truncate(limit as usize);
        Ok(
            serde_json::json!({"rows":result,"totals":totals,"nextOffset":more.then_some(u64::from(q.offset)+u64::from(limit))}),
        )
    }
}

pub fn resolve_window(
    q: &mut Filter,
    window: Option<&str>,
    zone: Option<&str>,
) -> std::result::Result<(), &'static str> {
    use chrono::{Datelike, Duration, TimeZone, Utc};
    let zone = zone
        .unwrap_or("UTC")
        .parse::<chrono_tz::Tz>()
        .map_err(|_| "invalid_usage_timezone")?;
    if let Some(window) = window {
        if q.from.is_some() || q.until.is_some() {
            return Err("invalid_usage_period");
        }
        let end = Utc::now();
        let local = end.with_timezone(&zone);
        let start = match window {
            "5h" => end - Duration::hours(5),
            "daily" | "weekly" | "monthly" => {
                let day = local.date_naive();
                let day = match window {
                    "weekly" => {
                        day - Duration::days(i64::from(local.weekday().num_days_from_monday()))
                    }
                    "monthly" => day.with_day(1).ok_or("invalid_usage_period")?,
                    _ => day,
                };
                let midnight = day.and_hms_opt(0, 0, 0).ok_or("invalid_usage_period")?;
                (0..=1440)
                    .find_map(|m| {
                        zone.from_local_datetime(&(midnight + Duration::minutes(m)))
                            .earliest()
                    })
                    .ok_or("invalid_usage_period")?
                    .to_utc()
            }
            _ => return Err("invalid_usage_period"),
        };
        q.from = Some(start.to_rfc3339());
        q.until = Some(end.to_rfc3339());
    }
    let parse = |s: &Option<String>| {
        s.as_ref()
            .map(|v| chrono::DateTime::parse_from_rfc3339(v))
            .transpose()
            .map_err(|_| "invalid_usage_period")
    };
    if matches!((parse(&q.from)?,parse(&q.until)?),(Some(f),Some(t)) if f>=t) {
        return Err("invalid_usage_period");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    fn msg(id: &str) -> String {
        format!(
            "{}\n",
            json!({"type":"assistant","timestamp":"2026-12-05T01:00:00Z","sessionId":"s",
            "message":{"id":id,"usage":{"input_tokens":3,"output_tokens":2},"content":"private fixture text"}})
        )
    }
    fn fixture(root: &Path) -> std::path::PathBuf {
        let dir = root.join(".claude/projects/test");
        fs::create_dir_all(&dir).unwrap();
        dir.join("01234567-89ab-4cde-a123-456789abcdef.jsonl")
    }
    #[test]
    fn resumes_only_after_newline_rebuilds_and_reports_rotation() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let path = fixture(root);
        let a = msg("a");
        let b = msg("b");
        fs::write(&path, format!("{a}bad\n{}", &b[..20])).unwrap();
        let mut index = UsageIndex::open(root).unwrap();
        let first = index.refresh(root, Source::Claude).unwrap();
        assert_eq!(first.damaged_lines, 1);
        assert!(first.partial);
        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        writeln!(file, "{}", b[20..].trim_end()).unwrap();
        file.write_all(b.as_bytes()).unwrap();
        index.refresh(root, Source::Claude).unwrap();
        let q = Filter::default();
        let page = index.page(Source::Claude, &q).unwrap();
        assert_eq!(page["rows"].as_array().unwrap().len(), 2);
        assert!(!page.to_string().contains("private fixture"));
        drop(index);
        fs::remove_file(root.join("usage/runtime-usage.sqlite")).unwrap();
        let mut index = UsageIndex::open(root).unwrap();
        index.refresh(root, Source::Claude).unwrap();
        assert_eq!(index.page(Source::Claude, &q).unwrap(), page);
        fs::write(&path, msg("c")).unwrap();
        assert_eq!(index.refresh(root, Source::Claude).unwrap().gaps, 1);
        assert_eq!(
            index.page(Source::Claude, &q).unwrap()["rows"][0]["eventId"],
            "c"
        );
    }
    #[cfg(unix)]
    #[test]
    fn rejects_link_and_special_targets() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let path = fixture(root);
        let target = root.join("credentials.json");
        fs::write(&target, msg("private")).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        let mut index = UsageIndex::open(root).unwrap();
        assert_eq!(index.refresh(root, Source::Claude).unwrap().files, 0);
        assert_eq!(
            index.page(Source::Claude, &Filter::default()).unwrap()["rows"],
            json!([])
        );
    }
    #[test]
    fn codex_counts_confirmed_deltas_after_restart_and_resets() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(".codex/sessions/2026/12/05");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rollout-session.jsonl");
        let sample = |input: u64| {
            serde_json::json!({"timestamp":"2026-12-05T01:00:00Z","type":"event_msg",
            "payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":input,"output_tokens":1}}}})
        };
        fs::write(&path, format!("{}\n{}\n", sample(20), sample(25))).unwrap();
        UsageIndex::open(root.path())
            .unwrap()
            .refresh(root.path(), Source::Codex)
            .unwrap();
        let mut log = fs::OpenOptions::new().append(true).open(path).unwrap();
        writeln!(log, "{}\n{}\n{}", sample(25), sample(2), sample(6)).unwrap();
        let mut index = UsageIndex::open(root.path()).unwrap();
        let coverage = index.refresh(root.path(), Source::Codex).unwrap();
        assert_eq!(coverage.gaps, 2);
        let page = index.page(Source::Codex, &Filter::default()).unwrap();
        assert_eq!(page["totals"]["inputTokens"], 9);
        assert_eq!(page["totals"]["observations"], 2);
        assert!(page["totals"]["providerRequestCount"].is_null());
    }
    #[test]
    fn counts_matched_protocol_requests_once_across_logs_and_ledger() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = fixture(root);
        fs::write(&path, format!("{}{}", msg("verified"), msg("unattributed"))).unwrap();
        let mut index = UsageIndex::open(root).unwrap();
        let fact = json!({"schemaVersion":2,"runtimeKind":"claude_code","source":"runtime_protocol",
            "runId":"run","attemptId":"attempt","botId":"bot","runtimeInstanceId":"local:claude",
            "upstreamEventId":"verified","upstreamSessionId":"s","id":"peer-billing","conversationId":"peer-chat",
            "at":"2026-12-05T01:00:00Z","usageScope":"runtime_turn","providerRequestCount":1,"inputTokens":3,"outputTokens":2});
        fs::write(root.join("usage/requests.jsonl"), format!("{fact}\n")).unwrap();
        index.refresh(root, Source::Peer).unwrap();
        index.refresh(root, Source::Claude).unwrap();
        let q = Filter::default();
        let local = index.page(Source::Claude, &q).unwrap();
        assert_eq!(local["rows"][0]["eventId"], "unattributed");
        assert_eq!(local["totals"]["providerRequestCount"], 1);
        assert_eq!(index.page(Source::Peer, &q).unwrap()["totals"]["turns"], 1);
        assert!(local["rows"][0]["botId"].is_null());
    }
    #[test]
    #[ignore = "100 MiB offline incremental scan benchmark"]
    fn incremental_p95_and_rebuild() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let path = fixture(root);
        let mut file = fs::File::create(&path).unwrap();
        let padding = format!("{{\"type\":\"user\",\"body\":\"{}\"}}\n", "x".repeat(1000));
        let line = padding.repeat(1024);
        while file.metadata().unwrap().len() < 100 * 1024 * 1024 {
            file.write_all(line.as_bytes()).unwrap();
        }
        file.write_all(msg("baseline").as_bytes()).unwrap();
        file.flush().unwrap();
        let mut index = UsageIndex::open(root).unwrap();
        let t = std::time::Instant::now();
        let first = index.refresh(root, Source::Claude).unwrap();
        let cold = t.elapsed();
        let mut ms = Vec::new();
        for i in 0..30 {
            let row = msg(&format!("increment-{i}"));
            file.write_all(row.as_bytes()).unwrap();
            file.flush().unwrap();
            let t = std::time::Instant::now();
            let result = index.refresh(root, Source::Claude).unwrap();
            ms.push(t.elapsed().as_micros());
            assert_eq!(result.scanned_bytes, row.len() as u64);
        }
        let q = Filter::default();
        let page = index.page(Source::Claude, &q).unwrap();
        let rows = page["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 31);
        assert_eq!(
            rows.iter()
                .map(|v| v["inputTokens"].as_u64().unwrap())
                .sum::<u64>(),
            93
        );
        drop(index);
        fs::remove_file(root.join("usage/runtime-usage.sqlite")).unwrap();
        let mut index = UsageIndex::open(root).unwrap();
        index.refresh(root, Source::Claude).unwrap();
        assert_eq!(index.page(Source::Claude, &q).unwrap(), page);
        ms.sort_unstable();
        println!(
            "bytes={} cold_ms={} increments=30 p95_us={} rebuilt_rows=31",
            first.scanned_bytes,
            cold.as_millis(),
            ms[28]
        );
        assert!(ms[28] <= 150_000);
    }
}
