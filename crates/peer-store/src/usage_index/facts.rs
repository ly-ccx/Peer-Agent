use super::Source;
use peer_protocol::{
    DecimalAmount, UsageAmounts,
    model_pricing::{CostBasis, PricingContext, PricingDimensions, catalog_quote, valid_currency},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Fact {
    pub event_id: Option<String>,
    pub upstream_key: Option<String>,
    pub upstream_session_id: Option<String>,
    pub conversation_id: Option<String>,
    pub at: String,
    pub runtime_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_channel: Option<String>,
    #[serde(default)]
    pub protocol_calls: u64,
    #[serde(default)]
    pub unsplit_tokens: u64,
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
    pub estimated_cost: Option<DecimalAmount>,
    pub currency: Option<String>,
    pub model: Option<String>,
    pub model_provider_id: Option<String>,
    pub role: Option<String>,
    pub cost_basis: Option<CostBasis>,
    pub pricing_source: Option<String>,
    pub catalog_version: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub costs: Vec<Cost>,
    pub missing_prices: Option<u64>,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Cost {
    pub currency: String,
    pub amount: DecimalAmount,
    pub basis: CostBasis,
}

fn money(v: &Value, default: CostBasis) -> Option<Cost> {
    let basis = basis(v).unwrap_or(default);
    if v["currency"].is_null() && v["estimatedCost"].is_null() {
        return Some(Cost {
            currency: "USD".into(),
            amount: price(&v["estimatedCostUsd"])?,
            basis,
        });
    }
    let currency = v["currency"]
        .as_str()
        .filter(|c| valid_currency(c))?
        .to_owned();
    let amount = price(&v["estimatedCost"])?;
    Some(Cost {
        currency,
        amount,
        basis,
    })
}

fn basis(v: &Value) -> Option<CostBasis> {
    match v["costBasis"].as_str()? {
        "api_actual" => Some(CostBasis::ApiActual),
        "subscription_equivalent" => Some(CostBasis::SubscriptionEquivalent),
        _ => None,
    }
}

pub(super) fn codex_context(v: &Value, model: &mut Option<String>, session: &mut Option<String>) {
    let payload = &v["payload"];
    match v["type"].as_str() {
        Some("session_meta") => {
            if let Some(value) = id(&payload["id"]).or_else(|| id(&payload["session_id"])) {
                if session.as_ref().is_some_and(|previous| *previous != value) {
                    *model = None;
                }
                *session = Some(value);
            }
            if let Some(value) = id(&payload["model"]).or_else(|| id(&payload["info"]["model"])) {
                *model = Some(value);
            }
        }
        Some("turn_context") => {
            if let Some(value) = id(&payload["model"]).or_else(|| id(&payload["info"]["model"])) {
                *model = Some(value);
            }
        }
        Some("event_msg") if payload["type"] == "token_count" => {
            if let Some(value) = id(&payload["info"]["model"]) {
                *model = Some(value);
            }
        }
        _ => {}
    }
}

/// Classify a bounded prefix of an oversized Codex record. The writer emits
/// the envelope and event discriminants before large message payloads. An
/// unrecognized or incomplete prefix remains potentially relevant to usage.
pub(super) fn codex_non_usage_prefix(prefix: &[u8]) -> bool {
    use serde::de::{DeserializeSeed, Error, IgnoredAny, MapAccess, Visitor};

    struct Discriminator<'a> {
        ignored: &'a mut bool,
        envelope: bool,
    }

    impl<'de> DeserializeSeed<'de> for Discriminator<'_> {
        type Value = ();

        fn deserialize<D: serde::Deserializer<'de>>(self, input: D) -> Result<(), D::Error> {
            input.deserialize_map(self)
        }
    }

    impl<'de> Visitor<'de> for Discriminator<'_> {
        type Value = ();

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a Codex log record header")
        }

        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<(), M::Error> {
            let mut event = false;
            while let Some(key) = map.next_key::<String>()? {
                match key.as_str() {
                    "type" => {
                        let kind = map.next_value::<String>()?;
                        if self.envelope && kind == "event_msg" {
                            event = true;
                            continue;
                        }
                        *self.ignored = if self.envelope {
                            matches!(kind.as_str(), "response_item" | "compacted")
                        } else {
                            kind != "token_count"
                        };
                        return Err(M::Error::custom("Codex record header classified"));
                    }
                    "payload" if event => {
                        return map.next_value_seed(Discriminator {
                            ignored: self.ignored,
                            envelope: false,
                        });
                    }
                    _ => {
                        map.next_value::<IgnoredAny>()?;
                    }
                }
            }
            Ok(())
        }
    }

    let mut ignored = false;
    let _ = Discriminator {
        ignored: &mut ignored,
        envelope: true,
    }
    .deserialize(&mut serde_json::Deserializer::from_slice(prefix));
    ignored
}

