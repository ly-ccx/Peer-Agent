//! Settle one provider request from its observed facts and configured channel.
use super::wire::Wire;
use peer_protocol::{
    UsageAmounts, Usd,
    model_pricing::{
        CostBasis, PricingContext, PricingDimensions, Quote, canonicalize_model_id, catalog_quote,
        catalog_version,
    },
};
use serde::Deserialize;
use serde_json::Value;
use std::{collections::HashMap, sync::LazyLock};

const CATALOG: &str =
    include_str!("../../../../packages/protocol/src/gemini-standard-pricing.json");
const OFFICIAL: &str = "gemini-official-reference";

#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Rates {
    input_price: Option<Usd>,
    output_price: Option<Usd>,
    cache_read_price: Option<Usd>,
    cache_write_price: Option<Usd>,
    audio_input_price: Option<Usd>,
    audio_cache_read_price: Option<Usd>,
}

impl Rates {
    fn present(&self) -> bool {
        self.input_price.is_some()
            || self.output_price.is_some()
            || self.cache_read_price.is_some()
            || self.cache_write_price.is_some()
    }

    fn price(&self, usage: &UsageAmounts, input_audio: u64, cache_audio: u64) -> Option<Usd> {
        let buckets = [
            (
                usage.input_tokens.checked_sub(input_audio)?,
                self.input_price,
            ),
            (input_audio, self.audio_input_price.or(self.input_price)),
            (usage.output_tokens, self.output_price),
            (
                usage.cache_read_tokens.checked_sub(cache_audio)?,
                self.cache_read_price,
            ),
            (
                cache_audio,
                self.audio_cache_read_price.or(self.cache_read_price),
            ),
            (usage.cache_write_tokens, self.cache_write_price),
        ];
        if !self.present() || usage.total_tokens == 0 {
            return None;
        }
        buckets
            .into_iter()
            .filter(|(n, _)| *n > 0)
            .try_fold(Usd::ZERO, |cost, (n, rate)| {
                cost.checked_add(Usd::from_rate(rate?, n)?)
            })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReferencePrice {
    standard: Rates,
    long_context: Option<Rates>,
    after_new_year: Option<Rates>,
}

static PRICES: LazyLock<HashMap<String, ReferencePrice>> =
    LazyLock::new(|| serde_json::from_str(CATALOG).expect("bundled Gemini pricing"));

#[derive(Clone, Default)]
pub(crate) struct RequestPricing {
    pub(crate) group_id: Option<String>,
    source: Option<&'static str>,
    standard: Rates,
    long: Option<(u64, Rates)>,
    currency: Option<String>,
}

fn amount(value: &Value) -> Option<Usd> {
    value
        .as_number()
        .and_then(Usd::from_number)
        .or_else(|| value.as_str().and_then(Usd::parse))
}

impl RequestPricing {
    pub(crate) fn config(group_id: &str, model: &Value) -> Self {
        let source = match model["pricingSource"].as_str() {
            Some("manual") => Some("manual"),
            Some("provider") => Some("provider"),
            // Older model configs allowed hand-set numbers without provenance.
            None => Some("provider"),
            _ => None,
        };
        let standard = serde_json::from_value::<Rates>(model.clone()).unwrap_or_else(|_| Rates {
            input_price: amount(&model["inputPrice"]),
            output_price: amount(&model["outputPrice"]),
            cache_read_price: amount(&model["cacheReadPrice"]),
            cache_write_price: amount(&model["cacheWritePrice"]),
            ..Rates::default()
        });
        let long = model["longContextInputThreshold"]
            .as_u64()
            .map(|threshold| {
                (
                    threshold,
                    Rates {
                        input_price: amount(&model["longContextInputPrice"]),
                        output_price: amount(&model["longContextOutputPrice"]),
                        cache_read_price: amount(&model["longContextCacheReadPrice"]),
                        cache_write_price: amount(&model["longContextCacheWritePrice"]),
                        ..Rates::default()
                    },
                )
            });
        Self {
            group_id: Some(group_id.to_owned()),
            source,
            standard,
            long,
            currency: model["currency"]
                .as_str()
                .filter(|c| matches!(*c, "USD" | "CNY"))
                .map(str::to_owned),
        }
    }

    fn configured_rate(&self, prompt: Option<u64>) -> Option<&Rates> {
        match &self.long {
            Some((threshold, rate)) if prompt? > *threshold => Some(rate),
            _ => Some(&self.standard),
        }
    }

    fn platform(model: &super::NativeModel) -> Option<&'static str> {
        let endpoint = model.endpoint.host_str().filter(|_| {
            model.endpoint.scheme() == "https"
                && model.endpoint.port_or_known_default() == Some(443)
        });
        match endpoint {
            Some("api.openai.com" | "chatgpt.com") => Some("openai"),
            Some("api.anthropic.com") => Some("anthropic"),
            Some("generativelanguage.googleapis.com") => Some("google"),
            Some("api.x.ai") => Some("xai"),
            Some("openrouter.ai") => Some("openrouter"),
            Some("opencode.ai")
                if ["/zen/go", "/inference/go"].iter().any(|prefix| {
                    model
                        .endpoint
                        .path()
                        .strip_prefix(prefix)
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
                }) =>
            {
                Some("opencode-go")
            }
            Some("api.deepseek.com") => Some("deepseek"),
            Some("open.bigmodel.cn") => Some("zhipuai"),
            Some("api.z.ai") => Some("zai"),
            Some("api.moonshot.cn" | "api.kimi.com") => Some("moonshotai-cn"),
            Some("api.moonshot.ai" | "api.kimi.ai") => Some("moonshotai"),
            Some("dashscope.aliyuncs.com") => Some("alibaba-cn"),
            Some("dashscope-intl.aliyuncs.com") => Some("alibaba"),
            _ => None,
        }
    }

    pub(super) fn cost_basis(model: &super::NativeModel, quote: Option<&Quote>) -> CostBasis {
        let actual = quote.is_some_and(|price| price.source == "provider_actual");
        let subscription = Self::platform(model) == Some("opencode-go")
            || model
                .generation
                .auth_method
                .as_deref()
                .is_some_and(|method| method != "api_key");
        if subscription && !actual {
            CostBasis::SubscriptionEquivalent
        } else {
            CostBasis::ApiActual
        }
    }

    fn actual(model: &super::NativeModel, facts: &SpendFacts) -> Option<Quote> {
        let currency = facts
            .actual_currency
            .as_deref()
            .or_else(|| (Self::platform(model) == Some("openrouter")).then_some("USD"))?;
        Quote::provider_actual(facts.actual_cost?, currency)
    }

    pub(super) fn quote(
        &self,
        model: &super::NativeModel,
        usage: Option<&UsageAmounts>,
        facts: &SpendFacts,
        at: &str,
    ) -> Option<Quote> {
        if let Some(actual) = Self::actual(model, facts) {
            return Some(actual);
        }
        let usage = usage?;
        let platform = Self::platform(model);
        let currency = self.currency.as_deref().unwrap_or("USD");
        let prompt = (model.wire == Wire::Gemini)
            .then_some(facts.raw_prompt_tokens)
            .flatten()
            .or_else(|| {
                (model.wire != Wire::Gemini).then(|| {
                    usage.input_tokens + usage.cache_read_tokens + usage.cache_write_tokens
                })
            });
        if self.source == Some("manual") {
            return Some(Quote::new(
                self.configured_rate(prompt)?.price(usage, 0, 0)?,
                currency,
                "manual",
            ));
        }

        let requested = model.model_id().trim_start_matches("models/");
        let actual = facts
            .model_version
            .as_deref()
            .unwrap_or(requested)
            .trim_start_matches("models/");
        let reference = |id| PRICES.get(id);
        let same_pricing_model = requested == actual
            || (reference(requested).is_some()
                && actual
                    .strip_prefix(requested)
                    .is_some_and(is_version_suffix))
            || canonicalize_model_id(platform, requested)
                == canonicalize_model_id(platform, actual);
        let official = model.is_official_gemini();
        if self.source == Some("provider") && same_pricing_model && self.standard.present() {
            // A known Pro tier cannot be extrapolated from one configured short price.
            let known_long = official
                && reference(requested).is_some_and(|p| p.long_context.is_some())
                && prompt? > 200_000;
            if !known_long || self.long.is_some() {
                return Some(Quote::new(
                    self.configured_rate(prompt)?.price(usage, 0, 0)?,
                    currency,
                    "provider",
                ));
            }
        }

        if official {
            let instant = at.get(..19)?;
            let id = if facts.model_version.is_none() && instant >= "2026-12-01T08:00:00" {
                match actual {
                    "gemini-2.5-pro" => "gemini-3.8-flash",
                    "gemini-2.5-flash" => "gemini-3.5-flash-lite",
                    _ => actual,
                }
            } else {
                actual
            };
            let exact = reference(id).or_else(|| {
                PRICES
                    .iter()
                    .find(|(name, _)| {
                        id.strip_prefix(name.as_str())
                            .is_some_and(is_version_suffix)
                    })
                    .map(|(_, price)| price)
            });
            if let Some(reference) = exact {
                let rate = if let Some(long) = &reference.long_context
                    && prompt? > 200_000
                {
                    long
                } else if let Some(rate) = &reference.after_new_year
                    && instant >= "2027-01-01T08:00:00"
                {
                    rate
                } else {
                    &reference.standard
                };
                let (audio, cache_audio) = if rate.audio_input_price.is_some() {
                    (facts.dimensions.input_audio?, facts.dimensions.cache_audio?)
                } else {
                    (0, 0)
                };
                return Some(Quote {
                    catalog_version: Some(catalog_version()),
                    ..Quote::new(rate.price(usage, audio, cache_audio)?, "USD", OFFICIAL)
                });
            }
        }

        let domestic_cny = matches!(
            platform,
            Some("deepseek" | "zhipuai" | "moonshotai-cn" | "alibaba-cn")
        );
        let context = PricingContext {
            prompt_tokens: prompt,
            service_tier: facts.service_tier.as_deref(),
            dimensions: facts.dimensions.clone(),
            domestic_cny,
        };
        catalog_quote(platform, actual, at, usage, &context)
    }
}

fn is_version_suffix(suffix: &str) -> bool {
    suffix.strip_prefix('-').is_some_and(|id| {
        !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit() || byte == b'-')
    })
}

