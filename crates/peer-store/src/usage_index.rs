//! Rebuildable accounting projection. Only bounded, normalized usage facts and
//! hashed source identities enter SQLite. A scan owns the cursor transaction.
mod activity;
mod facts;
mod page_cache;
pub use activity::{Activity, ActivityInterval};
mod source;

use chrono::{DateTime, Datelike, NaiveDate, TimeDelta, TimeZone, Utc};
use chrono_tz::Tz;
use peer_protocol::model_pricing::{CostBasis, catalog_digest, catalog_version};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs::{self, File},
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::Path,
    time::Duration,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const BATCH: u64 = 4 * 1024 * 1024;
const LINE: usize = 256 * 1024;
const PROJECTION_VERSION: u32 = 5;
/// Monthly appends and late settlements must invalidate cached daily queries.
pub fn ledger_version(home: &Path) -> Vec<(String, String)> {
    let mut files = Vec::new();
    if let Ok(entries) = std::fs::read_dir(home.join("usage")) {
        for e in entries.flatten() {
            if let Ok(name) = e.file_name().into_string()
                && crate::usage_ledger::monthly::shard(&name)
                && let Ok(m) = e.path().symlink_metadata()
                && m.is_file()
            {
                files.push((name, crate::file_stat_token(&m)));
            }
        }
    }
    files.sort_unstable();
    files
}
const SCAN_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Peer,
    Codex,
    #[serde(rename = "claude_code")]
    Claude,
    #[serde(rename = "antigravity")]
    Antigravity,
}
impl Source {
    fn name(self) -> &'static str {
        match self {
            Self::Peer => "peer",
            Self::Codex => "codex",
            Self::Claude => "claude_code",
            Self::Antigravity => "antigravity",
        }
    }
    fn directories(self) -> &'static [&'static str] {
        match self {
            Self::Peer => &["usage"],
            Self::Codex => &[".codex", "sessions"],
            Self::Claude => &[".claude", "projects"],
            Self::Antigravity => &[".gemini", "antigravity-cli", "brain"],
        }
    }
}
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Coverage {
    pub files: usize,
    pub scanned_bytes: u64,
    pub damaged_lines: u64,
    pub oversized_non_usage_lines: u64,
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
    codex_totals: Option<[u64; 4]>,
    #[serde(default)]
    codex_model: Option<String>,
    #[serde(default)]
    codex_session: Option<String>,
    damaged: u64,
    #[serde(default)]
    oversized_non_usage_lines: u64,
    #[serde(default)]
    skipping_non_usage: bool,
    gaps: u64,
}
#[cfg(test)]
const ORIGINAL: &str = "WITH turns AS (
            SELECT *, row_number() OVER (
                PARTITION BY CASE WHEN source='peer' THEN event ELSE stream||':'||event END
                ORDER BY stream) AS turn_rank FROM observations WHERE source=?1),
            ranked AS (
            SELECT stream,event,fact,row_number() OVER (
              PARTITION BY coalesce(json_extract(fact,'$.upstreamKey'),stream||':'||event)
              ORDER BY fact->>'at' DESC,stream,event) AS ordinal
            FROM turns observed WHERE turn_rank=1
            AND (source='peer' OR json_extract(fact,'$.upstreamKey') IS NULL OR NOT EXISTS (
              SELECT 1 FROM observations native WHERE native.source='peer' AND
              json_extract(native.fact,'$.upstreamKey')=json_extract(observed.fact,'$.upstreamKey')))),
            matched AS (SELECT * FROM ranked WHERE ordinal=1
            AND (?2 IS NULL OR coalesce(fact->>'runtimeKind', 'peer')=?2 OR fact->>'runtimeChannel'=?2) AND (?3 IS NULL OR fact->>'botId'=?3)
            AND (?4 IS NULL OR fact->>'matterId'=?4) AND (?5 IS NULL OR fact->>'workspaceId'=?5)
            AND (?6 IS NULL OR fact->>'groupId'=?6) AND (?7 IS NULL OR fact->>'accountScope'=?7)
            AND (?8 IS NULL OR fact->>'accountUsageRevision'=?8) AND (?9 IS NULL OR fact->>'at'>=?9)
            AND (?10 IS NULL OR fact->>'at'<?10))";
const COST_ROWS: &str = "SELECT cost.value->>'basis', cost.value->>'currency',
    CAST(cost.value->>'amount' AS REAL) FROM matched, json_each(matched.fact, '$.costs') AS cost";
// Each stream is unique on (stream,event). Peer events additionally choose
// their first shard, BEFORE upstream deduplication and all user filters.
// Normalized upstream keys are JSON arrays, disjoint from hash:event keys.
const MATCHED: &str = "WITH turns AS NOT MATERIALIZED (
    SELECT stream,event,fact,source FROM observations o
    WHERE source=?1 AND (?1!='peer' OR NOT EXISTS(
        SELECT 1 FROM observations early WHERE early.source='peer'
        AND early.event=o.event AND early.stream<o.stream
    ))),
    matched AS (SELECT stream,event,fact FROM turns observed WHERE
    (json_extract(fact,'$.upstreamKey') IS NULL OR (
      (source='peer' OR NOT EXISTS(
        SELECT 1 FROM observations native WHERE native.source='peer'
        AND json_extract(native.fact,'$.upstreamKey')=json_extract(observed.fact,'$.upstreamKey')))
      AND NOT EXISTS(
        SELECT 1 FROM turns rival
        WHERE json_extract(rival.fact,'$.upstreamKey')=json_extract(observed.fact,'$.upstreamKey')
          AND (rival.fact->>'at' > observed.fact->>'at' OR
            (rival.fact->>'at'=observed.fact->>'at' AND (rival.stream,rival.event)<(observed.stream,observed.event)))
      )))
            AND (?2 IS NULL OR coalesce(fact->>'runtimeKind', 'peer')=?2 OR fact->>'runtimeChannel'=?2) AND (?3 IS NULL OR fact->>'botId'=?3)
            AND (?4 IS NULL OR fact->>'matterId'=?4) AND (?5 IS NULL OR fact->>'workspaceId'=?5)
            AND (?6 IS NULL OR fact->>'groupId'=?6) AND (?7 IS NULL OR fact->>'accountScope'=?7)
            AND (?8 IS NULL OR fact->>'accountUsageRevision'=?8) AND (?9 IS NULL OR fact->>'at'>=?9)
            AND (?10 IS NULL OR fact->>'at'<?10))";

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CostTotals {
    pub cost_by_currency: BTreeMap<String, f64>,
    pub api_actual_by_currency: BTreeMap<String, f64>,
    pub subscription_equivalent_by_currency: BTreeMap<String, f64>,
}

impl CostTotals {
    fn record(&mut self, basis: CostBasis, currency: &str, amount: f64) {
        *self
            .cost_by_currency
            .entry(currency.to_owned())
            .or_default() += amount;
        let selected = match basis {
            CostBasis::ApiActual => &mut self.api_actual_by_currency,
            CostBasis::SubscriptionEquivalent => &mut self.subscription_equivalent_by_currency,
        };
        *selected.entry(currency.to_owned()).or_default() += amount;
    }

