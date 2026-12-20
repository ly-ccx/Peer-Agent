//! Collapse gateway and driver request observations before turn settlement.
use crate::usage_accounting::{RequestMetadata, RuntimeUsageAccounting, UsageSnapshot};
use peer_protocol::UsageAmounts;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

use super::{GrantIdentity, Route};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsageSource {
    Gateway,
    ExternalDriver,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GatewayUsageEvent {
    pub identity: GrantIdentity,
    /// The upstream response object's ID, or the response's x-peer-request-id
    /// when the upstream omits it. A driver must observe that same ID.
    pub request_id: String,
    pub model: String,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub amounts: UsageAmounts,
    pub source: UsageSource,
}

impl GatewayUsageEvent {
    pub fn usage_dedup_key(&self) -> String {
        // The first three IDs cannot contain the separator, and the final
        // two fields are decimal counts. Model names are preserved verbatim.
        let fields = format!(
            "{}|{}|{}|{}|{}|{}",
            self.identity.run_id,
            self.identity.attempt_id,
            self.request_id,
            self.model,
            self.prompt_tokens,
            self.completion_tokens
        );
        format!("{:x}", Sha256::digest(fields.as_bytes()))
    }
}

/// Owned by Core for the attempt, including late observations before settlement.
/// Takes both sources before the existing RuntimeTurnUsage ledger is settled.
pub struct UsageObservations {
    identity: GrantIdentity,
    requests: HashMap<String, usize>,
    events: Vec<GatewayUsageEvent>,
    accounting: RuntimeUsageAccounting,
}

impl UsageObservations {
    pub fn new(identity: GrantIdentity) -> Self {
        Self {
            identity,
            requests: HashMap::new(),
            events: Vec::new(),
            accounting: RuntimeUsageAccounting::default(),
        }
    }

    pub fn deduplicate_usage_observation(
        &mut self,
        event: &GatewayUsageEvent,
    ) -> Result<bool, &'static str> {
        if event.identity != self.identity || !valid_request_id(&event.request_id) {
            return Err("gateway_usage_scope_mismatch");
        }
        let mut event = event.clone();
        let amounts = &mut event.amounts;
        let with_read = amounts.input_tokens.checked_add(amounts.cache_read_tokens);
        let all_input = with_read.and_then(|n| n.checked_add(amounts.cache_write_tokens));
        if ![with_read, all_input, Some(amounts.input_tokens)].contains(&Some(event.prompt_tokens))
            || amounts.output_tokens != event.completion_tokens
        {
            return Err("gateway_usage_invalid");
        }
        amounts.total_tokens = all_input
            .and_then(|n| n.checked_add(amounts.output_tokens))
            .filter(|n| *n <= 9_007_199_254_740_991)
            .ok_or("gateway_usage_invalid")?;
        if let Some(&index) = self.requests.get(&event.request_id) {
            let previous = &self.events[index];
            if previous.usage_dedup_key() != event.usage_dedup_key() {
                return Err("gateway_usage_conflict");
            }
            if previous.source == UsageSource::ExternalDriver
                && event.source == UsageSource::Gateway
            {
                // Drivers may see the same raw counts but lack cache detail.
                // Prefer the direct provider observation in either arrival order.
                if event.amounts != previous.amounts {
                    let mut accounting = RuntimeUsageAccounting::default();
                    for (offset, saved) in self.events.iter().enumerate() {
                        observe(
                            &mut accounting,
                            if offset == index { &event } else { saved },
                        )?;
                    }
                    self.accounting = accounting;
                }
                self.events[index] = event;
            } else if previous.source == event.source && previous.amounts != event.amounts {
                return Err("gateway_usage_conflict");
            }
            return Ok(false);
        }
        observe(&mut self.accounting, &event)?;
        self.requests
            .insert(event.request_id.clone(), self.events.len());
        self.events.push(event);
        Ok(true)
    }

    pub fn snapshot(&self) -> UsageSnapshot {
        self.accounting.snapshot()
    }
}

