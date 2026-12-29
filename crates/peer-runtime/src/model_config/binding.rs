//! Selected identity fence and config ownership for short credential operations.
use super::{CancellationToken, ModelError, read_binding};
use serde_json::Value;
use std::path::{Path, PathBuf};
pub(crate) struct ModelBinding {
    home: PathBuf,
    channel: Value,
    model: Option<Value>,
}
fn unique<'a>(config: &'a Value, field: &str, id: &Value) -> Option<&'a Value> {
    if config["version"] != 2 || id.as_str().is_none_or(str::is_empty) {
        return None;
    }
    let mut rows = config[field]
        .as_array()?
        .iter()
        .filter(|v| v.get("id") == Some(id));
    let first = rows.next()?;
    rows.next().is_none().then_some(first)
}

impl ModelBinding {
    pub(crate) fn channel_id(&self) -> &str {
        self.channel["id"]
            .as_str()
            .expect("validated channel identity")
    }
    pub(crate) fn new(home: &Path, config: &Value, selected: &Value) -> Result<Self, ModelError> {
        let unavailable = || ModelError::new("model_selection_unavailable");
        let model = unique(config, "models", &selected["modelProviderId"])
            .ok_or_else(unavailable)?
            .clone();
        let channel = unique(config, "channels", &model["groupId"])
            .ok_or_else(unavailable)?
            .clone();
        Ok(Self {
            home: home.into(),
            channel,
            model: Some(model),
        })
    }
    /// Catalogs belong to a channel, including when its last model was removed.
    pub(crate) fn for_catalog(home: &Path, channel: &Value) -> Self {
        Self {
            home: home.into(),
            channel: channel.clone(),
            model: None,
        }
    }
    pub(crate) fn account_source(&self) -> Result<String, ModelError> {
        peer_store::usage_accounts::UsageAccounts::source_revision(&self.home)
            .map_err(|_| ModelError::new("model_oauth_binding_changed"))
    }
    pub(crate) fn current_source(&self, rev: &str) -> bool {
        peer_store::ModelConfigStore::new(&self.home)
            .read_existing()
            .is_ok_and(|s| s.source_revision == rev && self.validate_value(&s.value).is_ok())
    }
    /// Only a concrete selected model can renew its own configured account.
    /// This hint is a veto, never a substitute for the Helper snapshot.
    pub(crate) fn selected_subscription(&self, account: Option<&str>) -> bool {
        self.model.is_some()
            && self.channel["authMethod"] == "oauth_chatgpt"
            && self.channel["oauthConfigured"] == true
            && account.is_some_and(|id| {
                !id.trim().is_empty() && self.channel["oauthAccountId"].as_str() == Some(id)
            })
    }
    pub(crate) fn validate(&self) -> Result<(), ModelError> {
        let config = read_binding(&self.home.join("llm-providers.json"))?;
        self.validate_value(&config)
    }
    pub(crate) async fn transaction(
        &self,
        cancel: &CancellationToken,
    ) -> Result<peer_store::ModelConfigTransaction, ModelError> {
        let guard = super::binding_transaction(&self.home, cancel).await?;
        self.validate_value(&guard.snapshot().value)?;
        Ok(guard)
    }
    fn validate_value(&self, config: &Value) -> Result<(), ModelError> {
        let matches = |field: &str, original: &Value| {
            unique(config, field, &original["id"]).is_some_and(|current| {
                peer_protocol::same_model_config(current, original) == Ok(true)
            })
        };
        if config["version"] != 2
            || !matches("channels", &self.channel)
            || self.model.as_ref().is_some_and(|m| !matches("models", m))
        {
            return Err(ModelError::new("model_configuration_changed"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn semantic_binding_survives_an_unrelated_real_default_save() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let path = home.join("llm-providers.json");
        let doc = json!({"version":2,"channels":[{"id":"g","groupId":"g","name":"sample","provider":"openai","channelId":"openai","authMethod":"oauth_chatgpt","oauthConfigured":true,"configVersion":1},{"id":"b","groupId":"b","channelId":"openai-compatible","authMethod":"api_key"}],"models":[{"id":"m","groupId":"g","model":"gpt-5.4","metadataSource":"manual","enabled":true,"isDefault":false,"contextWindow":8192,"supportsReasoning":true},{"id":"b","groupId":"b","model":"fixture","isDefault":true}]});
        std::fs::write(&path, doc.to_string()).unwrap();
        let cancel = CancellationToken::new();
        let b = ModelBinding::new(home, &doc, &json!({"modelProviderId":"m"})).unwrap();
        use super::super::crud;
        assert_eq!(
            crud::set_default(home, "b", &cancel).await.unwrap_err(),
            "CONDITIONAL_EDIT_REQUIRED"
        );
        let store = peer_store::ModelConfigStore::new(home);
        for _ in 0..4 {
            let scope = uuid::Uuid::new_v4();
            let (shown, version) = crud::edit_directory(home, scope).unwrap();
            let guard = store.begin(std::time::Duration::ZERO, None).unwrap();
            let planned = crud::plan_default(
                guard.snapshot(),
                "b",
                crud::EditCondition {
                    scope,
                    group_id: "b",
                    expected: shown["conditions"]["b"]["complete"].as_str().unwrap(),
                },
            )
            .unwrap();
            assert_eq!(guard.commit(&version, &planned, None).unwrap().value, doc);
            let current = read_binding(&path).unwrap();
            assert_eq!(doc, current);
            b.validate().unwrap();
            b.transaction(&cancel).await.unwrap().finish().unwrap();
        }
    }

    #[test]
    fn semantic_binding_fences_config_id_group_and_header_order() {
        let cfg = json!({"version":2,"channels":[{"id":"g","authMethod":"oauth_chatgpt","customHeaders":{"X-Key":"1","x-key":"2"},"extra":[{"x":1,"y":null},2]}],
            "models":[{"id":"m","groupId":"g","model":"a","enabled":true,"instance":"i"}]});
        let home = Path::new(".");
        let selected = json!({"modelProviderId":"m"});
        let binding = ModelBinding::new(home, &cfg, &selected).unwrap();
        let catalog = ModelBinding::for_catalog(home, &cfg["channels"][0]);
        let mut reordered = cfg.clone();
        reordered["channels"][0]
            .as_object_mut()
            .unwrap()
            .sort_keys();
        reordered["channels"][0]["extra"][0] = json!({"y":null,"x":1});
        reordered["channels"][0]["oauthExpires"] = json!(75);
        reordered["models"][0].as_object_mut().unwrap().sort_keys();
        binding.validate_value(&reordered).unwrap();
        catalog.validate_value(&reordered).unwrap();
        for (key, v) in [
            ("authMethod", json!("api_key")),
            ("baseUrl", json!(null)),
            ("configVersion", json!(2)),
            ("id", json!("other")),
            ("customHeaders", json!({"x-key":"2","X-Key":"1"})),
            ("extra", json!([{"x":1},2])),
            ("extra", json!([2,{"x":1,"y":null}])),
            ("extra", json!([{"x":1.0,"y":null},2])),
        ] {
            let mut changed = cfg.clone();
            changed["channels"][0][key] = v;
            assert!(binding.validate_value(&changed).is_err());
            assert!(catalog.validate_value(&changed).is_err());
        }
        for (key, v) in [
            ("instance", json!("j")),
            ("id", json!("other")),
            ("groupId", json!("other")),
            ("model", json!("b")),
            ("enabled", json!(false)),
        ] {
            let mut changed = cfg.clone();
            changed["models"][0][key] = v;
            assert!(binding.validate_value(&changed).is_err());
            catalog.validate_value(&changed).unwrap();
        }
        for section in ["channels", "models"] {
            let mut ambiguous = cfg.clone();
            ambiguous[section]
                .as_array_mut()
                .unwrap()
                .push(cfg[section][0].clone());
            assert!(binding.validate_value(&ambiguous).is_err());
            assert!(ModelBinding::new(home, &ambiguous, &selected).is_err());
        }
        let mut version = cfg;
        version["version"] = json!(3);
        assert!(binding.validate_value(&version).is_err());
        assert!(ModelBinding::new(home, &version, &selected).is_err());
    }
}

#[cfg(test)]
#[tokio::test]
async fn semantic_binding_rejects_lossy_source_even_under_the_write_lock() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let path = home.join("llm-providers.json");
    let raw = r#"{"version":2,"channels":[{"id":"g","customHeaders":{"X":"1","x":"2"},"extra":[{"x":1}]}],"models":[{"id":"m","groupId":"g"}]}"#;
    let doc = serde_json::from_str(raw).unwrap();
    let b = ModelBinding::new(home, &doc, &json!({"modelProviderId":"m"})).unwrap();
    let cancel = CancellationToken::new();
    std::fs::write(&path, raw).unwrap();
    b.validate().unwrap();
    b.transaction(&cancel).await.unwrap().finish().unwrap();
    for bad in [
        raw.replace(r#""X":"1""#, r#""X":"bad","\u0058":"1""#),
        raw.replace(r#""x":1"#, r#""x":1,"x":1"#),
    ] {
        std::fs::write(&path, &bad).unwrap();
        assert!(b.validate().is_err());
        assert!(b.transaction(&cancel).await.is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), bad);
    }
}
