use super::*;
const NOW: &str = "2026-11-17T00:00:00.000Z";

#[tokio::test]
async fn correlation_facts_without_host_admission_cannot_start_any_local_effect() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("input.txt"), "owned source").unwrap();
    let mut registry = ProviderRegistry::default();
    let projection = registry.project().unwrap();
    for (tool, args) in [
        ("read_file", json!({"path":"input.txt"})),
        ("list_files", json!({"path":"."})),
        ("search_files", json!({"path":".","query":"source"})),
        (
            "write_file",
            json!({"path":"never-file.txt","content":"forbidden"}),
        ),
        (
            "batch_search",
            json!({"queries":[{"query":"source","path":"."}]}),
        ),
        ("git_query", json!({"path":"."})),
        ("web_fetch", json!({"url":"http://127.0.0.1:9"})),
        ("web_search", json!({"query":"agent client protocol"})),
        (
            "bash",
            json!({"command":"printf forbidden > never-shell.txt"}),
        ),
        (
            "read_tool_result",
            json!({"reference":{"schemaVersion":1,"conversationId":"c","sha256":"a".repeat(64),"bytes":1,"format":"utf8"}}),
        ),
    ] {
        let effect = registry
            .prepare(&projection, tool, args, root.path(), root.path())
            .unwrap_or_else(|e| panic!("{tool}: {e}"));
        let result = effect.start(
            ProviderCall::new("c", "call", NOW),
            CancellationToken::new(),
        );
        assert!(
            matches!(result, Err(HostError("execution_admission_closed"))),
            "{tool} started without its actual Host port"
        );
    }
    assert!(!root.path().join("never-file.txt").exists());
    assert!(!root.path().join("never-shell.txt").exists());
    assert!(!root.path().join("shell-artifacts").exists());
    assert!(!root.path().join("web-artifacts").exists());
    assert!(!root.path().join("conversations").exists());
}

#[tokio::test(flavor = "current_thread")]
async fn a_bound_rejected_shell_request_creates_neither_a_process_nor_startup_artifacts() {
    let root = tempfile::tempdir().unwrap();
    let mut registry = ProviderRegistry::default();
    let projection = registry.project().unwrap();
    let mut effect = registry
        .prepare(
            &projection,
            "bash",
            json!({"command":"printf forbidden > never.txt"}),
            root.path(),
            root.path(),
        )
        .unwrap();
    let token = CancellationToken::new();
    let (port, mut receiver) = EffectAdmission::channel(&token);
    effect.admission(port);
    let future = effect
        .start(ProviderCall::new("c", "call", NOW), token)
        .unwrap();
    let reject = async move {
        let Some(crate::effect_admission::AdmissionRequest::Check(reply)) = receiver.recv().await
        else {
            panic!("missing actual admission request")
        };
        reply
            .send(Err(HostError("permission_policy_changed")))
            .unwrap();
    };
    let (outcome, _) = tokio::join!(future, reject);
    assert_eq!(outcome.error, Some("permission_policy_changed"));
    assert!(outcome.ended);
    assert!(!root.path().join("never.txt").exists());
    assert!(!root.path().join("shell-artifacts").exists());
}

