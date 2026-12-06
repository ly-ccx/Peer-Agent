use super::*;
use peer_protocol::{
    runtime_harness::{RuntimeBinding, RuntimeKind},
    runtime_manifest::*,
};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::Path};

#[test]
fn manifest_catalog_is_complete_and_round_trips_without_schema_drift() {
    let directory =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/runtime-manifest/manifests");
    let actual: BTreeSet<_> = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .map(|path| path.file_stem().unwrap().to_str().unwrap().to_owned())
        .collect();
    assert_eq!(actual.len(), MANIFESTS.len());
    assert_eq!(
        actual,
        MANIFESTS.iter().map(|(id, _)| (*id).to_owned()).collect()
    );
    assert_eq!(ManifestCatalog::list().len(), 11);
    for (id, raw) in MANIFESTS {
        let manifest = ManifestCatalog::get(id).unwrap();
        assert_eq!(
            serde_json::to_value(manifest).unwrap(),
            serde_json::from_str::<Value>(raw).unwrap(),
            "{id}"
        );
        assert_eq!(
            manifest.permission_mapping.legacy.approve_edits,
            RuntimePermissionLevel::Ask
        );
        assert_eq!(
            manifest.permission_mapping.legacy.workspace_write,
            RuntimePermissionLevel::AutoWorkspace
        );
        let mut field_names = BTreeSet::new();
        for field in &manifest.settings_schema {
            assert!(field.hot_reload && !field.sensitive);
            assert!(field_names.insert(serde_json::to_string(&field.key).unwrap()));
            if field.key == RuntimeSettingKey::IdleReleaseMinutes {
                assert_eq!(
                    serde_json::to_value(&field.default).unwrap(),
                    json!(IDLE_RELEASE_MINUTES)
                );
            }
        }
        assert_eq!(
            preset(manifest).settings.idle_release_minutes,
            IDLE_RELEASE_MINUTES
        );
        if let Some(pattern) = &manifest.discovery.version_regex {
            assert_eq!(regex::Regex::new(pattern).unwrap().captures_len(), 2);
        }
    }
}

#[test]
fn rust_enum_values_match_the_schema_in_both_directions() {
    let schema: Value = serde_json::from_str(include_str!(
        "../../../../packages/runtime-manifest/schema/runtime-manifest.schema.json"
    ))
    .unwrap();
    fn check<T: serde::Serialize + serde::de::DeserializeOwned>(schema: &Value, variants: &[T]) {
        let names: BTreeSet<_> = schema
            .as_array()
            .unwrap()
            .iter()
            .map(|name| name.as_str().unwrap())
            .collect();
        let encoded: Vec<_> = variants
            .iter()
            .map(|variant| serde_json::to_value(variant).unwrap())
            .collect();
        assert_eq!(
            names,
            encoded.iter().map(|name| name.as_str().unwrap()).collect()
        );
        for value in schema.as_array().unwrap() {
            let _: T = serde_json::from_value(value.clone()).unwrap();
        }
    }
    let fields = &schema["properties"];
    check(
        &fields["category"]["enum"],
        &[
            RuntimeCategory::Builtin,
            RuntimeCategory::NativeCli,
            RuntimeCategory::Acp,
            RuntimeCategory::CustomAcp,
        ],
    );
    check(
        &fields["transport"]["enum"],
        &[
            RuntimeTransport::PeerNative,
            RuntimeTransport::CodexAppServer,
            RuntimeTransport::ClaudeStreamJson,
            RuntimeTransport::AcpStdio,
        ],
    );
    check(
        &fields["authModes"]["items"]["properties"]["id"]["enum"],
        &[
            RuntimeAuthMode::BuiltinProvider,
            RuntimeAuthMode::Byos,
            RuntimeAuthMode::PeerGateway,
        ],
    );
    let settings = &fields["settingsSchema"]["items"]["properties"];
    check(
        &settings["key"]["enum"],
        &[
            RuntimeSettingKey::BinaryPath,
            RuntimeSettingKey::ConfigDir,
            RuntimeSettingKey::LaunchArgs,
            RuntimeSettingKey::IdleReleaseMinutes,
        ],
    );
    check(
        &settings["type"]["enum"],
        &[
            RuntimeSettingType::Path,
            RuntimeSettingType::String,
            RuntimeSettingType::StringArray,
            RuntimeSettingType::Number,
            RuntimeSettingType::Boolean,
            RuntimeSettingType::Select,
        ],
    );
    check(
        &settings["section"]["enum"],
        &[
            RuntimeSettingSection::Overview,
            RuntimeSettingSection::Permissions,
            RuntimeSettingSection::Diagnostics,
        ],
    );
}

