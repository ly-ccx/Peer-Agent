use super::*;
use crate::CreateBotProfile;
use peer_store::NewProjectConversation;
use std::io::Write;
use tempfile::tempdir;

#[test]
fn unavailable_preview_replaces_raw_and_legacy_text_with_bounded_facts() {
    use serde_json::json;
    let mut msg = json!({"kind":"system_card","card":"agent_unavailable","content":"runtime_protocol_timeout",
    "meta":{"errorCode":"runtime_protocol_timeout","diagnostic":{
        "timeout":{"method":"session/load","phase":"response","budget_ms":15000,"elapsed_ms":15002,"stderr":"secret"},
        "restoreTimeout":{"method":"stderr secret","phase":"write","budget_ms":1,"elapsed_ms":1}
    }}});
    let row = project_bot_list_message(&msg);
    assert_eq!(row.text, "Agent unavailable");
    assert_eq!(
        json!(row.preview_card),
        json!({"kind":"agent_unavailable","errorCode":"runtime_protocol_timeout",
            "timeout":{"method":"session/load","phase":"response","budgetMs":15000,"elapsedMs":15002}})
    );
    msg["meta"]["diagnostic"]["restoreTimeout"]["method"] = json!("session/resume");
    assert_eq!(
        json!(project_bot_list_message(&msg).preview_card)["restoreTimeout"],
        json!({"method":"session/resume","phase":"write","budgetMs":1,"elapsedMs":1})
    );
    msg["card"] = Value::Null;
    msg["cards"] = json!([{"kind":"agent_unavailable"}]);
    msg["content"] = json!("ACP 暂时不可用。 / ACP is unavailable");
    msg["meta"]["diagnostic"] = Value::Null;
    let old = project_bot_list_message(&msg);
    assert_eq!(old.text, row.text);
    assert_eq!(
        json!(old.preview_card),
        json!({"kind":"agent_unavailable","errorCode":"runtime_protocol_timeout"})
    );
    msg["meta"]["errorCode"] = json!("stderr secret");
    assert_eq!(
        json!(project_bot_list_message(&msg).preview_card),
        json!({"kind":"agent_unavailable","errorCode":"agent_unavailable"})
    );
}

#[test]
fn structured_preview_and_empty_card_fallback_match_list_and_get() {
    let home = tempdir().unwrap();
    let workspace = tempdir().unwrap();
    let host = crate::NativeProjectHost::new(home.path(), "test", None).unwrap();
    let (entry, _) = host
        .bind_workspace(workspace.path(), Some("Preview"))
        .unwrap();
    let scope = &entry.workspace_id;
    let directory = BotDirectory::new(home.path());
    let inputs = [
        (
            json!({"role":"user","kind":"user_input","content":"original"}),
            "original",
            0,
            1,
        ),
        (
            json!({"kind":"system_card","cards":[{"kind":"unknown"}],"content":" "}),
            "original",
            1,
            2,
        ),
        (
            json!({"kind":"system_card","cards":[{"kind":"matter_run_failure","title":"Repair","number":10,"transition":"failed","failureStage":"preflight","failureSummary":"sensitive detail"}]}),
            "Execution failed to start · #10 Repair",
            1,
            3,
        ),
        (
            json!({"kind":"system_card","cards":[{"kind":"verdict"}]}),
            "Execution failed to start · #10 Repair",
            1,
            3,
        ),
        (
            json!({"kind":"system_card","cards":[{"kind":"matter_delivery","matterId":"m","activityId":"a"}],"content":""}),
            "Matter delivered",
            1,
            5,
        ),
        (
            json!({"kind":"system_card","content":"","attachments":[{"name":"report.md"}]}),
            "report.md",
            1,
            6,
        ),
        (
            json!({"kind":"system_card","content":" "}),
            "report.md",
            1,
            7,
        ),
    ];
    let empty = directory.get_bot(scope, &HashMap::new()).unwrap().item;
    assert!(empty.preview.is_empty());
    let mut history = Vec::new();
    for (index, (mut row, expected, unread, last)) in inputs.into_iter().enumerate() {
        let at = format!("2026-12-11T00:00:0{}.000Z", index + 1);
        row["createdAt"] = json!(at);
        row["id"] = json!(format!("preview-{index}"));
        if row["role"].is_null() {
            row["role"] = json!("assistant");
        }
        history.push(row);
        let snapshot = tempdir().unwrap();
        let profile = legacy_history(snapshot.path(), scope, &history);
        let directory = BotDirectory::new(snapshot.path());
        let list = directory
            .list(&HashMap::new())
            .into_iter()
            .find(|item| item.workspace_id == *scope)
            .unwrap();
        let get = directory.get_bot(scope, &HashMap::new()).unwrap().item;
        assert_eq!(list.preview, expected);
        assert_eq!(get.preview, expected);
        assert_eq!(list.last_preview_card, get.last_preview_card);
        assert_eq!(get.state.unread, unread);
        assert_eq!(
            get.last_active_at,
            format!("2026-12-11T00:00:0{last}.000Z")
                .max(profile.updated_at.clone().unwrap_or_default())
        );
        assert!(
            !serde_json::to_string(&get.last_preview_card)
                .unwrap()
                .contains("sensitive detail")
        );
    }
}

