use super::*;
use crate::providers::{ProviderRegistry, SelectedFolder};
use std::fs;

fn selection(home: &Path, root: &Path, key: char) -> SelectedFolder {
    SelectedFolder::verify(
        home,
        root.canonicalize().unwrap(),
        peer_store::path_dev_ino(root).unwrap(),
        fs::metadata(root).unwrap().created().ok(),
        &key.to_string().repeat(64),
    )
    .unwrap()
}

#[tokio::test]
async fn selected_folders_only_requested_content_passes_the_real_tool_gate() {
    let data = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = outside.path();
    fs::create_dir(root.join("nested")).unwrap();
    fs::write(root.join("nested/part.txt"), "requested result").unwrap();
    fs::write(root.join(".env"), "hidden result").unwrap();
    fs::write(root.join("other.txt"), "other file content").unwrap();
    let folder = selection(data.path(), root, 'e');
    let prefix = folder.label();
    let runtime = NativeConversationRuntime::new(
        data.path(),
        ConversationAccess::new(LocalAccessLevel::SessionLocal),
    )
    .with_selected_folders(vec![folder]);
    for (name, args, expected) in [
        ("list_files", json!({"path":prefix}), "nested"),
        (
            "search_files",
            json!({"path":prefix,"query":"result"}),
            "part.txt",
        ),
        (
            "read_file",
            json!({"path":format!("{prefix}/nested/part.txt")}),
            "requested result",
        ),
    ] {
        let (endpoint, served) = server(vec![tool_stream(name, args), stream("text")]);
        let mut options = read_scope_options(work.path(), &[]);
        options.allowlist = None;
        let out = runtime
            .execute(
                &options,
                &model(endpoint),
                &mut NoInput,
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(out.error, None, "{name}");
        let message = last_tool_message(data.path(), &out.session_id);
        let result = &message["segments"][0]["result"];
        assert_eq!(result["status"], "success", "{name} {result}");
        assert_eq!(message["permissionGrants"].as_array().unwrap().len(), 1);
        assert!(
            result["output"].to_string().contains(expected),
            "{name} {result}"
        );
        let requests = served.join().unwrap();
        assert_eq!(requests.len(), 2);
        let sent = requests[1].to_string();
        for missing in [
            "hidden result",
            "other file content",
            root.to_str().unwrap(),
            ".env\"",
        ] {
            assert!(!sent.contains(missing), "{name} included {missing}");
        }
    }
}

#[test]
fn selected_folders_no_fallback_or_write_root_and_invalidated_after_move() {
    let data = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = outside.path().join("pick");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("file.txt"), "one").unwrap();
    fs::write(root.join(".env"), "private").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(work.path(), root.join("link")).unwrap();
    let picked = selection(data.path(), &root, 'b');
    let prefix = picked.label();
    let mut registry = ProviderRegistry::for_project_agent();
    let projection = registry
        .project_for_mode(RuntimeMode::ProjectAgent, None)
        .unwrap();
    let prepare = |registry: &mut ProviderRegistry, name: &str, args: Value| {
        registry.prepare(&projection, name, args, work.path(), data.path())
    };
    let read = json!({"path":format!("{prefix}/file.txt")});
    assert!(prepare(&mut registry, "read_file", read.clone()).is_err());
    registry.mount_folders(&[picked]);
    assert!(prepare(&mut registry, "read_file", read.clone()).is_ok());
    assert!(
        prepare(
            &mut registry,
            "write_file",
            json!({"path":format!("{prefix}/file.txt"),"content":"changed"})
        )
        .is_err()
    );
    assert!(
        prepare(
            &mut registry,
            "edit_file",
            json!({"path":format!("{prefix}/file.txt"),"old_string":"one","new_string":"changed"})
        )
        .is_err()
    );
    for rel in [
        "../pick/file.txt",
        "./file.txt",
        ".env",
        "link",
        "/file.txt",
    ] {
        assert!(
            prepare(
                &mut registry,
                "read_file",
                json!({"path":format!("{prefix}/{rel}")})
            )
            .is_err(),
            "{rel}"
        );
    }
    #[cfg(unix)]
    {
        let original = work.path().join("reference.txt");
        fs::write(&original, "unselected").unwrap();
        fs::hard_link(original, root.join("copy")).unwrap();
        assert!(
            prepare(
                &mut registry,
                "read_file",
                json!({"path":format!("{prefix}/copy")})
            )
            .is_err()
        );
    }
    registry.mount_folders(&[]);
    assert!(prepare(&mut registry, "read_file", read.clone()).is_err());
    registry.mount_folders(&[selection(data.path(), &root, 'b')]);
    fs::rename(&root, outside.path().join("was")).unwrap();
    fs::create_dir(&root).unwrap();
    fs::write(root.join("file.txt"), "two").unwrap();
    assert!(prepare(&mut registry, "read_file", read).is_err());
}

#[tokio::test]
async fn typed_shallow_listing_can_discover_ordinary_output_but_never_read_private_state() {
    let data = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let runtime = NativeConversationRuntime::new(
        data.path(),
        ConversationAccess::new(LocalAccessLevel::FullLocal),
    );
    for base in [work.path(), outside.path()] {
        let profile = base.canonicalize().unwrap().join(".claude");
        fs::create_dir(&profile).unwrap();
        fs::create_dir(profile.join("projects")).unwrap();
        fs::write(profile.join("notes.md"), "unselected artifact").unwrap();
        fs::write(profile.join("settings.json"), "private fixture").unwrap();
        let mut registry = ProviderRegistry::for_project_agent();
        let projection = registry
            .project_for_mode(RuntimeMode::ProjectAgent, None)
            .unwrap();
        for (name, args) in [
            ("read_file", json!({"path":profile.join("settings.json")})),
            ("search_files", json!({"path":profile,"query":"fixture"})),
            ("list_files", json!({"path":profile.join("projects")})),
        ] {
            assert!(
                registry
                    .prepare(&projection, name, args, work.path(), data.path())
                    .is_err(),
                "{name}"
            );
        }
        let (endpoint, served) = server(vec![
            tool_stream("list_files", json!({"path":profile})),
            stream("text"),
        ]);
        let mut options = read_scope_options(work.path(), &[]);
        options.allowlist = None;
        let out = runtime
            .execute(
                &options,
                &model(endpoint),
                &mut NoInput,
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        let message = last_tool_message(data.path(), &out.session_id);
        let result = &message["segments"][0]["result"];
        assert_eq!(result["status"], "success", "{result}");
        assert_eq!(message["permissionGrants"].as_array().unwrap().len(), 1);
        let sent = served.join().unwrap()[1].to_string();
        assert!(sent.contains("notes.md"), "{result}");
        for missing in [
            "unselected artifact",
            "private fixture",
            "settings.json",
            "/projects",
        ] {
            assert!(
                !result["output"].to_string().contains(missing),
                "{missing} {result}"
            );
        }
    }
}
