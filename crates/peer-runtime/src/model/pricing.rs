//! USD estimates for one provider request. A missing dimension leaves the request unpriced.
use super::wire::Wire;
use peer_protocol::{UsageAmounts, Usd};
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
            Some("models.dev-reference") => Some("models.dev-reference"),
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
        }
    }

    fn configured_rate(&self, prompt: Option<u64>) -> Option<&Rates> {
        match &self.long {
            Some((threshold, rate)) if prompt? > *threshold => Some(rate),
            _ => Some(&self.standard),
        }
    }

    pub(super) fn quote(
        &self,
        model: &super::NativeModel,
        usage: &UsageAmounts,
        facts: &GeminiSpendFacts,
        at: &str,
    ) -> Option<(Usd, &'static str)> {
        let prompt = (model.wire == Wire::Gemini)
            .then_some(facts.raw_prompt_tokens)
            .flatten()
            .or_else(|| {
                (model.wire != Wire::Gemini).then(|| {
                    usage.input_tokens + usage.cache_read_tokens + usage.cache_write_tokens
                })
            });
        if self.source == Some("manual") {
            return Some((self.configured_rate(prompt)?.price(usage, 0, 0)?, "manual"));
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
                    .is_some_and(is_version_suffix));
        let official = model.is_official_gemini();
        if self.source == Some("provider") && same_pricing_model && self.standard.present() {
            // A known Pro tier cannot be extrapolated from one configured short price.
            let known_long = official
                && reference(requested).is_some_and(|p| p.long_context.is_some())
                && prompt? > 200_000;
            if !known_long || self.long.is_some() {
                return Some((
                    self.configured_rate(prompt)?.price(usage, 0, 0)?,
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
                    (facts.input_audio?, facts.cache_audio?)
                } else {
                    (0, 0)
                };
                return Some((rate.price(usage, audio, cache_audio)?, OFFICIAL));
            }
        }

        (same_pricing_model && self.source == Some("models.dev-reference"))
            .then(|| {
                self.configured_rate(prompt)?
                    .price(usage, 0, 0)
                    .map(|price| (price, "models.dev-reference"))
            })
            .flatten()
    }
}

fn is_version_suffix(suffix: &str) -> bool {
    suffix.strip_prefix('-').is_some_and(|id| {
        !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit() || byte == b'-')
    })
}

#[derive(Clone, Default)]
pub(super) struct GeminiSpendFacts {
    pub model_version: Option<String>,
    pub raw_prompt_tokens: Option<u64>,
    input_audio: Option<u64>,
    cache_audio: Option<u64>,
}

impl GeminiSpendFacts {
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
            input_audio,
            cache_audio,
        }
    }
}

fn audio_tokens(details: &Value, assume_no_audio: bool) -> Option<u64> {
    if details.is_null() {
        return assume_no_audio.then_some(0);
    }
    details
        .as_array()?
        .iter()
        .try_fold(0u64, |sum, detail| match detail["modality"].as_str()? {
            "AUDIO" => sum.checked_add(detail["tokenCount"].as_u64()?),
            "TEXT" | "IMAGE" | "VIDEO" | "DOCUMENT" => Some(sum),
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
        let facts = GeminiSpendFacts::read(Some(&raw), actual.map(str::to_owned), &json!({}));
        RequestPricing::config("channel", &config).quote(
            &model,
            &usage,
            &facts,
            "2026-11-25T17:00:00.000Z",
        )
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
}