#[test]
fn repeated_host_failure_keeps_one_sidebar_activity_time_but_reads_the_latest_receipt() {
    let mut first = json!({
        "id": "failure-1", "kind": "system_card", "role": "assistant",
        "card": "agent_unavailable", "cards": [{"kind":"agent_unavailable"}],
        "replyTo": ["input-a"], "meta": {"errorCode":"BACKGROUND_VERSION_CHANGED"},
        "content": "Host failed", "createdAt": "2026-12-11T00:21:00.000Z",
    });
    let mut repeated = first.clone();
    repeated["id"] = json!("failure-2");
    repeated["createdAt"] = json!("2026-12-11T08:12:00.000Z");
    let summary = last_summary_message(&[first.clone(), repeated.clone()]).unwrap();
    assert_eq!(summary.activity_at.as_deref(), first["createdAt"].as_str());
    assert_eq!(summary.at, repeated["createdAt"].as_str().unwrap());
    assert_eq!(summary.count_unread, None);
    first["turnKind"] = json!("user");
    let separate = last_summary_message(&[first, repeated.clone()]).unwrap();
    assert_eq!(separate.activity_at, None);
    let reply = json!({"id":"reply","kind":"agent_reply","role":"assistant",
            "createdAt":"2026-12-11T08:49:00.000Z","content":"Delivered"});
    let newer = last_summary_message(&[repeated, reply]).unwrap();
    assert_eq!(newer.text, "Delivered");
    assert_eq!(newer.activity_at, None);
}

