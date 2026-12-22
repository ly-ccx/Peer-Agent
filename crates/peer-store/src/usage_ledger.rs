//! ADR 161. Freeze metering rows and verify legacy intents without mutating history.
use crate::{ConversationStore, DirectoryLock, StoreError, durable_jsonl as log, files, valid_id};
use peer_protocol::{
    DecimalAmount, JsonDecodeError, JsonLimits, RuntimeTurnUsage,
    approval_args_digest as stable_json_digest, decode_json_bounded, javascript_json_string,
    javascript_trim, model_pricing::CostBasis,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::Duration,
};

#[path = "usage_ledger_contract.generated.rs"]
mod contract;
use contract::{INTENT_BYTES, INTENT_FILE, LEDGER_RELATIVE, ROW_BYTES, SCHEMA_VERSION};
const SAFE: u64 = 9_007_199_254_740_991;
const AMOUNTS: [&str; 4] = [
    "inputTokens",
    "outputTokens",
    "cacheReadTokens",
    "cacheWriteTokens",
];
type Result<T> = std::result::Result<T, StoreError>;
fn invalid() -> StoreError {
    StoreError::UsageInvalid
}
fn integer(v: &Value) -> Result<u64> {
    if v.is_null() {
        return Ok(0);
    }
    v.as_f64()
        .filter(|n| n.is_finite() && *n >= 0.0 && n.fract() == 0.0 && *n <= SAFE as f64)
        .map(|n| n as u64)
        .ok_or_else(invalid)
}
fn add(a: &Value, b: &Value) -> Result<Value> {
    Ok(json!(
        integer(a)?
            .checked_add(integer(b)?)
            .filter(|v| *v <= SAFE)
            .ok_or(StoreError::UsageInvalid)?
    ))
}
fn total(v: &Value) -> Result<Value> {
    let mut sum = json!(0);
    for key in AMOUNTS {
        sum = add(&sum, &v[key])?;
    }
    Ok(sum)
}
fn text(v: &Value) -> Value {
    v.as_str()
        .map(javascript_trim)
        .filter(|s| !s.is_empty())
        .map(|s| json!(s))
        .unwrap_or(Value::Null)
}
fn encode(v: &Value, max: usize) -> Result<Vec<u8>> {
    let bytes = javascript_json_string(v)
        .map_err(|_| StoreError::UsageLimit)?
        .into_bytes();
    decode(&bytes, max)?;
    Ok(bytes)
}
fn decode(bytes: &[u8], max: usize) -> Result<Value> {
    if bytes.len() > max {
        return Err(StoreError::UsageLimit);
    }
    decode_json_bounded(
        bytes,
        JsonLimits {
            bytes: max,
            depth: 64,
            nodes: 65536,
            string_bytes: max,
        },
    )
    .map(|v| v.value)
    .map_err(|error| match error {
        JsonDecodeError::LimitExceeded => StoreError::UsageLimit,
        JsonDecodeError::InvalidJson => StoreError::UsageInvalid,
    })
}
fn equal(a: &Value, b: &Value) -> Result<bool> {
    Ok(stable_json_digest(a).map_err(|_| invalid())?
        == stable_json_digest(b).map_err(|_| invalid())?)
}
fn attribution_cost_basis(row: &Value) -> CostBasis {
    if row["source"] == "runtime_protocol"
        && matches!(row["runtimeKind"].as_str(), Some("codex" | "claude_code"))
    {
        CostBasis::SubscriptionEquivalent
    } else {
        CostBasis::ApiActual
    }
}