fn draft(id: &str) -> RuntimeInstanceSettings {
    let mut settings = preset(ManifestCatalog::get("codex").unwrap()).settings;
    settings.instance_id = id.into();
    settings
}
fn upsert(
    store: &RuntimeInstanceStore,
    revision: u64,
    instance: RuntimeInstanceSettings,
) -> RuntimeInstanceUpsertResult {
    store
        .upsert(RuntimeInstanceUpsertInput {
            expected_revision: Some(revision),
            instance,
        })
        .unwrap()
}

#[test]
fn cas_default_and_freeze_preserve_live_and_legacy_instances() {
    let dir = tempfile::tempdir().unwrap();
    let store = RuntimeInstanceStore::new(dir.path());
    let profile_path = dir.path().join("profile.json");
    let old_profile = br#"{"runtimeBinding":{"kind":"codex"}}"#;
    std::fs::write(&profile_path, old_profile).unwrap();
    let binding = serde_json::from_value::<RuntimeBinding>(json!({"kind":"codex"})).unwrap();
    assert_eq!(
        serde_json::to_value(&binding).unwrap(),
        json!({"kind":"codex"})
    );
    assert_eq!(
        store
            .freeze(Some(&binding))
            .unwrap()
            .instance
            .settings
            .instance_id,
        "codex-default"
    );
    assert_eq!(
        store.freeze(None).unwrap().instance.settings.instance_id,
        "peer-builtin"
    );
    assert!(!dir.path().join("runtime-instances.json").exists());

    let account = |name| {
        let dir = dir.path().join(name);
        std::fs::create_dir(&dir).unwrap();
        dir.to_str().unwrap().to_owned()
    };
    let mut personal = draft("codex-default");
    personal.config_dir = Some(account("personal"));
    assert_eq!(upsert(&store, 0, personal).revision, 1);
    let mut work = draft("codex-work");
    work.config_dir = Some(account("work"));
    let initial = upsert(&store, 1, work.clone());
    assert_eq!(initial.revision, 2);
    assert_eq!(store.set_default("codex-work", 2).unwrap().revision, 3);
    let frozen = store.freeze(None).unwrap();
    assert_eq!(frozen.instance, initial.instance);
    let (_, worker) = store.freeze_worker(None, None).unwrap();
    assert_eq!(worker.instance.settings.instance_id, "peer-builtin");
    let (legacy, _) = store.freeze_worker(None, Some(&binding)).unwrap();
    assert_eq!(legacy.instance_id.as_deref(), Some("codex-default"));
    let spec = serde_json::from_value(json!({
        "instanceId":"codex-work","model":"gpt-5.5","effort":"high",
    }))
    .unwrap();
    assert_eq!(
        store.freeze_worker(Some(&spec), Some(&binding)).unwrap().1,
        frozen
    );

    work.display_name = "Work Codex".into();
    let changed = upsert(&store, 3, work);
    assert_eq!(changed.instance.created_at, frozen.instance.created_at);
    assert_eq!(
        store.freeze(None).unwrap().instance.settings.display_name,
        "Work Codex"
    );
    let conflict = store
        .delete(RuntimeInstanceMutationInput {
            instance_id: "codex-work".into(),
            expected_revision: Some(3),
        })
        .unwrap_err();
    assert_eq!(conflict.code, "RUNTIME_INSTANCE_REVISION_CONFLICT");
    assert_eq!(conflict.current_revision, Some(4));
    let receipt = store
        .delete(RuntimeInstanceMutationInput {
            instance_id: "codex-work".into(),
            expected_revision: Some(4),
        })
        .unwrap();
    assert!(receipt.default_changed);
    assert_eq!(receipt.default_instance_id, "peer-builtin");
    assert_eq!(store.freeze(None).unwrap().revision, 5);
    assert_eq!(frozen.instance, initial.instance);
    let lost = RuntimeBinding {
        kind: RuntimeKind::Codex,
        instance_id: Some("codex-work".into()),
        ..Default::default()
    };
    assert_eq!(
        store.freeze(Some(&lost)).unwrap_err().code,
        "RUNTIME_INSTANCE_NOT_FOUND"
    );
    assert_eq!(std::fs::read(profile_path).unwrap(), old_profile);
    assert_eq!(
        store
            .delete(RuntimeInstanceMutationInput {
                instance_id: "peer-builtin".into(),
                expected_revision: None
            })
            .unwrap_err()
            .code,
        "RUNTIME_INSTANCE_BUILTIN_PROTECTED"
    );
}

