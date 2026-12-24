//! Shell preferences are top-level patches in the Core settings store.
use super::*;
use peer_contract::responses::UserSettings;
use serde_json::{Value, json};
pub(super) fn apply(s: &mut RuntimeSnapshot, raw: &UserSettings) {
    if let Some(keys) = &raw.desktop_roster_pins {
        s.pin_order = keys
            .iter()
            .filter(|k| k.starts_with("bot:") || k.starts_with("group:"))
            .cloned()
            .collect();
    }
    if let Some(widths) = raw.desktop_column_widths {
        s.column_widths = Some(widths.0);
    }
}
pub(crate) async fn persist(rpc: &PeerRpcClient, b: &RuntimeBridge, key: &str, value: Value) {
    match rpc.update_settings_patch(json!({(key):value})).await {
        Ok(raw) => {
            let matches = match key {
                "desktopRosterPins" => {
                    raw.desktop_roster_pins
                        .as_ref()
                        .and_then(|v| serde_json::to_value(v).ok())
                        .as_ref()
                        == Some(&value)
                }
                "desktopColumnWidths" => {
                    raw.desktop_column_widths
                        .and_then(|v| serde_json::to_value(v).ok())
                        .as_ref()
                        == Some(&value)
                }
                _ => false,
            };
            if matches && raw.ok != Some(false) {
                b.update_snapshot(|s| apply(s, &raw));
            } else {
                b.update_snapshot(|s| {
                    let zh = s.locale.starts_with("zh");
                    s.command_error = Some(delivery::rejection(
                        &serde_json::to_value(&raw).unwrap_or_default(),
                        zh,
                    ));
                });
            }
        }
        Err(e) => b.update_snapshot(|s| {
            let zh = s.locale.starts_with("zh");
            s.command_error = Some(delivery::error(&e, zh));
        }),
    }
}
