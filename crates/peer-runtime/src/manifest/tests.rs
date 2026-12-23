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
    assert_eq!(ManifestCatalog::list().len(), MANIFESTS.len() + 37);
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
fn official_registry_is_deduped_and_does_not_treat_npx_as_installed() {
    let listed: Vec<_> = ManifestCatalog::list().collect();
    let ids: BTreeSet<_> = listed.iter().map(|manifest| manifest.id.as_str()).collect();
    assert_eq!(ids.len(), listed.len());
    for skipped in [
        "codex_acp",
        "claude_acp",
        "opencode_v2",
        "gemini",
        "kimi",
        "pi_acp",
    ] {
        assert!(!ids.contains(skipped), "{skipped}");
    }
    assert!(ids.contains("kimi_code") && ids.contains("github_copilot_cli"));
    assert_eq!(
        listed
            .iter()
            .take(5)
            .map(|manifest| manifest.id.as_str())
            .collect::<Vec<_>>(),
        [
            "codex",
            "claude_code",
            "opencode",
            "cursor_agent",
            "gemini_cli"
        ]
    );
    assert_eq!(listed[listed.len() - 2].id, "peer");
    assert_eq!(listed[listed.len() - 1].id, "custom_acp");
    let copilot = ManifestCatalog::get("github_copilot_cli").unwrap();
    assert_eq!(copilot.discovery.binary_names, ["copilot"]);
    let pi = ManifestCatalog::get("pi").unwrap();
    assert_eq!(pi.discovery.binary_names, ["pi-acp"]);
    assert!(
        pi.discovery
            .install_hint
            .as_deref()
            .unwrap_or("")
            .contains("pi-acp")
    );
    assert!(
        copilot
            .discovery
            .install_hint
            .as_deref()
            .unwrap_or("")
            .starts_with("npx -y ")
    );
    assert_eq!(copilot.discovery.default_acp_args, ["--acp"]);
    let fast = ManifestCatalog::get("fast_agent").unwrap();
    assert_eq!(
        string_list(&fast.discovery.binary_names),
        ["fast-agent-acp"]
    );
    assert_eq!(string_list(&fast.discovery.default_acp_args), ["-x"]);
    assert!(
        fast.discovery
            .install_hint
            .as_deref()
            .unwrap_or("")
            .starts_with("uvx ")
    );
    for manifest in listed {
        assert!(
            manifest
                .discovery
                .binary_names
                .iter()
                .all(|name| name != "npx" && name != "uvx")
        );
        assert_eq!(
            preset(manifest).settings.idle_release_minutes,
            IDLE_RELEASE_MINUTES
        );
    }
}

fn string_list(values: &[String]) -> Vec<&str> {
    values.iter().map(String::as_str).collect()
}

const PROJECTED: &[(&str, &[&str], &[&str])] = &[
    ("agoragentic_acp", &["agoragentic-mcp"], &["--acp"]),
    ("amp_acp", &["amp-acp"], &[]),
    ("antigravity_acp", &["agy", "agy_acp_server.par"], &[]),
    ("auggie", &["auggie"], &["--acp"]),
    ("autohand", &["autohand"], &["--acp"]),
    ("bob", &["bob"], &["acp"]),
    ("cline", &["cline"], &["--acp"]),
    (
        "codebuddy_code",
        &["codebuddy", "codebuddy-code"],
        &["--acp"],
    ),
    ("cortex_code", &["cortex"], &["acp", "serve"]),
    ("corust_agent", &["corust-agent-acp"], &[]),
    ("crow_cli", &["crow-cli"], &["acp"]),
    ("deepagents", &["deepagents-acp"], &[]),
    ("devin", &["devin"], &["acp"]),
    ("dimcode", &["dimcode"], &["acp"]),
    ("dirac", &["dirac", "dirac-cli"], &["--acp"]),
    (
        "factory_droid",
        &["droid"],
        &["exec", "--output-format", "acp-daemon"],
    ),
    ("fast_agent", &["fast-agent-acp"], &["-x"]),
    ("github_copilot_cli", &["copilot"], &["--acp"]),
    ("gitlab_duo", &["duo"], &["acp"]),
    ("glm_acp_agent", &["glm-acp-agent"], &[]),
    ("goose", &["goose"], &["acp"]),
    ("grok_build", &["grok"], &["agent", "stdio"]),
    ("harn", &["harn"], &["serve", "acp"]),
    ("junie", &["junie"], &["--acp=true"]),
    ("kilo", &["kilo"], &["acp"]),
    ("kimchi", &["kimchi"], &["--mode", "acp"]),
    ("kimi_code", &["kimi-code"], &["acp"]),
    ("minimax_code", &["minimax-code", "code-acp"], &["acp"]),
    ("minion_code", &["minion-code"], &["acp"]),
    ("mistral_vibe", &["vibe-acp"], &[]),
    ("muse_code", &["muse"], &["acp"]),
    ("nova", &["nova"], &["acp"]),
    ("poolside", &["pool"], &["acp"]),
    ("qoder", &["qodercli"], &["--acp"]),
    ("sigit", &["sigit"], &[]),
    ("stakpak", &["stakpak"], &["acp"]),
    ("vtcode", &["vtcode"], &["acp"]),
];

