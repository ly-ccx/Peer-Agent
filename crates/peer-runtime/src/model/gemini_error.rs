//! Classification requires an official Gemini response and specific upstream evidence.
use serde_json::Value;

pub(super) const RATE: &str = "gemini_rate_limited";
pub(super) const SPEND: &str = "gemini_spend_or_quota_exhausted";
pub(super) const UNKNOWN: &str = "gemini_usage_limit_unknown";

#[derive(Default)]
struct Evidence {
    rate: bool,
    spend: bool,
}

impl Evidence {
    fn read(&mut self, text: &str) {
        if text.len() > 4096 {
            return;
        }
        let text = text.to_ascii_lowercase();
        let words = text.split(|c: char| !c.is_ascii_alphanumeric());
        self.rate |= words.clone().any(|w| matches!(w, "rpm" | "tpm" | "rpd"))
            || [
                "perminute",
                "perday",
                "per_minute",
                "per_day",
                "per minute",
                "per day",
                "rate_limit",
                "rate limit",
            ]
            .iter()
            .any(|s| text.contains(s));
        self.spend |= [
            "spend_cap",
            "spend cap",
            "spending limit",
            "spending cap",
            "monthly spend",
            "billing limit",
            "billing_limit",
            "billing_hard_limit",
            "prepay funds",
            "prepaid balance",
            "credits exhausted",
            "credits_exhausted",
            "quota_exhausted",
            "insufficient_quota",
        ]
        .iter()
        .any(|s| text.contains(s));
    }
}

pub(super) fn classify(error: &Value) -> (&'static str, Option<u64>) {
    let mut evidence = Evidence::default();
    let mut retry = None;
    for detail in error["details"].as_array().into_iter().flatten().take(32) {
        match detail["@type"].as_str() {
            Some("type.googleapis.com/google.rpc.QuotaFailure") => {
                for row in detail["violations"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .take(32)
                {
                    for key in ["quotaId", "quotaMetric", "description"] {
                        if let Some(text) = row[key].as_str() {
                            evidence.read(text);
                        }
                    }
                }
            }
            Some("type.googleapis.com/google.rpc.ErrorInfo") => {
                for value in [
                    &detail["reason"],
                    &detail["metadata"]["quota_limit"],
                    &detail["metadata"]["quota_metric"],
                ] {
                    if let Some(text) = value.as_str() {
                        evidence.read(text);
                    }
                }
            }
            Some("type.googleapis.com/google.rpc.RetryInfo") => {
                retry = retry.or_else(|| retry_delay(detail["retryDelay"].as_str()?));
            }
            _ => {}
        }
    }
    if let Some(message) = error["message"].as_str() {
        evidence.read(message);
    }
    let code = match (evidence.rate, evidence.spend) {
        (true, false) => RATE,
        (false, true) => SPEND,
        _ => UNKNOWN,
    };
    (code, retry)
}

fn retry_delay(delay: &str) -> Option<u64> {
    let suffix = delay.strip_suffix('s')?;
    let (whole, fraction) = suffix.split_once('.').unwrap_or((suffix, ""));
    if whole.is_empty()
        || !whole.bytes().all(|x| x.is_ascii_digit())
        || fraction.len() > 9
        || !fraction.bytes().all(|x| x.is_ascii_digit())
    {
        return None;
    }
    let millis = fraction
        .bytes()
        .take(3)
        .chain(std::iter::repeat(b'0'))
        .take(3)
        .fold(0u64, |n, b| n * 10 + u64::from(b - b'0'));
    let ceil = u64::from(fraction.bytes().skip(3).any(|b| b != b'0'));
    whole
        .parse::<u64>()
        .ok()?
        .checked_mul(1000)?
        .checked_add(millis + ceil)
        .filter(|value| *value <= 9_007_199_254_740_991)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_specific_upstream_evidence_assigns_a_cause() {
        assert_eq!(retry_delay("3600s"), Some(3_600_000));
        let retry =
            json!({"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"1.2501s"});
        let details = |extra: Value| json!({"details":[retry.clone(), extra]});
        assert_eq!(
            classify(&json!({"status":"RESOURCE_EXHAUSTED"})),
            (UNKNOWN, None)
        );
        assert_eq!(
            classify(&json!({"details":[retry.clone()]})),
            (UNKNOWN, Some(1_251))
        );
        assert_eq!(
            classify(&details(json!({
                "@type":"type.googleapis.com/google.rpc.QuotaFailure",
                "violations":[{"quotaId":"GenerateRequestsPerMinutePerProject"},
                    {"quotaMetric":"InputTokensPerMinute"}]
            }))),
            (RATE, Some(1_251))
        );
        assert_eq!(
            classify(&details(json!({
                "@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"BILLING_HARD_LIMIT"
            }))),
            (SPEND, Some(1_251))
        );
        assert_eq!(
            classify(&json!({"message":"Monthly spend cap exceeded"})),
            (SPEND, None)
        );
        assert_eq!(
            classify(&json!({"message":"RPM and monthly spend restrictions"})),
            (UNKNOWN, None)
        );
    }
}