#[test]
fn historical_host_failure_storm_fits_in_one_interaction_window() {
    let home = tempdir().unwrap();
    let ws = "storm";
    seed_root(home.path(), ws);
    let conversation = "root".to_owned();
    let store = ConversationStore::new(home.path());
    let directory = BotDirectory::new(home.path());
    let at = "2026-12-11T00:21:00.000Z";
    let body = home
        .path()
        .join("conversations")
        .join(format!("{conversation}.jsonl"));
    let index = home.path().join("conversations/index.jsonl");
    let mut metadata = store
        .read_metadata(&conversation)
        .unwrap()
        .metadata
        .unwrap();
    let report = |id: &str, turn: &str, code: &str| {
        json!({
            "kind": "system_card", "card": "agent_unavailable", "id": id, "turnId": turn,
            "role": "assistant", "replyTo": ["input-24"], "meta": {"errorCode": code},
            "cards": [{"kind": "agent_unavailable", "cardId": id}],
            "content": "Temporary host failure", "createdAt": at
        })
    };
    let mut file = std::io::BufWriter::new(fs::File::create(&body).unwrap());
    for i in 0..25 {
        let (role, kind) = if i % 2 == 0 {
            ("user", "user_input")
        } else {
            ("assistant", "agent_reply")
        };
        writeln!(
            file,
            "{}",
            json!({
                "id": format!("input-{i}"), "kind": kind, "role": role,
                "content": format!("fixture {i}"), "createdAt": at,
            })
        )
        .unwrap();
    }
    let mut acp = report("acp-denial", "real-attempt", "acp_permission_interrupted");
    acp["turnKind"] = json!("user");
    writeln!(file, "{acp}").unwrap();
    for i in 1..=5652 {
        let turn = format!("historical-turn-{i}");
        let card = report(
            &format!("historical-card-{i}"),
            &turn,
            "BACKGROUND_VERSION_CHANGED",
        );
        writeln!(file, "{card}").unwrap();
        writeln!(
            file,
            "{}",
            json!({
                "id": turn, "turnId": turn, "kind": "agent_turn", "turnKind": "user",
                "role": "assistant", "replyTo": ["input-24"], "createdAt": at,
                "meta": {"diagnosticTiming": {"durationMs": 0, "outcome": "error"}},
            })
        )
        .unwrap();
    }
    file.flush().unwrap();
    drop(file);
    assert!(body.metadata().unwrap().len() > 1024 * 1024);
    metadata["messageCount"] = json!(11330);
    metadata["contentRevision"] = json!(11330);
    // The isolated fixture has exactly the one workspace conversation.
    fs::write(&index, format!("{metadata}\n")).unwrap();
    let original = fs::read(&body).unwrap();
    assert!(!home.path().join("cache/read-models/interactions").exists());
    let (bot, l, _) = import_history(home.path(), ws);
    let anchor = |id: &str| history_anchor(home.path(), ws, id);
    let mut opts = ReadConversationOptions {
        conversation_id: Some(conversation.clone()),
        view: Some("interactions".into()),
        limit: Some(50),
        presentation_only: true,
        ..Default::default()
    };
    let cold = directory.read_conversation(ws, &opts);
    assert_eq!(cold["ok"], true, "{cold}");
    let rows = cold["messages"].as_array().unwrap();
    assert_eq!(rows.len(), 27);
    for (i, row) in rows[..25].iter().enumerate() {
        assert_eq!(row["id"], anchor(&format!("input-{i}")));
    }
    assert_eq!(rows[25]["id"], anchor("acp-denial"));
    assert_eq!(rows[26]["id"], anchor("historical-card-5652"));
    assert_eq!(
        rows[26]["meta"]["collapsedDuplicates"],
        json!({
            "count": 5652, "firstAt": at, "lastAt": at, "firstId": anchor("historical-card-1")
        })
    );
    assert_eq!(cold["nextCursor"], Value::Null);

    assert_eq!(
        directory.read_conversation(ws, &opts)["messages"],
        cold["messages"]
    );
    assert_eq!(
        store
            .read_committed_message(&conversation, "historical-card-1")
            .unwrap()
            .history
            .messages,
        vec![report(
            "historical-card-1",
            "historical-turn-1",
            "BACKGROUND_VERSION_CHANGED"
        )]
    );
    let recent = directory
        .recent_steward_messages(ws, 2, None, |row| row["id"].as_str().map(str::to_owned))
        .unwrap();
    assert_eq!(
        recent.0.into_iter().map(|(_, id)| id).collect::<Vec<_>>(),
        [
            anchor("historical-card-5651"),
            anchor("historical-card-5652")
        ]
    );
    let appended = append_digest(home.path(), ws, &bot, &l);
    let after = directory.read_conversation(ws, &opts);
    let after_rows = after["messages"].as_array().unwrap();
    assert_eq!(&after_rows[..27], rows);
    assert_eq!(after_rows[27]["id"], appended);
    assert_eq!(directory.list(&HashMap::new())[0].preview, "Second reply");
    assert_eq!(fs::read(&body).unwrap(), original);
    assert!(!home.path().join("cache/read-models/interactions").exists());
    opts.limit = Some(2);
    let after = directory.read_conversation(ws, &opts);
    assert_eq!(after["nextCursor"], anchor("historical-card-5652"));
    for old in [
        "historical-card-1",
        "historical-card-2152",
        "historical-card-5652",
    ] {
        opts.before = Some(anchor(old));
        let older = directory.read_conversation(ws, &opts);
        assert_eq!(older["messages"][0]["id"], anchor("input-24"));
        assert_eq!(older["messages"][1]["id"], anchor("acp-denial"));
        assert_eq!(older["nextCursor"], anchor("input-24"));
    }
    let mut ids = after["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].clone())
        .collect::<Vec<_>>();
    let mut next = after["nextCursor"].as_str().map(str::to_owned);
    while next.is_some() {
        opts.before = next;
        let page = directory.read_conversation(ws, &opts);
        assert_eq!(page["ok"], true, "{page}");
        ids.splice(
            0..0,
            page["messages"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["id"].clone()),
        );
        next = page["nextCursor"].as_str().map(str::to_owned);
    }
    assert_eq!(
        ids,
        after_rows
            .iter()
            .map(|row| row["id"].clone())
            .collect::<Vec<_>>()
    );
    let db =
        rusqlite::Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE)).unwrap();
    assert_eq!(
        db.execute(
            "UPDATE legacy_map SET source_digest='corrupt' WHERE kind='failure_range'",
            []
        )
        .unwrap(),
        1
    );
    opts.before = None;
    assert_eq!(
        directory.read_conversation(ws, &opts)["code"],
        "HistoricalSourceUnavailable"
    );
}

