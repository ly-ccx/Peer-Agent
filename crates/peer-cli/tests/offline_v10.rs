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

const AT: &str = "2026-12-01T00:00:00Z";

fn doctor(home: &std::path::Path, reimport: bool) -> Value {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_peer-native"));
    cmd.env("PEER_AGENT_HOME", home).args([
        "doctor",
        "migrate-v10",
        "--confirm-offline-isolation",
        "--json",
    ]);
    if reimport {
        cmd.arg("--reimport-from-v9-backup");
    }
    let output = cmd.output().unwrap();
    serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"))
}

fn history_fixture(home: &std::path::Path, scale: bool) {
    use rusqlite::params;
    use std::fmt::Write;
    MatterStore::new(home).create_legacy_fixture().unwrap();
    let profiles = BotProfileStore::new(home);
    let store = ConversationStore::new(home);
    let db = rusqlite::Connection::open(home.join(MATTER_DATABASE)).unwrap();
    db.execute_batch("BEGIN").unwrap();
    for i in 0..if scale { 8 } else { 7 } {
        let w = format!("ws{i}");
        let root = format!("root{i}");
        let h = format!("handoff-{i}");
        profiles
            .create(&CreateBotProfile {
                workspace_id: &w,
                display_name: &w,
                managed: false,
                agent_conversation_id: &root,
                avatar_salt: "",
            })
            .unwrap();
        if !scale && i == 5 {
            profiles.archive(&w).unwrap();
        }
        if !scale && i == 0 {
            let path = home.join("projects/ws0/profile.json");
            let mut p: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            p["kind"] = json!("global");
            fs::write(path, p.to_string()).unwrap();
        }
        for id in [&root, &h] {
            let input = NewProjectConversation {
                id: Some(id),
                title: "history",
                workspace_id: &w,
                workspace_path: None,
                role: "project_agent",
                parent_conversation_id: None,
                mode: "project_agent",
                created_at: AT,
            };
            if id == &root {
                store
                    .create_project_conversation(&input, None, None)
                    .unwrap();
            } else {
                store
                    .create_direct_conversation(&input, &root, &Default::default(), None)
                    .unwrap();
            }
        }
        let dir = home.join("conversations");
        let path = dir.join("index.jsonl");
        let mut index = String::new();
        for line in fs::read_to_string(&path).unwrap().lines() {
            let mut meta: Value = serde_json::from_str(line).unwrap();
            if meta["id"] == root {
                meta["handoffDestinationId"] = json!(h);
            }
            writeln!(index, "{meta}").unwrap();
        }
        fs::write(path, index).unwrap();
        let runtime = home.join("project-runtime").join(&w);
        if !scale && i == 1 {
            use peer_store::{
                AcquireLease, CoordinationStore, HostIdentity, HostLeaseStore, HostSurface,
            };
            let owner =
                HostIdentity::new("fixture", HostSurface::Tui, std::process::id(), "history")
                    .unwrap();
            let AcquireLease::Acquired { token, .. } =
                HostLeaseStore::new(home).acquire(&w, &owner, 1000).unwrap()
            else {
                panic!()
            };
            let mut items = json!({});
            for seq in 1..=41 {
                items[seq.to_string()] = json!({"seq":seq.to_string(),"kind":"notice","matterId":"ws1-m1","sessionId":"s-ws1-m1","followUpEpoch":1,"workspaceId":"ws1"});
            }
            // A parent-coordination checkpoint belongs to the physically
            // fenced format. Use the actual v9 seal and replay machinery.
            let reducer = peer_runtime::coordination::NativeCoordinationReducer;
            let mut store = CoordinationStore::new(token);
            store.initialize(&reducer, None).unwrap();
            peer_store::protect_coordination_writer(store.lease(), None).unwrap();
            store
                .stage_erasure(&["retired-fixture".to_string()], &reducer, |state, _| {
                    state["parentCoordination"] = json!({"items":items});
                })
                .unwrap();
            let snapshot = store.publish_erasure(&reducer).unwrap();
            store.finish_erasure(&snapshot.generation).unwrap();
            store.into_lease().release().unwrap();
        } else {
            fs::create_dir_all(runtime.join("coordination.jsonl")).unwrap();
        }
        let mut queue = format!(
            "{}\n",
            json!({"workspaceId":w,"inputId":"hidden","threadTarget":{"kind":"matter","matterId":"old"},"text":"retired","surface":"desktop","createdAt":AT})
        );
        let mut body = format!(
            "{}\n",
            json!({"id":"lifecycle-research-first","kind":"system_card"})
        );
        for n in 0..32 {
            let id = format!("i{n}");
            writeln!(queue,"{}",json!({"workspaceId":w,"inputId":id,"text":"test","surface":"desktop","createdAt":AT})).unwrap();
            let anchor = format!("input-{id}");
            writeln!(
                body,
                "{}",
                json!({"id":anchor,"role":"user","inputId":id,"kind":"user_input","createdAt":AT})
            )
            .unwrap();
            writeln!(
                body,
                "{}",
                json!({"id":format!("step{n}"),"kind":"direct_tool_step","inputId":id,"replyTo":anchor})
            )
            .unwrap();
            if n > 0 {
                writeln!(body,"{}",json!({"id":format!("error{n}"),"role":"assistant","kind":"system_card","card":"agent_unavailable","replyTo":anchor})).unwrap();
                writeln!(body,"{}",json!({"id":format!("answer{n}"),"kind":"agent_reply","role":"assistant","content":"ok","replyTo":anchor,"timestamp":1796083200000_i64})).unwrap();
            }
        }
        fs::write(runtime.join("input-queue.jsonl"), queue).unwrap();
        fs::write(runtime.join("input-cursor.json"),json!({"inputId":"i31","executedInputId":"i31","explicitRetries":{"i1":"retry"},"completedInputIds":["i2"]}).to_string()).unwrap();
        fs::write(dir.join(format!("{root}.jsonl")), body).unwrap();
        let mut log = String::new();
        let content = "x".repeat(if scale { 1800 } else { 1 });
        for n in 0..if scale { 3000 } else { 3 } {
            writeln!(
                log,
                "{}",
                json!({"id":format!("h{n}"),"createdAt":AT,"content":content})
            )
            .unwrap();
        }
        let path = dir.join(format!("{h}.jsonl"));
        fs::write(&path, &log).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let meta = path.metadata().unwrap();
            let legacy = format!(
                "{}:{}:{}:{}",
                meta.dev(),
                meta.ino(),
                meta.len(),
                meta.modified()
                    .unwrap()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            );
            let folder = dir.join(&h);
            fs::create_dir_all(&folder).unwrap();
            fs::hard_link(&path, folder.join("seg-000001.jsonl")).unwrap();
            fs::write(folder.join("manifest.jsonl"),format!("{}\n",json!({"number":1,"start":0,"end":log.len(),"messages":log.lines().count(),"sha256":peer_project_agent::sha256_hex(log.as_bytes()),"alias":true,"legacy_id":legacy}))).unwrap();
            fs::write(folder.join("active.jsonl"),"{\"id\":\"h-tool\",\"kind\":\"direct_tool_step\"}\n{\"id\":\"h-end\",\"timestamp\":42}\n").unwrap();
        }
        // Extra negative controls share the already isolated workspace.
        let count = if scale {
            400
        } else if i == 6 {
            26
        } else {
            20
        };
        db.execute("INSERT INTO matter_numbers VALUES(?,?)", params![w, count])
            .unwrap();
        for n in 1..=count {
            let m = format!("{w}-m{n}");
            let session = format!("s-{m}");
            let mut doc = json!({"title":m,"goal":"goal","doneMeans":"done","status":if n%2==0{"cancelled"}else{"delivered"},"delivery":{"deliveredAt":AT,"summary":"ok"},"revision":1,"briefRevision":1,"origin":{"kind":"explicit_user","ref":"op"},"needsYou":false,"cancelSettling":false,"deliveryHistory":[],"createdAt":AT,"updatedAt":AT,"lastEffectiveChangeAt":AT});
            if !scale && i == 1 && n == 1 {
                doc["status"] = json!("pending");
                doc["delivery"] = Value::Null;
            }
            db.execute("INSERT INTO matters(matter_id,scope,number,document,activity_seq) VALUES(?,?,?,?,1)",params![m,w,n,doc.to_string()]).unwrap();
            if !scale {
                db.execute(
                    "INSERT INTO matter_session_owners VALUES(?,?,?)",
                    params![w, session, m],
                )
                .unwrap();
                let mut run = json!({"role":"worker","executionMode":"read_only_review","state":(["settled","cancelled","blocked"][n as usize%3]),"startedAt":AT,"endedAt":AT});
                if i == 1 && n == 1 {
                    run["state"] = json!("settled");
                }
                if i == 6 && n == 1 {
                    run["endedAt"] = Value::Null;
                    run["state"] = json!("running");
                }
                if (i == 2 && (2..=5).contains(&n)) || (i == 6 && n > 20) {
                    run["state"] = json!("settled");
                    run["executionMode"] = json!("write");
                    run["git"] = json!({"isolation":"worktree"});
                    let contract = json!({"deliveryContract":"code_patch"}).to_string();
                    db.execute(
                        "INSERT INTO matter_contracts VALUES(?,?,?,?)",
                        params![
                            w,
                            session,
                            contract,
                            peer_project_agent::sha256_hex(contract.as_bytes())
                        ],
                    )
                    .unwrap();
                    match n {
                        2 | 3 | 21 => {
                            run["hostStatus"] = json!(if n == 2 { "cancelled" } else { "failed" });
                            run["deliveryBinding"] = json!({"worktreeCleanup":{"status":"cleaned"},"liveIsolationLost":true});
                            if n == 21 {
                                run["unknownOutcome"] = json!(true);
                            }
                        }
                        4 | 5 | 22 | 23 | 24 => {
                            run["hostStatus"] = json!(if n == 5 {
                                "verification_failed"
                            } else {
                                "result_ready"
                            });
                            if n != 23 {
                                run["verificationV2"] = json!({});
                            }
                            if n == 22 {
                                run["effectUnknown"] = json!(true);
                            }
                            let report_run = if n == 24 {
                                "different-session"
                            } else {
                                &session
                            };
                            db.execute("INSERT INTO matter_artifacts VALUES(?,'report',?,1,'report.md',?,6,?)",params![m,report_run,peer_project_agent::sha256_hex(b"report"),AT]).unwrap();
                        }
                        25 => run["hostStatus"] = json!("failed"),
                        26 => {
                            // A blocked run without endedAt has no proven terminal effect.
                            run["state"] = json!("blocked");
                            run["endedAt"] = Value::Null;
                        }
                        _ => unreachable!(),
                    }
                }
                db.execute("INSERT INTO matter_runs(matter_id,scope,session_id,follow_up_epoch,document) VALUES(?,?,?,1,?)",params![m,w,session,run.to_string()]).unwrap();
            }
            db.execute(
                "INSERT INTO matter_activities VALUES(?,?,1,'comment','host','','{}',?,?,NULL)",
                params![m, m, m, AT],
            )
            .unwrap();
            if n == 1 {
                db.execute(
                    "INSERT INTO matter_outbox VALUES(?,?,?,'wake_matter_thread','unknown',?)",
                    params![i, m, m, json!({"wakeRetry":{"exhausted":true}}).to_string()],
                )
                .unwrap();
            }
        }
    }
    db.execute_batch("COMMIT").unwrap();
}