fn counters(meta: &Value) -> Value {
    json!({"lifetimeUsage":meta.get("lifetimeUsage").unwrap_or(&Value::Null),"runtimeTurnCount":meta.get("runtimeTurnCount").unwrap_or(&Value::Null)})
}
fn row(id: &str, usage: &RuntimeTurnUsage, attribution: &Value) -> Result<Value> {
    let provider = text(&attribution["modelProviderId"]);
    let mut row = json!({"id":text(&attribution["id"]),"at":text(&attribution["at"]),"conversationId":id,
        "streamId":text(&attribution["streamId"]),"modelProviderId":provider,"groupId":text(&attribution["groupId"]),
        "model":text(&attribution["model"]),"providerName":text(&attribution["providerName"]),"usageScope":"runtime_turn",
        "providerRequestCount":usage.provider_request_count,"inputTokens":usage.amounts.input_tokens,"outputTokens":usage.amounts.output_tokens,
        "cacheReadTokens":usage.amounts.cache_read_tokens,"cacheWriteTokens":usage.amounts.cache_write_tokens,
        "estimatedCostUsd":attribution.get("estimatedCostUsd").unwrap_or(&Value::Null),"pricingSource":text(&attribution["pricingSource"])});
    if !usage.valid_breakdown() {
        return Err(invalid());
    }
    if attribution_cost_basis(attribution) == CostBasis::SubscriptionEquivalent {
        row["costBasis"] = json!(CostBasis::SubscriptionEquivalent);
    }
    if usage.request_breakdown.is_empty()
        && let Some(amount) = attribution["estimatedCost"]
            .as_str()
            .and_then(DecimalAmount::parse)
        && let Some(unit) = attribution["currency"]
            .as_str()
            .filter(|s| peer_protocol::model_pricing::valid_currency(s))
    {
        row["estimatedCost"] = json!(amount);
        row["currency"] = json!(unit);
        row["catalogVersion"] = attribution["catalogVersion"].clone();
    }
    if !usage.request_breakdown.is_empty() {
        use std::collections::BTreeMap;
        let mut totals = BTreeMap::<_, DecimalAmount>::new();
        let mut sources = std::collections::BTreeSet::new();
        let mut versions = std::collections::BTreeSet::new();
        let mut bases = std::collections::HashSet::new();
        for request in &usage.request_breakdown {
            bases.insert(request.cost_basis.unwrap_or(CostBasis::ApiActual));
            if let Some((currency, cost)) = request.money() {
                let total = totals.entry(currency).or_default();
                *total = total.checked_add(cost).ok_or_else(invalid)?;
                sources.insert(request.pricing_source.as_deref());
                versions.insert(request.catalog_version.as_deref());
            }
        }
        row["requestBreakdown"] = json!(usage.request_breakdown);
        row["estimatedCostUsd"] = json!(totals.get("USD").copied().map(DecimalAmount::as_f64));
        if totals.len() == 1
            && let Some((currency, amount)) = totals.first_key_value()
        {
            row["currency"] = json!(currency);
            row["estimatedCost"] = json!(amount);
        }
        row["pricingSource"] = match sources.len() {
            0 => Value::Null,
            1 => json!(sources.first().copied().flatten()),
            _ => json!("mixed"),
        };
        if bases.len() == 1
            && let Some(basis) = bases.iter().next()
        {
            row["costBasis"] = json!(basis);
        }
        if versions.len() == 1
            && let Some(Some(version)) = versions.first()
        {
            row["catalogVersion"] = json!(version);
        }
    }
    if row["id"].is_null() {
        row["id"] = json!(format!("runtime_turn_{}", uuid::Uuid::new_v4()));
    }
    if row["at"].is_null() {
        row["at"] = json!(now()?);
    }
    if row["groupId"].is_null()
        && let Some((group, _)) = provider.as_str().and_then(|s| s.split_once("::"))
    {
        row["groupId"] = text(&json!(group));
    }
    if attribution["runtimeKind"] == "acp" && attribution["source"] == "runtime_protocol" {
        if let Some(channel) = attribution["runtimeChannel"].as_str().filter(|id| {
            !id.is_empty()
                && id.len() <= 96
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        }) {
            row["runtimeChannel"] = json!(channel);
        }
        // Keep the four additive fields and their existing replay invariant.
        // A total without buckets must not be priced as input or output.
        if integer(&total(&row)?)? == 0 {
            if usage.amounts.total_tokens > 0 && usage.amounts.total_tokens <= SAFE {
                row["reportedTotalTokens"] = json!(usage.amounts.total_tokens);
                row["tokenCoverage"] = json!("total_only");
            } else {
                row["tokenCoverage"] = json!("unknown");
            }
        }
        if attribution["requestCountBasis"] == "acp_prompt" && usage.provider_request_count == 1 {
            row["requestCountBasis"] = json!("acp_prompt");
        }
    }
    for key in ["role", "workspaceId"] {
        let v = text(&attribution[key]);
        if !v.is_null() {
            row[key] = v;
        }
    }
    if peer_protocol::RUNTIME_USAGE_FIELDS
        .iter()
        .any(|key| attribution.get(*key).is_some())
    {
        row["schemaVersion"] = json!(2);
        for key in peer_protocol::RUNTIME_USAGE_FIELDS {
            if let Some(value) = attribution.get(*key) {
                row[*key] = value.clone();
            }
        }
    }
    // An ordinary native stream is both its run and its attempt. Older
    // unattributed receipts continue to replay with their original shape.
    if row["schemaVersion"].is_null()
        && usage
            .request_breakdown
            .iter()
            .any(|request| request.cost_basis.is_some())
        && let Some(stream) = row["streamId"]
            .as_str()
            .filter(|id| {
                id.len() <= 256
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._:@/-".contains(&b))
            })
            .map(str::to_owned)
    {
        row["schemaVersion"] = json!(2);
        row["runtimeKind"] = json!("peer");
        row["source"] = json!("peer_provider");
        row["runId"] = json!(stream);
        row["attemptId"] = json!(stream);
    }
    row["totalTokens"] = total(&row)?;
    validate_row(&row)?;
    Ok(row)
}
fn validate_row(row: &Value) -> Result<()> {
    match row.get("schemaVersion").and_then(Value::as_u64) {
        None if row.get("schemaVersion").is_none() => (),
        Some(SCHEMA_VERSION) => (),
        Some(2) if peer_protocol::valid_runtime_usage_attribution(row) => (),
        _ => return Err(invalid()),
    }
    if row.get("schemaVersion").and_then(Value::as_u64) != Some(2)
        && peer_protocol::RUNTIME_USAGE_FIELDS
            .iter()
            .any(|key| row.get(*key).is_some())
    {
        return Err(invalid());
    }
    if row["usageScope"] != "runtime_turn"
        || text(&row["id"]).is_null()
        || text(&row["conversationId"]).is_null()
        || integer(&row["providerRequestCount"])? == 0
        || !equal(&row["totalTokens"], &total(row)?)?
    {
        return Err(invalid());
    }
    if !row["estimatedCostUsd"].is_null()
        && row["estimatedCostUsd"]
            .as_f64()
            .is_none_or(|n| !n.is_finite() || n < 0.0)
    {
        return Err(invalid());
    }
    encode(row, ROW_BYTES - 1)?;
    Ok(())
}
fn object_or_empty(v: &Value) -> Result<Value> {
    if v.is_null() {
        Ok(json!({}))
    } else if v.is_object() {
        Ok(v.clone())
    } else {
        Err(invalid())
    }
}
fn next(meta: &Value, row: &Value) -> Result<Value> {
    let mut usage = object_or_empty(&meta["lifetimeUsage"])?;
    let mut by_model = object_or_empty(&usage["byModel"])?;
    let key = row["modelProviderId"].as_str().unwrap_or("unknown");
    let mut entry = object_or_empty(&by_model[key])?;
    for field in AMOUNTS {
        entry[field] = add(&entry[field], &row[field])?;
        usage[field] = add(&usage[field], &row[field])?;
    }
    entry["totalTokens"] = total(&entry)?;
    entry["requestCount"] = add(&entry["requestCount"], &json!(1))?;
    entry["modelProviderId"] = json!(key);
    for field in ["model", "providerName"] {
        if !row[field].is_null() {
            entry[field] = row[field].clone();
        }
    }
    let cost = |v: &Value| -> Result<f64> {
        if v.is_null() {
            Ok(0.0)
        } else {
            v.as_f64()
                .filter(|n| n.is_finite() && *n >= 0.0)
                .ok_or_else(invalid)
        }
    };
    let usd = cost(&entry["estimatedCostUsd"])? + cost(&row["estimatedCostUsd"])?;
    if !usd.is_finite() {
        return Err(invalid());
    }
    entry["estimatedCostUsd"] = json!(usd);
    by_model[key] = entry;
    usage["byModel"] = by_model;
    Ok(json!({"lifetimeUsage":usage,"runtimeTurnCount":add(&meta["runtimeTurnCount"],&json!(1))?}))
}
fn now() -> Result<String> {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|_| invalid())
}
struct Scan {
    found: Option<Value>,
    length: u64,
    tail: Vec<u8>,
    last_complete: u64,