#[test]
fn bot_directory_reads_consistent_snapshots_during_profile_saves_and_appends() {
    const WRITES: usize = 60;
    let home = tempdir().unwrap();
    let checkout = tempdir().unwrap();
    let host = crate::NativeProjectHost::new(home.path(), "test", None).unwrap();
    let (workspace, mut profile) = host.bind_workspace(checkout.path(), Some("Bot 0")).unwrap();
    let workspace_id = workspace.workspace_id;
    let conversation = profile.agent_conversation_id.clone().unwrap();
    let profiles = BotProfileStore::new(home.path());
    let directory = BotDirectory::new(home.path());
    let bot = profile.registration_id.clone().unwrap();
    let logical = host.logical_main(&profile).unwrap();
    let append = |generation| {
        use peer_store::matter::v10 as db;
        let mut k = db::MatterKernelV10::open_live(home.path()).unwrap();
        let main = crate::vnext::projection::Main {
            workspace: &workspace_id,
            bot: &bot,
            logical: &logical,
        };
        let f = crate::vnext::actions::acquire_fence(&host, &mut k, main, None).unwrap();
        let date = format!("2026-{:02}-{:02}", 1 + generation / 28, 1 + generation % 28);
        let msg = json!({"id":format!("digest:{workspace_id}:{date}"),"kind":"agent_reply","role":"assistant","content":format!("Reply {generation}"),"createdAt":format!("{date}T02:00:00.000Z"),"meta":{"surfacing":"digest","digestDate":date}});
        k.enqueue_digest(f, &bot, &logical, &msg).unwrap();
        k.commit_next_timeline_item(f, &logical).unwrap().unwrap();
    };
    append(0);

    std::thread::scope(|scope| {
        let (request, writes) = std::sync::mpsc::channel::<std::sync::mpsc::Sender<()>>();
        scope.spawn(move || {
            for generation in 1..=WRITES {
                let done = writes
                    .recv_timeout(std::time::Duration::from_secs(10))
                    .expect("reader stopped before completing the scheduled interleave");
                profile.display_name = format!("Bot {generation}");
                profile = profiles.save(profile.clone()).unwrap();
                append(generation);
                done.send(()).unwrap();
            }
        });
        let interleave_write = || {
            let request = request.clone();
            INTERACTION_READ_INTERLEAVE.with(|slot| {
                *slot.borrow_mut() = Some(Box::new(move || {
                    let (done, saved) = std::sync::mpsc::channel();
                    request.send(done).unwrap();
                    saved
                        .recv_timeout(std::time::Duration::from_secs(5))
                        .unwrap();
                }));
            });
        };
        let sessions = HashMap::new();
        for generation in (1..=WRITES).step_by(2) {
            // Publish both sources after the reader captures its first scope.
            interleave_write();
            let detail = directory.get_bot(&workspace_id, &sessions).unwrap();
            assert_eq!(detail.item.profile, detail.profile);
            assert_eq!(detail.profile.display_name, format!("Bot {generation}"));
            assert_eq!(detail.item.preview, format!("Reply {generation}"));
            assert_eq!(
                detail.profile.agent_conversation_id.as_deref(),
                Some(conversation.as_str())
            );

            interleave_write();
            let page = directory.read_interactions(&workspace_id, 3, None).unwrap();
            assert_eq!(page.messages.len(), 3);
            for (row, generation) in page.messages.iter().zip(generation - 1..=generation + 1) {
                let date = format!("2026-{:02}-{:02}", 1 + generation / 28, 1 + generation % 28);
                assert_eq!(
                    row["id"],
                    peer_store::matter::v10::deterministic_message_id(
                        &workspace_id,
                        &bot,
                        &logical,
                        "digest",
                        &format!("{logical}:digest:{workspace_id}:{date}"),
                        "summary"
                    )
                );
                assert_eq!(row["content"], format!("Reply {generation}"));
            }
        }
    });
    let detail = directory.get_bot(&workspace_id, &HashMap::new()).unwrap();
    assert_eq!(detail.profile.display_name, format!("Bot {WRITES}"));
    assert_eq!(detail.item.preview, format!("Reply {WRITES}"));
}

