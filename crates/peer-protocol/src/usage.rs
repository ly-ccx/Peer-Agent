//! ADR 56 amounts and explicit scopes. Billing totals are never context capacity.
use crate::{
    DecimalAmount, Usd,
    model_pricing::{CostBasis, valid_currency, valid_pricing_source},
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UsageAmounts {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub total_tokens: u64,
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsagePurpose {
    #[default]
    Agent,
    CompactionSummary,
    InputPrediction,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "usageScope",
    rename = "provider_request",
    rename_all = "camelCase"
)]
pub struct ProviderRequestUsage {
    pub request_index: u64,
    pub request_purpose: UsagePurpose,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_fingerprint: Option<String>,
    #[serde(flatten)]
    pub amounts: UsageAmounts,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "usageScope", rename = "runtime_turn", rename_all = "camelCase")]
pub struct RuntimeTurnUsage {
    pub provider_request_count: u64,
    #[serde(flatten)]
    pub amounts: UsageAmounts,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub request_breakdown: Vec<RequestSpend>,
}

pub const MAX_REQUEST_BREAKDOWN_BYTES: usize = 128 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RequestSpend {
    /// Sent request options. These do not assert fulfillment or pricing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast_mode: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
    pub id: String,
    pub at: String,
    pub group_id: String,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_prompt_tokens: Option<u64>,
    pub usage: Option<UsageAmounts>,
    pub estimated_cost_usd: Option<Usd>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pricing_source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimated_cost: Option<DecimalAmount>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub catalog_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_basis: Option<CostBasis>,
}

impl RequestSpend {
    pub fn money(&self) -> Option<(&str, DecimalAmount)> {
        match (&self.currency, self.estimated_cost, self.estimated_cost_usd) {
            (Some(currency), Some(amount), _) => Some((currency, amount)),
            (None, None, Some(amount)) => Some(("USD", amount)),
            _ => None,
        }
    }

    fn valid_price(&self) -> bool {
        let money = self.money();
        money.is_some() == self.pricing_source.is_some()
            && self
                .pricing_source
                .as_deref()
                .is_none_or(valid_pricing_source)
            && self.currency.as_deref().is_none_or(valid_currency)
            && self
                .catalog_version
                .as_ref()
                .is_none_or(|v| !v.is_empty() && v.len() <= 128)
            && (self.estimated_cost.is_some() == self.currency.is_some())
            && match money {
                Some(("USD", amount)) => self.estimated_cost_usd == Some(amount),
                Some(_) => self.estimated_cost_usd.is_none(),
                None => self.estimated_cost_usd.is_none(),
            }
            && (money.is_none()
                || self.usage.is_some()
                || self.pricing_source.as_deref() == Some("provider_actual"))
    }
}

impl RuntimeTurnUsage {
    /// Public token summaries omit the Store's settlement detail.
    pub fn counts_only(&self) -> Self {
        Self {
            provider_request_count: self.provider_request_count,
            amounts: self.amounts.clone(),
            request_breakdown: Vec::new(),
        }
    }

    pub fn billable_observation(&self) -> bool {
        self.amounts.total_tokens > 0 || !self.request_breakdown.is_empty()
    }

    pub fn valid_breakdown(&self) -> bool {
        let requests = &self.request_breakdown;
        let mut ids = HashSet::new();
        requests.len() as u64 <= self.provider_request_count
            && requests.iter().all(|r| {
                !r.id.is_empty()
                    && r.id.len() <= 64
                    && ids.insert(&r.id)
                    && !r.at.is_empty()
                    && r.at.len() <= 64
                    && !r.group_id.is_empty()
                    && r.group_id.len() <= 200
                    && !r.model.is_empty()
                    && r.model.len() <= 512
                    && r.model_version.as_ref().is_none_or(|v| v.len() <= 128)
                    && r.raw_prompt_tokens
                        .is_none_or(|n| n <= 9_007_199_254_740_991)
                    && r.valid_price()
                    && r.usage.as_ref().is_none_or(|u| {
                        [
                            u.input_tokens,
                            u.output_tokens,
                            u.cache_read_tokens,
                            u.cache_write_tokens,
                        ]
                        .into_iter()
                        .try_fold(0u64, u64::checked_add)
                            == Some(u.total_tokens)
                            && u.total_tokens <= 9_007_199_254_740_991
                    })
            })
            && serde_json::to_vec(requests)
                .is_ok_and(|data| data.len() <= MAX_REQUEST_BREAKDOWN_BYTES)
    }
}