    prefix_sha256: String,
}
fn scan(
    file: &Path,
    id: &str,
    turn: &str,
    prefix_bytes: u64,
    cancel: Option<&AtomicBool>,
) -> Result<Scan> {
    let mut s = Scan {
        found: None,
        length: 0,
        tail: Vec::new(),
        last_complete: 0,

        prefix_sha256: String::new(),
    };
    let mut prefix = Sha256::new();
    if let Some((mut fd, before)) = files::open(file, u64::MAX)? {
        let mut block = [0u8; 65536];
        loop {
            log::check_cancel(cancel)?;
            let n = fd.read(&mut block).map_err(|_| StoreError::ReadFailed)?;
            if n == 0 {
                break;
            }

            prefix.update(&block[..(prefix_bytes.saturating_sub(s.length).min(n as u64) as usize)]);
            let mut start = 0;
            for i in 0..n {
                if block[i] == b'\n' {
                    if s.tail.len() + i - start > ROW_BYTES {
                        return Err(StoreError::UsageLimit);
                    }
                    s.tail.extend_from_slice(&block[start..i]);
                    if !s.tail.iter().all(u8::is_ascii_whitespace) {
                        let row = decode(&s.tail, ROW_BYTES)?;
                        if !row.is_object() {
                            return Err(invalid());
                        }
                        if row["id"] == turn && row["conversationId"] == id {
                            if s.found.is_some() {
                                return Err(StoreError::UsageConflict);
                            }
                            s.found = Some(row);
                        }
                    }
                    s.tail.clear();
                    start = i + 1;
                    s.last_complete = s.length + start as u64;
                }
            }
            if s.tail.len() + n - start > ROW_BYTES {
                return Err(StoreError::UsageLimit);
            }
            s.tail.extend_from_slice(&block[start..n]);
            s.length += n as u64;
        }
        if s.length != before.size || files::identity(file)?.as_ref() != Some(&before) {
            return Err(StoreError::UsageConflict);
        }
    }

    s.prefix_sha256 = format!("{:x}", prefix.finalize());
    Ok(s)
}
pub(crate) mod monthly;
mod outbox;
#[cfg(feature = "test-fixtures")]
impl ConversationStore {
    pub fn fixture_recover_legacy_usage(&self) -> Result<()> {
        crate::store_index::maintain(self.directory.parent().ok_or_else(invalid)?)?;
        recover(&self.directory)
    }
}