#[test]
fn directory_retries_only_version_changes_up_to_five_attempts() {
    let mut attempts = 0;
    let result = retry_version_changed(|| {
        attempts += 1;
        Err::<(), _>(StoreError::VersionChanged.into())
    });
    assert_eq!(result.unwrap_err().code, StoreError::VersionChanged.code());
    assert_eq!(attempts, 5);

    for error in [
        StoreError::HistoryCorrupt,
        StoreError::HistoryMissing,
        StoreError::NotFound,
        StoreError::ReadModelRebuilding,
    ] {
        let mut attempts = 0;
        let result = retry_version_changed(|| {
            attempts += 1;
            Err::<(), _>(error.into())
        });
        assert_eq!(result.unwrap_err().code, error.code());
        assert_eq!(attempts, 1);
    }
}

#[test]
fn pending_inputs_failure_keeps_the_blocker_code_and_marks_transient_reads() {
    let rebuilding = pending_inputs_failure(&StoreError::ReadModelRebuilding.into());
    assert_eq!(
        rebuilding["pendingInputsErrorCode"],
        "INPUT_QUEUE_UNAVAILABLE"
    );
    assert_eq!(rebuilding["pendingInputsAvailability"], "rebuilding");

    let changed = pending_inputs_failure(&StoreError::VersionChanged.into());
    assert_eq!(
        changed["pendingInputsErrorCode"],
        "BACKGROUND_VERSION_CHANGED"
    );
    assert_eq!(changed["pendingInputsAvailability"], "version_changed");

    let damaged = pending_inputs_failure(&StoreError::HistoryCorrupt.into());
    assert_eq!(
        damaged["pendingInputsErrorCode"],
        "BACKGROUND_HISTORY_CORRUPT"
    );
    assert!(damaged.get("pendingInputsAvailability").is_none());
}

#[test]
fn long_conversation_snapshot_is_stable_while_a_new_tail_is_published() {
    let home = tempdir().unwrap();
    let ws = "stream";
    let rows:Vec<_>=(0..150).map(|i|json!({"id":format!("r-{i}"),"createdAt":"2026-11-19T01:00:00.000Z","kind":"agent_reply","role":"assistant","content":"界".repeat(3000)})).collect();
    let profile = legacy_history(home.path(), ws, &rows);
    let bot = profile.registration_id.unwrap();
    let k = peer_store::matter::v10::MatterKernelV10::open_live(home.path()).unwrap();
    let l = k.logical_for_bot(ws, &bot).unwrap().unwrap();
    let mut snapshot = k.interaction_snapshot(ws, &bot, &l, None).unwrap();
    let directory = BotDirectory::new(home.path());
    let original = directory.read_interactions(ws, 50, None).unwrap();
    let appended = append_digest(home.path(), ws, &bot, &l);
    assert_eq!(
        snapshot.previous().unwrap().unwrap()["id"],
        original.messages.last().unwrap()["id"]
    );
    drop(snapshot);
    let updated = directory.read_interactions(ws, 50, None).unwrap();
    assert_eq!(updated.messages.last().unwrap()["id"], appended);
    let prev = directory
        .read_interactions(ws, 50, original.next_cursor.as_deref())
        .unwrap();
    assert_eq!(prev.messages.len(), 50);
    assert_eq!(
        prev.messages[0]["id"],
        history_anchor(home.path(), ws, "r-50")
    );
    assert!(!home.path().join("cache/read-models/interactions").exists());
}

fn history_anchor(home: &std::path::Path, w: &str, id: &str) -> String {
    use peer_store::matter::v10::{LegacyAnchorResolution, MatterKernelV10};
    let k = MatterKernelV10::open_live(home).unwrap();
    let b = BotProfileStore::new(home)
        .read(w)
        .unwrap()
        .registration_id
        .unwrap();
    let LegacyAnchorResolution::Resolved {
        deterministic_message_id,
        ..
    } = k.resolve_legacy_anchor(w, &b, "root", id, None).unwrap()
    else {
        panic!("missing {id}")
    };
    deterministic_message_id
}