/// Classify a bounded prefix of an oversized Antigravity transcript record.
/// Only top-level `"PLANNER_RESPONSE"` entries carry token usage; large
/// `USER_INPUT`, `TOOL_RESULT`, `CHECKPOINT`, or other non-planner entries are
/// skipped without marking the file damaged. An unrecognized or incomplete
/// prefix remains potentially relevant to usage.
pub(super) fn antigravity_non_usage_prefix(prefix: &[u8]) -> bool {
    use serde::de::{DeserializeSeed, Error, IgnoredAny, MapAccess, Visitor};

    struct Discriminator<'a> {
        ignored: &'a mut bool,
    }

    impl<'de> DeserializeSeed<'de> for Discriminator<'_> {
        type Value = ();

        fn deserialize<D: serde::Deserializer<'de>>(self, input: D) -> Result<(), D::Error> {
            input.deserialize_map(self)
        }
    }

    impl<'de> Visitor<'de> for Discriminator<'_> {
        type Value = ();

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("an Antigravity transcript record header")
        }

        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<(), M::Error> {
            while let Some(key) = map.next_key::<String>()? {
                if key == "type" {
                    let kind = map.next_value::<String>()?;
                    *self.ignored = !kind.is_empty() && kind != "PLANNER_RESPONSE";
                    return Err(M::Error::custom("Antigravity record header classified"));
                }
                map.next_value::<IgnoredAny>()?;
            }
            Ok(())
        }
    }

    let mut ignored = false;
    let _ = Discriminator {
        ignored: &mut ignored,
    }
    .deserialize(&mut serde_json::Deserializer::from_slice(prefix));
    ignored
}

