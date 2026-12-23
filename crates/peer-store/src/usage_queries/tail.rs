//! One shared, versioned tail. Keep only the inputs needed for the three
//! projections. Full rows are read solely for explicit drilldown callers.
use super::*;
use std::{
    io::{BufRead, BufReader},
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

#[derive(Default)]
pub(crate) struct Coverage<T> {
    pub rows: Vec<T>,
    pub truncated: bool,
    pub damaged: bool,
}

#[derive(Default)]
pub(crate) struct Fact {
    pub at: Option<Box<str>>,
    pub group: Option<Box<str>>,
    pub provider: Option<Box<str>>,
    pub cost: Value,
    pub count: Option<u64>,
    pub breakdown: Option<Box<[Value]>>,
    pub(super) weight: u64,
    pub(super) bucket: FullTokenBucket,
    pub(super) extra: u64,
    pub(super) priced: bool,
    pub(super) name: Option<String>,
    pub(super) model: Option<String>,
    pub(super) role: Option<String>,
    pub(super) kind: Box<str>,
    pub(super) channel: Option<Box<str>>,
}
impl Fact {
    fn project(mut row: Value) -> Self {
        let cost = row
            .get_mut("estimatedCostUsd")
            .map(Value::take)
            .unwrap_or_default();
        Self {
            at: row["at"].as_str().map(Into::into),
            group: row["groupId"].as_str().map(Into::into),
            provider: row["modelProviderId"].as_str().map(Into::into),
            priced: finite_f64(&cost) > 0. || (!cost.is_null() && !row["pricingSource"].is_null()),
            cost,
            count: row["providerRequestCount"].as_u64(),
            weight: finite_f64(&row["providerRequestCount"]).floor().max(1.) as u64,
            bucket: FullTokenBucket::from_row(&row),
            extra: unsplit_tokens(&row),
            name: trimmed_str(&row["providerName"]),
            model: trimmed_str(&row["model"]),
            role: trimmed_str(&row["role"]),
            kind: canonical_runtime(row["runtimeKind"].as_str().unwrap_or("peer")).into(),
            channel: runtime_channel(&row).map(Into::into),
            breakdown: row
                .get_mut("requestBreakdown")
                .and_then(Value::as_array_mut)
                .map(|v| std::mem::take(v).into_boxed_slice()),
        }
    }
}

type Version = Vec<(String, String)>;
struct Entry {
    home: PathBuf,
    version: Version,
    started: Instant,
    flight: Arc<OnceLock<Arc<Coverage<Fact>>>>,
}
// One bounded slot, independent of the number of ledger revisions and homes.
// A replaced flight can only publish into its own cell. Never hold the mutex
// while reading files or waiting for another reader.
static LAST: Mutex<Option<Entry>> = Mutex::new(None);
pub(crate) fn read_usage_request_coverage(home: &Path) -> Arc<Coverage<Fact>> {
    let version = crate::usage_index::ledger_version(home);
    let cell = {
        let mut slot = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if slot.as_ref().is_none_or(|e| {
            e.home != home
                || e.version != version
                || (e.flight.get().is_some() && e.started.elapsed() > Duration::from_secs(2))
        }) {
            *slot = Some(Entry {
                home: home.into(),
                version,
                started: Instant::now(),
                flight: Default::default(),
            });
        }
        slot.as_ref().unwrap().flight.clone()
    };
    cell.get_or_init(|| {
        Arc::new(read(home, MAX_READ_LIMIT, true, Fact::project, |r| {
            r.at.as_deref()
        }))
    })
    .clone()
}

pub fn read_usage_request_tail(home: &Path, max_rows: usize) -> Vec<Value> {
    read(home, max_rows, false, |r| r, |r| r["at"].as_str()).rows
}

// Skip unrelated payloads without constructing their JSON trees. Preserve the
// legacy tolerant numeric/string decoding and last duplicate-key semantics.
struct Narrow(Value);
impl<'de> serde::Deserialize<'de> for Narrow {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Fields;
        impl<'de> serde::de::Visitor<'de> for Fields {
            type Value = Narrow;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("usage row")
            }
            fn visit_map<M: serde::de::MapAccess<'de>>(self, mut m: M) -> Result<Narrow, M::Error> {
                let mut out = serde_json::Map::new();
                while let Some(key) = m.next_key::<String>()? {
                    match key.as_str() {
                        "id"
                        | "conversationId"
                        | "usageScope"
                        | "requestPurpose"
                        | "at"
                        | "groupId"
                        | "modelProviderId"
                        | "estimatedCostUsd"
                        | "providerRequestCount"
                        | "requestBreakdown"
                        | "pricingSource"
                        | "inputTokens"
                        | "outputTokens"
                        | "cacheReadTokens"
                        | "cacheWriteTokens"
                        | "totalTokens"
                        | "reportedTotalTokens"
                        | "tokenCoverage"
                        | "source"
                        | "providerName"
                        | "model"
                        | "role"
                        | "runtimeKind"
                        | "runtimeChannel"
                        | "manifestId"
                        | "acpProductId"
                        | "channelId"
                        | "runtimeInstanceId" => {
                            out.insert(key, m.next_value()?);
                        }
                        _ => {
                            m.next_value::<serde::de::IgnoredAny>()?;
                        }
                    }
                }
                Ok(Narrow(Value::Object(out)))
            }
        }
        d.deserialize_map(Fields)
    }
}
fn read<T: Default>(
    data_home: &Path,
    max_rows: usize,
    narrow: bool,
    project: fn(Value) -> T,
    at: fn(&T) -> Option<&str>,
) -> Coverage<T> {
    let dir = data_home.join("usage");
    let mut result = Coverage::<T>::default();
    let mut names = Vec::new();
    if files::raw_identity(&dir).is_err() {
        result.damaged = true;
        return result;
    }
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries {
            let Ok(entry) = entry else {
                result.damaged = true;
                continue;
            };
            let name = entry.file_name();
            if name
                .to_str()
                .is_some_and(crate::usage_ledger::monthly::shard)
            {
                if entry.file_type().is_ok_and(|ty| ty.is_file()) {
                    names.push(entry.path())
                } else {
                    result.damaged = true
                }
            }
        }
    }
    names.sort();
    let limit = max_rows.clamp(1, MAX_READ_LIMIT);
    let mut seen = std::collections::HashSet::new();
    for path in names {
        // Determine the old physical tail boundary with a reusable buffer.
        // Keep only non-empty line offsets, including malformed lines in the limit.
        let (mut file, ident) = match files::open(&path, u64::MAX) {
            Ok(Some(v)) => v,
            Ok(None) => continue,
            Err(_) => {
                result.damaged = true;
                continue;
            }
        };
        let mut position = ident.size;
        let mut buf = vec![0u8; CHUNK_BYTES];
        let mut lines = Vec::new();
        let mut newlines = 0;
        let mut nonempty = false;
        let lower = ident.size.saturating_sub(MAX_TAIL_BYTES as u64);
        while position > lower && newlines <= limit {
            let n = (position - lower).min(CHUNK_BYTES as u64) as usize;
            position -= n as u64;
            if file
                .seek(SeekFrom::Start(position))
                .and_then(|_| file.read_exact(&mut buf[..n]))
                .is_err()
            {
                result.damaged = true;
                break;
            }
            for (i, &byte) in buf[..n].iter().enumerate().rev() {
                if byte == b'\n' {
                    if nonempty {
                        lines.push(position + i as u64 + 1);
                    }
                    nonempty = false;
                    newlines += 1;
                } else {
                    nonempty |= !byte.is_ascii_whitespace();
                }
            }
        }
        if nonempty {
            lines.push(position);
        }
        if position > 0 {
            lines.pop();
            result.truncated = true;
        }
        result.truncated |= lines.len() > limit;
        lines.truncate(limit);
        let Some(&start) = lines.last() else { continue };
        if file.seek(SeekFrom::Start(start)).is_err() {
            result.damaged = true;
            continue;
        }
        let mut reader = BufReader::new(file.take(ident.size - start));
        let mut latest = HashMap::new();
        let mut removed = std::collections::HashSet::new();
        let base = result.rows.len();
        result.rows.reserve_exact(lines.len());
        let mut keys = Vec::with_capacity(lines.len());
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf) {
                Ok(0) => break,
                Err(_) => {
                    result.damaged = true;
                    break;
                }
                Ok(_) => {}
            }
            if buf.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let parsed = if narrow {
                serde_json::from_slice::<Narrow>(&buf).map(|v| v.0)
            } else {
                serde_json::from_slice(&buf)
            };
            let Ok(row @ Value::Object(_)) = parsed else {
                result.damaged = true;
                continue;
            };
            if row["requestPurpose"] == "input_prediction"
                && let Some(id) = row["id"].as_str()
                && let Some(old) = latest.insert(id.to_owned(), keys.len())
            {
                removed.insert(old);
            }
            keys.push(
                if row["usageScope"] == "runtime_turn"
                    && let (Some(c), Some(t)) = (row["conversationId"].as_str(), row["id"].as_str())
                {
                    Some((c.to_owned(), t.to_owned()))
                } else {
                    None
                },
            );
            result.rows.push(project(row));
        }
        let mut keep = base;
        for (i, key) in keys.into_iter().enumerate() {
            if !removed.contains(&i) && key.is_none_or(|k| seen.insert(k)) {
                result.rows.swap(keep, base + i);
                keep += 1;
            }
        }
        result.rows.truncate(keep);
        if keep > limit {
            result.rows.sort_by(|a, b| at(a).cmp(&at(b)));
            result.rows.drain(..keep - limit);
            result.truncated = true;
        }
    }
    result
}