fn seed_root(home: &std::path::Path, w: &str) {
    let store = ConversationStore::new(home);
    store
        .create_project_conversation(
            &NewProjectConversation {
                id: Some("root"),
                title: "History",
                workspace_id: w,
                workspace_path: Some("/tmp/history"),
                role: "project_agent",
                parent_conversation_id: None,
                mode: "project_agent",
                created_at: "2026-11-19T01:00:00.000Z",
            },
            None,
            None,
        )
        .unwrap();
    let profiles = BotProfileStore::new(home);
    profiles
        .create(&CreateBotProfile {
            workspace_id: w,
            display_name: "Preview",
            managed: false,
            agent_conversation_id: "root",
            avatar_salt: "",
        })
        .unwrap();
}
fn legacy_history(home: &std::path::Path, w: &str, messages: &[Value]) -> BotProfile {
    seed_root(home, w);
    let profiles = BotProfileStore::new(home);
    let mut writer =
        std::io::BufWriter::new(fs::File::create(home.join("conversations/root.jsonl")).unwrap());
    for m in messages {
        writeln!(writer, "{m}").unwrap();
    }
    writer.flush().unwrap();
    drop(writer);
    import_history(home, w);
    profiles.read(w).unwrap()
}

pub(super) fn import_history(home: &std::path::Path, w: &str) -> (String, String, String) {
    use peer_store::matter::{
        MatterStore,
        v10::{MatterKernelV10, cutover::OfflineIsolation},
    };
    MatterStore::new(home).create_legacy_fixture().unwrap();
    let offline = OfflineIsolation::acquire(home, true, true, true).unwrap();
    crate::vnext::offline::migrate(&offline).unwrap();
    drop(offline);
    let k = MatterKernelV10::open_live(home).unwrap();
    let bot = BotProfileStore::new(home)
        .read(w)
        .unwrap()
        .registration_id
        .unwrap();
    let l = k.logical_for_bot(w, &bot).unwrap().unwrap();
    let page = k.read_conversation_window(w, &bot, &l, None, 100).unwrap();
    (
        bot,
        l,
        page.messages.last().unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned(),
    )
}

pub(super) fn append_digest(home: &std::path::Path, w: &str, bot: &str, l: &str) -> String {
    let host = crate::NativeProjectHost::new(home, "test", None).unwrap();
    let mut k = peer_store::matter::v10::MatterKernelV10::open_live(home).unwrap();
    let f = crate::vnext::actions::acquire_fence(
        &host,
        &mut k,
        crate::vnext::projection::Main {
            workspace: w,
            bot,
            logical: l,
        },
        None,
    )
    .unwrap();
    let date = "2026-11-19";
    k.enqueue_digest(f,bot,l,&json!({"id":format!("digest:{w}:{date}"),"kind":"agent_reply","role":"assistant","content":"Second reply","createdAt":"2026-11-19T02:02:00.000Z","meta":{"surfacing":"digest","digestDate":date}})).unwrap();
    k.commit_next_timeline_item(f, l).unwrap().unwrap();
    k.read_conversation_window(w, bot, l, None, 1)
        .unwrap()
        .messages[0]["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

mod queries;

#[test]
fn initial_roster_rechecks_the_whole_snapshot_after_an_interleaved_profile_update() {
    let home = tempdir().unwrap();
    let directory = BotDirectory::new(home.path());
    let ws = "ws-roster-change";
    let (profile, _) = directory
        .profiles
        .create(&CreateBotProfile {
            workspace_id: ws,
            display_name: "Before",
            managed: false,
            agent_conversation_id: "22222222-2222-4222-8222-000000000000",
            avatar_salt: "salt",
        })
        .unwrap();
    let mut writer = peer_store::matter::v10::MatterKernelV10::open_live(home.path()).unwrap();
    writer
        .register_bot(ws, profile.registration_id.as_deref().unwrap())
        .unwrap();
    let path = directory.profiles.profile_file(ws);
    let mut value: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    value["displayName"] = json!("After");
    INTERACTION_READ_INTERLEAVE.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(move || {
            fs::write(path, serde_json::to_vec(&value).unwrap()).unwrap();
        }));
    });
    let (items, isolated) = directory
        .initial_roster()
        .expect("new profile must be revalidated");
    assert_eq!((items.len(), isolated), (1, 0));
    assert_eq!(items[0].workspace_id, ws);
    assert_eq!(items[0].profile.display_name, "After");

    // A previous success cannot substitute for an expired or invalid read.
    {
        let _deadline = peer_store::ReadDeadline::enter(Instant::now());
        assert_eq!(
            directory.initial_roster().unwrap_err().code,
            "ROSTER_UNAVAILABLE"
        );
    }
    assert_eq!(
        directory.initial_roster().unwrap().0[0]
            .profile
            .display_name,
        "After"
    );
    fs::write(directory.profiles.profile_file(ws), "{").unwrap();
    assert_eq!(
        directory.initial_roster().unwrap_err().code,
        "ROSTER_UNAVAILABLE"
    );
}