#[test]
fn conflicting_process_lock_writers_publish_exactly_one_revision() {
    let dir = tempfile::tempdir().unwrap();
    let start = std::sync::Barrier::new(8);
    std::thread::scope(|scope| {
        let jobs: Vec<_> = (0..8)
            .map(|index| {
                scope.spawn({
                    let home = dir.path();
                    let start = &start;
                    move || {
                        start.wait();
                        RuntimeInstanceStore::new(home).upsert(RuntimeInstanceUpsertInput {
                            expected_revision: Some(0),
                            instance: draft(&format!("codex-{index}")),
                        })
                    }
                })
            })
            .collect();
        let mut commits = 0;
        for job in jobs {
            match job.join().unwrap() {
                Ok(result) => {
                    commits += 1;
                    assert_eq!(result.revision, 1);
                }
                Err(error) => assert_eq!(error.current_revision, Some(1), "{error:?}"),
            }
        }
        assert_eq!(commits, 1);
    });
    assert_eq!(
        RuntimeInstanceStore::new(dir.path())
            .list()
            .unwrap()
            .instances
            .len(),
        2
    );
}

#[test]
fn invalid_instance_inputs_never_publish_or_replace_corrupt_state() {
    let dir = tempfile::tempdir().unwrap();
    let store = RuntimeInstanceStore::new(dir.path());
    let payload = json!({"instanceId":"codex-work","manifestId":"codex","displayName":"Work","enabled":true,"authMode":"byos"});
    let settings: RuntimeInstanceSettings = serde_json::from_value(payload.clone()).unwrap();
    assert_eq!(settings.idle_release_minutes, 60);
    for key in ["apiKey", "token", "secret", "env", "cookie", "password"] {
        let mut raw = payload.clone();
        raw[key] = json!("sensitive");
        assert!(serde_json::from_value::<RuntimeInstanceSettings>(raw).is_err());
    }
    for args in [
        ["--dangerously-bypass"],
        ["--dangerously-skip-permissions"],
        ["--yolo"],
        ["--config=token=secret"],
    ] {
        let mut input = settings.clone();
        input.launch_args = args.map(str::to_owned).into();
        let fail = store
            .upsert(RuntimeInstanceUpsertInput {
                expected_revision: Some(0),
                instance: input,
            })
            .unwrap_err();
        assert_eq!(fail.code, "RUNTIME_INSTANCE_INVALID_LAUNCH_ARGS");
    }
    for path in ["../codex", "/tmp/../codex", "/tmp/codex\0", "/tmp/codex;id"] {
        let mut input = settings.clone();
        input.binary_path = Some(path.into());
        assert_eq!(
            store
                .upsert(RuntimeInstanceUpsertInput {
                    expected_revision: Some(0),
                    instance: input
                })
                .unwrap_err()
                .code,
            "RUNTIME_INSTANCE_INVALID_PATH"
        );
    }
    let path = dir.path().join("runtime-instances.json");
    assert!(!path.exists());
    std::fs::write(&path, b"{invalid").unwrap();
    assert_eq!(
        store
            .upsert(RuntimeInstanceUpsertInput {
                expected_revision: None,
                instance: settings
            })
            .unwrap_err()
            .code,
        "RUNTIME_INSTANCE_STORE_INVALID"
    );
    assert_eq!(std::fs::read(path).unwrap(), b"{invalid");
}