#[tokio::test(flavor = "current_thread")]
async fn missing_nested_parent_read_list_search_and_edit_return_recoverable_tool_failures() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("existing.txt"), "hello\n").unwrap();
    let mut registry = ProviderRegistry::default();
    let projection = registry.project().unwrap();

    for (tool, args, expected_error) in [
        (
            "read_file",
            json!({"path": "missing_dir/deep/file.txt"}),
            "file_unavailable",
        ),
        (
            "list_files",
            json!({"path": "missing_dir/deep/shell-artifacts"}),
            "file_unavailable",
        ),
        (
            "search_files",
            json!({"path": "missing_dir/deep", "query": "hello"}),
            "file_unavailable",
        ),
        (
            "read_file",
            json!({"path": "existing.txt/child.txt"}),
            "file_unavailable",
        ),
        (
            "list_files",
            json!({"path": "existing.txt/child"}),
            "file_unavailable",
        ),
        (
            "edit_file",
            json!({"path": "missing_dir/deep/file.txt", "old_string": "a", "new_string": "b"}),
            "file_not_found",
        ),
    ] {
        let mut effect = registry
            .prepare(&projection, tool, args, root.path(), root.path())
            .unwrap_or_else(|e| panic!("{tool} prepare should not fatally abort: {e}"));
        let token = CancellationToken::new();
        let (port, mut receiver) = EffectAdmission::channel(&token);
        effect.admission(port);
        let future = effect
            .start(ProviderCall::new("c", "call", NOW), token)
            .unwrap();
        let allow = async move {
            while let Some(request) = receiver.recv().await {
                match request {
                    crate::effect_admission::AdmissionRequest::Check(reply) => {
                        let _ = reply.send(Ok(()));
                    }
                    crate::effect_admission::AdmissionRequest::ReadScope { reply, .. } => {
                        let _ = reply.send(Ok(()));
                    }
                    _ => panic!("unexpected admission request"),
                }
            }
        };
        let (outcome, _) = tokio::join!(future, allow);
        assert_eq!(
            outcome.status, "failed",
            "{tool} should settle as failed tool outcome"
        );
        assert_eq!(
            outcome.error,
            Some(expected_error),
            "{tool} unexpected error"
        );
        assert!(outcome.ended);
    }
    assert!(
        !root.path().join("missing_dir").exists(),
        "failed read/list/search/edit must never create missing directories"
    );
}

#[test]
fn desktop_only_projection_requires_a_registration_for_this_data_home() {
    use peer_browser::host_bridge::{BoxFuture, DesktopPort, DesktopRegistration};
    struct Port;
    impl DesktopPort for Port {
        fn request<'a>(
            &'a self,
            _: &'static str,
            _: Value,
            _: &'a CancellationToken,
            _: std::time::Duration,
        ) -> BoxFuture<'a, Result<Value, peer_browser::BrowserError>> {
            panic!("projection must never dispatch");
        }
    }
    let home = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let registration = DesktopRegistration::install(home.path(), Arc::new(Port));
    let projected = |home: &Path| {
        let mut registry = ProviderRegistry {
            data_home: Some(home.into()),
            ..ProviderRegistry::default()
        };
        registry.add_browser_if_available(false);
        registry.browser_targets.is_some()
    };
    assert!(projected(home.path()));
    assert!(!projected(other.path()));
    drop(registration);
    assert!(!projected(home.path()));
}

#[tokio::test]
#[ignore = "launches a real temporary managed Chromium"]
async fn classic_registry_awaits_browser_cleanup_and_owns_only_one_manager() {
    use peer_browser::{
        TargetKind,
        managed::{Owner, Visibility},
    };
    let profiles = tempfile::tempdir().unwrap();
    let mut registry = ProviderRegistry::default();
    let classic = browser::BrowserProvider::classic();
    let manager = classic.browser_manager().unwrap();
    registry.register(Box::new(classic));
    registry.add_browser_if_available(true);
    assert!(Arc::ptr_eq(
        registry.browser_targets.as_ref().unwrap(),
        &manager
    ));
    assert_eq!(
        registry
            .providers
            .iter()
            .filter(|p| p.browser_manager().is_some())
            .count(),
        1
    );
    let owner = Owner {
        bot: "@classic-test".into(),
        conversation: "c".into(),
        target_key: "page".into(),
    };
    let target = manager
        .open(
            profiles.path(),
            owner.clone(),
            TargetKind::ManagedIsolated,
            Visibility::Headless,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    let path = profiles.path().join(target.profile_id());
    assert!(path.is_dir());
    registry.close_browsers().await.unwrap();
    assert!(!path.exists());
    assert!(manager.target(&owner).is_err());
}
