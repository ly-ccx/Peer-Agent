//! Offline catalog lookup and per-request decimal token settlement.
use crate::{DecimalAmount, UsageAmounts};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, sync::LazyLock};

const BUNDLED: &str = include_str!("../../../packages/protocol/src/model-pricing-catalog.json");

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanonicalModelKey {
    pub provider: Option<String>,
    pub model: String,
}

fn provider_alias(name: &str) -> &str {
    match name {
        "codex" | "openai-codex" | "chatgpt" => "openai",
        "claude" | "claude_code" => "anthropic",
        "gemini" => "google",
        "vertex" => "google-vertex",
        "bedrock" => "amazon-bedrock",
        "x-ai" => "xai",
        "glm" | "zhipu" => "zhipuai",
        "moonshot" => "moonshotai",
        "opencode-go-openai" | "opencode-go-anthropic" => "opencode-go",
        "kimi" => "moonshotai",
        "qwen" | "dashscope" => "alibaba",
        "openai-compatible" | "custom" | "antigravity" | "antigravity-acp" | "antigravity_acp" => {
            ""
        }
        other => other,
    }
}

fn split_model<'a>(provider_hint: Option<&str>, raw: &'a str) -> (Option<String>, &'a str) {
    let mut provider = provider_hint
        .map(|hint| provider_alias(&hint.trim().to_ascii_lowercase()).to_owned())
        .filter(|hint| !hint.is_empty());
    let mut model = raw;
    while let Some((prefix, remainder)) = model.split_once('/') {
        if prefix != "models" {
            let alias = provider_alias(prefix);
            if !matches!(
                alias,
                "openai"
                    | "anthropic"
                    | "google"
                    | "google-vertex"
                    | "openrouter"
                    | "opencode-go"
                    | "amazon-bedrock"
                    | "xai"
                    | "deepseek"
                    | "zhipuai"
                    | "zai"
                    | "moonshotai"
                    | "moonshotai-cn"
                    | "alibaba"
                    | "alibaba-cn"
            ) {
                break;
            }
            provider.get_or_insert_with(|| alias.to_owned());
        }
        model = remainder;
    }
    if provider.as_deref() == Some("opencode-go")
        && let Some(minimax) = model.strip_prefix("minimax/")
        && (minimax.starts_with("minimax-") || minimax.starts_with("minimax_"))
    {
        model = minimax;
    }
    (provider, model)
}

pub fn canonicalize_model_id(provider_hint: Option<&str>, raw_model: &str) -> CanonicalModelKey {
    let raw = raw_model.trim().to_ascii_lowercase();
    let (provider, model) = split_model(provider_hint, &raw);
    CanonicalModelKey {
        provider,
        model: separator_key(without_date(model)),
    }
}

fn without_date(id: &str) -> &str {
    if let Some((stem, date)) = id.rsplit_once(['-', '@', '_'])
        && date.len() == 8
        && date.starts_with("20")
        && date.bytes().all(|b| b.is_ascii_digit())
    {
        return stem;
    }
    if let Some(split) = id.len().checked_sub(11)
        && let (Some(stem), Some(tail)) = (id.get(..split), id.get(split..))
    {
        let tail = tail.as_bytes();
        if matches!(tail[0], b'-' | b'@' | b'_')
            && tail[1..3] == *b"20"
            && tail[5] == b'-'
            && tail[8] == b'-'
            && [1, 2, 3, 4, 6, 7, 9, 10]
                .iter()
                .all(|&i| tail[i].is_ascii_digit())
        {
            return stem;
        }
    }
    id
}

fn without_effort(id: &str) -> &str {
    for suffix in ["-xhigh", "-medium", "-high", "-low", "-max"] {
        if let Some(stem) = id.strip_suffix(suffix)
            && !stem.is_empty()
        {
            return stem;
        }
    }
    id
}