#[test]
fn historical_inputs_and_runs_reimport_without_replay() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    history_fixture(&home, false);
    let backup = fs::read(home.join(MATTER_DATABASE)).unwrap();
    for reimport in [false, true] {
        if reimport {
            let live = home.join(MATTER_DATABASE);
            let before = fs::read(&live).unwrap();
            let shm = live.with_extension("sqlite-shm");
            let wal = live.with_extension("sqlite-wal");
            fs::write(&shm, vec![0u8; 32768]).unwrap();
            for sidecar in [&wal, &live.with_extension("sqlite-journal")] {
                fs::write(sidecar, b"unverified").unwrap();
                assert_eq!(
                    doctor(&home, true)["code"],
                    "reimport_unverified_or_v10_changed"
                );
                assert_eq!(fs::read(&live).unwrap(), before);
                assert_eq!(fs::read(sidecar).unwrap(), b"unverified");
                assert_eq!(fs::read(&shm).unwrap(), vec![0u8; 32768]);
                fs::remove_file(sidecar).unwrap();
            }
            fs::write(wal, []).unwrap();
        }
        let report = doctor(&home, reimport);
        eprintln!("{report}");
        assert_eq!(
            report["status"],
            if reimport { "reimported" } else { "installed" }
        );
        let db = rusqlite::Connection::open(home.join(MATTER_DATABASE)).unwrap();
        let count = |sql| db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(
            report["summary"]["paused"],
            json!([{"workspaceId":"ws6","reason":"legacy_unknown"}])
        );
        assert_eq!(
            report["summary"]["activated"],
            json!(["ws0", "ws1", "ws2", "ws3", "ws4", "ws5"])
        );
        assert_eq!(
            count("SELECT count(*) FROM message_index"),
            7 * (130 + if cfg!(unix) { 2 } else { 0 })
        );
        assert_eq!(
            count("SELECT count(*) FROM turn_attempts WHERE state='answered'"),
            7 * 31
        );
        assert_eq!(
            count("SELECT count(*) FROM legacy_map WHERE kind='worktree_resource'"),
            0
        );
        for (workspace, disposition, expected) in [("ws2", "archive", 4), ("ws6", "unknown", 5)] {
            let actual: i64 = db.query_row(
                "SELECT count(*) FROM legacy_map l JOIN matter_runs r ON l.new_id=r.run_id
                 WHERE l.kind='run' AND l.workspace_id=? AND l.disposition=? AND r.execution_mode='write'
                 AND r.isolation='worktree' AND r.contract_json!='{}' AND r.ended_at IS NOT NULL",
                rusqlite::params![workspace, disposition], |r| r.get(0)).unwrap();
            assert_eq!(actual, expected, "{workspace}");
        }
        assert_eq!(
            count(
                "SELECT count(*) FROM legacy_map l JOIN matter_runs r ON l.new_id=r.run_id
                   WHERE l.kind='run' AND l.disposition='unknown' AND r.session_id='s-ws6-m26'
                   AND r.ended_at IS NULL AND r.contract_json!='{}'"
            ),
            1
        );
        assert_eq!(count("SELECT count(*) FROM matter_results"), 0);
        assert_eq!(
            count("SELECT count(*) FROM legacy_map WHERE kind='Queue' AND disposition='archive'"),
            14
        );
        assert_eq!(
            count("SELECT count(*) FROM turn_attempts WHERE input_id IN ('hidden','i0')"),
            0
        );
        assert_eq!(
            count("SELECT count(*) FROM legacy_map WHERE kind='Journal' AND disposition='archive'"),
            41
        );
        assert_eq!(count("SELECT count(*) FROM worker_mailbox"), 0);
        assert_eq!(
            count("SELECT count(*) FROM legacy_map WHERE kind='run' AND disposition='archive'"),
            139
        );
        assert_eq!(
            fs::read(home.join("project-runtime/v9.backup")).unwrap(),
            backup
        );
    }
    let live = home.join(MATTER_DATABASE);
    let (logical, no):(String,i64)=rusqlite::Connection::open(&live).unwrap().query_row(
        "SELECT logical_conversation_id,segment_no FROM conversation_segments WHERE state='active' LIMIT 1",[],
        |r|Ok((r.get(0)?,r.get(1)?))).unwrap();
    let active = live
        .parent()
        .unwrap()
        .join(peer_project_agent::sha256_hex(logical.as_bytes()))
        .join(format!("{no}.jsonl"));
    fs::write(&active, b"unindexed tail").unwrap();
    let before = fs::read(&live).unwrap();
    assert_eq!(
        doctor(&home, true)["code"],
        "reimport_unverified_or_v10_changed"
    );
    assert_eq!(fs::read(&active).unwrap(), b"unindexed tail");
    assert_eq!(fs::read(&live).unwrap(), before);
    fs::remove_file(&active).unwrap();
    rusqlite::Connection::open(&live).unwrap().execute(
        "INSERT INTO timeline_outbox(deterministic_message_id,entity_kind,entity_id,purpose,target_logical_conversation_id,seq,payload_json,payload_digest,state,next_due_at)
        SELECT 'new-v10','input','new-v10','input',logical_conversation_id,next_seq,'{}','digest','pending',0 FROM logical_conversations WHERE logical_conversation_id=?",
        [logical]).unwrap();
    let before = fs::read(&live).unwrap();
    assert_eq!(
        doctor(&home, true)["code"],
        "reimport_unverified_or_v10_changed"
    );
    assert_eq!(fs::read(live).unwrap(), before);
}

#[test]
#[ignore = "Generates an isolated large home for daemon benchmarks"]
fn scale_home() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    history_fixture(&home, true);
    let report = doctor(&home, false);
    assert_eq!(
        report["summary"]["activated"].as_array().map(Vec::len),
        Some(8),
        "{report}"
    );
    eprintln!("SCALE_HOME={}", tmp.keep().display());
}
