use super::*;
#[test]
fn bot_directory_lists_active_bots_with_unread_and_attention() {
    let dir = tempdir().unwrap();
    let profiles = BotProfileStore::new(dir.path());
    let convs = ConversationStore::new(dir.path());
    let at = "2026-11-19T01:00:00.000Z";
    let conv = convs
        .create_project_conversation(
            &NewProjectConversation {
                id: None,
                title: "Alpha",
                workspace_id: "ws-alpha",
                workspace_path: Some("/tmp/alpha"),
                role: "project_agent",
                parent_conversation_id: None,
                mode: "project_agent",
                created_at: at,
            },
            None,
            None,
        )
        .unwrap();
    let conv_id = conv["id"].as_str().unwrap();
    profiles
        .create(&CreateBotProfile {
            workspace_id: "ws-alpha",
            display_name: "Alpha",
            managed: false,
            agent_conversation_id: conv_id,
            avatar_salt: "",
        })
        .unwrap();
    convs
        .append_message_idempotent(
            conv_id,
            &json!({
                "id": "reply-1",
                "role": "assistant",
                "kind": "agent_reply",
                "content": "Choose option A or B?",
                "createdAt": "2026-11-19T01:05:00.000Z",
                "question": {"options": ["A", "B"]}
            }),
            "2026-11-19T01:05:00.000Z",
            None,
        )
        .unwrap();

    let (_, _, reply) = import_history(dir.path(), "ws-alpha");
    let directory = BotDirectory::new(dir.path());
    let listed = directory.list(&HashMap::new());
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].state.unread, 1);
    assert_eq!(listed[0].state.needs_you, 1);
    let mut histories = Vec::new();
    let rows = directory.project_rows_with_history(&HashMap::new(), |id, messages| {
        histories.push((id.to_owned(), messages));
    });
    assert_eq!(
        rows[0].item,
        directory.get_bot("ws-alpha", &HashMap::new()).unwrap().item
    );
    assert_eq!(rows[0].attention.len(), 1);
    assert_eq!(histories[0].0, "ws-alpha");
    assert_eq!(histories[0].1[0]["id"], reply);

    directory
        .mark_read("ws-alpha", Some("2026-11-19T01:06:00.000Z"))
        .unwrap();
    let listed2 = directory.list(&HashMap::new());
    assert_eq!(listed2[0].state.unread, 0);
    assert_eq!(listed2[0].state.needs_you, 1);
}

#[test]
fn list_and_get_follow_the_live_thread_engine() {
    let dir = tempdir().unwrap();
    let profiles = BotProfileStore::new(dir.path());
    let convs = ConversationStore::new(dir.path());
    let at = "2026-12-08T00:00:00.000Z";
    let seed = |workspace: &str, root: &str| {
        convs
            .create_project_conversation(
                &NewProjectConversation {
                    id: Some(root),
                    title: workspace,
                    workspace_id: workspace,
                    workspace_path: None,
                    role: "project_agent",
                    parent_conversation_id: None,
                    mode: "project_agent",
                    created_at: at,
                },
                None,
                None,
            )
            .unwrap();
        profiles
            .create(&CreateBotProfile {
                workspace_id: workspace,
                display_name: workspace,
                managed: false,
                agent_conversation_id: root,
                avatar_salt: "",
            })
            .unwrap();
    };
    let open_tail = |workspace: &str, root: &str, id: &str, candidate: &RuntimeBinding| {
        convs
            .create_direct_conversation(
                &NewProjectConversation {
                    id: Some(id),
                    title: id,
                    workspace_id: workspace,
                    workspace_path: None,
                    role: "project_agent",
                    parent_conversation_id: None,
                    mode: "project_agent",
                    created_at: at,
                },
                root,
                candidate,
                None,
            )
            .unwrap();
    };

    seed("ws-engine-codex", "conv-codex-root");
    open_tail(
        "ws-engine-codex",
        "conv-codex-root",
        "conv-codex-tail",
        &RuntimeBinding::default(),
    );
    patch_conversation(dir.path(), "conv-codex-root", |row| {
        row["handoffDestinationId"] = json!("conv-codex-tail");
    });
    patch_conversation(dir.path(), "conv-codex-tail", |row| {
        row["lockedRuntime"] = json!({
            "kind": "codex",
            "instanceId": "codex-default",
            "manifestId": "codex",
            "accountScopeFingerprint": "abc",
            "lockedAt": at
        });
    });
    profiles
        .set_runtime_binding("ws-engine-codex", Some(RuntimeBinding::default()))
        .unwrap();

    seed("ws-engine-peer", "conv-peer-root");
    patch_conversation(dir.path(), "conv-peer-root", |row| {
        row["lockedRuntime"] = json!({
            "kind": "peer",
            "instanceId": "peer-builtin",
            "manifestId": "peer",
            "accountScopeFingerprint": "abc",
            "lockedAt": at
        });
    });
    profiles
        .set_runtime_binding(
            "ws-engine-peer",
            Some(RuntimeBinding {
                kind: RuntimeKind::Codex,
                ..RuntimeBinding::default()
            }),
        )
        .unwrap();

    seed("ws-engine-cursor", "conv-cursor-root");
    let cursor = RuntimeBinding {
        kind: RuntimeKind::Acp,
        instance_id: Some("cursor-default".to_owned()),
        acp_product_id: Some("cursor".to_owned()),
        ..RuntimeBinding::default()
    };
    cursor.validate().unwrap();
    open_tail(
        "ws-engine-cursor",
        "conv-cursor-root",
        "conv-cursor-live",
        &cursor,
    );
    let mut cursor_profile = profiles.read("ws-engine-cursor").unwrap();
    cursor_profile.active_conversation_id = Some("conv-cursor-live".to_owned());
    profiles.save(cursor_profile).unwrap();

    use peer_store::matter::v10::{Fence, FrozenRuntime, MatterKernelV10, Operation};
    let mut k = MatterKernelV10::open_live(dir.path()).unwrap();
    let mut bind = |workspace: &str,
                    kind: RuntimeKind,
                    instance: &str,
                    manifest: &str,
                    binding: RuntimeBinding| {
        let bot = profiles.read(workspace).unwrap().registration_id.unwrap();
        let fence = Fence {
            workspace,
            owner: "test",
            generation: 1,
            now: 100,
        };
        let l = k.initialize_workspace(fence, 10000, &bot).unwrap();
        let h = k.foreground_head(workspace, &bot, &l).unwrap();
        let locked=serde_json::from_value(json!({"kind":kind,"instanceId":instance,"manifestId":manifest,"accountScopeFingerprint":"abc","lockedAt":at})).unwrap();
        k.rotate_foreground(
            Operation { key: "set", fence },
            &bot,
            &l,
            h.revision,
            "binding",
            Some(&FrozenRuntime {
                locked,
                binding,
                pack: None,
            }),
        )
        .unwrap();
        l
    };
    let codex_l = bind(
        "ws-engine-codex",
        RuntimeKind::Codex,
        "codex-default",
        "codex",
        RuntimeBinding {
            kind: RuntimeKind::Codex,
            instance_id: Some("codex-default".into()),
            ..Default::default()
        },
    );
    bind(
        "ws-engine-peer",
        RuntimeKind::Peer,
        "peer-builtin",
        "peer",
        RuntimeBinding::default(),
    );
    bind(
        "ws-engine-cursor",
        RuntimeKind::Acp,
        "cursor-default",
        "cursor",
        cursor,
    );
    let directory = BotDirectory::new(dir.path());
    let sessions = HashMap::new();
    let listed = directory.list(&sessions);
    let item = |id: &str| {
        listed
            .iter()
            .find(|item| item.workspace_id == id)
            .unwrap_or_else(|| panic!("missing {id}"))
    };

    let codex = item("ws-engine-codex");
    assert_eq!(
        codex.profile.active_conversation_id.as_deref(),
        Some(codex_l.as_str())
    );
    assert_eq!(
        codex
            .profile
            .runtime_binding
            .as_ref()
            .map(|binding| binding.kind),
        Some(RuntimeKind::Peer)
    );
    let codex_engine = codex.active_runtime_binding.clone().unwrap();
    assert_eq!(codex_engine.kind, RuntimeKind::Codex);
    assert_eq!(codex_engine.instance_id.as_deref(), Some("codex-default"));
    assert_eq!(
        directory
            .get_bot("ws-engine-codex", &sessions)
            .unwrap()
            .item,
        *codex
    );

    let peer = item("ws-engine-peer");
    assert_eq!(
        peer.profile
            .runtime_binding
            .as_ref()
            .map(|binding| binding.kind),
        Some(RuntimeKind::Codex)
    );
    assert_eq!(
        peer.active_runtime_binding
            .as_ref()
            .map(|binding| binding.kind),
        Some(RuntimeKind::Peer)
    );
    assert_eq!(
        directory.get_bot("ws-engine-peer", &sessions).unwrap().item,
        *peer
    );

    let cursor_item = item("ws-engine-cursor");
    let cursor_engine = cursor_item.active_runtime_binding.clone().unwrap();
    assert_eq!(cursor_engine.kind, RuntimeKind::Acp);
    assert_eq!(cursor_engine.acp_product_id.as_deref(), Some("cursor"));
    assert_eq!(
        directory
            .get_bot("ws-engine-cursor", &sessions)
            .unwrap()
            .item,
        *cursor_item
    );
}