fn separator_key(model: &str) -> String {
    model.replace(['.', '_'], "-")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CostBasis {
    ApiActual,
    SubscriptionEquivalent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quote {
    pub amount: DecimalAmount,
    pub currency: String,
    pub source: &'static str,
    pub catalog_version: Option<&'static str>,
}

impl Quote {
    pub fn new(amount: DecimalAmount, currency: &str, source: &'static str) -> Self {
        Self {
            amount,
            currency: currency.into(),
            source,
            catalog_version: None,
        }
    }

    pub fn provider_actual(amount: DecimalAmount, currency: &str) -> Option<Self> {
        valid_currency(currency).then(|| Self::new(amount, currency, "provider_actual"))
    }
}

pub fn valid_currency(currency: &str) -> bool {
    currency.len() == 3 && currency.bytes().all(|b| b.is_ascii_uppercase())
}

pub fn valid_pricing_source(source: &str) -> bool {
    matches!(
        source,
        "provider_actual"
            | "manual"
            | "provider"
            | "official_tiered"
            | "gemini-official-reference"
            | "models.dev-reference"
    )
}

#[derive(Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Rates {
    input: Option<Rate>,
    output: Option<Rate>,
    cache_read: Option<Rate>,
    cache_write: Option<Rate>,
    audio_input: Option<Rate>,
    audio_output: Option<Rate>,
    audio_cache_read: Option<Rate>,
    image_input: Option<Rate>,
    image_output: Option<Rate>,
    image_cache_read: Option<Rate>,
    video_input: Option<Rate>,
    video_output: Option<Rate>,
    cache_write_one_hour: Option<Rate>,
}

#[derive(Clone, Deserialize)]
#[serde(untagged)]
enum Rate {
    Flat(DecimalAmount),
    Tiered {
        base: DecimalAmount,
        tiers: Vec<Tier>,
    },
}

#[derive(Clone, Deserialize)]
struct Tier {
    above: u64,
    rate: DecimalAmount,
}

impl Rate {
    fn at(&self, prompt: Option<u64>) -> Option<DecimalAmount> {
        match self {
            Self::Flat(n) => Some(*n),
            Self::Tiered { base, tiers } => {
                let prompt = prompt?;
                Some(
                    tiers
                        .iter()
                        .rev()
                        .find(|tier| prompt > tier.above)
                        .map_or(*base, |tier| tier.rate),
                )
            }
        }
    }
}

/// Media and one-hour cache counts are subsets of disjoint token buckets.
#[derive(Clone, Default)]
pub struct PricingDimensions {
    pub input_audio: Option<u64>,
    pub output_audio: Option<u64>,
    pub cache_audio: Option<u64>,
    pub input_image: Option<u64>,
    pub output_image: Option<u64>,
    pub cache_image: Option<u64>,
    pub input_video: Option<u64>,
    pub output_video: Option<u64>,
    pub cache_write_one_hour: Option<u64>,
}

#[derive(Default)]
pub struct PricingContext<'a> {
    pub prompt_tokens: Option<u64>,
    pub service_tier: Option<&'a str>,
    pub dimensions: PricingDimensions,
    pub domestic_cny: bool,
}

impl Rates {
    fn has_distinct_dimensions(&self) -> bool {
        [
            &self.audio_input,
            &self.audio_output,
            &self.audio_cache_read,
            &self.image_input,
            &self.image_output,
            &self.image_cache_read,
            &self.video_input,
            &self.video_output,
            &self.cache_write_one_hour,
        ]
        .into_iter()
        .any(Option::is_some)
    }