#[derive(Clone, Default)]
pub(super) struct SpendFacts {
    pub model_version: Option<String>,
    pub raw_prompt_tokens: Option<u64>,
    dimensions: PricingDimensions,
    service_tier: Option<String>,
    actual_cost: Option<Usd>,
    actual_currency: Option<String>,
}

impl SpendFacts {
    pub(super) fn request_tier(&mut self, body: &Value) {
        if self.service_tier.is_none() {
            self.service_tier = body["service_tier"]
                .as_str()
                .or_else(|| body["speed"].as_str())
                .map(str::to_owned);
        }
    }

    pub(super) fn api(&mut self, observation: &Value) {
        let copy = |v: &Value| v.as_str().filter(|s| s.len() <= 128).map(str::to_owned);
        if let Some(value) = copy(&observation["model"]) {
            self.model_version = Some(value);
        }
        if let Some(value) = copy(&observation["service_tier"]) {
            self.service_tier = Some(value);
        }
        if let Some(usage) = observation.get("usage").filter(|u| u.is_object()) {
            if let Some(speed) = copy(&usage["speed"]) {
                self.service_tier = Some(speed);
            }
            self.actual_cost = amount(&usage["cost"]);
            self.actual_currency =
                copy(&usage["currency"]).or_else(|| copy(&usage["cost_currency"]));
            let input = |key: &str| {
                usage["input_tokens_details"][key]
                    .as_u64()
                    .or_else(|| usage["prompt_tokens_details"][key].as_u64())
            };
            let output = |key: &str| {
                usage["output_tokens_details"][key]
                    .as_u64()
                    .or_else(|| usage["completion_tokens_details"][key].as_u64())
            };
            let cache_audio = input("cached_audio_tokens").unwrap_or_default();
            let cache_image = input("cached_image_tokens").unwrap_or_default();
            self.dimensions = PricingDimensions {
                input_audio: input("audio_tokens")
                    .unwrap_or_default()
                    .checked_sub(cache_audio),
                output_audio: Some(output("audio_tokens").unwrap_or_default()),
                cache_audio: Some(cache_audio),
                input_image: input("image_tokens")
                    .unwrap_or_default()
                    .checked_sub(cache_image),
                output_image: Some(output("image_tokens").unwrap_or_default()),
                cache_image: Some(cache_image),
                input_video: Some(input("video_tokens").unwrap_or_default()),
                output_video: Some(output("video_tokens").unwrap_or_default()),
                cache_write_one_hour: Some(
                    usage["cache_creation"]["ephemeral_1h_input_tokens"]
                        .as_u64()
                        .unwrap_or_default(),
                ),
            };
        }
    }

