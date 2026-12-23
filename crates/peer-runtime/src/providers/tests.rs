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
            "directory_unavailable",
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
            "directory_unavailable",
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

#[tokio::test(flavor = "current_thread")]
async fn matter_spec_is_readable_from_the_matter_directory_without_copying_into_the_worktree() {
    let home = tempfile::tempdir().unwrap();
    let home_path = std::fs::canonicalize(home.path()).unwrap();
    let work = tempfile::tempdir().unwrap();
    let work_path = std::fs::canonicalize(work.path()).unwrap();
    assert!(
        std::process::Command::new("git")
            .args(["init", work_path.to_str().unwrap()])
            .status()
            .unwrap()
            .success()
    );
    let files = peer_store::MatterFiles::new(&home_path);
    let spec = "full specification body\n";
    files.write_spec("matter_a", 1, spec).unwrap();
    files.write_spec("matter_b", 1, "other matter\n").unwrap();
    files
        .write_run_report("matter_a", "run_1", 1, "historical report\n")
        .unwrap();
    let root = canonical_matter_root(&home_path, "matter_a").unwrap();
    let mut registry = ProviderRegistry::default();
    registry.mount_matter_reads(root);
    let projection = registry.project().unwrap();
    let absolute = files.managed_path("matter_a", "spec.md").unwrap();
    for path in [
        "spec.md".to_owned(),
        absolute.display().to_string(),
        "runs/run_1/report.md".to_owned(),
    ] {
        let mut effect = registry
            .prepare(
                &projection,
                "read_file",
                json!({"path": path}),
                &work_path,
                &home_path,
            )
            .unwrap_or_else(|error| panic!("read {path}: {error}"));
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
            outcome.status,
            "success",
            "{path} {}",
            outcome.error.unwrap_or("")
        );
        let content = outcome.output["content"].as_str().unwrap();
        if path.contains("report.md") {
            assert_eq!(content, "historical report\n");
        } else {
            assert_eq!(content, spec);
        }
    }
    let other = files.managed_path("matter_b", "spec.md").unwrap();
    assert!(
        registry
            .prepare(
                &projection,
                "read_file",
                json!({"path": other}),
                &work_path,
                &home_path,
            )
            .is_err()
    );
    assert!(
        registry
            .prepare(
                &projection,
                "write_file",
                json!({"path": absolute, "content": "overwrite"}),
                &work_path,
                &home_path,
            )
            .is_err()
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&other, work_path.join("spec.md")).unwrap();
        assert!(
            registry
                .prepare(
                    &projection,
                    "read_file",
                    json!({"path": "spec.md"}),
                    &work_path,
                    &home_path,
                )
                .is_err()
        );
        std::fs::remove_file(work_path.join("spec.md")).unwrap();
    }
    let status = std::process::Command::new("git")
        .args(["-C", work_path.to_str().unwrap(), "status", "--porcelain"])
        .output()
        .unwrap();
    assert_eq!(status.stdout, b"");
    assert_eq!(std::fs::read(&absolute).unwrap(), spec.as_bytes());
}