    fn merge(&mut self, other: &Self) {
        for (basis, totals) in [
            (CostBasis::ApiActual, &other.api_actual_by_currency),
            (
                CostBasis::SubscriptionEquivalent,
                &other.subscription_equivalent_by_currency,
            ),
        ] {
            for (currency, amount) in totals {
                self.record(basis, currency, *amount);
            }
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyBucket {
    pub date: String,
    pub total_tokens: u64,
    pub estimated_cost_usd: Option<f64>,
    #[serde(flatten)]
    pub costs: CostTotals,
    pub missing_prices: u64,
    pub sessions: usize,
    pub observations: u64,
    pub by_source: BTreeMap<Source, DailySourceBucket>,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DailySourceBucket {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub total_tokens: u64,
    pub estimated_cost_usd: Option<f64>,
    #[serde(flatten)]
    pub costs: CostTotals,
    pub missing_prices: u64,
    pub sessions: usize,
    pub observations: u64,
}

#[derive(Default)]
struct DailySourceActivity {
    bucket: DailySourceBucket,
    sessions: HashSet<String>,
}

impl DailySourceActivity {
    fn record(&mut self, stream: String, fact: facts::Fact) {
        let bucket = &mut self.bucket;
        bucket.observations += 1;
        bucket.input_tokens += fact.input_tokens;
        bucket.output_tokens += fact.output_tokens;
        bucket.cache_read_tokens += fact.cache_read_tokens;
        bucket.cache_write_tokens += fact.cache_write_tokens;
        bucket.total_tokens += fact.unsplit_tokens
            + fact.input_tokens
            + fact.output_tokens
            + fact.cache_read_tokens
            + fact.cache_write_tokens;
        for cost in &fact.costs {
            bucket
                .costs
                .record(cost.basis, &cost.currency, cost.amount.as_f64());
        }
        bucket.estimated_cost_usd = bucket.costs.api_actual_by_currency.get("USD").copied();
        bucket.missing_prices += fact.missing_prices.unwrap_or_default();
        self.sessions.insert(fact.conversation_id.unwrap_or(stream));
        bucket.sessions = self.sessions.len();
    }
}

fn parse_date(input: &Option<String>) -> Result<Option<DateTime<Utc>>> {
    input
        .as_deref()
        .map(|value| {
            DateTime::parse_from_rfc3339(value)
                .map(|date| date.to_utc())
                .map_err(Into::into)
        })
        .transpose()
}

fn format_date(date: DateTime<Utc>) -> String {
    date.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn local_day_start(zone: Tz, date: NaiveDate) -> Option<DateTime<Utc>> {
    let midnight = date.and_hms_opt(0, 0, 0)?;
    (0..=1440).find_map(|minute| {
        zone.from_local_datetime(&(midnight + TimeDelta::minutes(minute)))
            .earliest()
            .map(|start| start.to_utc())
    })
}

fn sample(file: &mut File, end: u64, first: bool) -> Result<String> {
    let length = end.min(128);
    file.seek(SeekFrom::Start(if first { 0 } else { end - length }))?;
    let mut bytes = [0; 128];
    file.read_exact(&mut bytes[..length as usize])?;
    Ok(format!("{:x}", Sha256::digest(&bytes[..length as usize])))
}
/// Keep cross-runtime pricing independent of the ledger transaction. Query
/// callers also refresh on demand, including first discovery of a new root.
pub(crate) fn refresh_published(home: &Path) {
    if UsageIndex::open(home)
        .and_then(|mut index| index.refresh(home, Source::Peer))
        .is_err()
    {
        crate::stderr_diagnostic(format_args!("usage-index peer refresh pending"));
    }
}
impl UsageIndex {
    pub fn open(data_home: &Path) -> Result<Self> {
        let dir = data_home.canonicalize()?.join("usage");
        fs::create_dir_all(&dir)?;
        crate::path_dev_ino(&dir)?;
        let mut db = Connection::open_with_flags(
            dir.join("runtime-usage.sqlite"),
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.busy_timeout(Duration::from_secs(2))?;
        db.execute_batch("PRAGMA trusted_schema=OFF;")?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS usage_projection(id INTEGER PRIMARY KEY CHECK(id=1), version TEXT NOT NULL);")?;
        let version = format!(
            "{PROJECTION_VERSION}:{}:{}",
            catalog_version(),
            catalog_digest()
        );
        let current: Option<String> = tx
            .query_row(
                "SELECT version FROM usage_projection WHERE id=1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let valid_shape = tx
            .prepare(
                "SELECT o.stream, o.source, o.event, o.fact, c.stream, c.source, c.state
             FROM observations o CROSS JOIN cursors c LIMIT 0",
            )
            .is_ok();
        if current.as_deref() != Some(&version) || !valid_shape {
            tx.execute_batch("DROP TABLE IF EXISTS observations;
                DROP TABLE IF EXISTS cursors;
                CREATE TABLE cursors(stream TEXT PRIMARY KEY,source TEXT NOT NULL,state TEXT NOT NULL);
                CREATE TABLE observations(stream TEXT NOT NULL,source TEXT NOT NULL,event TEXT NOT NULL,fact TEXT NOT NULL,
                   PRIMARY KEY(stream,event));
                CREATE INDEX observations_protocol_key ON observations(source,json_extract(fact,'$.upstreamKey'));")?;
            tx.execute(
                "INSERT INTO usage_projection(id,version) VALUES(1,?1)
                ON CONFLICT(id) DO UPDATE SET version=excluded.version",
                [version],
            )?;
        }
        page_cache::install(&tx)?;
        tx.commit()?;
        Ok(Self { db })
    }

    /// Base is the local data home for Peer, or the OS user's home for an
    /// explicitly requested CLI. Subdirectories and log formats are fixed.
    pub fn refresh(&mut self, base: &Path, kind: Source) -> Result<Coverage> {
        self.refresh_for_query(base, kind, &Filter::default())
    }

    pub fn refresh_for_query(
        &mut self,
        base: &Path,
        kind: Source,
        query: &Filter,
    ) -> Result<Coverage> {
        let cutoff = if kind == Source::Peer {
            None
        } else {
            parse_date(&query.from)?
                .and_then(|from| from.checked_sub_signed(TimeDelta::days(1)))
                .map(std::time::SystemTime::from)
        };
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
        let mut remaining = SCAN_BYTES;
        for (rel, modified) in files {
            let stream = format!(
                "{:x}",
                Sha256::digest(root.join(&rel).as_os_str().as_encoded_bytes())
            );
            seen.insert(stream.clone());
            // Track the entire inventory separately from the selected scan
            // window. Old files remain available to later, wider queries.
            if matches!((cutoff, modified), (Some(cutoff), Some(modified)) if modified < cutoff) {
                continue;
            }
            if remaining == 0 {
                coverage.partial = true;
                continue;
            }
            let (mut file, identity) = match source::open(&base, &relative_root.join(&rel)) {
                Ok(v) => v,
                Err(_) => {
                    coverage.gaps += 1;
                    coverage.partial = true;
                    continue;
                }
            };
            let conversation_hint = (kind == Source::Antigravity)
                .then(|| {
                    rel.components()
                        .next()
                        .and_then(|part| part.as_os_str().to_str())
                        .map(str::to_owned)
                })
                .flatten();
            coverage.files += 1;
            loop {
                let budget = remaining.min(BATCH);
                if budget == 0 {
                    coverage.partial = true;
                    break;
                }
                let (bytes, done, trailing, damaged, skipped, gaps) = self.scan(
                    &mut file,
                    identity,
                    &stream,
                    kind,
                    conversation_hint.as_deref(),
                    budget,
                )?;
                remaining -= bytes;
                coverage.scanned_bytes += bytes;
                if done || bytes == 0 {
                    coverage.partial |= trailing || damaged > 0 || gaps > 0;
                    coverage.damaged_lines += damaged;
                    coverage.oversized_non_usage_lines += skipped;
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
        conversation_hint: Option<&str>,
        budget: u64,
    ) -> Result<(u64, bool, bool, u64, u64, u64)> {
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
                    let prefix_tail = LINE - line.len();
                    line.extend_from_slice(&buf[..prefix_tail]);
                    c.skipping_non_usage = match kind {
                        Source::Codex => facts::codex_non_usage_prefix(&line),
                        Source::Antigravity => facts::antigravity_non_usage_prefix(&line),
                        Source::Peer | Source::Claude => false,
                    };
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
                if c.skipping_non_usage {
                    c.oversized_non_usage_lines += 1;
                } else {
                    c.damaged += 1;
                }
            } else if !line.is_empty() {
                match serde_json::from_slice(&line).map_err(|_| ()).and_then(|v| {
                    if kind == Source::Codex {
                        facts::codex_context(&v, &mut c.codex_model, &mut c.codex_session);
                    }
                    facts::project(kind, &v, conversation_hint)
                }) {
                    Ok(Some(mut f)) => {
                        let key = if kind == Source::Codex {
                            let totals = [
                                f.input_tokens,
                                f.cache_read_tokens,
                                f.output_tokens,
                                f.cache_write_tokens,
                            ];
                            match c.codex_totals.replace(totals) {
                                Some(previous)
                                    if previous.iter().zip(totals).all(|(a, b)| *a <= b) =>
                                {
                                    f.input_tokens -= previous[0];
                                    f.cache_read_tokens -= previous[1];
                                    f.output_tokens -= previous[2];
                                    f.cache_write_tokens -= previous[3];
                                    f.model.clone_from(&c.codex_model);
                                    f.conversation_id.clone_from(&c.codex_session);
                                    if let (Some(session), Some(event)) =
                                        (&f.conversation_id, &f.event_id)
                                    {
                                        f.upstream_key = Some(
                                            serde_json::json!(["local:codex", session, event])
                                                .to_string(),
                                        );
                                    }
                                    if previous == totals {
                                        None
                                    } else {
                                        f.price_subscription(kind, Default::default());
                                        Some(format!("{}:{position}", c.generation))
                                    }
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
            c.skipping_non_usage = false;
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
            c.oversized_non_usage_lines,
            c.gaps,
        ))
    }

    pub fn page(&self, kind: Source, q: &Filter) -> Result<serde_json::Value> {
        let limit = q.limit.unwrap_or(100);
        if !(1..=500).contains(&limit) {
            return Err("invalid usage page".into());
        }
        let from = parse_date(&q.from)?.map(format_date);
        let until = parse_date(&q.until)?.map(format_date);
        let tx = self.db.unchecked_transaction()?;
        let (aggregate_key, page_key) = page_cache::keys(&tx, kind, q, &from, &until)?;
        if let Some(page) = page_cache::get(page_key) {
            return Ok(page);
        }
        let totals = if let Some(hit) = page_cache::get(aggregate_key) {
            hit
        } else {
            let filters = params![
                kind.name(),
                q.runtime_kind
                    .as_deref()
                    .map(crate::usage_queries::canonical_runtime),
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
            let mut costs = CostTotals::default();
            // Avoid SQLite's GROUP BY sorter and its temporary files. Keep one
            // compensated sum per original currency/basis, as in SQLite sum(REAL).
            let mut statement = tx.prepare(&format!("{MATCHED} {COST_ROWS}"))?;
            let mut rows = statement.query(filters)?;
            let mut sums = BTreeMap::<(String, String), (f64, f64)>::new();
            while let Some(row) = rows.next()? {
                let value: f64 = row.get(2)?;
                let (sum, correction) = sums.entry((row.get(0)?, row.get(1)?)).or_default();
                let next = *sum + value;
                *correction += if sum.abs() > value.abs() {
                    (*sum - next) + value
                } else {
                    (value - next) + *sum
                };
                *sum = next;
            }
            for ((basis, currency), (sum, correction)) in sums {
                let basis = match basis.as_str() {
                    "api_actual" => CostBasis::ApiActual,
                    "subscription_equivalent" => CostBasis::SubscriptionEquivalent,
                    _ => continue,
                };
                costs.record(basis, &currency, sum + correction);
            }
            drop(rows);
            drop(statement);
            let mut totals: serde_json::Map<String, serde_json::Value> =
                serde_json::from_str(&totals)?;
            let cost_fields: serde_json::Map<String, serde_json::Value> =
                serde_json::from_value(serde_json::to_value(costs)?)?;
            totals.extend(cost_fields);
            let totals = serde_json::Value::Object(totals);
            page_cache::put(aggregate_key, &totals);
            totals
        };
        let mut stmt=tx.prepare(&format!("{MATCHED} SELECT fact FROM matched ORDER BY fact->>'at' DESC,stream,event LIMIT ?11 OFFSET ?12"))?;
        let mut result = Vec::new();
        for row in stmt.query_map(
            params![
                kind.name(),
                q.runtime_kind
                    .as_deref()
                    .map(crate::usage_queries::canonical_runtime),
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
        let more = result.len() > limit as usize;
        result.truncate(limit as usize);
        let page = serde_json::json!({"rows":result,"totals":totals,"nextOffset":more.then_some(u64::from(q.offset)+u64::from(limit))});
        page_cache::put(page_key, &page);
        Ok(page)
    }
    /// Project the latest contiguous local days in the query, independently of
    /// its detail-page size and offset. Read all selected sources on one SQLite
    /// snapshot so a concurrent refresh cannot change L1/L2 dedup mid-query.
    pub fn daily(&self, sources: &[Source], q: &Filter, zone: &str) -> Result<Vec<DailyBucket>> {
        let zone: Tz = zone.parse()?;
        let explicit_from = parse_date(&q.from)?;
        let explicit_until = parse_date(&q.until)?;
        let until = explicit_until.unwrap_or_else(Utc::now);
        let last_instant = until - TimeDelta::nanoseconds(1);
        let last_day = last_instant.with_timezone(&zone).date_naive();
        let bounded = explicit_from.is_some() && explicit_until.is_some();
        let horizon = if bounded { 90 } else { 30 };
        let first_day = last_day - TimeDelta::days(horizon - 1);
        let horizon_start = local_day_start(zone, first_day).ok_or("invalid_usage_period")?;
        if bounded
            && let Some(from) = explicit_from
            && (from >= until || until - from > TimeDelta::days(366))
        {
            return Err("invalid_usage_period".into());
        }
        let from = explicit_from.map_or(horizon_start, |date| date.max(horizon_start));
        if from >= until {
            return Ok(Vec::new());
        }
        let first_day = from.with_timezone(&zone).date_naive();
        let mut days: BTreeMap<_, BTreeMap<_, DailySourceActivity>> = first_day
            .iter_days()
            .take_while(|day| *day <= last_day)
            .map(|day| (day, BTreeMap::new()))
            .collect();
        let transaction = self.db.unchecked_transaction()?;
        let mut statement =
            transaction.prepare(&format!("{MATCHED} SELECT stream,fact FROM matched"))?;
        let from = format_date(from);
        let until = format_date(until);
        for source in sources.iter().copied().collect::<BTreeSet<_>>() {
            let mut rows = statement.query(params![
                source.name(),
                q.runtime_kind
                    .as_deref()
                    .map(crate::usage_queries::canonical_runtime),
                q.bot_id,
                q.matter_id,
                q.workspace_id,
                q.group_id,
                q.account_scope,
                q.account_usage_revision,
                from,
                until
            ])?;
            while let Some(row) = rows.next()? {
                let fact: facts::Fact = serde_json::from_str(&row.get::<_, String>(1)?)?;
                let day = DateTime::parse_from_rfc3339(&fact.at)?
                    .with_timezone(&zone)
                    .date_naive();
                if let Some(activity) = days.get_mut(&day) {
                    activity
                        .entry(source)
                        .or_default()
                        .record(row.get(0)?, fact);
                }
            }
        }
        drop(statement);
        transaction.commit()?;
        Ok(days
            .into_iter()
            .map(|(date, activity)| {
                let by_source: BTreeMap<_, _> = activity
                    .into_iter()
                    .map(|(source, activity)| (source, activity.bucket))
                    .collect();
                let mut costs = CostTotals::default();
                for bucket in by_source.values() {
                    costs.merge(&bucket.costs);
                }
                DailyBucket {
                    date: date.to_string(),
                    total_tokens: by_source.values().map(|bucket| bucket.total_tokens).sum(),
                    estimated_cost_usd: costs.api_actual_by_currency.get("USD").copied(),
                    costs,
                    missing_prices: by_source.values().map(|bucket| bucket.missing_prices).sum(),
                    sessions: by_source.values().map(|bucket| bucket.sessions).sum(),
                    observations: by_source.values().map(|bucket| bucket.observations).sum(),
                    by_source,
                }
            })
            .collect())
    }
}

pub fn resolve_window(
    q: &mut Filter,
    window: Option<&str>,
    zone: Option<&str>,
) -> std::result::Result<(), &'static str> {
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
            "5h" => end - TimeDelta::hours(5),
            "daily" | "weekly" | "monthly" | "7d" | "30d" => {
                let day = local.date_naive();
                let day = match window {
                    "weekly" => {
                        day - TimeDelta::days(i64::from(local.weekday().num_days_from_monday()))
                    }
                    "monthly" => day.with_day(1).ok_or("invalid_usage_period")?,
                    "7d" => day - TimeDelta::days(6),
                    "30d" => day - TimeDelta::days(29),
                    _ => day,
                };
                local_day_start(zone, day).ok_or("invalid_usage_period")?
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
    fn cached_pages_follow_sql_revision_and_account() {
        let temp = tempfile::tempdir().unwrap();
        let path = fixture(temp.path());
        fs::write(&path, format!("{}{}", msg("one"), msg("two"))).unwrap();
        let mut index = UsageIndex::open(temp.path()).unwrap();
        index.refresh(temp.path(), Source::Claude).unwrap();
        let mut q = Filter {
            limit: Some(1),
            ..Filter::default()
        };
        let first = index.page(Source::Claude, &q).unwrap();
        assert_eq!(first, index.page(Source::Claude, &q).unwrap());
        q.offset = 1;
        let second = index.page(Source::Claude, &q).unwrap();
        assert_eq!(first["totals"], second["totals"]);
        assert_ne!(first["rows"], second["rows"]);
        q.account_usage_revision = Some("rotated".into());
        assert_eq!(
            index.page(Source::Claude, &q).unwrap()["totals"]["observations"],
            0
        );
        index.db.execute("DELETE FROM observations", []).unwrap();
        assert_eq!(
            index
                .page(
                    Source::Claude,
                    &Filter {
                        limit: Some(1),
                        ..Filter::default()
                    }
                )
                .unwrap()["totals"]["observations"],
            0
        );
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
    fn codex_scans_recent_sessions_before_the_history_byte_limit() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = root.join(".codex/sessions/2026/12/05");
        fs::create_dir_all(&dir).unwrap();
        let old = File::create(dir.join("rollout-a-history.jsonl")).unwrap();
        old.set_len(128 * 1024 * 1024 + 1).unwrap();
        let now = std::time::SystemTime::now();
        let recent = File::create(dir.join("rollout-z-recent.jsonl")).unwrap();
        old.set_modified(now - Duration::from_secs(48 * 3600))
            .unwrap();
        let mut recent = recent;
        for input in [20, 25] {
            writeln!(
                recent,
                "{}",
                json!({"timestamp":format_date(Utc::now()),"type":"event_msg",
                "payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":input,"output_tokens":1}}}})
            )
            .unwrap();
        }

        let mut query = Filter::default();
        resolve_window(&mut query, Some("5h"), None).unwrap();
        // Wire dates use millisecond resolution and an exclusive upper bound.
        query.until = Some(format_date(Utc::now() + TimeDelta::seconds(1)));
        let mut index = UsageIndex::open(root).unwrap();
        let coverage = index
            .refresh_for_query(root, Source::Codex, &query)
            .unwrap();
        assert_eq!(coverage.scanned_bytes, recent.metadata().unwrap().len());
        assert_eq!(coverage.files, 1);
        let page = index.page(Source::Codex, &query).unwrap();
        assert_eq!(page["totals"]["observations"], 1);
        assert_eq!(page["totals"]["inputTokens"], 5);

        // Start with a new index to verify order even when the cutoff is absent.
        let all_home = tempfile::tempdir().unwrap();
        let mut all = UsageIndex::open(all_home.path()).unwrap();
        let coverage = all.refresh(root, Source::Codex).unwrap();
        assert!(coverage.partial);
        assert_eq!(coverage.scanned_bytes, SCAN_BYTES);
        assert_eq!(
            all.page(Source::Codex, &query).unwrap()["totals"]["observations"],
            1
        );
        // Pruning an existing cursor from the scan is not a missing-file gap.
        assert_eq!(
            all.refresh_for_query(root, Source::Codex, &query)
                .unwrap()
                .gaps,
            1
        );
        assert_eq!(
            all.refresh_for_query(root, Source::Codex, &query)
                .unwrap()
                .scanned_bytes,
            0
        );
    }

    #[test]
    fn codex_ignores_large_non_usage_records_and_waits_for_the_tail() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = root.join(".codex/sessions/2026/12/05");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rollout-events.jsonl");
        let ordinary =
            r#"{"type":"event_msg","payload":{"type":"agent_message","message":"example"}}"#;
        let large = "z".repeat(BATCH as usize + LINE);
        let record = format!(r#"{{"type":"compacted","payload":{{"message":"{large}"}}}}"#);
        let mut file = File::create(&path).unwrap();
        writeln!(file, "{ordinary}\n{record}").unwrap();
        write!(file, "{{\"type\":").unwrap();

        let mut index = UsageIndex::open(root).unwrap();
        let first = index.refresh(root, Source::Codex).unwrap();
        assert_eq!(first.damaged_lines, 0);
        assert_eq!(first.oversized_non_usage_lines, 1);
        assert!(first.partial); // The tail has not finished.
        let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
        writeln!(file, "\"response_item\",\"payload\":{{}}}}").unwrap();
        let complete = index.refresh(root, Source::Codex).unwrap();
        assert_eq!(complete.damaged_lines, 0);
        assert!(!complete.partial);
        writeln!(file, "{{not-json}}").unwrap();
        writeln!(
            file,
            r#"{{"type":"event_msg","payload":{{"type":"token_count","info":"{large}"}}}}"#
        )
        .unwrap();
        let damaged = index.refresh(root, Source::Codex).unwrap();
        assert_eq!(damaged.damaged_lines, 2);
        assert_eq!(damaged.oversized_non_usage_lines, 1);
    }

    #[test]
    fn monthly_inventory_deduplicates_turns_and_rechecks_rewritten_shards() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let mut index = UsageIndex::open(home).unwrap();
        let usage = home.join("usage");
        let row = |id: &str| json!({"id":id,"conversationId":"chat","at":"2026-12-05T02:00:00Z","usageScope":"runtime_turn","providerRequestCount":1,"inputTokens":10,"outputTokens":0});
        let old = row("one");
        let next = row("two");
        fs::write(usage.join("requests.jsonl"), format!("{old}\n")).unwrap();
        fs::write(usage.join("requests-2026-12.jsonl"), format!("{old}\n")).unwrap();
        fs::write(
            usage.join("requests-2026-13.jsonl"),
            format!("{}\n", row("excluded")),
        )
        .unwrap();
        let shard = usage.join("requests-2027-01.jsonl");
        fs::write(&shard, format!("{next}\n{{")).unwrap();
        let mut read = || {
            index.refresh(home, Source::Peer).unwrap();
            index.page(Source::Peer, &Filter::default()).unwrap()["rows"]
                .as_array()
                .unwrap()
                .len()
        };
        assert_eq!(read(), 2);
        fs::write(&shard, format!("{old}\n")).unwrap();
        assert_eq!(read(), 1);
    }
    #[test]
    fn r21_scoped_usage_recovers_typed_acp_history_without_cross_credit() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut index = UsageIndex::open(root).unwrap();
        let mut rows = String::new();
        for (i, (kind, instance)) in [
            ("antigravity_acp", "old"),
            ("acp", "google_antigravity"),
            ("acp", "cursor_agent"),
            ("opencode", "old"),
            ("acp", "unknown"),
            ("codex", "c"),
            ("claude_code", "cc"),
            ("peer", "builtin"),
        ]
        .iter()
        .enumerate()
        {
            let row = json!({"schemaVersion":2,"runtimeKind":kind,"source":if *kind=="peer"{"peer_provider"}else{"runtime_protocol"},"runId":"r","attemptId":"a","runtimeInstanceId":instance,"id":format!("event-{i}"),"conversationId":"chat","at":"2026-12-05T02:00:00Z","usageScope":"runtime_turn","providerRequestCount":1,"inputTokens":10,"outputTokens":2,"cacheReadTokens":4,"estimatedCostUsd":null});
            rows.push_str(&format!("{row}\n"));
        }
        fs::write(root.join("usage/requests.jsonl"), rows).unwrap();
        index.refresh(root, Source::Peer).unwrap();
        for (kind, n) in [
            ("antigravity", 2),
            ("google_antigravity", 2),
            ("cursor", 1),
            ("opencode", 1),
            ("acp", 5),
            ("codex", 1),
            ("claude_code", 1),
            ("peer", 1),
            ("pi", 0),
        ] {
            let q = Filter {
                runtime_kind: Some(kind.into()),
                ..Default::default()
            };
            let result = serde_json::to_value(
                index
                    .activity(&[Source::Peer], &q, "UTC", ActivityInterval::Day)
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(result["totals"]["providerRequestCount"], n, "{kind}");
            assert_eq!(result["totals"]["totalTokens"], 16 * n, "{kind}");
            let stats = crate::usage_queries::stats_for_runtime(root, None, Some(kind));
            assert_eq!(
                stats["totals"]["totalTokens"].as_f64(),
                Some(f64::from(16 * n)),
                "{kind}"
            );
        }
    }

    #[test]
    fn activity_keeps_unverified_overlapping_cli_deltas_separate() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = root.join(".codex/sessions/2026/12/05");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rollout-overlap.jsonl");
        let session = json!({"type":"session_meta","payload":{"id":"same-session"}});
        let sample = |input| {
            json!({"timestamp":"2026-12-05T02:00:00Z","type":"event_msg",
            "payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":input,"output_tokens":0}}}})
        };
        fs::write(path, format!("{session}\n{}\n{}\n", sample(20), sample(30))).unwrap();
        let mut index = UsageIndex::open(root).unwrap();
        let fact = json!({"schemaVersion":2,"runtimeKind":"codex","source":"runtime_protocol",
            "runId":"run","attemptId":"attempt","botId":"bot","runtimeInstanceId":"local:codex",
            "upstreamEventId":"verified","upstreamSessionId":"same-session","id":"peer-billing","conversationId":"peer-chat",
            "at":"2026-12-05T02:00:00Z","usageScope":"runtime_turn","providerRequestCount":2,"inputTokens":10,"outputTokens":0});
        fs::write(root.join("usage/requests.jsonl"), format!("{fact}\n")).unwrap();
        index.refresh(root, Source::Peer).unwrap();
        index.refresh(root, Source::Codex).unwrap();
        let read = |q: &Filter| {
            serde_json::to_value(
                index
                    .activity(
                        &[Source::Peer, Source::Codex],
                        q,
                        "UTC",
                        ActivityInterval::Day,
                    )
                    .unwrap(),
            )
            .unwrap()
        };
        let both = read(&Filter::default());
        assert_eq!(both["totals"]["totalTokens"], 10);
        assert_eq!(both["trend"][0]["totalTokens"], 10);
        assert_eq!(both["unverifiedLocal"]["codex"]["totalTokens"], 10);
        let bot = read(&Filter {
            bot_id: Some("bot".into()),
            ..Filter::default()
        });
        assert_eq!(bot["totals"]["totalTokens"], 10);
        assert_eq!(bot["unverifiedLocal"], json!({}));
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
    fn rolling_windows_cover_local_calendar_days() {
        let zone = chrono_tz::America::New_York;
        for (name, length) in [("7d", 7), ("30d", 30)] {
            let mut filters = Filter::default();
            resolve_window(&mut filters, Some(name), Some(zone.name())).unwrap();
            let from = parse_date(&filters.from).unwrap().unwrap();
            let until = parse_date(&filters.until).unwrap().unwrap();
            let first = from.with_timezone(&zone).date_naive();
            let last = until.with_timezone(&zone).date_naive();
            assert_eq!(from, local_day_start(zone, first).unwrap());
            assert_eq!((last - first).num_days() + 1, length);
            assert!(resolve_window(&mut filters, Some(name), Some(zone.name())).is_err());
        }
        let spring = NaiveDate::from_ymd_opt(2026, 3, 8).unwrap();
        assert_eq!(
            local_day_start(zone, spring.succ_opt().unwrap()).unwrap()
                - local_day_start(zone, spring).unwrap(),
            TimeDelta::hours(23)
        );
        assert!(resolve_window(&mut Filter::default(), Some("8d"), Some(zone.name())).is_err());
        assert!(resolve_window(&mut Filter::default(), Some("7d"), Some("invalid")).is_err());
    }

    #[test]
    fn daily_respects_local_dates_boundaries_dedup_and_missing_prices() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let claude = fixture(root);
        fs::write(
            &claude,
            format!(
                "{}{}{}",
                msg("matched"),
                msg("other"),
                msg("last").replace("2026-12-05T01:00:00Z", "2026-12-07T05:00:00Z")
            ),
        )
        .unwrap();
        let codex_dir = root.join(".codex/sessions/2026/12/05");
        fs::create_dir_all(&codex_dir).unwrap();
        let sample = |input| {
            json!({"timestamp":"2026-12-05T01:00:00Z","type":"event_msg",
            "payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":input,"output_tokens":0}}}})
        };
        fs::write(
            codex_dir.join("rollout-session.jsonl"),
            format!("{}\n{}\n{}\n", sample(2), sample(7), sample(9)),
        )
        .unwrap();
        let mut index = UsageIndex::open(root).unwrap();
        let fact = json!({"schemaVersion":2,"runtimeKind":"claude_code","source":"runtime_protocol",
            "runId":"run","attemptId":"attempt","botId":"bot","runtimeInstanceId":"local:claude",
            "upstreamEventId":"matched","upstreamSessionId":"s","id":"peer-billing","conversationId":"peer-chat",
            "at":"2026-12-05T01:00:00Z","usageScope":"runtime_turn","providerRequestCount":1,
            "inputTokens":3,"outputTokens":2,"cacheReadTokens":2,"cacheWriteTokens":1,"estimatedCostUsd":0.0});
        fs::write(root.join("usage/requests.jsonl"), format!("{fact}\n")).unwrap();
        for source in [Source::Peer, Source::Claude, Source::Codex] {
            index.refresh(root, source).unwrap();
        }
        let query = Filter {
            from: Some("2026-12-04T05:00:00Z".into()),
            until: Some("2026-12-07T05:00:00Z".into()),
            limit: Some(1),
            offset: 99,
            ..Filter::default()
        };
        let days = index
            .daily(
                &[Source::Peer, Source::Claude, Source::Codex, Source::Claude],
                &query,
                "America/New_York",
            )
            .unwrap();
        assert_eq!(
            days.iter().map(|day| day.date.as_str()).collect::<Vec<_>>(),
            ["2026-12-04", "2026-12-05", "2026-12-06"]
        );
        assert_eq!(days[0].total_tokens, 20);
        assert_eq!(days[0].observations, 4);
        assert_eq!(days[0].sessions, 3);
        assert_eq!(days[0].missing_prices, 3);
        assert_eq!(days[0].estimated_cost_usd, Some(0.0));
        assert_eq!(days[0].by_source[&Source::Claude].observations, 1);
        assert_eq!(days[0].by_source[&Source::Codex].sessions, 1);
        assert_eq!(
            serde_json::to_value(&days[0]).unwrap()["bySource"]["claude_code"]["estimatedCostUsd"],
            serde_json::Value::Null
        );
        assert!(days[1].by_source.is_empty());
        assert_eq!(days[2].total_tokens, 0);
        let local = index
            .daily(&[Source::Claude], &query, "America/New_York")
            .unwrap();
        assert_eq!(local[0].estimated_cost_usd, None);
        assert_eq!(local[0].total_tokens, 5);
    }

    #[test]
    fn priced_cli_deltas_and_multicurrency_totals_rebuild_without_touching_logs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let claude = fixture(root);
        let mut claude_event: serde_json::Value = serde_json::from_str(&msg("c")).unwrap();
        claude_event["message"]["model"] = json!("claude-sonnet-4-5-20250929");
        fs::write(&claude, format!("{claude_event}\n")).unwrap();
        let codex_dir = root.join(".codex/sessions/2026/12/05");
        fs::create_dir_all(&codex_dir).unwrap();
        let codex = codex_dir.join("rollout-session.jsonl");
        let context = json!({"type":"turn_context", "payload":{"model":"openai/gpt_5_3_codex"}});
        let sample = |input| {
            json!({"timestamp":"2026-12-05T01:00:00Z", "type":"event_msg",
            "payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens": input, "output_tokens": 0}}}})
        };
        fs::write(&codex, format!("{context}\n{}\n", sample(100))).unwrap();
        fs::create_dir_all(root.join("usage")).unwrap();
        let peer = root.join("usage/requests.jsonl");
        let api = |id, amount, currency| {
            json!({"id":id,"conversationId":"peer","at":"2026-12-05T01:00:00Z",
            "inputTokens":3,"outputTokens":2,"estimatedCost":amount,"currency":currency,"costBasis":"api_actual"})
        };
        let mut usd = api("api-usd", "2", "USD");
        usd["estimatedCostUsd"] = json!(2);
        fs::write(&peer, format!("{usd}\n{}\n", api("api-cny", "11", "CNY"))).unwrap();

        let december = root.join("usage/requests-2026-12.jsonl");
        let january = root.join("usage/requests-2027-01.jsonl");
        for (path, id, at) in [
            (&december, "late", "2026-12-31T23:59:59Z"),
            (&january, "next", "2027-01-01T00:00:00Z"),
        ] {
            let mut turn = api(id, "7", "CNY");
            turn["at"] = json!(at);
            fs::write(path, format!("{turn}\n")).unwrap();
        }
        let months = Filter {
            from: Some("2026-12-31T00:00:00Z".into()),
            until: Some("2027-01-02T00:00:00Z".into()),
            ..Filter::default()
        };
        let q = Filter {
            from: Some("2026-12-05T00:00:00Z".into()),
            until: Some("2026-12-06T00:00:00Z".into()),
            ..Filter::default()
        };
        let sources = [Source::Peer, Source::Claude, Source::Codex];
        let mut index = UsageIndex::open(root).unwrap();
        for source in sources {
            index.refresh(root, source).unwrap();
        }
        drop(index);
        let mut log = fs::OpenOptions::new().append(true).open(&codex).unwrap();
        writeln!(log, "{}", sample(1_000_100)).unwrap();
        drop(log);
        let mut index = UsageIndex::open(root).unwrap();
        index.refresh(root, Source::Codex).unwrap();
        for (source, model) in [
            (Source::Claude, "claude-sonnet-4-5-20250929"),
            (Source::Codex, "openai/gpt_5_3_codex"),
        ] {
            let page = index.page(source, &q).unwrap();
            let observed = &page["rows"][0];
            assert_eq!(observed["model"], model);
            assert_eq!(observed["currency"], "USD");
            assert_eq!(observed["costBasis"], "subscription_equivalent");
            assert_eq!(observed["missingPrices"], 0);
            assert!(observed["estimatedCostUsd"].as_f64().unwrap() > 0.0);
            assert!(page["totals"]["apiActualByCurrency"]["USD"].is_null());
        }
        let day = index.daily(&sources, &q, "UTC").unwrap().remove(0);
        assert_eq!(day.costs.api_actual_by_currency["CNY"], 11.0);
        assert_eq!(day.costs.api_actual_by_currency["USD"], 2.0);
        assert!(day.costs.subscription_equivalent_by_currency["USD"] > 1.75);
        assert_eq!(day.missing_prices, 0);
        assert_eq!(
            index.page(Source::Peer, &months).unwrap()["totals"]["apiActualByCurrency"]["CNY"],
            14.0
        );
        let original =
            [&peer, &claude, &codex, &december, &january].map(|path| fs::read(path).unwrap());
        index
            .db
            .execute(
                "UPDATE usage_projection SET version='old-catalog' WHERE id=1",
                [],
            )
            .unwrap();
        drop(index);
        let mut rebuilt = UsageIndex::open(root).unwrap();
        assert_eq!(rebuilt.page(Source::Peer, &q).unwrap()["rows"], json!([]));
        for source in sources {
            rebuilt.refresh(root, source).unwrap();
        }
        assert_eq!(
            rebuilt.page(Source::Peer, &months).unwrap()["totals"]["apiActualByCurrency"]["CNY"],
            14.0
        );
        let rebuilt_day = rebuilt.daily(&sources, &q, "UTC").unwrap().remove(0);
        assert_eq!(
            day.costs.api_actual_by_currency,
            rebuilt_day.costs.api_actual_by_currency
        );
        assert_eq!(
            day.costs.subscription_equivalent_by_currency,
            rebuilt_day.costs.subscription_equivalent_by_currency
        );
        assert_eq!(
            original,
            [&peer, &claude, &codex, &december, &january].map(|path| fs::read(path).unwrap())
        );
        rebuilt
            .db
            .execute(
                "ALTER TABLE observations RENAME COLUMN fact TO old_fact",
                [],
            )
            .unwrap();
        drop(rebuilt);
        let mut rebuilt = UsageIndex::open(root).unwrap();
        rebuilt.refresh(root, Source::Peer).unwrap();
        assert_eq!(
            rebuilt.page(Source::Peer, &q).unwrap()["totals"]["apiActualByCurrency"]["CNY"],
            11.0
        );
    }

    #[test]
    fn daily_bounds_explicit_and_default_history() {
        let dir = tempfile::tempdir().unwrap();
        let index = UsageIndex::open(dir.path()).unwrap();
        assert_eq!(
            index.daily(&[], &Filter::default(), "UTC").unwrap().len(),
            30
        );
        let mut query = Filter {
            from: Some("2026-01-01T00:00:00Z".into()),
            until: Some("2026-12-01T00:00:00Z".into()),
            ..Filter::default()
        };
        assert_eq!(index.daily(&[], &query, "UTC").unwrap().len(), 90);
        query.until = Some("2027-02-01T00:00:00Z".into());
        assert!(index.daily(&[], &query, "UTC").is_err());
    }

    fn antigravity_fixture(root: &Path, uuid: &str) -> std::path::PathBuf {
        let dir = root
            .join(".gemini/antigravity-cli/brain")
            .join(uuid)
            .join(".system_generated/logs");
        fs::create_dir_all(&dir).unwrap();
        dir.join("transcript.jsonl")
    }

    #[test]
    fn antigravity_discovers_only_transcript_appends_dedupes_and_skips_oversized_non_usage() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let uuid_a = "57e6dbc1-d166-46ac-8b3e-a6f6a6ec3836";
        let uuid_b = "856aa4d5-0858-40fb-8d1a-e6f0c16837b3";
        let path_a = antigravity_fixture(root, uuid_a);
        let path_b = antigravity_fixture(root, uuid_b);

        // Files and directories that must be ignored by strict whitelist.
        let logs_a = path_a.parent().unwrap();
        fs::write(
            logs_a.join("transcript_full.jsonl"),
            format!(
                "{}\n",
                json!({
                    "step_index": 99,
                    "source": "MODEL",
                    "type": "PLANNER_RESPONSE",
                    "status": "DONE",
                    "created_at": "2026-12-14T01:28:10Z",
                    "model": "gemini-4-neon-high",
                    "input_tokens": 999_999,
                    "output_tokens": 999_999
                })
            ),
        )
        .unwrap();
        let chunks_dir = logs_a.join("chunks");
        fs::create_dir_all(&chunks_dir).unwrap();
        fs::write(chunks_dir.join("transcript.jsonl"), "{not-json}\n").unwrap();
        let non_uuid = root.join(".gemini/antigravity-cli/brain/not-a-uuid/.system_generated/logs");
        fs::create_dir_all(&non_uuid).unwrap();
        fs::write(
            non_uuid.join("transcript.jsonl"),
            format!(
                "{}\n",
                json!({
                    "step_index": 1,
                    "type": "PLANNER_RESPONSE",
                    "created_at": "2026-12-14T01:28:10Z",
                    "model": "gemini-4-neon-high",
                    "input_tokens": 777_777,
                    "output_tokens": 1
                })
            ),
        )
        .unwrap();

        let step5 = json!({
            "step_index": 5,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "created_at": "2026-12-14T01:28:10Z",
            "model": "gemini-4-neon-high",
            "input_tokens": 2328,
            "cache_read_tokens": 16476,
            "output_tokens": 622
        });
        let user_input = json!({
            "step_index": 1,
            "source": "USER",
            "type": "USER_INPUT",
            "created_at": "2026-12-14T01:28:00Z",
            "content": "private prompt text"
        });
        let empty_planner = json!({
            "step_index": 2,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "created_at": "2026-12-14T01:28:05Z",
            "model": "gemini-4-neon-high"
        });
        let zero_planner = json!({
            "step_index": 3,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "created_at": "2026-12-14T01:28:06Z",
            "model": "gemini-4-neon-high",
            "input_tokens": 0,
            "output_tokens": 0
        });
        let large = "z".repeat(BATCH as usize + LINE);
        let huge_tool_result = format!(
            r#"{{"step_index":4,"source":"TOOL","type":"TOOL_RESULT","status":"DONE","output":"{large}"}}"#
        );
        let huge_checkpoint = format!(
            r#"{{"step_index":6,"source":"SYSTEM","type":"CHECKPOINT","snapshot":"{large}"}}"#
        );
        fs::write(
            &path_a,
            format!("{user_input}\n{empty_planner}\n{zero_planner}\n{huge_tool_result}\n{step5}\n{huge_checkpoint}\n"),
        )
        .unwrap();

        // Second conversation with an unpriced model variant and a Claude model.
        let unpriced = json!({
            "step_index": 1,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "created_at": "2026-12-14T02:00:00Z",
            "model": "gemini-4-hydrogen-tiered-high",
            "input_tokens": 1000,
            "cache_read_tokens": 4000,
            "output_tokens": 500
        });
        let claude_step = json!({
            "step_index": 2,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "created_at": "2026-12-14T02:05:00Z",
            "model": "claude-opus-5-5-high",
            "input_tokens": 2000,
            "cache_read_tokens": 10000,
            "output_tokens": 300
        });
        fs::write(&path_b, format!("{unpriced}\n{claude_step}\n")).unwrap();

        let mut index = UsageIndex::open(root).unwrap();
        let first = index.refresh(root, Source::Antigravity).unwrap();
        assert_eq!(first.files, 2);
        assert_eq!(first.damaged_lines, 0);
        assert_eq!(first.oversized_non_usage_lines, 2);
        assert!(!first.partial);

        // Incremental append: duplicate step 5 (idempotent) + new step 7 + oversized PLANNER_RESPONSE (damaged).
        let step7 = json!({
            "step_index": 7,
            "source": "MODEL",
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "created_at": "2026-12-14T01:35:00Z",
            "model": "gemini-4-neon-xhigh",
            "input_tokens": 500,
            "cache_read_tokens": 2000,
            "output_tokens": 100
        });
        let appended = format!("{step5}\n{step7}\n");
        let mut log = fs::OpenOptions::new().append(true).open(&path_a).unwrap();
        log.write_all(appended.as_bytes()).unwrap();
        log.flush().unwrap();

        let second = index.refresh(root, Source::Antigravity).unwrap();
        assert_eq!(second.scanned_bytes, appended.len() as u64);
        assert_eq!(second.damaged_lines, 0);
        assert!(!second.partial);

        let q = Filter {
            from: Some("2026-12-14T00:00:00Z".into()),
            until: Some("2026-12-15T00:00:00Z".into()),
            ..Filter::default()
        };
        let page = index.page(Source::Antigravity, &q).unwrap();
        assert!(!page.to_string().contains("private prompt text"));
        assert_eq!(page["totals"]["observations"], 4);
        assert_eq!(page["totals"]["providerRequestCount"], 4);
        assert_eq!(page["totals"]["inputTokens"], 2328 + 1000 + 2000 + 500);
        assert_eq!(page["totals"]["outputTokens"], 622 + 500 + 300 + 100);
        assert_eq!(
            page["totals"]["cacheReadTokens"],
            16476 + 4000 + 10000 + 2000
        );
        assert_eq!(page["totals"]["cacheWriteTokens"], 0);
        assert_eq!(page["totals"]["missingPrices"], 1);
        assert!(page["totals"]["apiActualByCurrency"]["USD"].is_null());
        assert!(
            page["totals"]["subscriptionEquivalentByCurrency"]["USD"]
                .as_f64()
                .unwrap()
                > 0.0
        );

        let rows = page["rows"].as_array().unwrap();
        let unpriced_row = rows
            .iter()
            .find(|r| r["model"] == "gemini-4-hydrogen-tiered-high")
            .unwrap();
        assert_eq!(unpriced_row["missingPrices"], 1);
        assert!(unpriced_row["estimatedCostUsd"].is_null());
        assert_eq!(unpriced_row["conversationId"], uuid_b);
        assert_eq!(unpriced_row["eventId"], "step-1");
        assert_eq!(
            unpriced_row["upstreamKey"],
            json!(["local:antigravity", uuid_b, "step-1"]).to_string()
        );

        let days = index.daily(&[Source::Antigravity], &q, "UTC").unwrap();
        assert_eq!(days.len(), 1);
        let bucket = &days[0].by_source[&Source::Antigravity];
        assert_eq!(bucket.observations, 4);
        assert_eq!(bucket.sessions, 2);
        assert_eq!(bucket.missing_prices, 1);
        assert_eq!(
            bucket.total_tokens,
            (2328 + 1000 + 2000 + 500) + (622 + 500 + 300 + 100) + (16476 + 4000 + 10000 + 2000)
        );
        assert_eq!(
            serde_json::to_value(&days[0]).unwrap()["bySource"]["antigravity"]["sessions"],
            2
        );

        let activity = serde_json::to_value(
            index
                .activity(&[Source::Antigravity], &q, "UTC", ActivityInterval::Day)
                .unwrap(),
        )
        .unwrap();
        assert_eq!(activity["byRuntime"][0]["key"], "antigravity");
        assert_eq!(activity["byRuntime"][0]["sessions"], 2);
        assert_eq!(activity["totals"]["missingPrices"], 1);

        // Rebuilding SQLite from scratch reproduces identical observations and totals.
        drop(index);
        fs::remove_file(root.join("usage/runtime-usage.sqlite")).unwrap();
        let mut rebuilt = UsageIndex::open(root).unwrap();
        rebuilt.refresh(root, Source::Antigravity).unwrap();
        assert_eq!(rebuilt.page(Source::Antigravity, &q).unwrap(), page);

        // Oversized PLANNER_RESPONSE must still be reported as damaged rather than silently skipped.
        let huge_planner = format!(
            r#"{{"step_index":8,"type":"PLANNER_RESPONSE","created_at":"2026-12-14T01:40:00Z","thought":"{large}"}}"#
        );
        writeln!(log, "{huge_planner}").unwrap();
        log.flush().unwrap();
        let damaged = rebuilt.refresh(root, Source::Antigravity).unwrap();
        assert_eq!(damaged.damaged_lines, 1);
        assert_eq!(damaged.oversized_non_usage_lines, 2);
        assert!(damaged.partial);
    }

    #[cfg(unix)]
    #[test]
    fn antigravity_rejects_symlink_transcript() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let uuid = "57e6dbc1-d166-46ac-8b3e-a6f6a6ec3836";
        let path = antigravity_fixture(root, uuid);
        let target = root.join("secret.jsonl");
        fs::write(
            &target,
            format!(
                "{}\n",
                json!({
                    "step_index": 1,
                    "type": "PLANNER_RESPONSE",
                    "created_at": "2026-12-14T01:28:10Z",
                    "model": "gemini-4-neon-high",
                    "input_tokens": 100,
                    "output_tokens": 50
                })
            ),
        )
        .unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        let mut index = UsageIndex::open(root).unwrap();
        assert_eq!(index.refresh(root, Source::Antigravity).unwrap().files, 0);
        assert_eq!(
            index.page(Source::Antigravity, &Filter::default()).unwrap()["rows"],
            json!([])
        );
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

#[test]
fn indexed_winners_preserve_both_ranks_filters_money_and_page_order() {
    let d = tempfile::tempdir().unwrap();
    let index = UsageIndex::open(d.path()).unwrap();
    let db = &index.db;
    for (stream, event, source, key, at, currency) in [
        ("a", "1", "peer", "a", 1, "USD"),
        ("b", "1", "peer", "b", 9, "CNY"),
        ("c", "2", "peer", "a", 3, "USD"),
        ("c", "3", "peer", "b", 3, "CNY"),
        ("d", "4", "peer", "b", 3, "USD"),
        ("e", "5", "peer", "", 2, "CNY"),
        ("l", "1", "codex", "a", 4, "USD"),
        ("l", "2", "codex", "c", 1, "USD"),
        ("m", "2", "codex", "c", 2, "CNY"),
    ] {
        let fact = serde_json::json!({"at":format!("2026-12-01T00:00:0{at}Z"),"inputTokens":at,"outputTokens":1,"groupId":stream,
       "upstreamKey":(!key.is_empty()).then_some(key),"costs":[{"basis":"api_actual","currency":currency,"amount":at}]});
        db.execute(
            "INSERT INTO observations VALUES(?1,?2,?3,?4)",
            params![stream, source, event, fact.to_string()],
        )
        .unwrap();
    }
    for kind in [Source::Peer, Source::Codex] {
        for group in [None, Some("a"), Some("c")] {
            let args = params![
                kind.name(),
                None::<String>,
                None::<String>,
                None::<String>,
                None::<String>,
                group,
                None::<String>,
                None::<String>,
                None::<String>,
                None::<String>
            ];
            let compare = |cte: &str| {
                let sql = format!(
                    "{cte} SELECT fact FROM matched ORDER BY fact->>'at' DESC,stream,event"
                );
                let sorts = db
                    .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                    .unwrap()
                    .query_map(args, |r| r.get::<_, String>(3))
                    .unwrap()
                    .flatten()
                    .filter(|s| s.contains("TEMP B-TREE"))
                    .count();
                let facts = db
                    .prepare(&sql)
                    .unwrap()
                    .query_map(args, |r| r.get::<_, String>(0))
                    .unwrap()
                    .map(|r| serde_json::from_str::<serde_json::Value>(&r.unwrap()).unwrap())
                    .collect::<Vec<_>>();
                (facts, sorts)
            };
            let (old, n) = compare(ORIGINAL);
            let (new, m) = compare(MATCHED);
            assert_eq!(old, new);
            assert!(n >= 3);
            assert_eq!(m, 0);
            let mut costs = db
                .prepare(&format!("EXPLAIN QUERY PLAN {MATCHED} {COST_ROWS}"))
                .unwrap();
            for step in costs.query_map(args, |r| r.get::<_, String>(3)).unwrap() {
                assert!(!step.unwrap().contains("TEMP B-TREE"));
            }
            let mut amounts = BTreeMap::<String, f64>::new();
            for row in &old {
                let cost = &row["costs"][0];
                *amounts
                    .entry(cost["currency"].as_str().unwrap().into())
                    .or_default() += cost["amount"].as_f64().unwrap();
            }
            for offset in 0..=old.len() {
                let page = index
                    .page(
                        kind,
                        &Filter {
                            group_id: group.map(Into::into),
                            limit: Some(1),
                            offset: offset as u32,
                            ..Default::default()
                        },
                    )
                    .unwrap();
                assert_eq!(
                    page["rows"],
                    serde_json::json!(&old[offset..(offset + 1).min(old.len())])
                );
                assert_eq!(page["totals"]["costByCurrency"], serde_json::json!(amounts));
                for field in ["inputTokens", "outputTokens"] {
                    assert_eq!(
                        page["totals"][field].as_u64(),
                        (!old.is_empty())
                            .then(|| old.iter().map(|v| v[field].as_u64().unwrap()).sum())
                    );
                }
            }
        }
    }
}