fn patch_conversation(home: &std::path::Path, id: &str, mut patch: impl FnMut(&mut Value)) {
    let path = home.join("conversations/index.jsonl");
    let raw = std::fs::read_to_string(&path).unwrap();
    let mut lines = Vec::new();
    for line in raw.lines().filter(|line| !line.trim().is_empty()) {
        let mut value: Value = serde_json::from_str(line).unwrap();
        if value["id"] == id {
            patch(&mut value);
        }
        lines.push(value.to_string());
    }
    std::fs::write(&path, format!("{}\n", lines.join("\n"))).unwrap();
}

#[test]
fn interaction_page_retains_linked_public_progress_without_tool_diagnostics() {
    let home = tempdir().unwrap();
    let ws = "history";
    let anchor = |id: &str| history_anchor(home.path(), ws, id);
    let at = "2026-11-19T01:00:00.000Z";
    legacy_history(
        home.path(),
        ws,
        &[
            json!({ "id": "input-1", "role": "user", "kind": "user_input", "content": "Check the result", "createdAt": at }),
            json!({ "id": "turn-1", "role": "assistant", "kind": "agent_turn", "turnKind": "user", "content": "", "createdAt": at,
                "publicUpdates": [{ "id": "progress", "text": "Checking the repository" }],
                "meta": { "diagnosticTiming": { "startedAt": "2026-11-19T00:59:58.000Z", "outcome": "error" } },
                "rounds": [{ "text": "internal tool diagnostic" }] }),
            json!({ "id": "failed-1", "role": "assistant", "kind": "system_card", "turnId": "turn-1", "content": "Disconnected", "createdAt": at }),
            json!({ "id": "quiet-1", "role": "assistant", "kind": "agent_reply", "content": "**NO_REPLY**.", "createdAt": at }),
        ],
    );
    let page = BotDirectory::new(home.path())
        .read_interactions(ws, 1, None)
        .unwrap();
    assert_eq!(
        page.next_cursor.as_deref(),
        Some(anchor("failed-1").as_str())
    );
    assert_eq!(page.messages.len(), 2);
    assert_eq!(page.messages[0]["turnKind"], "user");
    assert_eq!(
        page.messages[0]["meta"]["diagnosticTiming"],
        json!({
            "startedAt": "2026-11-19T00:59:58.000Z"
        })
    );
    assert_eq!(
        page.messages[1]["publicUpdates"][0]["text"],
        "Checking the repository"
    );
    assert!(page.messages[1].get("rounds").is_none());
    let older = BotDirectory::new(home.path())
        .read_interactions(ws, 1, page.next_cursor.as_deref())
        .unwrap();
    assert_eq!(older.messages.len(), 1);
    assert_eq!(older.messages[0]["id"], anchor("input-1"));
}

