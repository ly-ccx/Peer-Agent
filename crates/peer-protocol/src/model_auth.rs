use serde::Serialize;
/// Human-facing account-management facts; never contains a device code or token.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelAuthorizationPrompt {
    pub authorization_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ModelMetadataState {
    Synced,
    RebuildRequired,
    CommitUnknown,
}
pub fn model_oauth_hint_fields() -> &'static [String] {
    static FIELDS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    FIELDS.get_or_init(|| {
        let data: serde_json::Value = serde_json::from_str(include_str!(
            "../../../packages/protocol/contracts/native-cli/model-binding.json"
        ))
        .expect("verified model binding contract");
        data["hintFields"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect()
    })
}
pub fn model_config_binding(value: &serde_json::Value) -> Result<String, crate::DigestError> {
    crate::javascript_json_string(&without_hints(value))
}

fn without_hints(value: &serde_json::Value) -> serde_json::Value {
    let mut value = value.clone();
    if let Some(object) = value.as_object_mut() {
        for field in model_oauth_hint_fields() {
            object.remove(field);
        }
    }
    value
}

/// Preserve the existing JS admissibility fence, but compare typed values.
/// Headers are applied in insertion order (including case-folded collisions).
pub fn same_model_config(
    left: &serde_json::Value,
    right: &serde_json::Value,
) -> Result<bool, crate::DigestError> {
    let left = without_hints(left);
    let right = without_hints(right);
    crate::javascript_json_string(&left)?;
    crate::javascript_json_string(&right)?;
    if left != right {
        return Ok(false);
    }
    fn headers(row: &serde_json::Value) -> Option<&serde_json::Map<String, serde_json::Value>> {
        row.get("customHeaders")
            .and_then(serde_json::Value::as_object)
    }
    Ok(match (headers(&left), headers(&right)) {
        // Numbers are rendered as HTTP strings. Unlike ordinary metadata,
        // a header containing -0.0 has different wire bytes from 0.0.
        (Some(a), Some(b)) => {
            a.iter().eq(b.iter())
                && a.values().zip(b.values()).all(|(x, y)| {
                    !x.is_f64() || x.as_f64().map(f64::to_bits) == y.as_f64().map(f64::to_bits)
                })
        }
        _ => true,
    })
}
#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ModelAccountState {
    NotLoggedIn,
    Authenticated,
    RefreshRequired,
    RecoveryRequired,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelAccountStatus {
    pub channel_id: String,
    pub auth_method: String,
    pub status: ModelAccountState,
    pub expires: Option<u64>,
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn comparison_keeps_exact_types_and_original_js_limits() {
        use serde_json::json;
        let a = json!({"name":"test","a":1,"nested":{"oauthConfigured":true}});
        let b = json!({"a":1,"name":"test","oauthAccountId":"hint","oauthConfigured":false,"oauthExpires":0,"nested":{"oauthConfigured":true}});
        let before = b.to_string();
        assert_eq!(same_model_config(&a, &b), Ok(true));
        assert_eq!(b.to_string(), before);
        let mut other = b.clone();
        other["a"] = json!(1.0);
        assert_eq!(same_model_config(&a, &other), Ok(false));
        other = b;
        other["nested"]["oauthConfigured"] = json!(false);
        assert_eq!(same_model_config(&a, &other), Ok(false));
        let invalid = json!({"id":"a","number":u64::MAX});
        assert_eq!(
            same_model_config(&invalid, &invalid),
            Err(crate::DigestError::UnsafeInteger)
        );
    }

    #[test]
    fn operational_bindings_match_actual_typescript_serialization() {
        let data: serde_json::Value = serde_json::from_str(include_str!(
            "../../../packages/protocol/contracts/native-cli/model-binding.json"
        ))
        .unwrap();
        for case in data["cases"].as_array().unwrap() {
            assert_eq!(
                model_config_binding(&case["value"]).unwrap(),
                case["expected"].as_str().unwrap()
            );
        }
    }
    #[test]
    fn browser_and_device_prompts_match_the_machine_output_contract_without_secret_fields() {
        let data: serde_json::Value = serde_json::from_str(include_str!(
            "../../../packages/protocol/contracts/native-cli/model-oauth.json"
        ))
        .unwrap();
        let examples = [
            ModelAuthorizationPrompt {
                authorization_url: "https://auth.example/authorize".into(),
                user_code: None,
                expires_at: None,
            },
            ModelAuthorizationPrompt {
                authorization_url: "https://auth.x.ai/activate".into(),
                user_code: Some("TEST-CODE".into()),
                expires_at: Some("2026-11-17T00:15:00Z".into()),
            },
        ];
        assert_eq!(
            serde_json::to_value(examples).unwrap(),
            data["authorizationPrompts"]
        );
    }
    #[test]
    fn account_states_match_the_language_neutral_contract() {
        let data: serde_json::Value = serde_json::from_str(include_str!(
            "../../../packages/protocol/contracts/native-cli/model-oauth.json"
        ))
        .unwrap();
        assert_eq!(
            serde_json::to_value([
                ModelAccountState::NotLoggedIn,
                ModelAccountState::Authenticated,
                ModelAccountState::RefreshRequired,
                ModelAccountState::RecoveryRequired
            ])
            .unwrap(),
            data["accountStates"]
        );
    }
}

#[cfg(test)]
#[test]
fn semantic_header_numbers_keep_the_effective_wire_value() {
    use serde_json::json;
    let positive = json!({"customHeaders":{"X-Number":0.0}});
    let negative = json!({"customHeaders":{"X-Number":-0.0}});
    assert_ne!(
        positive["customHeaders"]["X-Number"].to_string(),
        negative["customHeaders"]["X-Number"].to_string()
    );
    assert_eq!(same_model_config(&positive, &negative), Ok(false));
    assert_eq!(
        same_model_config(&json!({"extra":0.0}), &json!({"extra":-0.0})),
        Ok(true)
    );
}
