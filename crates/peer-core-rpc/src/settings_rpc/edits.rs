//! Conditional user preference writes. Revisions are opaque per connection and
//! derived from stored leaves, never from the lenient presentation defaults.
use super::*;
use peer_contract::params::{ApplyPreferencesParams, PreferenceAction};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

const FIELDS: &[&str] = &[
    "appearance.mode",
    "appearance.diffStyle",
    "appearance.chatAmbientStyle",
    "appearance.chatAmbientFlow",
    "appearance.glassOpacity",
    "appearance.bodyFontSize",
    "appearance.codeFontSize",
    "git.branchPrefix",
    "git.defaultWorktreeBase",
    "locale",
    "replyLanguage",
    "systemInstructions",
    "syncRuntimeQuotas",
    "emergencyStopHotkey",
];
fn invalid() -> RpcError {
    RpcError::invalid_params("INVALID_PREFERENCE_EDIT")
}

pub(crate) fn document(home: &Path) -> Result<Map<String, Value>, RpcError> {
    let Some(bytes) =
        peer_store::settings_snapshot(home).map_err(|e| RpcError::internal_error(e.code()))?
    else {
        return Ok(Map::new());
    };
    let raw: Map<String, Value> = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if !has_valid_memory_fields(&raw)
        || raw.get("schemaVersion").is_some_and(|v| {
            !v.as_i64()
                .is_some_and(|n| (0..=SETTINGS_SCHEMA_VERSION).contains(&n))
        })
    {
        return Err(invalid());
    }
    Ok(raw)
}

fn nested(raw: &Map<String, Value>, parent: &str) -> Result<Map<String, Value>, RpcError> {
    match raw.get(parent) {
        None => Ok(Map::new()),
        Some(Value::Object(o)) => Ok(o.clone()),
        Some(Value::String(mode)) if parent == "appearance" => {
            Ok(Map::from_iter([("mode".into(), json!(mode))]))
        }
        _ => Err(invalid()),
    }
}
fn revision(scope: Uuid, path: &str, value: Option<&Value>, alias: Option<&Value>) -> String {
    // Sort only a temporary comparison projection. Presence is significant.
    let mut compared = json!([path, value.is_some(), value, alias.is_some(), alias]);
    compared.sort_all_objects();
    let bytes = compared.to_string();
    format!(
        "{:x}",
        Sha256::new()
            .chain_update(scope.as_bytes())
            .chain_update(bytes)
            .finalize()
    )
}
fn revisions(raw: &Map<String, Value>, scope: Uuid) -> Result<BTreeMap<String, String>, RpcError> {
    let mut out = BTreeMap::new();
    for &field in FIELDS {
        let token = if let Some((parent, key)) = field.split_once('.') {
            let obj = nested(raw, parent)?;
            let alias = (field == "git.defaultWorktreeBase")
                .then(|| obj.get("defaultBaseBranch"))
                .flatten();
            revision(scope, field, obj.get(key), alias)
        } else {
            revision(scope, field, raw.get(field), None)
        };
        out.insert(field.to_owned(), token);
    }
    out.insert(
        "shortcuts.*".into(),
        revision(scope, "shortcuts.*", None, None),
    );
    for (key, v) in nested(raw, "shortcuts")? {
        let field = format!("shortcuts.{key}");
        if key != "*" {
            out.insert(field.clone(), revision(scope, &field, Some(&v), None));
        }
    }
    Ok(out)
}
fn view(raw: &Map<String, Value>, scope: Uuid) -> Result<Value, RpcError> {
    let settings = Value::Object(strip_retired_shortcuts(raw.clone()));
    serde_json::from_value::<peer_contract::responses::UserSettings>(settings.clone())
        .map_err(|_| invalid())?;
    Ok(json!({"settings":settings,"revisions":revisions(raw,scope)?}))
}
pub(crate) async fn read(ctx: &ServerContext) -> Result<Value, RpcError> {
    let home = ctx.config.data_home.clone();
    let scope = ctx.edit_scope;
    tokio::task::spawn_blocking(move || view(&document(&home)?, scope))
        .await
        .map_err(|_| invalid())?
}

