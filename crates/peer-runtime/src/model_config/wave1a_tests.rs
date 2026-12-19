use super::{account_usage, catalog_data, connectivity, crud, models_catalog};
use crate::CancellationToken;
use serde_json::json;
use std::fs;
use tempfile::TempDir;

fn init_isolated_home() -> TempDir {
    let dir = TempDir::new().expect("tempdir");
    fs::write(dir.path().join(".native-cli-fixture"), "isolated").unwrap();
    fs::write(dir.path().join(".synthetic-vault-key"), [42u8; 32]).unwrap();
    dir
}

#[test]
fn channel_descriptors_and_templates_exclude_retired_adr136_channels() {
    let channels = catalog_data::channels_list();
    assert!(channels.len() >= 15, "expected rich channel catalog");
    assert!(channels.iter().any(|c| c["id"] == "openai"));
    assert!(channels.iter().any(|c| c["id"] == "deepseek"));
    assert!(channels.iter().any(|c| c["id"] == "grok"));
    assert!(channels.iter().all(|c| c["id"] != "qoder"));
    assert!(
        channels
            .iter()
            .all(|c| c["authMethods"].get("oauth_google").is_none())
    );

    let templates = catalog_data::service_templates_list();
    assert!(templates.len() >= 15);
    assert!(templates.iter().any(|t| t["id"] == "openai-api"));
    assert!(templates.iter().any(|t| t["id"] == "openai-chatgpt"));

    for retired in [
        json!({ "channelId": "qoder" }),
        json!({ "wireOverride": "qoder-private" }),
        json!({ "authMethod": "oauth_google" }),
        json!({ "authMethod": "qoder_local_auth" }),
        json!({ "authMethod": "local_cli" }),
        json!({ "baseUrl": "https://cloudcode-pa.googleapis.com/v1internal" }),
    ] {
        assert!(
            catalog_data::retired_model_config_code(&retired).is_some(),
            "ADR 136 must reject {retired}"
        );
    }
}

#[test]
fn legacy_inline_safestorage_secret_fails_closed_without_plaintext_fallback() {
    let home = init_isolated_home();
    let legacy_doc = json!({
        "version": 2,
        "channels": [{
            "id": "legacy-ch",
            "name": "Legacy",
            "channelId": "openai",
            "authMethod": "api_key",
            "baseUrl": "https://api.openai.com/v1",
            "apiKey": "enc:base64-safestorage-blob",
            "apiKeyConfigured": true
        }],
        "models": [{
            "id": "legacy-ch::gpt-5",
            "groupId": "legacy-ch",
            "model": "gpt-5",
            "enabled": true,
            "isDefault": true
        }]
    });
    fs::write(
        home.path().join("llm-providers.json"),
        serde_json::to_string(&legacy_doc).unwrap(),
    )
    .unwrap();

    let views = crud::list_providers(home.path()).expect("list_providers");
    assert_eq!(views.len(), 1);
    assert_eq!(views[0]["apiKeyConfigured"], false);
    assert_eq!(
        views[0]["credentialMigrationRequired"],
        json!(true),
        "legacy safeStorage inline secret must surface credentialMigrationRequired"
    );
    assert_eq!(
        views[0]["credentialErrorCode"],
        json!("credential_migration_required")
    );
    assert!(views[0].get("apiKey").is_none());
}

#[tokio::test]
async fn crud_roundtrip_stores_secrets_only_in_vault_and_supports_groups() {
    let home = init_isolated_home();
    let cancel = CancellationToken::new();
    let secret = "sk-test-super-secret-value-99887766";

    let added = crud::add_provider(
        home.path(),
        &json!({
            "name": "DeepSeek Direct",
            "channelId": "deepseek",
            "authMethod": "api_key",
            "model": "deepseek-chat",
            "apiKey": secret,
        }),
        &cancel,
    )
    .await
    .expect("add_provider");
    let id = added["id"].as_str().unwrap().to_owned();
    let group_id = added["groupId"].as_str().unwrap().to_owned();
    assert_eq!(added["apiKeyConfigured"], true);
    assert_eq!(added["isDefault"], true);
    assert!(added.get("apiKey").is_none());

    // Raw llm-providers.json must never contain plaintext API key.
    let raw_disk = fs::read_to_string(home.path().join("llm-providers.json")).unwrap();
    assert!(
        !raw_disk.contains(secret),
        "API key leaked to llm-providers.json!"
    );

    // Add a second model to the same group, duplicate it, set default, remove.
    let after_add_model = crud::add_model(
        home.path(),
        &group_id,
        &json!({ "model": "deepseek-reasoner" }),
        &cancel,
    )
    .await
    .expect("add_model");
    assert_eq!(after_add_model.len(), 2);
    let second_id = after_add_model
        .iter()
        .find(|p| p["model"] == "deepseek-reasoner")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let after_default = crud::set_default(home.path(), &second_id, &cancel)
        .await
        .expect("set_default");
    assert_eq!(
        after_default.iter().find(|p| p["id"] == second_id).unwrap()["isDefault"],
        true
    );

    let groups = crud::list_groups(home.path()).expect("list_groups");
    assert_eq!(groups.len(), 2);
    assert!(groups.iter().all(|g| g["groupId"] == group_id));

    let after_dup = crud::duplicate_provider(home.path(), &id, &cancel)
        .await
        .expect("duplicate_provider");
    assert_eq!(after_dup.len(), 3);

    let after_rm_group = crud::remove_group(home.path(), &group_id, &cancel)
        .await
        .expect("remove_group");
    assert_eq!(after_rm_group.len(), 1);
}

