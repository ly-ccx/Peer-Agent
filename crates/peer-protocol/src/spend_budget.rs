use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpendAnchorSource {
    AiStudioBrowser,
    Manual,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChannelSpendAnchor {
    pub period_key: String,
    pub amount_usd: Usd,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub monthly_limit_usd: Option<Usd>,
    pub captured_at_utc: String,
    pub source: SpendAnchorSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_label: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpendBudgetPolicy {
    #[default]
    WarnOnly,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChannelSpendBudgetConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub monthly_limit_usd: Option<Usd>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reset_timezone: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warn_thresholds: Option<[f64; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub policy: Option<SpendBudgetPolicy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shared_project_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anchor: Option<ChannelSpendAnchor>,
}

/// Exact, nonnegative decimal USD. Serialized as a canonical decimal string.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct DecimalAmount(rust_decimal::Decimal);

pub use DecimalAmount as Usd;

impl DecimalAmount {
    pub const ZERO: Self = Self(rust_decimal::Decimal::ZERO);

    pub fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
        if value.is_empty()
            || value.len() > 64
            || value.matches('.').count() > 1
            || !value.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        {
            return None;
        }
        rust_decimal::Decimal::from_str_exact(value).ok().map(Self)
    }

    pub fn checked_add(self, other: Self) -> Option<Self> {
        self.0.checked_add(other.0).map(Self)
    }

    pub fn checked_sub(self, other: Self) -> Option<Self> {
        self.0
            .checked_sub(other.0)
            .filter(|value| !value.is_sign_negative())
            .map(Self)
    }

    pub fn from_rate(rate: Self, tokens: u64) -> Option<Self> {
        rate.0
            .checked_mul(tokens.into())?
            .checked_div(1_000_000u64.into())
            .map(Self)
    }

    pub fn from_number(value: &serde_json::Number) -> Option<Self> {
        let text = value.to_string();
        Self::parse(&text).or_else(|| {
            let number = rust_decimal::Decimal::from_scientific(&text).ok()?;
            (!number.is_sign_negative()).then_some(Self(number))
        })
    }

    pub fn as_f64(self) -> f64 {
        use rust_decimal::prelude::ToPrimitive;
        self.0
            .to_f64()
            .expect("Decimal is representable as finite f64")
    }
}

impl Serialize for DecimalAmount {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0.normalize().to_string())
    }
}

impl<'de> Deserialize<'de> for DecimalAmount {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Input {
            Text(String),
            Number(serde_json::Number),
        }
        match Input::deserialize(deserializer)? {
            Input::Text(text) => Self::parse(&text),
            Input::Number(number) => Self::from_number(&number),
        }
        .ok_or_else(|| serde::de::Error::custom("invalid nonnegative decimal amount"))
    }
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetLimitSource {
    Configured,
    Anchor,
    None,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetSourceKind {
    LocalEstimate,
    AnchorPlusLocal,
    ManualAnchorPlusLocal,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetScope {
    ChannelGroup,
    SharedProject,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetCoverage {
    Complete,
    Partial,
    None,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetAlert {
    Normal,
    Warning,
    Critical,
    Exceeded,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelLocalBudgetSnapshot {
    pub group_id: String,
    pub period_key: String,
    pub reset_timezone: String,
    pub window_start_utc: String,
    pub window_end_utc: String,
    pub next_reset_at_utc: String,
    pub effective_limit_usd: Option<Usd>,
    pub limit_source: BudgetLimitSource,
    pub estimated_spend_usd: Option<Usd>,
    pub local_delta_spend_usd: Option<Usd>,
    pub anchor: Option<ChannelSpendAnchor>,
    pub anchor_active: bool,
    pub anchor_expired: bool,
    pub source_kind: BudgetSourceKind,
    pub scope_label: BudgetScope,
    pub coverage: BudgetCoverage,
    pub unpriced_request_count: u64,
    pub truncated: bool,
    pub percent_used: Option<f64>,
    pub alert_level: BudgetAlert,
    pub pricing_note: Option<&'static str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelBudgetView {
    pub revision: String,
    pub config: Option<ChannelSpendBudgetConfig>,
    pub period_key: String,
    pub local_budget: Option<ChannelLocalBudgetSnapshot>,
}
