use peer_protocol::{
    DecimalAmount, UsageAmounts,
    model_pricing::{PricingContext, catalog_quote, valid_currency},
    runtime_harness::RuntimeKind,
};
use serde_json::{Value, json};

/// Price only disjoint turn buckets. Managed driver observations are diagnostics.
pub fn external_price(
    kind: RuntimeKind,
    model: Option<&str>,
    fields: &Value,
    at: &str,
    gateway: bool,
) -> Value {
    if gateway {
        return json!({"costUnavailableReason":"gateway_managed"});
    }
    if let Some(amount) = fields["estimatedCost"]
        .as_str()
        .and_then(DecimalAmount::parse)
        && let Some(unit) = fields["currency"].as_str().filter(|s| valid_currency(s))
    {
        return json!({"estimatedCost":amount,"currency":unit,"costSource":if kind==RuntimeKind::ClaudeCode{"subscription_reference"}else{"engine_reported"}});
    }
    let Some(model) = model.filter(|m| !m.trim().is_empty()) else {
        return json!({"costUnavailableReason":"missing_model_id"});
    };
    let Some(amounts) = buckets(fields) else {
        return json!({"costUnavailableReason":"missing_token_breakdown"});
    };
    let provider = match kind {
        RuntimeKind::ClaudeCode => Some("anthropic"),
        RuntimeKind::Codex => Some("openai"),
        _ => None,
    };
    let Some(q) = catalog_quote(provider, model, at, &amounts, &PricingContext::default()) else {
        return json!({"costUnavailableReason":"unmatched_model"});
    };
    json!({"estimatedCost":q.amount,"currency":q.currency,"costSource":if kind==RuntimeKind::Peer{"catalog_estimate"}else{"subscription_equivalent"},"pricingSource":q.source,"catalogVersion":q.catalog_version})
}

pub(super) fn buckets(fields: &Value) -> Option<UsageAmounts> {
    let mut input = fields["inputTokens"].as_u64()?;
    let output = fields["outputTokens"].as_u64()?;
    let read = fields["cacheReadTokens"].as_u64()?;
    let write = fields["cacheWriteTokens"].as_u64()?;
    let cached = read.checked_add(write)?;
    let io = input.checked_add(output)?;
    let total = fields["totalTokens"]
        .as_u64()
        .unwrap_or(io.checked_add(cached)?);
    if total == io {
        input = input.checked_sub(cached)?
    } else if total != io.checked_add(cached)? {
        return None;
    }
    (total > 0).then_some(UsageAmounts {
        input_tokens: input,
        output_tokens: output,
        cache_read_tokens: read,
        cache_write_tokens: write,
        total_tokens: total,
    })
}

#[test]
fn neon_and_external_priority() {
    let mut fields = json!({"inputTokens":600000,"outputTokens":72300,"cacheReadTokens":7500000,"cacheWriteTokens":0});
    let price = |m: &str, v: &Value, g| {
        external_price(RuntimeKind::Acp, Some(m), v, "2026-12-22T00:00:00Z", g)
    };
    let neon = "gemini-4-neon-high";
    let q = price(neon, &fields, false);
    assert_eq!(q["estimatedCost"], "4.0095", "{q}");
    assert_eq!(q["currency"], "USD");
    assert_eq!(q["costSource"], "subscription_equivalent");
    assert_eq!(
        price("unknown", &fields, false)["costUnavailableReason"],
        "unmatched_model"
    );
    fields["cacheWriteTokens"] = json!(1);
    assert!(price(neon, &fields, false)["estimatedCost"].is_null());
    fields["estimatedCost"] = json!("0");
    fields["currency"] = json!("CNY");
    assert_eq!(price(neon, &fields, false)["estimatedCost"], "0");
    assert!(price(neon, &fields, true)["estimatedCost"].is_null());
    assert_eq!(
        external_price(RuntimeKind::ClaudeCode, None, &fields, "", false)["costSource"],
        "subscription_reference"
    );
}