#[test]
fn r43_initial_roster_16_bots_and_orphan_isolation_bench() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let profiles = crate::BotProfileStore::new(home);
    let mut k = peer_store::matter::v10::MatterKernelV10::open_live(home).unwrap();
    for i in 0..16usize {
        let ws = format!("ws-roster-{i:02}");
        let (profile, _) = profiles
            .create(&crate::profile::CreateBotProfile {
                workspace_id: &ws,
                display_name: &format!("Bot {i}"),
                managed: false,
                agent_conversation_id: &uuid::Uuid::new_v4().to_string(),
                avatar_salt: &format!("salt-{i}"),
            })
            .unwrap();
        k.register_bot(&ws, profile.registration_id.as_deref().unwrap())
            .unwrap();
    }
    drop(k);
    // Orphan empty directory must never poison the global roster.
    std::fs::create_dir_all(home.join("projects/orphan")).unwrap();

    let directory = BotDirectory::new(home);
    let (first, isolated) = directory.initial_roster().unwrap();
    assert_eq!(first.len(), 16);
    assert_eq!(isolated, 0);

    let mut samples = Vec::with_capacity(20);
    for _ in 0..20 {
        let t0 = std::time::Instant::now();
        let (items, iso) = directory.initial_roster().unwrap();
        samples.push(t0.elapsed().as_secs_f64() * 1_000.0);
        assert_eq!(items.len(), 16);
        assert_eq!(iso, 0);
    }
    samples.sort_by(f64::total_cmp);
    let p50 = samples[samples.len() / 2];
    let p99 = samples[samples.len() * 99 / 100];
    eprintln!("BENCH initial_roster_16_bots_plus_orphan: p50={p50:.3}ms p99={p99:.3}ms");
}