fn permitted(field: &str, value: &Value) -> bool {
    if value.is_null() {
        return field.starts_with("appearance.") || field.starts_with("shortcuts.");
    }
    match field {
        "appearance.mode" => matches!(value.as_str(), Some("light" | "dark" | "system")),
        "appearance.glassOpacity" => value.as_u64().is_some_and(|v| v <= 100),
        "appearance.bodyFontSize" => value.as_u64().is_some_and(|v| (12..=20).contains(&v)),
        "appearance.codeFontSize" => value.as_u64().is_some_and(|v| (11..=18).contains(&v)),
        "syncRuntimeQuotas" | "appearance.chatAmbientFlow" => value.is_boolean(),
        _ if field.starts_with("shortcuts.") => {
            serde_json::from_value::<peer_contract::responses::Shortcut>(value.clone()).is_ok()
        }
        _ => value.is_string(),
    }
}
fn commit(
    home: &Path,
    scope: Uuid,
    input: &ApplyPreferencesParams,
) -> Result<(Value, Map<String, Value>), RpcError> {
    if input.operation.trim().is_empty()
        || input.operation.len() > 128
        || input.changes.is_empty()
        || input.changes.len() > 256
    {
        return Err(invalid());
    }
    let lock = acquire_settings_lock(home)?;
    let mut raw = document(home)?;
    let before = revisions(&raw, scope)?;
    let mut seen = HashSet::new();
    let mut applied = Map::new();
    for edit in &input.changes {
        let field = edit.field.as_str();
        let shortcut = field.strip_prefix("shortcuts.").is_some_and(|k| {
            !k.is_empty()
                && !matches!(k, "*" | "quickChat" | "quick-chat")
                && k.len() <= 128
                && !k.contains('.')
        });
        if !seen.insert(field) || !(FIELDS.contains(&field) || shortcut) {
            return Err(invalid());
        }
        let expected = before.get(field).or_else(|| {
            if shortcut {
                before.get("shortcuts.*")
            } else {
                None
            }
        });
        if expected != Some(&edit.expected) {
            return Err(RpcError::invalid_request("PREFERENCE_CONFLICT"));
        }
        let value = match &edit.change {
            PreferenceAction::Reset => None,
            PreferenceAction::Set(v) => {
                let v = serde_json::to_value(v).map_err(|_| invalid())?;
                if !permitted(field, &v) {
                    return Err(invalid());
                }
                Some(v)
            }
        };
        let (parent, key) = field.split_once('.').unwrap_or((field, ""));
        if key.is_empty() {
            if let Some(v) = value {
                raw.insert(parent.into(), v);
            } else {
                raw.remove(parent);
            }
        } else {
            let mut obj = nested(&raw, parent)?;
            if let Some(v) = value {
                obj.insert(key.into(), v);
            } else {
                obj.remove(key);
                if field == "git.defaultWorktreeBase" {
                    obj.remove("defaultBaseBranch");
                }
            }
            if !obj.is_empty() || raw.contains_key(parent) {
                raw.insert(parent.into(), Value::Object(obj));
            }
        }
        applied.insert(
            parent.to_owned(),
            raw.get(parent).cloned().unwrap_or(Value::Null),
        );
    }
    let confirmed = view(&raw, scope)?;
    let fields = input
        .changes
        .iter()
        .map(|e| e.field.as_str())
        .collect::<Vec<_>>();
    let receipt = json!({"operation":input.operation,"fields":fields,"confirmed":confirmed});
    let next = Value::Object(raw);
    if serde_json::to_vec_pretty(&next)
        .map_err(|_| invalid())?
        .len()
        >= 4 * 1024 * 1024
    {
        return Err(invalid());
    }
    write_settings_locked(&lock, &settings_path(home), &next)?;
    Ok((receipt, applied))
}
pub(crate) async fn apply(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let request = serde_json::from_value(params).map_err(|_| invalid())?;
    let scope = ctx.edit_scope;
    let home = ctx.config.data_home.clone();
    let (receipt, applied) = tokio::task::spawn_blocking(move || commit(&home, scope, &request))
        .await
        .map_err(|_| RpcError::internal_error("SETTINGS_OUTCOME_UNKNOWN"))??;
    let settings = &receipt["confirmed"]["settings"];
    if let Some(locale) = applied.get("locale").and_then(Value::as_str) {
        ctx.session().set_locale(locale);
    }
    if applied.contains_key("systemInstructions") {
        record_instructions(ctx, settings);
    }
    broadcast_settings_changed(ctx, applied, settings).await;
    Ok(receipt)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request(b: &BTreeMap<String, String>, items: &[(&str, Value)]) -> ApplyPreferencesParams {
        let changes:Vec<_>=items.iter().map(|(key,val)|json!({"field":key,"expected":b[*key],"change":{"action":"set","value":val}})).collect();
        serde_json::from_value(json!({"operation":"test","changes":changes})).unwrap()
    }
    #[test]
    fn field_comparison_is_semantic_without_rewriting_input() {
        let scope = Uuid::new_v4();
        let token = |value| revision(scope, "shortcuts.example", value, None);
        let a = json!({"a":true,"b":[{"x":1,"y":2},null]});
        let serialized = a.to_string();
        let b = json!({"b":[{"y":2,"x":1},null],"a":true});
        assert_eq!(token(Some(&a)), token(Some(&b)));
        assert_eq!(a.to_string(), serialized);
        let mut reordered = b.clone();
        reordered["b"].as_array_mut().unwrap().reverse();
        assert_ne!(token(Some(&a)), token(Some(&reordered)));
        assert_ne!(token(None), token(Some(&Value::Null)));
    }

    #[test]
    fn concurrent_edits_are_leaf_scoped_atomic_and_connection_bound() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        let file = settings_path(home);
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        fs::write(&file,r#"{"appearance":{"mode":"light","future":{"dark":null}},"git":{"defaultBaseBranch":"v1","future":true},"unknown":[null,1]}"#).unwrap();
        let original = document(home).unwrap();
        let ba = revisions(&original, a).unwrap();
        let bb = revisions(&original, b).unwrap();
        let first = request(&ba, &[("appearance.mode", json!("dark"))]);
        assert!(commit(home, b, &first).is_err());
        let receipt = commit(home, a, &first).unwrap().0;
        assert_eq!(receipt["fields"], json!(["appearance.mode"]));
        commit(
            home,
            b,
            &request(
                &bb,
                &[
                    ("appearance.diffStyle", json!("split")),
                    ("git.branchPrefix", json!("a/")),
                ],
            ),
        )
        .unwrap();
        let saved = fs::read(&file).unwrap();
        assert!(
            commit(
                home,
                b,
                &request(
                    &bb,
                    &[
                        ("replyLanguage", json!("fr")),
                        ("appearance.mode", json!("system"))
                    ]
                )
            )
            .is_err()
        );
        assert_eq!(saved, fs::read(&file).unwrap());
        let now = document(home).unwrap();
        assert_eq!(
            now["appearance"],
            json!({"mode":"dark","diffStyle":"split","future":{"dark":null}})
        );
        assert_eq!(
            now["git"],
            json!({"defaultBaseBranch":"v1","future":true,"branchPrefix":"a/"})
        );
        assert_eq!(now["unknown"], original["unknown"]);
        let fresh = revisions(&now, b).unwrap();
        commit(
            home,
            b,
            &request(&fresh, &[("git.branchPrefix", json!("b/"))]),
        )
        .unwrap();
        assert_eq!(document(home).unwrap()["git"]["branchPrefix"], "b/");
    }
    #[test]
    fn legacy_mode_null_absence_and_reset_are_distinct() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        let scope = Uuid::new_v4();
        fs::write(settings_path(home), r#"{"appearance":"dark"}"#).unwrap();
        let old = revisions(&document(home).unwrap(), scope).unwrap();
        commit(
            home,
            scope,
            &request(&old, &[("appearance.diffStyle", Value::Null)]),
        )
        .unwrap();
        let next = document(home).unwrap();
        assert_eq!(next["appearance"], json!({"mode":"dark","diffStyle":null}));
        let now = revisions(&next, scope).unwrap();
        assert_ne!(old["appearance.diffStyle"], now["appearance.diffStyle"]);
        let reset=serde_json::from_value(json!({"operation":"reset","changes":[{"field":"appearance.diffStyle","expected":now["appearance.diffStyle"],"change":{"action":"reset"}}]})).unwrap();
        commit(home, scope, &reset).unwrap();
        assert_eq!(
            document(home).unwrap()["appearance"],
            json!({"mode":"dark"})
        );
    }
    #[test]
    fn untrusted_documents_never_become_defaults() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        let scope = Uuid::new_v4();
        let req = request(
            &revisions(&Map::new(), scope).unwrap(),
            &[("appearance.mode", json!("dark"))],
        );
        for text in [
            "{",
            "[]",
            r#"{"schemaVersion":99}"#,
            r#"{"git":[]}"#,
            r#"{"schemaVersion":null}"#,
        ] {
            fs::write(settings_path(home), text).unwrap();
            assert!(commit(home, scope, &req).is_err());
            assert_eq!(fs::read_to_string(settings_path(home)).unwrap(), text);
        }
    }
}