    fn price(&self, usage: &UsageAmounts, context: &PricingContext<'_>) -> Option<DecimalAmount> {
        if usage.total_tokens == 0 {
            return None;
        }
        let prompt = context.prompt_tokens.or_else(|| {
            usage
                .input_tokens
                .checked_add(usage.cache_read_tokens)?
                .checked_add(usage.cache_write_tokens)
        });
        let charge = |tokens, rate: Option<&Rate>| {
            if tokens == 0 {
                return Some(DecimalAmount::ZERO);
            }
            DecimalAmount::from_rate(rate?.at(prompt)?, tokens)
        };
        let charge_bucket =
            |total: u64, base: &Option<Rate>, dimensions: &[(Option<u64>, &Option<Rate>)]| {
                let mut remaining = total;
                let mut amount = DecimalAmount::ZERO;
                for &(tokens, rate) in dimensions {
                    let tokens = tokens.or_else(|| (total == 0 || rate.is_none()).then_some(0))?;
                    remaining = remaining.checked_sub(tokens)?;
                    amount =
                        amount.checked_add(charge(tokens, rate.as_ref().or(base.as_ref()))?)?;
                }
                amount.checked_add(charge(remaining, base.as_ref())?)
            };
        let counts = &context.dimensions;
        let input = charge_bucket(
            usage.input_tokens,
            &self.input,
            &[
                (counts.input_audio, &self.audio_input),
                (counts.input_image, &self.image_input),
                (counts.input_video, &self.video_input),
            ],
        )?;
        let output = charge_bucket(
            usage.output_tokens,
            &self.output,
            &[
                (counts.output_audio, &self.audio_output),
                (counts.output_image, &self.image_output),
                (counts.output_video, &self.video_output),
            ],
        )?;
        let cache_read = charge_bucket(
            usage.cache_read_tokens,
            &self.cache_read,
            &[
                (counts.cache_audio, &self.audio_cache_read),
                (counts.cache_image, &self.image_cache_read),
            ],
        )?;
        let cache_write = charge_bucket(
            usage.cache_write_tokens,
            &self.cache_write,
            &[(counts.cache_write_one_hour, &self.cache_write_one_hour)],
        )?;
        input
            .checked_add(output)?
            .checked_add(cache_read)?
            .checked_add(cache_write)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Rule {
    effective_from: Option<String>,
    effective_until: Option<String>,
    tier: Option<String>,
    rates: Rates,
    currency: Option<String>,
}

impl Rule {
    fn applies(&self, date: &str, tier: Option<&str>) -> bool {
        self.tier.as_deref() == tier
            && self
                .effective_from
                .as_deref()
                .is_none_or(|start| date >= start)
            && self.effective_until.as_deref().is_none_or(|end| date < end)
    }
}

#[derive(Deserialize)]
struct Model {
    provider: String,
    id: String,
    reference: Option<Rates>,
    #[serde(default)]
    official: Vec<Rule>,
    #[serde(default)]
    cny: Vec<Rule>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    schema_version: u8,
    catalog_version: String,
    models: Vec<Model>,
}

struct Catalog {
    version: String,
    sha256: String,
    models: Vec<Model>,
    exact: HashMap<String, HashMap<String, usize>>,
    normalized: HashMap<String, HashMap<String, Option<usize>>>,
}

const DIRECT: &[&str] = &[
    "openai",
    "anthropic",
    "google",
    "xai",
    "deepseek",
    "zai",
    "moonshotai",
    "alibaba",
];

static CATALOG: LazyLock<Catalog> =
    LazyLock::new(|| Catalog::parse(BUNDLED).expect("bundled model pricing catalog"));

pub fn catalog_version() -> &'static str {
    &CATALOG.version
}

pub fn catalog_digest() -> &'static str {
    &CATALOG.sha256
}

impl Catalog {
    fn parse(raw: &str) -> Option<Self> {
        if raw.len() > 400_000 {
            return None;
        }
        let mut payload: serde_json::Value = serde_json::from_str(raw).ok()?;
        let sha256 = payload
            .as_object_mut()?
            .remove("sha256")?
            .as_str()?
            .to_owned();
        let bytes = serde_json::to_vec(&payload).ok()?;
        if sha256 != format!("{:x}", Sha256::digest(bytes)) {
            return None;
        }
        let snapshot: Snapshot = serde_json::from_value(payload).ok()?;
        if snapshot.schema_version != 1
            || snapshot.catalog_version.is_empty()
            || snapshot.models.is_empty()
        {
            return None;
        }
        let mut catalog = Self {
            version: snapshot.catalog_version,
            sha256,
            models: snapshot.models,
            exact: HashMap::new(),
            normalized: HashMap::new(),
        };
        for (index, model) in catalog.models.iter().enumerate() {
            let id = model.id.to_ascii_lowercase();
            if catalog
                .exact
                .entry(model.provider.clone())
                .or_default()
                .insert(id.clone(), index)
                .is_some()
            {
                return None;
            }
            catalog
                .normalized
                .entry(model.provider.clone())
                .or_default()
                .entry(separator_key(&id))
                .and_modify(|existing| *existing = None)
                .or_insert(Some(index));
        }
        Some(catalog)
    }

    fn lookup(&self, provider: Option<&str>, raw_model: &str) -> Option<&Model> {
        let raw = raw_model.trim().to_ascii_lowercase();
        let (provider, bare) = split_model(provider, &raw);
        let hinted = provider.as_deref();
        self.lookup_bare(hinted, &raw, bare).or_else(|| {
            let stripped = without_effort(bare);
            (stripped != bare)
                .then(|| self.lookup_bare(hinted, stripped, stripped))
                .flatten()
        })
    }