fn recover(directory: &Path) -> Result<()> {
    if let Some((intent, false)) = legacy_intent(directory)? {
        outbox::project_ready(directory, &outbox::ready(intent["ledgerRow"].clone())?)?;
    }
    Ok(())
}
pub(crate) fn legacy_intent(directory: &Path) -> Result<Option<(Value, bool)>> {
    let transaction = directory.join(INTENT_FILE);
    let Some(bytes) = files::read(&transaction, INTENT_BYTES)? else {
        return Ok(None);
    };
    let intent = decode(&bytes, INTENT_BYTES)?;
    let ledger = directory
        .parent()
        .ok_or_else(invalid)?
        .join("usage/requests.jsonl");
    let relative = LEDGER_RELATIVE;
    let prefix = integer(&intent["prefixBytes"])?;
    if !matches!(integer(&intent["schemaVersion"])?, 1 | 2)
        || intent["schemaVersion"].as_u64()
            != Some(
                intent["ledgerRow"]
                    .get("schemaVersion")
                    .and_then(Value::as_u64)
                    .unwrap_or(1),
            )
        || intent["ledgerRelative"] != relative
        || !intent["prefixBytes"].is_number()
        || !intent["prefixSha256"].as_str().is_some_and(|s| {
            s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
        || intent["ledgerRow"]["conversationId"] != intent["conversationId"]
    {
        return Err(invalid());
    }
    validate_row(&intent["ledgerRow"])?;
    let id = intent["conversationId"].as_str().ok_or_else(invalid)?;
    let mut matched = None;
    log::scan_records(&directory.join("index.jsonl"), None, |_, row| {
        if let Some(row) = row
            && row["id"] == id
            && matched.replace(counters(&row)).is_some()
        {
            return Err(StoreError::UsageConflict);
        }
        Ok(())
    })?;
    let current = matched.ok_or(StoreError::UsageConflict)?;
    if !equal(&current, &intent["before"])? && !equal(&current, &intent["after"])? {
        return Err(StoreError::UsageConflict);
    }
    if !equal(
        &next(&intent["before"], &intent["ledgerRow"])?,
        &intent["after"],
    )? {
        return Err(invalid());
    }
    let s = scan(
        &ledger,
        id,
        intent["ledgerRow"]["id"].as_str().ok_or_else(invalid)?,
        prefix,
        None,
    )?;
    if s.length < prefix || intent["prefixSha256"] != s.prefix_sha256 {
        return Err(StoreError::UsageConflict);
    }
    let line = intent["ledgerLine"]
        .as_str()
        .ok_or_else(invalid)?
        .as_bytes()
        .to_vec();
    if line.len() > ROW_BYTES
        || line.last() != Some(&b'\n')
        || line[..line.len() - 1].contains(&b'\n')
        || !equal(
            &decode(&line[..line.len() - 1], ROW_BYTES)?,
            &intent["ledgerRow"],
        )?
    {
        return Err(invalid());
    }
    if s.found
        .as_ref()
        .is_some_and(|v| !equal(v, &intent["ledgerRow"]).unwrap_or(false))
    {
        return Err(StoreError::UsageConflict);
    }
    if !s.tail.is_empty()
        && (s.found.is_some() || s.last_complete != prefix || !line.starts_with(&s.tail))
    {
        return Err(StoreError::UsageConflict);
    }
    // The legacy snapshot may already be ahead of the read-only ledger.
    Ok(Some((intent, s.found.is_some())))
}

#[cfg(test)]
mod pricing_tests {
    use super::*;

    #[test]
    fn a_native_stream_freezes_cny_cost_with_v2_attribution() {
        let amounts = json!({"inputTokens":5000,"outputTokens":0,"cacheReadTokens":0,
            "cacheWriteTokens":0,"totalTokens":5000});
        let usage: RuntimeTurnUsage = serde_json::from_value(json!({
            "usageScope":"runtime_turn","providerRequestCount":1,"inputTokens":5000,"totalTokens":5000,
            "requestBreakdown":[{
                "id":"provider-request","at":"2026-12-05T00:00:00Z","groupId":"cn","model":"glm-5.3",
                "usage":amounts,"estimatedCost":"0.04001","currency":"CNY","estimatedCostUsd":null,
                "pricingSource":"models.dev-reference","costBasis":"api_actual","catalogVersion":"2026-12-05"
            }]
        })).unwrap();
        let attribution =
            json!({"id":"stream-1","streamId":"stream-1","at":"2026-12-05T00:00:00Z"});
        let row = row("chat", &usage, &attribution).unwrap();
        assert_eq!(row["schemaVersion"], 2);
        assert_eq!(row["runId"], "stream-1");
        assert_eq!(row["currency"], "CNY");
        assert_eq!(row["estimatedCost"], "0.04001");
        assert!(row["estimatedCostUsd"].is_null());
        assert_eq!(row["catalogVersion"], "2026-12-05");
    }

    #[test]
    fn usage_ledger_contract_matches_protocol_json() {
        let raw: Value = serde_json::from_str(include_str!(
            "../../../packages/protocol/contracts/native-cli/usage-ledger-v1.json"
        ))
        .expect("parse usage-ledger-v1.json");
        assert_eq!(raw["schemaVersion"].as_u64(), Some(SCHEMA_VERSION));
        assert_eq!(raw["ledgerRelative"].as_str(), Some(LEDGER_RELATIVE));
        assert_eq!(raw["intentFile"].as_str(), Some(INTENT_FILE));
        assert_eq!(raw["limits"]["rowBytes"].as_u64(), Some(ROW_BYTES as u64));
        assert_eq!(
            raw["limits"]["intentBytes"].as_u64(),
            Some(INTENT_BYTES as u64)
        );
    }
}