fn observe(
    accounting: &mut RuntimeUsageAccounting,
    event: &GatewayUsageEvent,
) -> Result<(), &'static str> {
    accounting.observe_request(
        Some(event.amounts.clone()),
        RequestMetadata {
            fingerprint: Some(&event.usage_dedup_key()),
            ..RequestMetadata::default()
        },
        None,
    )
}

pub(super) fn valid_request_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 512
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-:".contains(&b))
}

#[derive(Default)]
pub(super) struct ProviderUsage {
    id: Option<String>,
    usage: Map<String, Value>,
}

impl ProviderUsage {
    pub(super) fn observe(&mut self, route: Route, value: &Value) {
        let observation = match value["type"].as_str() {
            Some("message_start") if route == Route::Messages => &value["message"],
            Some("response.created" | "response.completed" | "response.incomplete")
                if route == Route::Responses =>
            {
                &value["response"]
            }
            _ => value,
        };
        if self.id.is_none() {
            self.id = observation["id"]
                .as_str()
                .filter(|id| valid_request_id(id))
                .map(str::to_owned);
        }
        if let Some(usage) = observation["usage"].as_object() {
            self.usage
                .extend(usage.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
    }

    pub(super) fn provider_cost(&self) -> Option<peer_protocol::model_pricing::Quote> {
        let cost = self.usage.get("cost")?;
        let currency = self
            .usage
            .get("currency")
            .or_else(|| self.usage.get("cost_currency"))?
            .as_str()?;
        let amount = cost
            .as_number()
            .and_then(peer_protocol::DecimalAmount::from_number)
            .or_else(|| cost.as_str().and_then(peer_protocol::DecimalAmount::parse))?;
        peer_protocol::model_pricing::Quote::provider_actual(amount, currency)
    }

    pub(super) fn event(
        self,
        route: Route,
        identity: &GrantIdentity,
        model: &str,
        fallback_id: &str,
    ) -> Option<GatewayUsageEvent> {
        let (prompt, completion) = match route {
            Route::Chat => ("prompt_tokens", "completion_tokens"),
            Route::Responses | Route::Messages => ("input_tokens", "output_tokens"),
        };
        let safe = |field: &str| {
            self.usage
                .get(field)?
                .as_u64()
                .filter(|n| *n <= 9_007_199_254_740_991)
        };
        let prompt_tokens = safe(prompt)?;
        let completion_tokens = safe(completion)?;
        let cached = |keys: &[&str]| -> Option<u64> {
            let mut value = None;
            for key in keys {
                if self.usage.contains_key(*key) {
                    value = Some(safe(key)?);
                    break;
                }
            }
            Some(value.unwrap_or(0))
        };
        let cache_read_tokens = match route {
            Route::Chat | Route::Responses => {
                let details = format!("{prompt}_details");
                match self
                    .usage
                    .get(&details)
                    .and_then(|v| v.get("cached_tokens"))
                {
                    Some(count) => count.as_u64()?,
                    None => cached(&["prompt_cache_hit_tokens", "prompt_cache_hit"])?,
                }
            }
            Route::Messages => cached(&["cache_read_input_tokens"])?,
        };
        let cache_write_tokens =
            cached(&["cache_creation_input_tokens", "cache_write_input_tokens"])?;
        let input_tokens = match route {
            Route::Messages => prompt_tokens,
            Route::Chat | Route::Responses => prompt_tokens.checked_sub(cache_read_tokens)?,
        };
        let total_tokens = [
            input_tokens,
            completion_tokens,
            cache_read_tokens,
            cache_write_tokens,
        ]
        .into_iter()
        .try_fold(0u64, |sum, n| {
            sum.checked_add(n).filter(|n| *n <= 9_007_199_254_740_991)
        })?;
        Some(GatewayUsageEvent {
            identity: identity.clone(),
            request_id: self.id.unwrap_or_else(|| fallback_id.to_owned()),
            model: model.to_owned(),
            prompt_tokens,
            completion_tokens,
            amounts: UsageAmounts {
                input_tokens,
                output_tokens: completion_tokens,
                cache_read_tokens,
                cache_write_tokens,
                total_tokens,
            },
            source: UsageSource::Gateway,
        })
    }
}
