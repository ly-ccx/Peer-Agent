use peer_protocol::{DecimalAmount, RuntimeTurnUsage};
use serde_json::{Value, json};

pub(super) fn summary(turn: &RuntimeTurnUsage) -> Value {
    let mut result = json!(turn.amounts);
    let prices = &turn.request_breakdown;
    // A partial sum or a mixture of currencies is not a turn price.
    if prices.len() as u64 == turn.provider_request_count
        && let Some((currency, _)) = prices.first().and_then(|p| p.money())
        && let Some(total) = prices.iter().try_fold(DecimalAmount::ZERO, |total, p| {
            let (unit, amount) = p.money()?;
            (unit == currency).then_some(())?;
            total.checked_add(amount)
        })
    {
        result["currency"] = json!(currency);
        result["estimatedCost"] = json!(total);
        if prices.iter().all(|r| {
            r.cost_basis == Some(peer_protocol::model_pricing::CostBasis::SubscriptionEquivalent)
        }) {
            result["costSource"] = json!("subscription_equivalent");
        } else if prices
            .iter()
            .all(|r| r.pricing_source.as_deref() == Some("provider_actual"))
        {
            result["costSource"] = json!("engine_reported");
        } else if prices.iter().all(|r| r.catalog_version.is_some()) {
            result["costSource"] = json!("catalog_estimate");
        }
    }
    result
}

pub(super) fn external(
    f: &peer_protocol::runtime_harness::RuntimeFrozenIdentity,
    content: &super::external_settlement::TurnContent,
    at: &str,
) -> Value {
    let mut fields = content
        .reported_usage
        .clone()
        .or_else(|| content.turn_amounts.as_ref().map(|a| json!(a)))
        .unwrap_or_else(|| json!({}));
    let price = peer_runtime::harness::external_price(
        f.run_runtime_kind,
        f.model.as_deref(),
        &fields,
        at,
        content.gateway,
    );
    if content.gateway {
        return price;
    }
    if let (Some(input), Some(output), Some(total), Some(read), Some(write)) = (
        fields["inputTokens"].as_u64(),
        fields["outputTokens"].as_u64(),
        fields["totalTokens"].as_u64(),
        fields["cacheReadTokens"].as_u64(),
        fields["cacheWriteTokens"].as_u64(),
    ) && input.checked_add(output) == Some(total)
        && let Some(net) = input.checked_sub(read).and_then(|v| v.checked_sub(write))
    {
        fields["inputTokens"] = json!(net);
    }
    fields
        .as_object_mut()
        .unwrap()
        .extend(price.as_object().unwrap().clone());
    fields
}
