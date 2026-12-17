use peer_project_agent::{BotProfileStore, CreateBotProfile};
use peer_store::{
    ConversationStore, NewProjectConversation,
    matter::{
        MATTER_DATABASE, MatterStore,
        v10::{MatterKernelV10, cutover, legacy_archive},
    },
};
use serde_json::{Value, json};
use std::{fs, process::Command};

#[test]
fn e03_offline_guard_and_replay() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    let live = home.join(MATTER_DATABASE);
    MatterStore::new(&home).create_legacy_fixture().unwrap();
    rusqlite::Connection::open(&live)
        .unwrap()
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
        .unwrap();
    let profiles = BotProfileStore::new(&home);
    let store = ConversationStore::new(&home);
    for (w, root) in [("good", "root"), ("bad", "busy")] {
        profiles
            .create(&CreateBotProfile {
                workspace_id: w,
                display_name: w,
                managed: false,
                agent_conversation_id: root,
                avatar_salt: "",
            })
            .unwrap();
        for id in if w == "good" {
            vec![root, "sibling-b", "sibling-a", "hidden"]
        } else {
            vec![root]
        } {
            let m = id == "hidden";
            let input = NewProjectConversation {
                id: Some(id),
                title: "fixture",
                workspace_id: w,
                workspace_path: None,
                role: if m { "matter_thread" } else { "project_agent" },
                parent_conversation_id: m.then_some(root),
                mode: "project_agent",
                created_at: "2026-01-01T00:00:00.000Z",
            };
            if id.starts_with("sibling") {
                store
                    .create_direct_conversation(&input, root, &Default::default(), None)
                    .unwrap();
            } else {
                store
                    .create_project_conversation(&input, None, None)
                    .unwrap();
            }
            fs::write(
                home.join(format!("conversations/{id}.jsonl")),
                format!(
                    "{}\n",
                    json!({"id":id,"kind":"user_input","createdAt":"2026-01-01T00:00:00.000Z"})
                ),
            )
            .unwrap();
        }
    }
    let runtime = home.join("project-runtime/bad");
    fs::create_dir_all(&runtime).unwrap();
    fs::write(runtime.join("input-queue.jsonl"),format!("{}\n",json!({"workspaceId":"bad","inputId":"pending","threadTarget":{"kind":"matter","matterId":"legacy"},"surface":"desktop","text":"private-body","createdAt":"2026-12-02T00:00:00Z"}))).unwrap();
    let before = fs::read(&live).unwrap();
    let listed = Command::new(env!("CARGO_BIN_EXE_peer-native"))
        .env("PEER_AGENT_HOME", &home)
        .args(["matter", "list", "--json"])
        .output()
        .unwrap();
    assert!(!listed.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&listed.stdout).unwrap()["code"],
        "offline_cutover_required"
    );
    assert_eq!(before, fs::read(&live).unwrap());
    let run = |confirm: bool| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_peer-native"));
        c.env("PEER_AGENT_HOME", &home)
            .args(["doctor", "migrate-v10", "--json"]);
        if confirm {
            c.arg("--confirm-offline-isolation");
        }
        let o = c.output().unwrap();
        let v: Value = serde_json::from_slice(&o.stdout).unwrap_or_else(|_| panic!("{o:?}"));
        assert_eq!(v["ok"], o.status.success());
        assert!(!v.to_string().contains("private-body"));
        eprintln!("{v}");
        v
    };
    assert_eq!(run(false)["code"], "offline_isolation_required");
    assert_eq!(before, fs::read(&live).unwrap());
    for lifetime in [true, false] {
        let lock = if lifetime {
            cutover::lock_daemon_lifetime(&home).unwrap()
        } else {
            cutover::writer_guard(live.parent().unwrap()).unwrap()
        };
        assert_eq!(run(true)["code"], "offline_isolation_blocked");
        assert_eq!(before, fs::read(&live).unwrap());
        drop(lock);
    }
    let report = run(true);
    assert_eq!(report["status"], "installed");
    assert_eq!(report["summary"]["activated"], json!(["good"]));
    assert_eq!(report["summary"]["paused"][0]["workspaceId"], "bad");
    assert_eq!(
        fs::read(home.join("project-runtime/v9.backup")).unwrap(),
        before
    );
    assert_eq!(run(true)["status"], "already_v10");
    let bot = profiles
        .read_strict("good")
        .unwrap()
        .unwrap()
        .registration_id
        .unwrap();
    let k = MatterKernelV10::open_live(&home).unwrap();
    let bad = profiles
        .read_strict("bad")
        .unwrap()
        .unwrap()
        .registration_id
        .unwrap();
    let logical = k.logical_for_bot("bad", &bad).unwrap().unwrap();
    let db =
        rusqlite::Connection::open_with_flags(&live, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let markers: String = db.query_row("SELECT group_concat(source) FROM data_migration_markers WHERE workspace_id='bad' AND state='quarantined'", [], |row| row.get(0)).unwrap();
    let encoded_home = serde_json::to_string(&home).unwrap();
    for needle in [
        "workspace_id",
        "profile.json",
        "input-queue.jsonl",
        "busy.jsonl",
        &encoded_home[1..encoded_home.len() - 1],
    ] {
        assert!(markers.contains(needle), "missing fixture {needle}");
    }
    assert_eq!(
        k.read_bot_projection_snapshot("bad", &bad, &logical, None, 32)
            .unwrap()
            .quarantine_reasons,
        ["legacy_unknown"]
    );
    use peer_project_agent::vnext::projection;
    let snapshot = projection::read(
        &k,
        projection::Main {
            workspace: "bad",
            bot: &bad,
            logical: &logical,
        },
        &peer_protocol::projection::ReadProjectionV1Request {
            workspace_id: "bad".into(),
            bot_id: bad.clone(),
            logical_conversation_id: logical.clone(),
            limit: 32,
            after_seq: None,
            cursor: None,
            locale: "en".into(),
        },
        vec![],
    )
    .unwrap();
    assert!(snapshot.actions.iter().any(|a| a.kind == "quarantine"
        && !a.enabled
        && a.blocked_reason.as_deref() == Some("legacy_unknown")));
    let wire = serde_json::to_string(&snapshot).unwrap();
    for forbidden in [
        "/",
        "\\",
        ".json",
        "input-queue",
        "workspace_id",
        "bot_id",
        &bad,
    ] {
        assert!(!wire.contains(forbidden), "leaked {forbidden}");
    }
    let l = k.logical_for_bot("good", &bot).unwrap().unwrap();
    let page = k.read_logical_timeline_page("good", &l, None, 10).unwrap();
    assert_eq!(
        page.messages
            .iter()
            .map(|r| r["payload"]["message"]["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["root", "sibling-a", "sibling-b"]
    );
    let a = legacy_archive::open_read_only(&home.join("project-runtime/legacy_archive")).unwrap();
    assert_eq!(
        a.read_legacy_matter_thread(
            &legacy_archive::ArchiveScope {
                workspace_id: "good".into(),
                bot_id: bot
            },
            "hidden",
            None,
            None,
            1
        )
        .unwrap()
        .messages[0]["id"],
        "hidden"
    );
}