#[test]
fn legacy_windows_keep_large_text_and_inline_images_with_opt_in_fragments() {
    let home = tempdir().unwrap();
    let ws = "history";
    let anchor = |id: &str| history_anchor(home.path(), ws, id);
    let at = "2026-11-19T01:00:00.000Z";
    let body = "界".repeat(20_000);
    let file_text = "attachment ".repeat(32_000);
    let image_url = "data:image/png;base64,QUJD";
    let prior = json!({"id":"prior", "role":"assistant","kind":"agent_reply","content":"older","createdAt":at});
    let large = json!({
        "id":"large","role":"user","kind":"user_input","content":body,"createdAt":at,
        "attachments":[
            {"id":"large-text","kind":"text","text":file_text,"name":"text.txt"},
            {"id":"small-image","kind":"image","dataUrl":image_url,"name":"image.png"},
        ],
    });
    legacy_history(home.path(), ws, &[prior, large]);
    let directory = BotDirectory::new(home.path());
    let legacy = directory.read_interactions(ws, 1, None).unwrap();
    assert_eq!(
        legacy.next_cursor.as_deref(),
        Some(anchor("large").as_str())
    );
    assert_eq!(legacy.messages[0]["content"], body);
    assert_eq!(legacy.messages[0]["attachments"][0]["text"], file_text);
    assert_eq!(legacy.messages[0]["attachments"][1]["dataUrl"], image_url);
    let older = directory
        .read_interactions(ws, 1, legacy.next_cursor.as_deref())
        .unwrap();
    assert_eq!(older.messages[0]["id"], anchor("prior"));

    let page = directory.read_conversation(
        ws,
        &ReadConversationOptions {
            view: Some("interactions".into()),
            limit: Some(1),
            accept_fragments: true,
            ..Default::default()
        },
    );
    assert_eq!(page["ok"], true);
    assert_eq!(page["nextCursor"], anchor("large"));
    assert_eq!(page["messages"][0]["contentFragment"]["field"], "content");
    assert!(page["messages"][0]["attachments"][0]["text"].is_null());
    assert!(page["messages"][0]["attachments"][1]["dataUrl"].is_null());
    assert_eq!(
        page["messages"][0]["attachments"][0]["contentFragment"]["byteLength"],
        file_text.len()
    );

    let image = (0..1000)
        .find_map(|_| {
            match directory.read_interaction_fragment(
                ws,
                &anchor("large"),
                Some("small-image"),
                Some("dataUrl"),
                0,
            ) {
                Ok(fragment) => Some(fragment),
                Err(error) if error.code == "INTERACTION_MODEL_REBUILDING" => {
                    std::thread::sleep(std::time::Duration::from_millis(4));
                    None
                }
                Err(error) => panic!("fragment: {error}"),
            }
        })
        .expect("published model");
    assert_eq!(image["text"], image_url);
    let file = directory
        .read_interaction_fragment(ws, &anchor("large"), Some("large-text"), Some("text"), 0)
        .unwrap();
    assert_eq!(file["text"], &file_text[..32 * 1024]);
    assert_eq!(file["nextByte"], 32 * 1024);
    let again = directory.read_interactions(ws, 1, None).unwrap();
    assert_eq!(again.messages, legacy.messages);
}

#[test]
fn read_interactions_emits_familiarize_offer_until_started_even_without_conv_file() {
    let dir = tempdir().unwrap();
    let profiles = BotProfileStore::new(dir.path());
    profiles
        .create(&CreateBotProfile {
            workspace_id: "ws-fresh",
            display_name: "FreshBot",
            managed: false,
            agent_conversation_id: "conv-missing-on-disk",
            avatar_salt: "",
        })
        .unwrap();

    use peer_store::matter::v10::{Fence, MatterKernelV10};
    let bot = profiles.read("ws-fresh").unwrap().registration_id.unwrap();
    let l = MatterKernelV10::open_live(dir.path())
        .unwrap()
        .initialize_workspace(
            Fence {
                workspace: "ws-fresh",
                owner: "host",
                generation: 1,
                now: 100,
            },
            10000,
            &bot,
        )
        .unwrap();
    let directory = BotDirectory::new(dir.path());
    let first_page = directory.read_interactions("ws-fresh", 50, None).unwrap();
    assert_eq!(
        first_page.familiarize_offer,
        Some(default_familiarize_offer())
    );

    let cursor = append_digest(dir.path(), "ws-fresh", &bot, &l);
    let paged = directory
        .read_interactions("ws-fresh", 50, Some(&cursor))
        .unwrap();
    assert_eq!(paged.familiarize_offer, None);

    let mut prof = profiles.read("ws-fresh").unwrap();
    prof.familiarize = Some(json!({ "kind": "research", "dispatched": true }));
    profiles.save(prof).unwrap();

    let after_started = directory.read_interactions("ws-fresh", 50, None).unwrap();
    assert_eq!(after_started.familiarize_offer, None);
}