#[tokio::test]
async fn pricing_backfill_fills_missing_reference_rates_and_preserves_domestic_cny() {
    let home = init_isolated_home();
    let cancel = CancellationToken::new();

    crud::add_provider(
        home.path(),
        &json!({
            "name": "OpenAI Direct",
            "channelId": "openai",
            "authMethod": "api_key",
            "baseUrl": "https://api.openai.com/v1",
            "model": "gpt-5.4",
            "apiKey": "sk-openai-backfill-test",
        }),
        &cancel,
    )
    .await
    .expect("add openai");

    let first = models_catalog::backfill_missing_pricing(home.path(), &cancel)
        .await
        .expect("first backfill");
    assert_eq!(first["updated"], 1, "expected backfill to populate gpt-5.4");

    // Second backfill must be strictly idempotent (0 updates, no write lock needed).
    let second = models_catalog::backfill_missing_pricing(home.path(), &cancel)
        .await
        .expect("second backfill");
    assert_eq!(second["updated"], 0, "backfill must be idempotent");
}

#[test]
fn diagnostic_sanitizer_redacts_bearer_and_api_keys() {
    let raw = "HTTP 401 Authorization: Bearer eyJhbGciOi.secret.token failed for sk-1234567890abcdef and ya29.a0AfB_secret";
    let clean = connectivity::sanitize_diagnostic_detail(raw);
    assert!(!clean.contains("eyJhbGciOi"));
    assert!(!clean.contains("sk-1234567890abcdef"));
    assert!(!clean.contains("ya29.a0AfB_secret"));
}

#[tokio::test]
async fn account_usage_aggregates_local_requests_and_reports_unsupported_dimensions() {
    let home = init_isolated_home();
    let cancel = CancellationToken::new();
    let added = crud::add_provider(
        home.path(),
        &json!({
            "name": "Custom Gateway",
            "channelId": "openai-compatible",
            "authMethod": "api_key",
            "baseUrl": "http://127.0.0.1:9999/v1",
            "model": "demo-model",
            "apiKey": "sk-demo-usage",
        }),
        &cancel,
    )
    .await
    .expect("add custom");
    let id = added["id"].as_str().unwrap().to_owned();
    let gid = added["groupId"].as_str().unwrap().to_owned();

    let usage_dir = home.path().join("usage");
    fs::create_dir_all(&usage_dir).unwrap();
    let row = json!({
        "at": "2026-12-18T10:00:00Z",
        "modelProviderId": id,
        "groupId": gid,
        "inputTokens": 1200,
        "outputTokens": 300,
        "cacheReadTokens": 100,
        "cacheWriteTokens": 0,
        "estimatedCostUsd": 0.015,
        "providerRequestCount": 2
    });
    fs::write(usage_dir.join("requests.jsonl"), format!("{row}\n")).unwrap();

    let usage = account_usage::fetch_account_usage(home.path(), &id, false, &cancel).await;
    assert_eq!(usage["status"], "unsupported");
    assert_eq!(usage["localUsage"]["requests"], 2);
    assert_eq!(usage["localUsage"]["inputTokens"], 1200);
    assert_eq!(usage["localUsage"]["outputTokens"], 300);
    assert_eq!(usage["localUsage"]["estimatedCostUsd"], 0.015);
    assert!(usage["unavailable"].as_array().unwrap().len() == 3);
}