#[test]
fn consistent_compact_tail_across_revisions_shards_and_predictions() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path();
    let dir = home.join("usage");
    std::fs::create_dir(&dir).unwrap();
    let data = |id: &str, n, scope: &str| {
        json!({"id":id,"conversationId":"c","at":format!("2026-12-{n:02}T00:00:00Z"),"usageScope":scope,"requestPurpose":if scope=="prediction"{"input_prediction"}else{"ordinary"},"inputTokens":n,"outputTokens":1,"providerRequestCount":1,"estimatedCostUsd":0.5}).to_string()
    };
    std::fs::write(
        dir.join("requests-2026-11.jsonl"),
        format!(
            "{}\nbad\n{}\n{}",
            data("one", 4, "runtime_turn"),
            data("p", 2, "prediction"),
            data("p", 1, "prediction")
        ),
    )
    .unwrap();
    let last = dir.join("requests.jsonl");
    std::fs::write(
        &last,
        format!(
            "{}\n{}",
            data("one", 7, "runtime_turn"),
            data("b", 3, "runtime_turn")
        ),
    )
    .unwrap();
    let full = read_usage_request_tail(home, 50000);
    let a = read_usage_request_coverage(home);
    assert!(a.damaged);
    assert_eq!(a.rows.len(), 3);
    assert_eq!(
        a.rows
            .iter()
            .map(|r| r.bucket.input_tokens as u64)
            .collect::<Vec<_>>(),
        [4, 1, 3]
    );
    for (row, ref_row) in a.rows.iter().zip(&full) {
        assert_eq!(
            row.bucket.total_tokens,
            FullTokenBucket::from_row(ref_row).total_tokens
        );
        assert_eq!(row.cost, ref_row["estimatedCostUsd"]);
    }
    std::fs::write(last, data("b", 5, "runtime_turn")).unwrap();
    assert_eq!(
        read_usage_request_coverage(home).rows[2]
            .bucket
            .input_tokens,
        5.
    );
}