#[test]
fn compaction_is_hidden_and_question_lifecycle_handles_card_ids_and_reply_superseding() {
    let now_ms = 1_700_000_000_000i64;
    let messages = vec![
        json!({
            "id": "compact-1",
            "role": "user",
            "content": "Summary",
            "_compaction": {"method": "structured", "summary": "Summary"}
        }),
        json!({
            "id": "turn-1",
            "role": "assistant",
            "kind": "agent_turn",
            "content": "",
            "rounds": []
        }),
        json!({
            "id": "reply-q1",
            "role": "assistant",
            "kind": "agent_reply",
            "content": "Pick A or B?",
            "question": {"options": ["A", "B"]}
        }),
        json!({
            "id": "in-1",
            "role": "user",
            "kind": "user_input",
            "content": "A",
            "answerTo": "card:question:reply:reply-q1"
        }),
        json!({
            "id": "reply-q2",
            "role": "assistant",
            "kind": "agent_reply",
            "content": "Pick C or D?",
            "question": {"options": ["C", "D"]}
        }),
        json!({
            "id": "reply-later",
            "role": "assistant",
            "kind": "agent_reply",
            "content": "Never mind, proceeding."
        }),
        json!({
            "id": "reply-q3",
            "role": "assistant",
            "kind": "agent_reply",
            "content": "Already flagged answered",
            "question": {"options": ["X"], "answered": true}
        }),
        json!({
            "id": "reply-q4",
            "role": "assistant",
            "kind": "agent_reply",
            "content": "Raw target test",
            "question": {"options": ["Y"]}
        }),
        json!({
            "id": "in-2",
            "role": "user",
            "kind": "user_input",
            "content": "Y",
            "answerTo": "reply-q4"
        }),
    ];

    assert!(!is_visible_bot_message(&messages[0]));
    assert!(!is_visible_bot_message(&messages[1]));
    assert!(is_visible_bot_message(&messages[2]));

    let states = project_reply_questions(&messages, now_ms);
    assert_eq!(states["reply-q1"].state, QuestionState::Answered);
    assert_eq!(states["reply-q2"].state, QuestionState::Superseded);
    assert_eq!(states["reply-q3"].state, QuestionState::Answered);
    assert_eq!(states["reply-q4"].state, QuestionState::Answered);
}

#[test]
fn mark_read_bot_is_idempotent_and_tracks_latest_visible_message() {
    let dir = tempdir().unwrap();
    let profiles = BotProfileStore::new(dir.path());
    let convs = ConversationStore::new(dir.path());
    let created_at = "2026-11-19T02:00:00.000Z";
    let conv = convs
        .create_project_conversation(
            &NewProjectConversation {
                id: Some("conv-mark-read"),
                title: "Reader",
                workspace_id: "ws-mr",
                workspace_path: Some("/tmp/mr"),
                role: "project_agent",
                parent_conversation_id: None,
                mode: "project_agent",
                created_at,
            },
            None,
            None,
        )
        .unwrap();
    let conv_id = conv["id"].as_str().unwrap();
    profiles
        .create(&CreateBotProfile {
            workspace_id: "ws-mr",
            display_name: "Reader",
            managed: false,
            agent_conversation_id: conv_id,
            avatar_salt: "",
        })
        .unwrap();
    convs
        .append_classic_message(
            conv_id,
            &json!({
                "id": "msg-1",
                "role": "assistant",
                "kind": "agent_reply",
                "content": "First reply",
                "createdAt": "2026-11-19T02:01:00.000Z"
            }),
        )
        .unwrap();

    let (bot, l, first_id) = import_history(dir.path(), "ws-mr");
    let directory = BotDirectory::new(dir.path());
    let first = directory.mark_read_bot("ws-mr").unwrap();
    assert_eq!(
        first,
        MarkReadResult {
            at: "2026-11-19T02:01:00.000Z".into(),
            message_id: Some(first_id.clone()),
            changed: true,
        }
    );

    let second = directory.mark_read_bot("ws-mr").unwrap();
    assert!(!second.changed);
    assert_eq!(second.at, "2026-11-19T02:01:00.000Z");
    assert_eq!(second.message_id, Some(first_id));

    let second_id = append_digest(dir.path(), "ws-mr", &bot, &l);
    let third = directory.mark_read_bot("ws-mr").unwrap();
    assert!(third.changed);
    assert_eq!(third.at, "2026-11-19T02:02:00.000Z");
    assert_eq!(third.message_id, Some(second_id));

    assert_eq!(
        directory.mark_read_bot("missing").unwrap_err().code,
        "NOT_FOUND"
    );
    profiles.archive("ws-mr").unwrap();
    assert_eq!(
        directory.mark_read_bot("ws-mr").unwrap_err().code,
        "NOT_FOUND"
    );
}