#[test]
fn every_external_engine_has_a_local_binary_and_official_acp_args() {
    let handwritten: BTreeSet<_> = MANIFESTS.iter().map(|(id, _)| *id).collect();
    let projected: BTreeSet<_> = PROJECTED.iter().map(|(id, _, _)| *id).collect();
    let listed: Vec<_> = ManifestCatalog::list().collect();
    let listed_ids: BTreeSet<_> = listed.iter().map(|manifest| manifest.id.as_str()).collect();
    assert_eq!(handwritten.len(), 12);
    assert_eq!(projected.len(), 37);
    assert!(projected.is_disjoint(&handwritten));
    let mut expected_ids = handwritten.clone();
    expected_ids.extend(projected.iter().copied());
    assert_eq!(listed_ids, expected_ids);
    assert_eq!(listed_ids.len(), 49);
    const GENERIC: &[&str] = &[
        "npx", "uvx", "cli", "agent", "code", "mcp", "acp", "app", "bin", "run", "tool", "ai",
        "node", "python", "python3",
    ];
    let mut external = 0;
    for manifest in &listed {
        let hint = manifest.discovery.install_hint.as_deref().unwrap_or("");
        assert!(!hint.contains("--uid="), "{}", manifest.id);
        assert!(
            manifest
                .discovery
                .default_acp_args
                .iter()
                .all(|arg| !arg.starts_with("--uid=")),
            "{}",
            manifest.id
        );
        if manifest.id == "antigravity_acp" {
            assert_eq!(manifest.discovery.binary_acp_args.len(), 1);
            assert_eq!(
                string_list(manifest.discovery.binary_acp_args.get("agy").unwrap()),
                ["acp"]
            );
        } else {
            assert!(
                manifest.discovery.binary_acp_args.is_empty(),
                "{}",
                manifest.id
            );
        }
        if manifest.id == "peer" || manifest.id == "custom_acp" {
            assert!(
                manifest.discovery.binary_names.is_empty(),
                "{}",
                manifest.id
            );
            continue;
        }
        external += 1;
        assert!(
            !manifest.discovery.binary_names.is_empty(),
            "{}",
            manifest.id
        );
        for name in &manifest.discovery.binary_names {
            let cursor_alias = manifest.id == "cursor_agent" && name == "agent";
            assert!(
                cursor_alias || !GENERIC.contains(&name.as_str()),
                "{} binary {name}",
                manifest.id
            );
        }
    }
    assert_eq!(external, 47);
    for (id, binaries, args) in PROJECTED {
        let manifest = ManifestCatalog::get(id).unwrap();
        assert_eq!(
            string_list(&manifest.discovery.binary_names),
            *binaries,
            "{id}"
        );
        assert_eq!(
            string_list(&manifest.discovery.default_acp_args),
            *args,
            "{id}"
        );
    }
}

#[test]
fn offline_catalog_loads_under_twenty_milliseconds() {
    let started = std::time::Instant::now();
    let cold = build_catalog();
    let elapsed = started.elapsed();
    eprintln!("Cold embedded catalog: {elapsed:?}");
    assert_eq!(cold.ordered.len(), 49);
    assert!(
        elapsed < std::time::Duration::from_millis(20),
        "{elapsed:?}"
    );
}

fn canonical_json(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<_> = map.keys().cloned().collect();
            keys.sort();
            Value::Object(
                keys.into_iter()
                    .map(|key| {
                        let child = canonical_json(&map[&key]);
                        (key, child)
                    })
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical_json).collect()),
        other => other.clone(),
    }
}

#[test]
fn rust_catalog_matches_the_typescript_loader() {
    use sha2::{Digest, Sha256};
    let manifests = ManifestCatalog::list()
        .map(|manifest| serde_json::to_value(manifest).unwrap())
        .collect();
    let bytes = serde_json::to_vec(&canonical_json(&Value::Array(manifests))).unwrap();
    let expected =
        include_str!("../../../../packages/runtime-manifest/registry/catalog.sha256").trim();
    assert_eq!(format!("{:x}", Sha256::digest(bytes)), expected);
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
    assert_eq!(settings.idle_release_minutes, 5);
    let mut one_min = settings.clone();
    one_min.idle_release_minutes = 1;
    assert!(validate_settings(&one_min).is_ok());
    let mut zero_min = settings.clone();
    zero_min.idle_release_minutes = 0;
    assert!(validate_settings(&zero_min).is_err());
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
