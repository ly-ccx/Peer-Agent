use peer_project_agent::{
    NativeProjectHost,
    matter::{Brief, MatterService},
};
use serde_json::{Value, json};
use std::{path::Path, process::Command};

fn command(home: &Path, project: &Path, args: &[&str]) -> (bool, Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_peer-native"))
        .env("PEER_AGENT_HOME", home)
        .env_remove("PEER_MODEL_API_KEY")
        .current_dir(project)
        .args(["bots", "matter"])
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        !output.stdout.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    (
        output.status.success(),
        serde_json::from_slice(&output.stdout).unwrap(),
    )
}

#[test]
fn native_matter_commands_resolve_by_number_and_deduplicate_comments() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("data");
    let project = root.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let host = NativeProjectHost::new(&home, "test", None).unwrap();
    let (entry, _) = host.bind_workspace(&project, Some("Matter Bot")).unwrap();
    host.close();
    let service = MatterService::new(&home);
    let brief: Brief = serde_json::from_value(json!({
        "title":"Verify rollout","goal":"Preserve settings","doneMeans":"Restart retains settings",
    }))
    .unwrap();
    let created = service
        .create_user(&entry.workspace_id, "seed", brief)
        .unwrap();
    let id = created.receipt["matterId"].as_str().unwrap();

    let (ok, list) = command(&home, &project, &["list"]);
    assert!(ok, "{list}");
    assert_eq!(list["active"][0]["matterId"], id);
    let (ok, item) = command(
        &home,
        &project,
        &["show", "#1", "--workspace", &entry.workspace_id],
    );
    assert!(ok, "{item}");
    assert_eq!(item["matter"]["matterId"], id);

    let args = [
        "comment",
        "1",
        "--text",
        "Verify macOS first",
        "--operation-id",
        "native-comment-1",
    ];
    let (ok, comment) = command(&home, &project, &args);
    assert!(ok, "{comment}");
    assert_eq!(command(&home, &project, &args), (true, comment));
    let (_, detail) = command(&home, &project, &["show", id]);
    assert_eq!(detail["activities"].as_array().unwrap().len(), 2);
    assert_eq!(detail["activities"][1]["body"], "Verify macOS first");

    let (ok, missing) = command(&home, &project, &["show", "43"]);
    assert!(!ok);
    assert_eq!(missing["code"], "NOT_FOUND");
    let (ok, conflict) = command(
        &home,
        &project,
        &[
            "comment",
            id,
            "--text",
            "Changed body",
            "--operation-id",
            "native-comment-1",
        ],
    );
    assert!(!ok);
    assert_eq!(conflict["code"], "OPERATION_CONFLICT");
}