    pub(super) fn read(raw: Option<&Value>, model_version: Option<String>, body: &Value) -> Self {
        let Some(raw) = raw else {
            return Self {
                model_version,
                ..Self::default()
            };
        };
        let raw_prompt_tokens = raw["promptTokenCount"]
            .as_u64()
            .filter(|n| *n <= 9_007_199_254_740_991);
        let cache = raw["cachedContentTokenCount"].as_u64().unwrap_or(0);
        let input_media = body["contents"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|turn| turn["parts"].as_array().into_iter().flatten());
        let may_have_audio = !body["cachedContent"].is_null()
            || input_media.into_iter().any(|part| {
                !part["fileData"].is_null()
                    || part["inlineData"]["mimeType"]
                        .as_str()
                        .is_some_and(|s| s.starts_with("audio/") || s.starts_with("video/"))
            });
        let cache_audio = if cache == 0 {
            Some(0)
        } else {
            audio_tokens(&raw["cacheTokensDetails"], !may_have_audio)
        };
        let prompt_audio = audio_tokens(&raw["promptTokensDetails"], !may_have_audio);
        let tool_audio = audio_tokens(&raw["toolUsePromptTokensDetails"], true);
        let input_audio = prompt_audio
            .zip(cache_audio)
            .zip(tool_audio)
            .and_then(|((input, cache), tools)| input.checked_sub(cache)?.checked_add(tools));
        Self {
            model_version,
            raw_prompt_tokens,
            dimensions: PricingDimensions {
                input_audio,
                cache_audio,
                output_audio: modality_tokens(&raw["candidatesTokensDetails"], "AUDIO", true),
                input_image: input_media_count(raw, "IMAGE", !may_have_audio),
                output_image: modality_tokens(&raw["candidatesTokensDetails"], "IMAGE", true),
                cache_image: modality_tokens(
                    &raw["cacheTokensDetails"],
                    "IMAGE",
                    cache == 0 || !may_have_audio,
                ),
                input_video: input_media_count(raw, "VIDEO", !may_have_audio),
                output_video: modality_tokens(&raw["candidatesTokensDetails"], "VIDEO", true),
                ..PricingDimensions::default()
            },
            ..Self::default()
        }
    }
}