#[tokio::test(flavor = "current_thread")]
async fn matter_mount_reads_an_uncanonicalized_worktree_path_and_rejects_an_escaping_symlink() {
    let home = tempfile::tempdir().unwrap();
    let home_path = std::fs::canonicalize(home.path()).unwrap();
    let work = tempfile::tempdir().unwrap();
    let note = work.path().join("note.txt");
    std::fs::write(&note, "worktree-note\n").unwrap();
    let note = {
        let text = note.to_string_lossy();
        text.strip_prefix("/private/")
            .map(|rest| PathBuf::from(format!("/{rest}")))
            .filter(|alias| alias.exists())
            .unwrap_or(note)
    };
    let files = peer_store::MatterFiles::new(&home_path);
    files.write_spec("matter_a", 1, "spec body\n").unwrap();
    let root = canonical_matter_root(&home_path, "matter_a").unwrap();
    let mut registry = ProviderRegistry::default();
    registry.mount_matter_reads(root.clone());
    let projection = registry.project().unwrap();
    let mut effect = registry
        .prepare(
            &projection,
            "read_file",
            json!({"path": note}),
            work.path(),
            &home_path,
        )
        .unwrap_or_else(|error| panic!("uncanonicalized worktree read: {error}"));
    let scope = effect.confined_read_scope().unwrap().unwrap().to_path_buf();
    assert_eq!(scope, std::fs::canonicalize(&note).unwrap());
    let token = CancellationToken::new();
    let (port, mut receiver) = EffectAdmission::channel(&token);
    effect.admission(port);
    let future = effect
        .start(ProviderCall::new("c", "call", NOW), token)
        .unwrap();
    let allow = async move {
        while let Some(request) = receiver.recv().await {
            match request {
                crate::effect_admission::AdmissionRequest::Check(reply)
                | crate::effect_admission::AdmissionRequest::ReadScope { reply, .. } => {
                    let _ = reply.send(Ok(()));
                }
                _ => {}
            }
        }
    };
    let (outcome, _) = tokio::join!(future, allow);
    assert_eq!(outcome.status, "success", "{}", outcome.error.unwrap_or(""));
    assert_eq!(outcome.output["content"], "worktree-note\n");

    #[cfg(unix)]
    {
        let outside = work.path().join("secret.txt");
        std::fs::write(&outside, "secret\n").unwrap();
        let link = root.join("spec.md");
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        assert!(
            registry
                .prepare(
                    &projection,
                    "read_file",
                    json!({"path": link}),
                    work.path(),
                    &home_path,
                )
                .is_err()
        );
    }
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

#[test]
fn managed_mount_confines_state_and_rejects_alias_writes_and_links() {
    for data in [".peer-agent", "custom-data"] {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().canonicalize().unwrap().join(data);
        let managed = home.join("projects/managed");
        let work = managed.join("self");
        let sibling = managed.join("self-2");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&sibling).unwrap();
        let files = peer_store::MatterFiles::new(&home);
        files.write_spec("bound", 1, "original").unwrap();
        files.write_spec("other", 1, "other").unwrap();
        let root = canonical_matter_root(&home, "bound").unwrap();
        let mut registry = ProviderRegistry::default();
        registry.mount_matter_reads(root.clone());
        let projection = registry.project().unwrap();
        let mut deny = |tool: &str, args: Value| {
            assert_eq!(
                registry
                    .prepare(&projection, tool, args.clone(), &work, &home)
                    .err(),
                Some(HostError("protected_tool_target_denied")),
                "{tool} {args}"
            );
        };
        for path in [
            PathBuf::from("spec.md"),
            root.join("spec.md"),
            work.join("spec.md"),
        ] {
            deny("write_file", json!({"path":path,"content":"overwrite"}));
            deny(
                "edit_file",
                json!({"path":path,"old_string":"original","new_string":"overwrite"}),
            );
        }
        for path in [
            root.join("../other/spec.md"),
            home.join("project-runtime/matters/other/spec.md"),
            root.join("private.txt"),
            sibling.join("file"),
            work.join(".env"),
            home.join("projects/registry.json"),
            home.join("settings.json"),
        ] {
            deny("read_file", json!({"path":path}));
            deny("list_files", json!({"path":path}));
            deny("search_files", json!({"path":path,"query":"private"}));
            deny(
                "batch_search",
                json!({"queries":[{"path":path,"query":"private"}]}),
            );
        }
        for name in [
            "credentials.vault.json",
            "llm-providers.json",
            "project-runtime/matters.sqlite",
        ] {
            let path = home.join(name);
            std::fs::write(&path, "private").unwrap();
            deny("read_file", json!({"path":format!("../../../{name}")}));
            #[cfg(unix)]
            {
                let link = work.join("link");
                std::os::unix::fs::symlink(&path, &link).unwrap();
                deny("read_file", json!({"path":"link"}));
                deny("bash", json!({"command":"cat link"}));
                std::fs::remove_file(link).unwrap();
            }
        }
        assert!(
            registry
                .prepare(
                    &projection,
                    "bash",
                    json!({"command":"pwd","cwd":work}),
                    &work,
                    &home
                )
                .is_ok()
        );
        assert_eq!(
            std::fs::read_to_string(root.join("spec.md")).unwrap(),
            "original"
        );
    }
}