#[test]
fn query_get_and_list_attention_project_cards_session_titles_and_errors() {
    let dir = tempdir().unwrap();
    let profiles = BotProfileStore::new(dir.path());
    let convs = ConversationStore::new(dir.path());
    let reg = ProjectRegistry::new(dir.path());
    let ws_dir = dir.path().join("repo-q");
    fs::create_dir_all(&ws_dir).unwrap();
    let entry = reg.register(ws_dir.to_str().unwrap(), None).unwrap();
    let ws_id = entry.workspace_id.clone();

    let at = "2026-11-22T01:00:00.000Z";
    let conv = convs
        .create_project_conversation(
            &NewProjectConversation {
                id: None,
                title: "QueryBot",
                workspace_id: &ws_id,
                workspace_path: Some(&entry.path),
                role: "project_agent",
                parent_conversation_id: None,
                mode: "project_agent",
                created_at: at,
            },
            None,
            None,
        )
        .unwrap();
    let conv_id = conv["id"].as_str().unwrap().to_owned();
    profiles
        .create(&CreateBotProfile {
            workspace_id: &ws_id,
            display_name: "AlphaBot",
            managed: false,
            agent_conversation_id: &conv_id,
            avatar_salt: "",
        })
        .unwrap();

    let child_conv = convs
        .create_project_conversation(
            &NewProjectConversation {
                id: None,
                title: "ChildTask",
                workspace_id: &ws_id,
                workspace_path: Some(&entry.path),
                role: "work_session",
                parent_conversation_id: Some(&conv_id),
                mode: "goal",
                created_at: at,
            },
            None,
            None,
        )
        .unwrap();
    let child_conv_id = child_conv["id"].as_str().unwrap().to_owned();
    convs
        .append_classic_message(
            &child_conv_id,
            &json!({
                "id": "m-child-q",
                "role": "assistant",
                "segments": [{
                    "tool": "request_user_input",
                    "toolCallId": "q-1",
                    "args": { "question": "Deploy now?", "options": ["Yes", "Hold"] }
                }]
            }),
        )
        .unwrap();

    convs
            .append_classic_message(
                &conv_id,
                &json!({
                    "id": "m-reply-q",
                    "role": "assistant",
                    "kind": "agent_reply",
                    "content": "Choose env",
                    "createdAt": "2026-11-22T01:05:00.000Z",
                    "question": { "prompt": "Env?", "options": ["Prod", "Staging"], "expiresAt": "2099-01-01T00:00:00.000Z" }
                }),
            )
            .unwrap();

    let mut sessions_by_ws = HashMap::new();
    sessions_by_ws.insert(
        ws_id.clone(),
        vec![
            BotListSession {
                matter_owner: None,
                session_id: "sess-wait".into(),
                title: "UniqueMigrations".into(),
                status: "waiting_user".into(),
                updated_at: Some("2026-11-22T01:06:00.000Z".into()),
                started_at: None,
                ended_at: None,
                result_confirmation_required: None,
                completion_review_required: false,
                conversation_id: Some(child_conv_id),
                queue_reason: None,
                follow_up: None,
                phase_label: None,
                anchor_message_id: None,
                plan_id: None,
                run_id: None,
                host_status: None,
                runtime_id: None,
                model_id: None,
                follow_up_epoch: None,
                worker_conversation_id: None,
            },
            BotListSession {
                matter_owner: None,
                session_id: "sess-dep".into(),
                title: "BlockedDeploy".into(),
                status: "waiting_user".into(),
                updated_at: Some("2026-11-22T01:04:00.000Z".into()),
                started_at: None,
                ended_at: None,
                result_confirmation_required: None,
                completion_review_required: false,
                conversation_id: None,
                queue_reason: Some("dependency_failed".into()),
                follow_up: None,
                phase_label: None,
                anchor_message_id: None,
                plan_id: None,
                run_id: None,
                host_status: None,
                runtime_id: None,
                model_id: None,
                follow_up_epoch: None,
                worker_conversation_id: None,
            },
            BotListSession {
                matter_owner: None,
                session_id: "sess-comp".into(),
                title: "ManualReviewTask".into(),
                status: "waiting_user".into(),
                updated_at: Some("2026-11-22T01:03:00.000Z".into()),
                started_at: None,
                ended_at: None,
                result_confirmation_required: None,
                completion_review_required: true,
                conversation_id: None,
                queue_reason: None,
                follow_up: None,
                phase_label: None,
                anchor_message_id: None,
                plan_id: None,
                run_id: None,
                host_status: None,
                runtime_id: None,
                model_id: None,
                follow_up_epoch: None,
                worker_conversation_id: None,
            },
        ],
    );

    let (_, _, reply) = import_history(dir.path(), &ws_id);
    let card_id = format!("card:question:reply:{reply}");
    let directory = BotDirectory::new(dir.path());
    // Session title matching in `query_items`
    let matched = directory.query_items(&sessions_by_ws, Some("uniquemig"), false);
    assert_eq!(matched.len(), 1);
    assert_eq!(matched[0].workspace_id, ws_id);
    assert_eq!(
        matched[0].state.attention_expires_at.as_deref(),
        Some("2099-01-01T00:00:00.000Z")
    );

    let detail = directory.get_bot(&ws_id, &sessions_by_ws).unwrap();
    assert_eq!(detail.path, entry.path);
    assert_eq!(
        directory
            .get_bot("../bad", &sessions_by_ws)
            .unwrap_err()
            .code,
        "INVALID_WORKSPACE"
    );
    assert_eq!(
        directory
            .get_bot("missing-id", &sessions_by_ws)
            .unwrap_err()
            .code,
        "NOT_FOUND"
    );

    let attn = directory
        .list_attention(Some(&ws_id), &sessions_by_ws)
        .unwrap();
    assert_eq!(attn.len(), 4);
    assert!(attn.iter().any(|a| a.id == card_id && a.card.is_some()));
    assert!(
        attn.iter()
            .any(|a| a.id == "card:question:sess-wait:q-1" && a.card.is_some())
    );
    assert!(
        attn.iter()
            .any(|a| a.id == "card:question:sess-dep:dependency" && a.card.is_some())
    );
    assert!(
        attn.iter()
            .any(|a| a.id == "completion:sess-comp" && a.card.is_none())
    );

    // Dismiss reply question via cards.jsonl -> disappears from attention.
    let rt_dir = dir.path().join("project-runtime").join(&ws_id);
    fs::create_dir_all(&rt_dir).unwrap();
    fs::write(
            rt_dir.join("cards.jsonl"),
            "{\"cardId\":\"card:question:reply:m-reply-q\",\"resolvedState\":\"resolved\",\"at\":\"2026-11-22T01:07:00.000Z\"}\n".replace("card:question:reply:m-reply-q",&card_id),
        )
        .unwrap();
    let attn_after = directory
        .list_attention(Some(&ws_id), &sessions_by_ws)
        .unwrap();
    assert_eq!(attn_after.len(), 3);
    assert!(!attn_after.iter().any(|a| a.id == card_id));

    assert_eq!(
        directory
            .list_attention(Some("missing"), &sessions_by_ws)
            .unwrap_err()
            .code,
        "NOT_FOUND"
    );

    profiles.archive(&ws_id).unwrap();
    assert_eq!(
        directory.get_bot(&ws_id, &sessions_by_ws).unwrap_err().code,
        "ARCHIVED"
    );
}