    fn lookup_bare(&self, hinted: Option<&str>, raw: &str, bare: &str) -> Option<&Model> {
        let exact =
            |provider: &str, id: &str| self.exact.get(provider)?.get(id).map(|i| &self.models[*i]);
        let generic_provider = match bare {
            value if value.starts_with("claude-") => Some("anthropic"),
            value
                if value.starts_with("gpt-")
                    || value.starts_with("gpt_")
                    || value.starts_with("codex-") =>
            {
                Some("openai")
            }
            value if value.starts_with("gemini-") => Some("google"),
            value if value.starts_with("grok-") => Some("xai"),
            value if value.starts_with("kimi-") => Some("moonshotai"),
            value if value.starts_with("glm-") => Some("zai"),
            value if value.starts_with("qwen") => Some("alibaba"),
            _ => None,
        };
        let exact_for = |provider| {
            exact(provider, raw)
                .or_else(|| {
                    raw.split_once('/')
                        .and_then(|(prefix, rest)| (prefix == provider).then_some(rest))
                        .and_then(|rest| exact(provider, rest))
                })
                .or_else(|| exact(provider, bare))
        };
        let generic = |id| {
            if let Some(model) = generic_provider.and_then(|p| exact(p, id)) {
                return Some(model);
            }
            let mut models = DIRECT.iter().filter_map(|p| exact(p, id));
            models.next().filter(|_| models.next().is_none())
        };
        if let Some(model) = hinted.and_then(exact_for).or_else(|| generic(bare)) {
            return Some(model);
        }
        let stem = without_date(bare);
        if stem != bare
            && let Some(model) = hinted
                .and_then(|p| exact(p, stem))
                .or_else(|| generic(stem))
        {
            return Some(model);
        }
        let normalized_key = separator_key(stem);
        let normalized = |p| {
            let index = *self.normalized.get(p)?.get(&normalized_key)?.as_ref()?;
            self.models.get(index)
        };
        if let Some(model) = hinted
            .and_then(normalized)
            .or_else(|| generic_provider.and_then(normalized))
        {
            return Some(model);
        }
        let mut models = DIRECT.iter().filter_map(|&p| normalized(p));
        models.next().filter(|_| models.next().is_none())
    }
}

