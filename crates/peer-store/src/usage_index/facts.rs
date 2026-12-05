use super::Source;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Fact {
    pub event_id: Option<String>,
    pub upstream_key: Option<String>,
    pub conversation_id: Option<String>,
    pub at: String,
    pub runtime_kind: Option<String>,
    pub bot_id: Option<String>,
    pub workspace_id: Option<String>,
    pub matter_id: Option<String>,
    pub group_id: Option<String>,
    pub account_scope: Option<String>,
    pub account_usage_revision: Option<String>,
    pub run_id: Option<String>,
    pub attempt_id: Option<String>,
    pub turns: Option<u64>,
    pub provider_request_count: Option<u64>,
    pub detail_count: usize,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub estimated_cost_usd: Option<f64>,
    pub missing_prices: Option<u64>,
}
fn id(v: &Value) -> Option<String> {
    v.as_str()
        .filter(|s| {
            (1..=256).contains(&s.len())
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_:.@/".contains(&b))
        })
        .map(str::to_owned)
}
fn n(v: &Value) -> Result<u64, ()> {
    v.as_u64().filter(|&n| n <= 9_007_199_254_740_991).ok_or(())
}
fn price(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|n| n.is_finite() && *n >= 0.)
}
fn optional(v: &Value) -> Result<u64, ()> {
    if v.is_null() { Ok(0) } else { n(v) }
}
fn at(v: &Value) -> Result<String, ()> {
    chrono::DateTime::parse_from_rfc3339(v.as_str().ok_or(())?)
        .map(|d| {
            d.to_utc()
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
        })
        .map_err(|_| ())
}
pub(super) fn project(source: Source, v: &Value) -> Result<Option<Fact>, ()> {
    let mut f = Fact::default();
    match source {
        Source::Peer => {
            let is_turn = v["usageScope"] == "runtime_turn";
            let request = matches!(v["usageScope"].as_str(), None | Some("provider_request"))
                && v.get("schemaVersion").is_none_or(|n| n == 1);
            if !is_turn && !request {
                return Ok(None);
            }
            match v.get("schemaVersion").and_then(Value::as_u64) {
                Some(2) if peer_protocol::valid_runtime_usage_attribution(v) => (),
                Some(1) | None
                    if v.get("schemaVersion").is_none_or(|n| n == 1)
                        && peer_protocol::RUNTIME_USAGE_FIELDS
                            .iter()
                            .all(|k| v.get(*k).is_none()) => {}
                _ => return Err(()),
            }
            f.at = at(&v["at"])?;
            f.event_id = Some(id(&v["id"]).ok_or(())?);
            f.conversation_id = Some(id(&v["conversationId"]).ok_or(())?);
            f.runtime_kind = id(&v["runtimeKind"]);
            f.bot_id = id(&v["botId"]);
            f.workspace_id = id(&v["workspaceId"]);
            f.matter_id = id(&v["matterId"]);
            f.group_id = id(&v["groupId"]).or_else(|| {
                let model = id(&v["modelProviderId"])?;
                let (group, _) = model.split_once("::")?;
                (!group.is_empty()).then(|| group.to_owned())
            });
            f.account_scope = id(&v["accountScope"]);
            f.account_usage_revision = id(&v["accountUsageRevision"]);
            f.run_id = id(&v["runId"]);
            f.attempt_id = id(&v["attemptId"]);
            f.turns = is_turn.then_some(1);
            let count = if request && v["providerRequestCount"].is_null() {
                1
            } else {
                n(&v["providerRequestCount"])?
            };
            if count == 0 {
                return Err(());
            }
            if count == 1
                && v["schemaVersion"] == 2
                && v["source"] == "runtime_protocol"
                && let (Some(instance), Some(session), Some(event)) = (
                    id(&v["runtimeInstanceId"]),
                    id(&v["upstreamSessionId"]),
                    id(&v["upstreamEventId"]),
                )
            {
                f.upstream_key = Some(serde_json::json!([instance, session, event]).to_string());
            }
            f.provider_request_count = Some(count);
            f.input_tokens = n(&v["inputTokens"])?;
            f.output_tokens = n(&v["outputTokens"])?;
            f.cache_read_tokens = optional(&v["cacheReadTokens"])?;
            f.cache_write_tokens = optional(&v["cacheWriteTokens"])?;
            f.estimated_cost_usd = price(&v["estimatedCostUsd"]);
            let details = v["requestBreakdown"].as_array();
            f.detail_count = details.map_or(0, Vec::len);
            if f.detail_count as u64 > count {
                return Err(());
            }
            f.missing_prices = if let Some(details) = details {
                Some(
                    count
                        - details
                            .iter()
                            .filter(|detail| price(&detail["estimatedCostUsd"]).is_some())
                            .count() as u64,
                )
            } else if f.estimated_cost_usd.is_none() {
                Some(count)
            } else {
                None
            };
        }
        Source::Claude => {
            if v["type"] != "assistant" || v["message"]["usage"].is_null() {
                return Ok(None);
            }
            f.at = at(&v["timestamp"])?;
            f.event_id = Some(id(&v["message"]["id"]).ok_or(())?);
            f.conversation_id = id(&v["sessionId"]);
            if let Some(session) = &f.conversation_id {
                f.upstream_key =
                    Some(serde_json::json!(["local:claude", session, f.event_id]).to_string());
            }
            f.runtime_kind = Some("claude_code".into());
            let u = &v["message"]["usage"];
            f.input_tokens = n(&u["input_tokens"])?;
            f.output_tokens = n(&u["output_tokens"])?;
            f.cache_read_tokens = optional(&u["cache_read_input_tokens"])?;
            f.cache_write_tokens = optional(&u["cache_creation_input_tokens"])?;
            f.provider_request_count = Some(1);
            f.missing_prices = Some(1);
        }
        Source::Codex => {
            if v["type"] != "event_msg" || v["payload"]["type"] != "token_count" {
                return Ok(None);
            }
            let u = &v["payload"]["info"]["total_token_usage"];
            if u.is_null() {
                return Ok(None);
            }
            f.at = at(&v["timestamp"])?;
            f.runtime_kind = Some("codex".into());
            f.cache_read_tokens = optional(&u["cached_input_tokens"])?;
            f.input_tokens = n(&u["input_tokens"])?
                .checked_sub(f.cache_read_tokens)
                .ok_or(())?;
            f.output_tokens = n(&u["output_tokens"])?;
            // The scanner subtracts a prior confirmed observation on this file generation.
        }
    }
    Ok(Some(f))
}