#[test]
fn read_conversation_covers_default_cards_interactions_isolation_and_process_for() {
    let dir = tempdir().unwrap();
    let data_home = dir.path();
    let ws = "ws-read-conv";
    let convs = ConversationStore::new(data_home);
    let at = "2026-11-22T01:00:00.000Z";
    let conv = convs
        .create_project_conversation(
            &NewProjectConversation {
                id: Some("conv-read-parent"),
                title: "Read Conv Bot",
                workspace_id: ws,
                workspace_path: Some("/tmp/read-conv"),
                role: "project_agent",
                parent_conversation_id: None,
                mode: "project_agent",
                created_at: at,
            },
            None,
            None,
        )
        .unwrap();
    let conv_id = conv["id"].as_str().unwrap().to_owned();

    let profiles = BotProfileStore::new(data_home);
    let (mut profile, _) = profiles
        .create(&CreateBotProfile {
            workspace_id: ws,
            display_name: "ReadConvBot",
            managed: false,
            agent_conversation_id: &conv_id,
            avatar_salt: "",
        })
        .unwrap();
    profile.readme_offer = Some(json!({ "offered": true }));
    profiles.save(profile).unwrap();

    convs
        .append_classic_message(
            &conv_id,
            &json!({
                "id": "u-1",
                "role": "user",
                "kind": "user_input",
                "content": "Check status",
                "createdAt": "2026-11-22T01:01:00.000Z",
            }),
        )
        .unwrap();
    convs
        .append_classic_message(
            &conv_id,
            &json!({
                "id": "turn-1",
                "role": "assistant",
                "kind": "agent_turn",
                "content": "",
                "rounds": [{ "idx": 1 }],
                "createdAt": "2026-11-22T01:02:00.000Z",
            }),
        )
        .unwrap();
    convs
        .append_classic_message(
            &conv_id,
            &json!({
                "id": "r-1",
                "role": "assistant",
                "kind": "agent_reply",
                "turnId": "turn-1",
                "content": "Choose env",
                "sources": ["sess-live"],
                "question": { "options": ["Prod", "Dev"], "prompt": "Which?" },
                "cards": [{ "cardId": "card:question:reply:r-1", "resolvedState": "open" }],
                "createdAt": "2026-11-22T01:03:00.000Z",
            }),
        )
        .unwrap();

    let (bot, l, reply) = import_history(data_home, ws);
    let k = peer_store::matter::v10::MatterKernelV10::open_live(data_home).unwrap();
    let page = k.read_conversation_window(ws, &bot, &l, None, 10).unwrap();
    let user = page.messages[0]["id"].as_str().unwrap();
    let turn = page.messages[1]["id"].as_str().unwrap();
    let directory = BotDirectory::new(data_home);

    // Missing/archived workspace check
    assert_eq!(
        directory.read_conversation("missing-ws", &ReadConversationOptions::default()),
        json!({ "ok": false, "code": "NOT_FOUND" })
    );

    // processFor invalid input checks
    assert_eq!(
        directory.read_conversation(
            ws,
            &ReadConversationOptions {
                process_for: Some("   ".to_owned()),
                ..Default::default()
            }
        ),
        json!({ "ok": false, "code": "INVALID_INPUT" })
    );
    assert_eq!(
        directory.read_conversation(
            ws,
            &ReadConversationOptions {
                process_for: Some(reply.clone()),
                presentation_only: true,
                ..Default::default()
            }
        ),
        json!({ "ok": false, "code": "INVALID_INPUT" })
    );

    // Default view (without coordination-v2 dir -> empty coordination snapshot ok)
    let def = directory.read_conversation(ws, &ReadConversationOptions::default());
    assert_eq!(def["ok"], true);
    assert_eq!(def["activeReplyQuestionId"], reply);
    assert!(def["familiarizeOffer"].is_object());
    let msgs = def["messages"].as_array().unwrap();
    // u-1, turn-1 (kept in default view for client disposition), r-1, plus standalone readme_offer card
    assert_eq!(msgs.len(), 4);
    let r1 = msgs.iter().find(|m| m["id"] == reply).unwrap();
    assert_eq!(r1["meta"]["sessionStates"], json!([]));
    assert_eq!(
        r1["cards"][0]["cardId"],
        format!("card:question:reply:{reply}")
    );
    let sys_card = msgs.last().unwrap();
    assert_eq!(sys_card["kind"], "system_card");
    assert_eq!(
        sys_card["cards"][0]["cardId"],
        format!("card:readme_offer:{ws}")
    );

    // view: "cards"
    let cards_res = directory.read_conversation(
        ws,
        &ReadConversationOptions {
            view: Some("cards".to_owned()),
            ..Default::default()
        },
    );
    assert_eq!(cards_res["ok"], true);
    assert_eq!(cards_res["cards"].as_array().unwrap().len(), 2);

    // processFor trace drilldown
    let proc_res = directory.read_conversation(
        ws,
        &ReadConversationOptions {
            process_for: Some(reply.clone()),
            ..Default::default()
        },
    );
    assert_eq!(proc_res["ok"], true);
    assert_eq!(proc_res["processMessageId"], reply);
    let proc_ids: Vec<&str> = proc_res["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    assert_eq!(proc_ids, vec![turn, reply.as_str()]);

    // Simulate missing SQLite coordination read-model pointer while coordination-v2 exists
    fs::create_dir_all(
        data_home
            .join("project-runtime")
            .join(ws)
            .join("coordination-v2"),
    )
    .unwrap();
    let def_err = directory.read_conversation(ws, &ReadConversationOptions::default());
    assert_eq!(
        def_err,
        json!({ "ok": false, "code": "coordination_index_missing" })
    );
    let cards_err = directory.read_conversation(
        ws,
        &ReadConversationOptions {
            view: Some("cards".to_owned()),
            ..Default::default()
        },
    );
    assert_eq!(
        cards_err,
        json!({ "ok": false, "cards": [], "code": "coordination_index_missing" })
    );

    // view: "interactions" MUST stay isolated from coordination SQLite failure!
    let inter_res = directory.read_conversation(
        ws,
        &ReadConversationOptions {
            view: Some("interactions".to_owned()),
            ..Default::default()
        },
    );
    assert_eq!(inter_res["ok"], true);
    assert!(
        inter_res["sourceVersion"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    assert!(inter_res["familiarizeOffer"].is_object());
    let inter_ids: Vec<&str> = inter_res["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    assert_eq!(inter_ids, vec![user, reply.as_str()]);
}

#[test]
fn project_bot_list_message_strips_dsml_and_xml_tool_markup_from_preview() {
    let pure_dsml = json!({
        "id": "r-dsml",
        "role": "assistant",
        "kind": "agent_reply",
        "content": "<｜DSML｜ calls>\n<｜DSML｜ invoke name=\"read_file\">\n<｜DSML｜ parameter name=\"path\" string=\"true\">foo.css</｜DSML｜ parameter>\n</｜DSML｜ invoke>\n</｜DSML｜ calls>",
        "createdAt": "2026-11-22T14:12:00.000Z"
    });
    assert_eq!(project_bot_list_message(&pure_dsml).text, "");

    let mixed = json!({
        "id": "r-mixed",
        "role": "assistant",
        "kind": "agent_reply",
        "content": "已经查完前半段。\n\n<｜DSML｜ calls>\n<｜DSML｜ invoke name=\"read_file\"></｜DSML｜ invoke>\n</｜DSML｜ calls>",
        "createdAt": "2026-11-22T14:12:05.000Z"
    });
    assert_eq!(project_bot_list_message(&mixed).text, "已经查完前半段。");

    let user_msg = json!({
        "id": "u-raw",
        "role": "user",
        "kind": "user_input",
        "content": "为什么会出现 <｜DSML｜ calls> 这种乱码？",
        "createdAt": "2026-11-22T14:12:10.000Z"
    });
    assert!(
        project_bot_list_message(&user_msg)
            .text
            .contains("<｜DSML｜ calls>"),
        "user questions quoting DSML stay visible"
    );
}

#[test]
fn project_bot_list_item_separates_active_history_and_hides_obligation_indexed() {
    let dir = tempdir().unwrap();
    let profiles = BotProfileStore::new(dir.path());
    let (profile, _) = profiles
        .create(&CreateBotProfile {
            workspace_id: "ws-1",
            display_name: "Peer-Agent",
            managed: false,
            agent_conversation_id: "conv-1",
            avatar_salt: "",
        })
        .unwrap();
    let make_sess = |id: &str, status: &str, title: &str, updated: &str, fu: FollowUpProjection| {
        BotListSession {
            matter_owner: None,
            session_id: id.into(),
            title: title.into(),
            status: status.into(),
            updated_at: Some(updated.into()),
            started_at: None,
            ended_at: None,
            result_confirmation_required: None,
            completion_review_required: false,
            conversation_id: None,
            queue_reason: None,
            follow_up: Some(fu),
            phase_label: None,
            anchor_message_id: None,
            plan_id: Some(format!("p-{id}")),
            run_id: None,
            host_status: None,
            runtime_id: None,
            model_id: None,
            follow_up_epoch: None,
            worker_conversation_id: None,
        }
    };
    let sessions = vec![
        make_sess(
            "s-run",
            "running",
            "Running Task",
            "2026-11-23T09:10:00.000Z",
            FollowUpProjection {
                in_current_list: true,
                owner: "bot".into(),
                reason: "live_execution".into(),
            },
        ),
        make_sess(
            "s-obl",
            "running",
            "Hidden Obligation",
            "2026-11-23T09:20:00.000Z",
            FollowUpProjection {
                in_current_list: false,
                owner: "none".into(),
                reason: "obligation_indexed".into(),
            },
        ),
        make_sess(
            "s-vf",
            "result_ready",
            "Verification Failed",
            "2026-11-23T09:05:00.000Z",
            FollowUpProjection {
                in_current_list: true,
                owner: "bot".into(),
                reason: "verification_failed".into(),
            },
        ),
        make_sess(
            "s-wait",
            "waiting_user",
            "Needs Approval",
            "2026-11-23T09:00:00.000Z",
            FollowUpProjection {
                in_current_list: true,
                owner: "user".into(),
                reason: "human_request".into(),
            },
        ),
        make_sess(
            "s-done",
            "accepted",
            "Settled Task",
            "2026-11-23T08:30:00.000Z",
            FollowUpProjection {
                in_current_list: false,
                owner: "none".into(),
                reason: "settled".into(),
            },
        ),
    ];

    let item = project_bot_list_item(profile, None, &sessions, &[], None);
    assert_eq!(item.active_session_total, 3);
    assert_eq!(item.history_session_total, 1);
    let ids: Vec<&str> = item
        .active_sessions
        .iter()
        .map(|s| s.session_id.as_str())
        .collect();
    assert_eq!(ids, vec!["s-wait", "s-vf", "s-run"]);
}

#[test]
fn queued_reply_answer_clears_needs_you_and_attention_before_consume() {
    let dir = tempdir().unwrap();
    let profiles = BotProfileStore::new(dir.path());
    let convs = ConversationStore::new(dir.path());
    let at = "2026-11-27T03:01:34.048Z";
    let conv = convs
        .create_project_conversation(
            &NewProjectConversation {
                id: None,
                title: "peer-dev",
                workspace_id: "ws-queued",
                workspace_path: Some("/tmp/peer-dev"),
                role: "project_agent",
                parent_conversation_id: None,
                mode: "project_agent",
                created_at: at,
            },
            None,
            None,
        )
        .unwrap();
    let conv_id = conv["id"].as_str().unwrap();
    profiles
        .create(&CreateBotProfile {
            workspace_id: "ws-queued",
            display_name: "peer-dev",
            managed: false,
            agent_conversation_id: conv_id,
            avatar_salt: "",
        })
        .unwrap();
    convs
        .append_message_idempotent(
            conv_id,
            &json!({
                "id": "reply-q-open",
                "role": "assistant",
                "kind": "agent_reply",
                "content": "Choose option A or B?",
                "createdAt": at,
                "question": { "options": ["Option A", "Option B"] }
            }),
            at,
            None,
        )
        .unwrap();

    let (bot, l, reply) = import_history(dir.path(), "ws-queued");
    let directory = BotDirectory::new(dir.path());
    assert_eq!(directory.list(&HashMap::new())[0].state.needs_you, 1);
    assert_eq!(
        directory
            .list_attention(Some("ws-queued"), &HashMap::new())
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        directory.question_state("ws-queued", &reply),
        Some(QuestionState::Open)
    );

    use peer_store::matter::v10::{ForegroundSubmission, MatterKernelV10};
    MatterKernelV10::open_live(dir.path())
        .unwrap()
        .admit_foreground(ForegroundSubmission {
            workspace: "ws-queued",
            bot: &bot,
            logical: &l,
            generation: 0,
            input: "in-queued-ans-1",
            text: "Option A",
            question: Some(&reply),
            admission: None,
            now: 1000,
        })
        .unwrap();

    let listed = directory.list(&HashMap::new());
    assert_eq!(listed[0].state.needs_you, 0);
    // Unread/preview still come from committed messages only.
    assert_eq!(listed[0].state.unread, 1);
    assert!(
        directory
            .list_attention(Some("ws-queued"), &HashMap::new())
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        directory.question_state("ws-queued", &reply),
        Some(QuestionState::Answered)
    );
}

#[test]
fn queued_freeform_input_respects_timestamps_and_skips_already_consumed_inputs() {
    let now_ms = parse_iso_ms("2026-11-27T03:10:00.000Z").unwrap();
    let messages = vec![
        json!({
            "id": "reply-q1",
            "role": "assistant",
            "kind": "agent_reply",
            "content": "Earlier question",
            "createdAt": "2026-11-27T03:01:00.000Z",
            "question": { "options": ["A"] }
        }),
        json!({
            "id": "input-already-in-conv",
            "inputId": "already-in-conv",
            "role": "user",
            "kind": "user_input",
            "content": "Already consumed",
            "createdAt": "2026-11-27T03:02:00.000Z"
        }),
        json!({
            "id": "reply-q2",
            "role": "assistant",
            "kind": "agent_reply",
            "content": "Newer question",
            "createdAt": "2026-11-27T03:05:00.000Z",
            "question": { "options": ["B"] }
        }),
    ];

    // 1. An already-consumed input (crash before cursor advance) must NOT supersede reply-q2.
    // 2. An older freeform queued input (03:04) must NOT supersede reply-q2 (03:05).
    let stale_queued = vec![
        QueuedInputMeta {
            input_id: "already-in-conv".into(),
            created_at: "2026-11-27T03:02:00.000Z".into(),
            answer_to: None,
        },
        QueuedInputMeta {
            input_id: "older-freeform".into(),
            created_at: "2026-11-27T03:04:00.000Z".into(),
            answer_to: None,
        },
    ];
    let states_keep = project_reply_questions_with_queued(&messages, &stale_queued, now_ms);
    assert_eq!(states_keep["reply-q1"].state, QuestionState::Superseded);
    assert_eq!(states_keep["reply-q2"].state, QuestionState::Open);

    // 3. A newer freeform queued input (03:06 >= 03:05) supersedes reply-q2 immediately.
    let newer_queued = vec![QueuedInputMeta {
        input_id: "newer-freeform".into(),
        created_at: "2026-11-27T03:06:00.000Z".into(),
        answer_to: None,
    }];
    let states_superseded = project_reply_questions_with_queued(&messages, &newer_queued, now_ms);
    assert_eq!(
        states_superseded["reply-q2"].state,
        QuestionState::Superseded
    );
}

#[test]
fn project_bot_attention_excludes_matter_owned_confirmations_and_completion_reviews() {
    let dir = tempdir().unwrap();
    let profiles = BotProfileStore::new(dir.path());
    let (mut profile, _) = profiles
        .create(&crate::CreateBotProfile {
            workspace_id: "ws-matter-attn",
            display_name: "MatterAttnBot",
            managed: false,
            agent_conversation_id: "p-conv",
            avatar_salt: "",
        })
        .unwrap();
    profile.acceptance_policy = Some("confirm".into());
    let profile = profiles.save(profile).unwrap();

    let owner = |id: &str| {
        Some(peer_protocol::project_matter::MatterOwner {
            matter_id: id.into(),
            matter_number: Some(31),
            follow_up_epoch: 0,
            run_available: true,
        })
    };
    let make_session = |sid: &str,
                        status: &str,
                        matter_owner: Option<peer_protocol::project_matter::MatterOwner>,
                        result_confirmation_required: Option<bool>,
                        completion_review_required: bool| BotListSession {
        session_id: sid.into(),
        matter_owner,
        title: sid.into(),
        status: status.into(),
        updated_at: Some("2026-12-14T00:01:00.000Z".into()),
        started_at: None,
        ended_at: None,
        result_confirmation_required,
        completion_review_required,
        conversation_id: None,
        queue_reason: None,
        follow_up: None,
        phase_label: None,
        anchor_message_id: None,
        plan_id: None,
        run_id: None,
        host_status: None,
        runtime_id: None,
        model_id: None,
        follow_up_epoch: None,
        worker_conversation_id: None,
    };

    let sessions = vec![
        make_session(
            "sess-m-ready-none",
            "result_ready",
            owner("m-1"),
            None,
            false,
        ),
        make_session(
            "sess-m-ready-true",
            "result_ready",
            owner("m-2"),
            Some(true),
            false,
        ),
        make_session("sess-m-dod", "waiting_user", owner("m-3"), None, true),
        make_session("sess-p-ready", "result_ready", None, Some(true), false),
        make_session("sess-p-dod", "waiting_user", None, None, true),
    ];

    let now_ms = parse_iso_ms("2026-12-14T00:05:00.000Z").unwrap();
    let attention = project_bot_attention(&profile, &[], &sessions, &[], now_ms);
    let ids: Vec<&str> = attention.iter().map(|item| item.id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["card:confirm_result:sess-p-ready", "completion:sess-p-dod"]
    );
    assert!(
        attention
            .iter()
            .all(|item| item.kind == AttentionKind::Confirmation)
    );

    let item = project_bot_list_item(profile, None, &sessions, &attention, None);
    assert_eq!(item.state.needs_you, 2);
}
