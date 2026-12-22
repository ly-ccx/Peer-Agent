//! Shell preferences are top-level patches in the Core settings store.
use super::*;
use serde_json::{Value, json};
pub(super) fn apply(s: &mut RuntimeSnapshot, raw: &Value) {
    if let Some(keys) = raw["desktopRosterPins"].as_array() {
        s.pin_order = keys
            .iter()
            .filter_map(Value::as_str)
            .filter(|k| k.starts_with("bot:") || k.starts_with("group:"))
            .map(str::to_owned)
            .collect();
    }
    if let Ok(widths) = serde_json::from_value(raw["desktopColumnWidths"].clone()) {
        s.column_widths = Some(widths);
    }
}
pub(crate) async fn persist(rpc: &PeerRpcClient, b: &RuntimeBridge, key: &str, value: Value) {
    match rpc.update_settings_patch(json!({(key):value})).await {
        Ok(raw) if raw[key] == value => b.update_snapshot(|s| apply(s, &raw)),
        other => b.update_snapshot(|s| {
            let zh = s.locale.starts_with("zh");
            s.command_error = Some(match other {
                Err(e) => delivery::error(&e, zh),
                Ok(v) => delivery::rejection(&v, zh),
            });
        }),
    }
}