/// Estimate a request using the effective official rate, then the standard reference.
pub fn catalog_quote(
    provider: Option<&str>,
    model: &str,
    at: &str,
    usage: &UsageAmounts,
    context: &PricingContext<'_>,
) -> Option<Quote> {
    let row = CATALOG.lookup(provider, model)?;
    let date = at.get(..10)?;
    let tier = context
        .service_tier
        .filter(|tier| !matches!(*tier, "auto" | "default" | "standard"));
    let reference = |amount, currency: &str, source| Quote {
        amount,
        currency: currency.to_owned(),
        source,
        catalog_version: Some(catalog_version()),
    };
    if context.domestic_cny {
        let rule = row
            .cny
            .iter()
            .filter(|rule| rule.applies(date, tier))
            .max_by_key(|rule| rule.effective_from.as_deref())?;
        return Some(reference(
            rule.rates.price(usage, context)?,
            rule.currency.as_deref()?,
            "models.dev-reference",
        ));
    }
    if let Some(rule) = row
        .official
        .iter()
        .filter(|rule| rule.applies(date, tier))
        .max_by_key(|rule| rule.effective_from.as_deref())
    {
        let enhanced = row.reference.is_none()
            || tier.is_some()
            || row
                .official
                .iter()
                .any(|rule| rule.effective_from.is_some() && rule.tier.is_none())
            || [
                &rule.rates.input,
                &rule.rates.output,
                &rule.rates.cache_read,
                &rule.rates.cache_write,
            ]
            .iter()
            .any(|rate| matches!(rate, Some(Rate::Tiered { .. })))
            || rule.rates.has_distinct_dimensions();
        if enhanced {
            return Some(reference(
                rule.rates.price(usage, context)?,
                "USD",
                "official_tiered",
            ));
        }
    }
    if tier.is_some() {
        return None;
    }
    Some(reference(
        row.reference.as_ref()?.price(usage, context)?,
        "USD",
        "models.dev-reference",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(input: u64, output: u64) -> UsageAmounts {
        UsageAmounts {
            input_tokens: input,
            output_tokens: output,
            total_tokens: input + output,
            ..UsageAmounts::default()
        }
    }

    #[test]
    fn canonical_lookup_keeps_provider_precedence_and_model_generation() {
        let sonnet = canonicalize_model_id(
            Some("claude_code"),
            " Anthropic/Models/CLAUDE_SONNET_4_5@20250929 ",
        );
        assert_eq!(
            sonnet,
            canonicalize_model_id(None, "anthropic/claude-sonnet-4.5")
        );
        let amount = usage(1_000_000, 0);
        let context = PricingContext::default();
        let price =
            |provider, model| catalog_quote(provider, model, "2026-12-05", &amount, &context);
        let gpt = price(Some("codex"), " models/openai/GPT_5_3_CODEX ").unwrap();
        assert_eq!(gpt.amount, DecimalAmount::parse("1.75").unwrap());
        assert_eq!(gpt.source, "models.dev-reference");
        assert_eq!(
            price(Some("anthropic"), "claude-sonnet-4.5-20250929")
                .unwrap()
                .amount,
            DecimalAmount::parse("6").unwrap()
        );
        assert!(price(Some("openai"), "gpt-4-3-codex").is_none());
        assert!(price(Some("anthropic"), "claude-sonnet-3.5-invalid").is_none());
        assert!(price(None, "definitely-unpriced").is_none());
        assert_eq!(
            CATALOG
                .lookup(Some("openrouter"), "anthropic/claude-sonnet-4.5")
                .unwrap()
                .provider,
            "openrouter"
        );
    }

    #[test]
    fn opencode_go_keeps_multiprovider_minimax_prices_in_its_own_namespace() {
        let amounts = usage(1_000_000, 0);
        let price = |provider, model| {
            catalog_quote(
                provider,
                model,
                "2026-12-06",
                &amounts,
                &PricingContext::default(),
            )
        };
        let go = price(Some("opencode-go"), "minimax-m4").unwrap();
        assert_eq!(
            price(
                Some("opencode-go-anthropic"),
                " OPENCODE-GO/MiniMax/MiniMax_M4 "
            ),
            Some(go)
        );
        assert!(price(Some("custom"), "minimax-m4").is_none());
        assert!(price(Some("opencode-go"), "minimax-m9").is_none());
        assert_eq!(
            CATALOG
                .lookup(None, "opencode-go/minimax-m4")
                .unwrap()
                .provider,
            "opencode-go"
        );
    }

    #[test]
    fn context_threshold_service_tier_and_time_window_are_independent() {
        let observed = usage(200_000, 1_000_000);
        let quote = |tier, at| {
            catalog_quote(
                Some("openai"),
                "gpt-5.4",
                at,
                &observed,
                &PricingContext {
                    service_tier: tier,
                    ..PricingContext::default()
                },
            )
        };
        let before = "2026-10-11T23:59:59Z";
        let after = "2026-10-12T00:00:00Z";
        assert!(quote(Some("flex"), before).is_none());
        let flex = quote(Some("flex"), after).unwrap();
        let standard = quote(Some("standard"), after).unwrap();
        let priority = quote(Some("priority"), after).unwrap();
        assert_eq!(flex.amount, DecimalAmount::parse("7.75").unwrap());
        assert_eq!(standard.amount, DecimalAmount::parse("15.5").unwrap());
        assert_eq!(priority.amount, DecimalAmount::parse("31").unwrap());
        assert_eq!(flex.source, "official_tiered");
        let long = catalog_quote(
            Some("openai"),
            "gpt-5.4",
            after,
            &usage(272_001, 0),
            &PricingContext::default(),
        )
        .unwrap();
        assert_eq!(long.amount, DecimalAmount::parse("1.360005").unwrap());

        let rule = |date: &str, effective_until| Rule {
            effective_from: Some(date.to_owned()),
            effective_until,
            tier: None,
            rates: Rates::default(),
            currency: None,
        };
        let rule = rule("2026-10-12", Some("2026-11-01".into()));
        assert!(!rule.applies("2026-10-11", None));
        assert!(rule.applies("2026-10-12", None));
        assert!(!rule.applies("2026-11-01", None));
    }

    #[test]
    fn domestic_list_prices_are_cny_and_have_an_effective_window() {
        let observed = usage(100_000, 100_000);
        let domestic = PricingContext {
            domestic_cny: true,
            ..PricingContext::default()
        };
        assert!(
            catalog_quote(
                Some("moonshotai-cn"),
                "kimi-k3",
                "2026-12-04",
                &observed,
                &domestic
            )
            .is_none()
        );
        let cny = catalog_quote(
            Some("moonshotai-cn"),
            "kimi-k3",
            "2026-12-05",
            &observed,
            &domestic,
        )
        .unwrap();
        assert_eq!(cny.currency, "CNY");
        assert_eq!(cny.amount, DecimalAmount::parse("12").unwrap());
        let usd = catalog_quote(
            Some("moonshotai"),
            "kimi-k3",
            "2026-12-05",
            &observed,
            &PricingContext::default(),
        )
        .unwrap();
        assert_eq!(usd.currency, "USD");
        let deepseek = |model| {
            catalog_quote(Some("deepseek"), model, "2026-12-05", &observed, &domestic).unwrap()
        };
        assert_eq!(
            deepseek("deepseek-flash"),
            deepseek("deepseek-v4.1-flash-1017")
        );
        assert_ne!(usd.amount, cny.amount);
    }

    #[test]
    fn prices_each_modality_and_requires_the_observed_breakdown() {
        let rates: Rates = serde_json::from_value(serde_json::json!({
            "input":"2", "audioInput":"6", "imageInput":"9", "output":"12",
            "cacheWrite":"3", "cacheWriteOneHour":"5"
        }))
        .unwrap();
        let observed = UsageAmounts {
            input_tokens: 5_000,
            output_tokens: 6_000,
            cache_write_tokens: 2_000,
            total_tokens: 13_000,
            ..UsageAmounts::default()
        };
        let context = PricingContext {
            dimensions: PricingDimensions {
                input_audio: Some(1_000),
                input_image: Some(1_000),
                cache_write_one_hour: Some(1_000),
                ..PricingDimensions::default()
            },
            ..PricingContext::default()
        };
        assert_eq!(
            rates.price(&observed, &context),
            DecimalAmount::parse("0.101")
        );
        assert!(rates.price(&observed, &PricingContext::default()).is_none());
    }

    #[test]
    fn effort_suffix_fallback_prices_multiprovider_models_without_breaking_exact_max_models() {
        let amount = usage(1_000_000, 0);
        let context = PricingContext::default();
        let price =
            |provider, model| catalog_quote(provider, model, "2026-12-14", &amount, &context);

        let neon = price(None, "gemini-4-neon-xhigh").unwrap();
        assert_eq!(
            neon,
            price(Some("antigravity"), "gemini-4-neon-high").unwrap()
        );
        assert_eq!(neon.currency, "USD");
        assert_eq!(neon.amount, DecimalAmount::parse("3").unwrap());

        let opus = price(None, "claude-opus-5-5-high").unwrap();
        assert_eq!(opus.currency, "USD");
        assert_eq!(opus.amount, DecimalAmount::parse("4").unwrap());

        let gpt = price(Some("antigravity-acp"), "gpt-5.4-medium").unwrap();
        assert_eq!(gpt.currency, "USD");

        // Exact models whose real name ends in `-max` still match directly without stripping.
        assert_eq!(CATALOG.lookup(None, "qwen-max").unwrap().id, "qwen-max");
        assert_eq!(
            CATALOG
                .lookup(Some("openrouter"), "openai/gpt-5.1-codex-max")
                .unwrap()
                .id,
            "openai/gpt-5.1-codex-max"
        );

        // Unpriced / unknown variants return None rather than forging a price.
        assert!(price(None, "gemini-4-hydrogen-tiered-high").is_none());
        assert!(price(Some("antigravity"), "antigravity-unpriced-high").is_none());
    }

    #[test]
    fn verifies_snapshot_integrity_before_admitting_rates() {
        assert_eq!(catalog_version(), "2026-12-14");
        assert_eq!(catalog_digest().len(), 64);
        let altered = BUNDLED.replacen(catalog_version(), "2026-12-15", 1);
        assert_ne!(altered, BUNDLED);
        assert!(Catalog::parse(&altered).is_none());
    }
}