#[test]
fn roster_distinguishes_empty_unavailable_and_isolated_without_creating_matter() {
    use peer_store::matter::{MATTER_DATABASE, v10::MatterKernelV10};
    for case in [
        "empty",
        "enum_error",
        "bad_only",
        "partial",
        "profile_only",
        "orphan",
    ] {
        let home = tempdir().unwrap();
        let path = home.path();
        let projects = path.join("projects");
        if case == "enum_error" {
            fs::write(&projects, "not a directory").unwrap();
        } else {
            fs::create_dir(&projects).unwrap();
        }
        let ws = "ws-roster-0000";
        let mut expected = None;
        if matches!(case, "partial" | "profile_only") {
            let (profile, _) = BotProfileStore::new(path)
                .create(&CreateBotProfile {
                    workspace_id: ws,
                    display_name: "Bot 0",
                    managed: false,
                    agent_conversation_id: "22222222-2222-4222-8222-000000000000",
                    avatar_salt: "salt-0",
                })
                .unwrap();
            if case == "partial" {
                expected = Some(
                    MatterKernelV10::open_live(path)
                        .unwrap()
                        .register_bot(ws, profile.registration_id.as_deref().unwrap())
                        .unwrap(),
                );
            }
        }
        if matches!(case, "partial" | "bad_only") {
            fs::create_dir(projects.join("broken")).unwrap();
            fs::write(projects.join("broken/profile.json"), "{").unwrap();
        }
        if case == "orphan" {
            fs::create_dir(projects.join("orphan")).unwrap();
        }
        let directory = BotDirectory::new(path);
        let db = path.join(MATTER_DATABASE);
        let before = db.exists();
        let sessions = HashMap::new();
        let initial = directory.initial_roster();
        assert_eq!(db.exists(), before);
        let regular = directory.query_items_checked(&sessions, None, false);
        assert_eq!(db.exists(), before);
        let detail = directory.get_bot(ws, &sessions);
        assert!(directory.get_bot("broken", &sessions).is_err());
        assert_eq!(db.exists(), before);
        eprintln!(
            "case={case} main={before}->{} wal={} shm={} initial={:?} regular={:?} get={:?}",
            db.exists(),
            db.with_extension("sqlite-wal").exists(),
            db.with_extension("sqlite-shm").exists(),
            initial
                .as_ref()
                .map(|(v, n)| (v.len(), n))
                .map_err(|e| e.code),
            regular
                .as_ref()
                .map(|(v, n)| (v.len(), n))
                .map_err(|e| e.code),
            detail.as_ref().map(|_| ()).map_err(|e| e.code)
        );
        if case == "partial" {
            let (first, n) = initial.unwrap();
            assert_eq!((first.len(), n), (1, 1));
            assert_eq!(first[0].profile.active_conversation_id, expected);
            let (listed, n) = regular.unwrap();
            assert_eq!((listed.len(), n), (1, 1));
            assert_eq!(listed[0].logical_conversation_id, expected);
            assert_eq!(detail.unwrap().item.logical_conversation_id, expected);
            let (filtered, n) = directory
                .query_items_checked(&sessions, Some("nothing here"), false)
                .unwrap();
            assert!(filtered.is_empty());
            assert_eq!(n, 1);
        } else {
            assert!(initial.is_err() && detail.is_err());
            if matches!(case, "empty" | "orphan") {
                let (items, n) = regular.unwrap();
                assert!(items.is_empty() && n == 0);
            } else {
                assert!(regular.is_err());
            }
        }
    }
}

#[test]
fn history_conflict_keeps_verified_roster_identity_without_exposing_the_page() {
    use peer_store::matter::v10::MatterKernelV10;
    let home = tempdir().unwrap();
    let root = home.path();
    let ws = "ws-history";
    let profile = legacy_history(
        root,
        ws,
        &[
            json!({"id":"first","kind":"agent_reply","role":"assistant","content":"Older reply","createdAt":"2026-11-19T01:00:01.000Z"}),
        ],
    );
    let id = profile.registration_id.as_deref().unwrap();
    let kernel = MatterKernelV10::open_live(root).unwrap();
    let logical = kernel.logical_for_bot(ws, id).unwrap().unwrap();
    drop(kernel);
    append_digest(root, ws, id, &logical);
    let directory = BotDirectory::new(root);
    let sessions = HashMap::new();
    let list = || {
        directory
            .query_items_checked(&sessions, None, false)
            .unwrap()
    };
    let (healthy, isolated) = list();
    assert_eq!((healthy.len(), isolated), (1, 0));
    let (file, original) = fs::read_dir(root.join("project-runtime"))
        .unwrap()
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .flat_map(|entry| fs::read_dir(entry.path()).unwrap().flatten())
        .map(|entry| entry.path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "jsonl"))
        .filter_map(|p| fs::read_to_string(&p).ok().map(|s| (p, s)))
        .find(|(_, s)| s.contains("Second reply"))
        .unwrap();
    let damaged = original.replace("Second reply", "Broken reply");
    fs::write(&file, &damaged).unwrap();
    let (initial, n) = directory.initial_roster().unwrap();
    assert_eq!((initial.len(), n), (1, 0));
    let (items, isolated) = list();
    assert_eq!((items.len(), isolated), (1, 1));
    let row = &items[0];
    assert_eq!(row.workspace_id, ws);
    assert_eq!(row.bot_id.as_deref(), Some(id));
    assert_eq!(row.logical_conversation_id.as_ref(), Some(&logical));
    assert_eq!(row.profile.active_conversation_id.as_ref(), Some(&logical));
    assert_eq!(
        row.state.agent_status.as_deref(),
        Some("historical_source_unavailable")
    );
    assert!(row.preview.is_empty() && row.last_preview_card.is_none());
    assert!(directory.get_bot(ws, &sessions).is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), damaged);
    fs::write(&file, original).unwrap();
    assert_eq!(list(), (healthy, 0));
}