fn input_media_count(raw: &Value, modality: &str, assume_absent: bool) -> Option<u64> {
    let cache = raw["cachedContentTokenCount"].as_u64().unwrap_or_default();
    modality_tokens(&raw["promptTokensDetails"], modality, assume_absent)?
        .checked_sub(modality_tokens(
            &raw["cacheTokensDetails"],
            modality,
            cache == 0 || assume_absent,
        )?)?
        .checked_add(modality_tokens(
            &raw["toolUsePromptTokensDetails"],
            modality,
            true,
        )?)
}

fn audio_tokens(details: &Value, assume_no_audio: bool) -> Option<u64> {
    modality_tokens(details, "AUDIO", assume_no_audio)
}

fn modality_tokens(details: &Value, modality: &str, assume_absent: bool) -> Option<u64> {
    if details.is_null() {
        return assume_absent.then_some(0);
    }
    details
        .as_array()?
        .iter()
        .try_fold(0u64, |sum, detail| match detail["modality"].as_str()? {
            matched if matched == modality => sum.checked_add(detail["tokenCount"].as_u64()?),
            "AUDIO" | "TEXT" | "IMAGE" | "VIDEO" | "DOCUMENT" => Some(sum),
            _ => None,
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ModelConfig, NativeModel, wire::GenerationOptions};
    use serde_json::json;

    fn price(
        model: &str,
        config: Value,
        raw_prompt: u64,
        actual: Option<&str>,
    ) -> Option<(Usd, &'static str)> {
        let model = NativeModel::new(
            ModelConfig {
                endpoint: format!("https://generativelanguage.googleapis.com/v1beta/models/{model}:streamGenerateContent"),
                model: model.into(),
                provider: "Google AI".into(),
                wire: Wire::Gemini,
                generation: GenerationOptions::default(),
            },
            None,
            std::time::Duration::from_secs(5),
        ).unwrap();
        let raw = json!({
            "promptTokenCount": raw_prompt,
            "cachedContentTokenCount": 50_000,
            "candidatesTokenCount": 70,
            "thoughtsTokenCount": 30,
            "totalTokenCount": raw_prompt + 100
        });
        let usage =
            serde_json::from_value(super::super::usage::normalize(Wire::Gemini, &raw).unwrap())
                .unwrap();
        let facts = SpendFacts::read(Some(&raw), actual.map(str::to_owned), &json!({}));
        RequestPricing::config("channel", &config)
            .quote(&model, Some(&usage), &facts, "2026-11-25T17:00:00.000Z")
            .map(|quote| (quote.amount, quote.source))
    }

    #[test]
    fn prices_cache_and_thinking_using_raw_prompt_tier() {
        let short = price("gemini-2.5-pro", json!({}), 200_000, None).unwrap();
        let long = price("gemini-2.5-pro", json!({}), 200_001, None).unwrap();
        assert_eq!(short, (Usd::parse("0.19475").unwrap(), OFFICIAL));
        assert_eq!(long, (Usd::parse("0.3890025").unwrap(), OFFICIAL));
    }

    #[test]
    fn manual_wins_then_actual_model_and_unknown_models_stay_unpriced() {
        let actual = Some("gemini-3.1-pro-preview");
        let official = price("gemini-2.5-pro", json!({
            "pricingSource": "models.dev-reference", "inputPrice": "50", "outputPrice": "70", "cacheReadPrice": "20"
        }), 200_000, actual).unwrap();
        assert_eq!(official, (Usd::parse("0.3112").unwrap(), OFFICIAL));
        let manual = price("gemini-2.5-pro", json!({
            "pricingSource": "manual", "inputPrice": "3.5", "outputPrice": "20", "cacheReadPrice": "0.5"
        }), 200_001, actual).unwrap();
        assert_eq!(manual, (Usd::parse("0.5520035").unwrap(), "manual"));
        assert!(
            price(
                "gemini-3.1-pro-preview",
                json!({}),
                200_000,
                Some("gemini-unpriced")
            )
            .is_none()
        );
    }
    #[test]
    fn provider_actual_then_cny_manual_then_catalog_quote() {
        let model = NativeModel::new(
            ModelConfig {
                endpoint: "https://openrouter.ai/api/v1/chat/completions".into(),
                model: "openai/gpt-5.3-codex".into(),
                provider: "OpenRouter".into(),
                wire: Wire::Chat,
                generation: GenerationOptions::default(),
            },
            None,
            std::time::Duration::from_secs(5),
        )
        .unwrap();
        let usage = UsageAmounts {
            input_tokens: 1_000_000,
            total_tokens: 1_000_000,
            ..UsageAmounts::default()
        };
        let at = "2026-12-05T00:00:00Z";
        let pricing = RequestPricing::config(
            "openrouter",
            &json!({ "pricingSource": "manual", "currency": "CNY", "inputPrice": 5 }),
        );
        let mut observed = SpendFacts::default();
        observed.api(&json!({"model":"openai/gpt-5.3-codex","usage":{"cost":"2.004001"}}));
        let actual = pricing.quote(&model, Some(&usage), &observed, at).unwrap();
        assert_eq!(
            (actual.amount, actual.currency.as_str(), actual.source),
            (Usd::parse("2.004001").unwrap(), "USD", "provider_actual")
        );
        let manual = pricing
            .quote(&model, Some(&usage), &SpendFacts::default(), at)
            .unwrap();
        assert_eq!(
            (manual.amount, manual.currency.as_str(), manual.source),
            (Usd::parse("5").unwrap(), "CNY", "manual")
        );
        let fallback = RequestPricing::default()
            .quote(&model, Some(&usage), &SpendFacts::default(), at)
            .unwrap();
        assert_eq!(fallback.source, "models.dev-reference");
    }

    #[test]
    fn opencode_go_endpoint_prices_minimax_as_subscription_reference() {
        let amounts = UsageAmounts {
            input_tokens: 10_000,
            cache_read_tokens: 10_000,
            output_tokens: 1_000,
            total_tokens: 21_000,
            ..UsageAmounts::default()
        };
        let model = |endpoint: &str| {
            NativeModel::new(
                ModelConfig {
                    endpoint: endpoint.into(),
                    model: "Minimax/MiniMax_M4".into(),
                    provider: "Custom display name".into(),
                    wire: Wire::Anthropic,
                    generation: GenerationOptions::default(),
                },
                None,
                std::time::Duration::from_secs(5),
            )
            .unwrap()
        };
        let at = "2026-12-06T00:00:00Z";
        for endpoint in [
            "https://opencode.ai/zen/go/v1/messages",
            "https://opencode.ai/inference/go/v1/messages",
        ] {
            let model = model(endpoint);
            let price = RequestPricing::default()
                .quote(&model, Some(&amounts), &SpendFacts::default(), at)
                .unwrap();
            assert_eq!(price.currency, "USD");
            assert_eq!(
                RequestPricing::cost_basis(&model, Some(&price)),
                CostBasis::SubscriptionEquivalent
            );
        }
        for endpoint in [
            "https://opencode.ai/zen/v1/messages",
            "https://opencode.ai/zen/go-preview/v1/messages",
            "https://example.com/zen/go/v1/messages",
        ] {
            let model = model(endpoint);
            assert!(
                RequestPricing::default()
                    .quote(&model, Some(&amounts), &SpendFacts::default(), at)
                    .is_none()
            );
            assert_eq!(
                RequestPricing::cost_basis(&model, None),
                CostBasis::ApiActual
            );
        }
    }
}