#[test]
fn mounted_attachment_files_root_is_strictly_read_only_and_isolated() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join(".peer-agent");
    let work = dir.path().join("workspace");
    let digest = "a".repeat(64);
    let att_root = home.join("project-runtime/ws-bot/attachment-files");
    let digest_dir = att_root.join(&digest);
    let other_ws_dir = home
        .join("project-runtime/ws-other/attachment-files")
        .join(&digest);
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&digest_dir).unwrap();
    std::fs::create_dir_all(&other_ws_dir).unwrap();

    let video_path = digest_dir.join("wzths.mp4");
    let other_video = other_ws_dir.join("other.mp4");
    let approvals_path = home.join("project-runtime/ws-bot/approvals.jsonl");
    std::fs::write(&video_path, b"mp4-content").unwrap();
    std::fs::write(&other_video, b"other-content").unwrap();
    std::fs::write(&approvals_path, b"{}\n").unwrap();

    let canonical_att_root = canonical_attachment_files_root(&home, "ws-bot").unwrap();
    let canonical_video = std::fs::canonicalize(&video_path).unwrap();

    let mut registry = ProviderRegistry::default();
    registry.mount_attachment_reads(canonical_att_root.clone());
    let projection = registry.project().unwrap();

    // Read and list inside this workspace's attachment-files are permitted.
    assert!(
        registry
            .prepare(
                &projection,
                "read_file",
                json!({"path": canonical_video}),
                &work,
                &home
            )
            .is_ok()
    );
    assert!(
        registry
            .prepare(
                &projection,
                "list_files",
                json!({"path": canonical_att_root}),
                &work,
                &home
            )
            .is_ok()
    );
    // Non-mutating shell inspection of this workspace's staged file is permitted.
    for ok_cmd in [
        format!("ffprobe '{}'", canonical_video.display()),
        format!(
            "mkdir -p frames && ffmpeg -i '{}' frames/out_%03d.png",
            canonical_video.display()
        ),
        format!(
            "python3 -c \"import cv2; cap = cv2.VideoCapture('{}'); print(cap.isOpened())\"",
            canonical_video.display()
        ),
        format!("cp '{}' ./local_copy.mp4", canonical_video.display()),
    ] {
        assert!(
            registry
                .prepare(
                    &projection,
                    "bash",
                    json!({"command": ok_cmd}),
                    &work,
                    &home
                )
                .is_ok(),
            "read-only attachment shell command must be permitted: {ok_cmd}"
        );
    }

    // Writes/edits to attachment-files are strictly denied.
    assert_eq!(
        registry
            .prepare(
                &projection,
                "write_file",
                json!({"path": canonical_video, "content": "overwrite"}),
                &work,
                &home
            )
            .err()
            .map(|e| e.0),
        Some("protected_tool_target_denied")
    );
    assert_eq!(
        registry
            .prepare(
                &projection,
                "edit_file",
                json!({"path": canonical_video, "old_string": "mp4", "new_string": "bad"}),
                &work,
                &home
            )
            .err()
            .map(|e| e.0),
        Some("protected_tool_target_denied")
    );

    // Mutating shell commands and traversal out of attachment-files are denied.
    for bad_cmd in [
        format!("rm '{}'", canonical_video.display()),
        format!("echo bad > '{}'", canonical_video.display()),
        format!("bash -c \"rm '{}'\"", canonical_video.display()),
        format!("echo $(rm '{}')", canonical_video.display()),
        format!("echo `rm '{}'`", canonical_video.display()),
        format!("xargs rm '{}'", canonical_video.display()),
        format!(
            "cat '{}/../../../credentials.vault.json'",
            canonical_att_root.display()
        ),
        format!("cat '{}'", other_video.display()),
    ] {
        assert_eq!(
            registry
                .prepare(
                    &projection,
                    "bash",
                    json!({"command": bad_cmd}),
                    &work,
                    &home
                )
                .err()
                .map(|e| e.0),
            Some("protected_command_denied"),
            "mutating/escaped shell command must be denied: {bad_cmd}"
        );
    }

    // Other workspace's attachment-files and sibling runtime state remain denied.
    for forbidden in [other_video, approvals_path] {
        assert_eq!(
            registry
                .prepare(
                    &projection,
                    "read_file",
                    json!({"path": forbidden}),
                    &work,
                    &home
                )
                .err()
                .map(|e| e.0),
            Some("protected_tool_target_denied")
        );
    }

    // Symlink inside attachment-files pointing outside must be denied.
    #[cfg(unix)]
    {
        let outside = dir.path().join("outside.txt");
        std::fs::write(&outside, b"secret").unwrap();
        let link = digest_dir.join("escape.mp4");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        assert_eq!(
            registry
                .prepare(
                    &projection,
                    "read_file",
                    json!({"path": link}),
                    &work,
                    &home
                )
                .err()
                .map(|e| e.0),
            Some("protected_tool_target_denied")
        );
    }
}