impl Fact {
    pub fn price_subscription(&mut self, source: Source, dimensions: PricingDimensions) {
        self.cost_basis = Some(CostBasis::SubscriptionEquivalent);
        let provider = match source {
            Source::Codex => Some("openai"),
            Source::Claude => Some("anthropic"),
            Source::Antigravity => None,
            Source::Peer => return,
        };
        let quote = self.model.as_deref().and_then(|model| {
            catalog_quote(
                provider,
                model,
                &self.at,
                &UsageAmounts {
                    input_tokens: self.input_tokens,
                    output_tokens: self.output_tokens,
                    cache_read_tokens: self.cache_read_tokens,
                    cache_write_tokens: self.cache_write_tokens,
                    total_tokens: self.input_tokens
                        + self.output_tokens
                        + self.cache_read_tokens
                        + self.cache_write_tokens,
                },
                &PricingContext {
                    dimensions,
                    ..PricingContext::default()
                },
            )
        });
        self.missing_prices = Some(u64::from(quote.is_none()));
        if let Some(quote) = quote.filter(|quote| quote.currency == "USD") {
            self.estimated_cost_usd = Some(quote.amount.as_f64());
            self.estimated_cost = Some(quote.amount);
            self.catalog_version = quote.catalog_version.map(str::to_owned);
            self.pricing_source = Some(quote.source.to_owned());
            self.currency = Some(quote.currency.clone());
            self.costs.push(Cost {
                currency: quote.currency,
                amount: quote.amount,
                basis: CostBasis::SubscriptionEquivalent,
            });
        }
    }
}
fn valid_id(s: &str) -> Option<String> {
    ((1..=256).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_:.@/".contains(&b)))
    .then(|| s.to_owned())
}
fn id(v: &Value) -> Option<String> {
    v.as_str().and_then(valid_id)
}
fn n(v: &Value) -> Result<u64, ()> {
    v.as_u64().filter(|&n| n <= 9_007_199_254_740_991).ok_or(())
}
fn price(v: &Value) -> Option<DecimalAmount> {
    v.as_number()
        .and_then(DecimalAmount::from_number)
        .or_else(|| v.as_str().and_then(DecimalAmount::parse))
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
pub(super) fn project(
    source: Source,
    v: &Value,
    conversation_hint: Option<&str>,
) -> Result<Option<Fact>, ()> {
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
                // Old product-specific ACP kinds are accepted on read only,
                // with the same full v2 attribution validation.
                Some(2)
                    if crate::usage_queries::legacy_acp_receipt(v)
                        .as_ref()
                        .is_some_and(peer_protocol::valid_runtime_usage_attribution) => {}
                Some(1) | None
                    if v.get("schemaVersion").is_none_or(|n| n == 1)
                        && peer_protocol::RUNTIME_USAGE_FIELDS
                            .iter()
                            .all(|k| v.get(*k).is_none()) => {}
                _ => return Err(()),
            }
            f.at = at(&v["at"])?;
            f.event_id = Some(id(&v["id"]).ok_or(())?);
            if !crate::usage_ledger::monthly::unscoped_legacy(v) {
                f.conversation_id = Some(id(&v["conversationId"]).ok_or(())?);
            }
            f.runtime_channel = crate::usage_queries::runtime_channel(v).and_then(valid_id);
            f.runtime_kind = id(&v["runtimeKind"]).map(|kind| {
                match crate::usage_queries::canonical_runtime(&kind) {
                    "antigravity" | "cursor" | "opencode" | "pi" => "acp".into(),
                    k => k.to_owned(),
                }
            });
            f.unsplit_tokens = crate::usage_queries::unsplit_tokens(v);
            f.protocol_calls =
                u64::from(v["runtimeKind"] == "acp" && v["requestCountBasis"] == "acp_prompt");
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
            f.upstream_session_id = id(&v["upstreamSessionId"]);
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
            f.model_provider_id = id(&v["modelProviderId"]);
            f.model = id(&v["model"]).or_else(|| {
                f.model_provider_id
                    .as_deref()?
                    .split_once("::")
                    .map(|(_, model)| model.to_owned())
            });
            f.role = id(&v["role"]);
            f.pricing_source = id(&v["pricingSource"]);
            f.catalog_version = id(&v["catalogVersion"]);
            let fallback_basis = CostBasis::ApiActual;
            let default_basis = basis(v).unwrap_or(fallback_basis);
            f.cost_basis = Some(default_basis);
            let amount = money(v, default_basis);
            f.estimated_cost_usd = price(&v["estimatedCostUsd"]).map(DecimalAmount::as_f64);
            f.estimated_cost = amount.as_ref().map(|m| m.amount);
            f.currency = amount.as_ref().map(|m| m.currency.clone());
            let details = v["requestBreakdown"].as_array();
            f.detail_count = details.map_or(0, Vec::len);
            if f.detail_count as u64 > count {
                return Err(());
            }
            if let Some(details) = details.filter(|details| !details.is_empty()) {
                f.costs = details
                    .iter()
                    .filter_map(|detail| money(detail, default_basis))
                    .collect();
                f.missing_prices = Some(count - f.costs.len() as u64);
                if basis(v).is_none() && f.costs.iter().any(|cost| cost.basis != fallback_basis) {
                    f.cost_basis = None;
                }
            } else if let Some(amount) = amount {
                f.costs.push(amount);
            } else {
                f.missing_prices = Some(count);
            }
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
            f.model = id(&v["message"]["model"]);
            let u = &v["message"]["usage"];
            f.input_tokens = n(&u["input_tokens"])?;
            f.output_tokens = n(&u["output_tokens"])?;
            f.cache_read_tokens = optional(&u["cache_read_input_tokens"])?;
            f.cache_write_tokens = optional(&u["cache_creation_input_tokens"])?;
            f.provider_request_count = Some(1);
            let cache_write_one_hour = if u["cache_creation"].is_null() {
                Some(0) // Claude's default cache TTL is five minutes.
            } else {
                Some(optional(&u["cache_creation"]["ephemeral_1h_input_tokens"])?)
            };
            f.price_subscription(
                source,
                PricingDimensions {
                    cache_write_one_hour,
                    ..PricingDimensions::default()
                },
            );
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
            f.event_id =
                id(&v["payload"]["info"]["event_id"]).or_else(|| id(&v["payload"]["event_id"]));
            f.cache_read_tokens = optional(&u["cached_input_tokens"])?;
            f.input_tokens = n(&u["input_tokens"])?
                .checked_sub(f.cache_read_tokens)
                .ok_or(())?;
            f.output_tokens = n(&u["output_tokens"])?;
            f.cache_write_tokens = optional(&u["cache_write_input_tokens"])?;
            // The scanner subtracts a prior confirmed observation on this file generation.
        }
        Source::Antigravity => {
            if v["type"] != "PLANNER_RESPONSE"
                || (v["input_tokens"].is_null() && v["output_tokens"].is_null())
            {
                return Ok(None);
            }
            f.at = at(&v["created_at"])?;
            let step = n(&v["step_index"])?;
            let event_id = format!("step-{step}");
            f.event_id = Some(event_id.clone());
            f.conversation_id = conversation_hint
                .and_then(valid_id)
                .or_else(|| id(&v["conversation_id"]));
            if let Some(session) = &f.conversation_id {
                f.upstream_key =
                    Some(serde_json::json!(["local:antigravity", session, event_id]).to_string());
            }
            f.runtime_kind = Some("antigravity".into());
            f.model = id(&v["model"]);
            f.input_tokens = optional(&v["input_tokens"])?;
            f.output_tokens = optional(&v["output_tokens"])?;
            f.cache_read_tokens = optional(&v["cache_read_tokens"])?;
            f.cache_write_tokens = optional(&v["cache_write_tokens"])?;
            if f.input_tokens == 0
                && f.output_tokens == 0
                && f.cache_read_tokens == 0
                && f.cache_write_tokens == 0
            {
                return Ok(None);
            }
            f.provider_request_count = Some(1);
            f.price_subscription(source, PricingDimensions::default());
        }
    }
    Ok(Some(f))
}
