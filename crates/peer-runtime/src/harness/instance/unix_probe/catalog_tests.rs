use super::*;
use crate::harness::RuntimePermissionTranslator;

fn fake(dir: &Path) -> FrozenRuntimeInstance {
    let path = dir.join("codex");
    let base = include_str!("../../../../../peer-core-rpc/tests/fixtures/codex-direct.py");
    let (before, after) = base
        .split_once("    elif method == \"model/list\":")
        .unwrap();
    let script = before.replace(
        "args = sys.argv[1:]",
        r#"
args = sys.argv[1:]
account = Path(os.environ["CODEX_HOME"]) / "mock-catalog"
if args == ["--version"] or "generate-json-schema" in args:
    assert not account.exists()
"#,
    );
    let (_, tail) = after
        .split_once("    elif method in (\"thread/start\"")
        .unwrap();
    let body = r#"
    elif method == "model/list":
        assert params["includeHidden"] is False and params["limit"] == 50
        mode = account.read_text() if account.exists() else "isolated"
        cursor = params["cursor"]
        if mode == "disconnect": sys.exit(0)
        elif mode == "large": print("x"*140000,flush=True)
        elif mode in ["401","500"]: print(json.dumps({"id":request["id"],"error":{"code":int(mode)}}),flush=True)
        elif mode=="broken": reply(request,{"data":False})
        elif mode=="loop": reply(request,{"data":[],"nextCursor":"same"})
        elif mode=="blank": reply(request,{"data":[],"nextCursor":" "})
        elif mode=="endless": reply(request,{"data":[],"nextCursor":str(int(cursor or 0)+1)})
        elif mode=="empty": reply(request,{"data":[]})
        else:
            common=["low","medium","high","xhigh","max"]
            def row(name,extra=[]):
                return {"model":name,"id":"ignored","hidden":False,"defaultReasoningEffort":"medium",
                        "supportedReasoningEfforts":[{"reasoningEffort":v} for v in common+extra]}
            if mode=="isolated": reply(request,{"data":[row("old-"+str(i)) for i in range(11)]})
            elif cursor==None: reply(request,{"data":[row("new-"+str(i)) for i in range(8)],"nextCursor":"second"})
            else:
                assert cursor=="second"
                reply(request,{"data":[row("gpt-6.3-astra",["ultra","persistent"]),dict(row("hidden"),hidden=True)]})
    elif method in ("thread/start""#;
    fs::write(&path, format!("{script}{body}{tail}")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    let mut instance = frozen_binary("codex", &path);
    instance.instance.settings.config_dir = Some(dir.to_str().unwrap().to_string());
    instance
}
#[tokio::test]
async fn authorized_account_replaces_isolated_catalog_for_direct_and_worker() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let mut instance = fake(dir);
    fs::write(dir.join("mock-catalog"), "account").unwrap();
    let discovered = probe_discovered(&instance).await;
    assert_eq!(
        discovered.observed.diagnostic.as_deref(),
        Some("runtime_account_unverified")
    );
    let probe = probe_instance(&instance).await;
    assert!(probe.admitted, "{:?}", probe.observed.diagnostic);
    let caps = probe.observed.capabilities.unwrap();
    assert_eq!(caps.models.len(), 9);
    assert_eq!(caps.efforts.len(), 5);
    assert!(
        !caps
            .models
            .iter()
            .any(|id| id.starts_with("old") || id == "hidden")
    );
    let model = probe
        .routing_models
        .iter()
        .find(|m| m.id == "gpt-6.3-astra")
        .unwrap();
    assert_eq!(model.reasoning_effort_levels.len(), 7);
    assert_eq!(model.default_reasoning_effort.as_deref(), Some("medium"));
    let b = RuntimeBinding {
        kind: RuntimeKind::Codex,
        model: Some(model.id.clone()),
        effort: Some("persistent".into()),
        instance_id: Some(instance.instance.settings.instance_id.clone()),
        ..Default::default()
    };
    admit_direct_instance_with_probe(&instance, &b)
        .await
        .unwrap();
    admit_worker_instance(&instance, &b, RuntimePermissionTranslator::ReadOnly)
        .await
        .unwrap();
    instance.instance.settings.config_dir = None;
    instance.instance.settings.auth_mode = RuntimeAuthMode::PeerGateway;
    let launch = resolve_instance(&instance).await.unwrap();
    assert!(launch.config_override.is_none());
    let temp = tempfile::tempdir().unwrap();
    assert_eq!(
        codex::handshake(&launch, temp.path())
            .await
            .unwrap()
            .models
            .len(),
        11
    );
}
#[tokio::test]
async fn catalog_failures_do_not_turn_into_empty_success() {
    let root = tempfile::tempdir().unwrap();
    let launch = resolve_instance(&fake(root.path())).await.unwrap();
    let work = tempfile::tempdir().unwrap();
    for (mode, code) in [
        ("401", "codex_unauthorized"),
        ("500", "runtime_request_rejected"),
        ("large", "runtime_frame_limit"),
        ("disconnect", "runtime_disconnected"),
        ("broken", "runtime_invalid_frame"),
        ("blank", "runtime_catalog_invalid_cursor"),
        ("loop", "runtime_catalog_cursor_loop"),
        ("endless", "runtime_catalog_page_limit"),
        ("empty", ""),
    ] {
        fs::write(root.path().join("mock-catalog"), mode).unwrap();
        match codex::handshake(&launch, work.path()).await {
            Err(e) => assert_eq!(e, code, "{mode}"),
            Ok(c) => {
                assert_eq!(mode, "empty");
                assert!(c.models.is_empty())
            }
        }
    }
}
#[tokio::test]
async fn native_account_precedence_and_canonical_overrides() {
    let root = tempfile::tempdir().unwrap();
    let explicit = root.path().join("account");
    fs::create_dir(&explicit).unwrap();
    let inherited = root.path().to_owned();
    let native = root.path().join("default");
    assert_eq!(
        account_directory(None, None, Some(native.clone())).unwrap(),
        native
    );
    assert_eq!(
        account_directory(None, Some(inherited.clone()), Some(native.clone())).unwrap(),
        inherited.canonicalize().unwrap()
    );
    assert_eq!(
        account_directory(
            Some(explicit.clone()),
            Some(inherited),
            Some(native.clone())
        )
        .unwrap(),
        explicit.canonicalize().unwrap()
    );
    assert!(account_directory(Some(native), None, None).is_err());
    let codex = fake(root.path());
    for (manifest, name) in [
        ("codex", "CODEX_HOME"),
        ("claude_code", "CLAUDE_CONFIG_DIR"),
        ("opencode", "OPENCODE_CONFIG_DIR"),
    ] {
        let bin = root.path().join(manifest);
        if manifest != "codex" {
            fs::copy(root.path().join("codex"), &bin).unwrap();
        }
        let mut f = frozen_binary(manifest, &bin);
        f.instance.settings.config_dir = codex.instance.settings.config_dir.clone();
        assert_eq!(
            resolve_instance(&f).await.unwrap().config_override,
            Some((name.into(), root.path().canonicalize().unwrap()))
        );
    }
}
