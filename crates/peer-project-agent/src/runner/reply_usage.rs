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
    }
    result
}
