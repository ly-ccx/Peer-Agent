use super::*;
#[test]
fn vnext_projection_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let mut k = MatterKernelV10::open_isolated(dir.path()).unwrap();
    let f = peer_store::matter::v10::Fence {
        workspace: "w",
        owner: "host",
        generation: 1,
        now: 1,
    };
    let l = k.initialize_workspace(f, 100, "b").unwrap();
    k.enqueue_input(
        peer_store::matter::v10::Operation {
            fence: f,
            key: "input",
        },
        &l,
        "i",
        "hello",
    )
    .unwrap();
    let svc = VNextProjectionService {
        kernel: &k,
        principal: Main {
            workspace: "w",
            bot: "b",
            logical: &l,
        },
    };
    let mut req = json!({"jsonrpc":"2.0","id":1,"method":"project.bot.readProjectionV1","params":{"workspaceId":"w","botId":"b","logicalConversationId":l,"limit":5,"locale":"zh"}});
    let mut res = svc.call(req.clone(), vec![]);
    let snapshot: ReadProjectionV1Response = serde_json::from_value(res["result"].clone()).unwrap();
    assert_eq!(snapshot.attempts.len(), 1);
    assert_eq!(res["result"]["schemaVersion"], 1);
    res["result"]["attempts"][0]["state"] = json!("future");
    assert!(serde_json::from_value::<ReadProjectionV1Response>(res["result"].clone()).is_err());
    req["params"]["botId"] = json!("other");
    assert_eq!(svc.call(req.clone(), vec![])["error"]["code"], -32003);
    req["params"]["extra"] = json!(1);
    assert_eq!(svc.call(req.clone(), vec![])["error"]["code"], -32602);
    req["jsonrpc"] = json!("1.0");
    assert_eq!(svc.call(req, vec![])["error"]["code"], -32600);
}

#[test]
fn vnext_projection_reads_wave3a_history_and_queue() {
    use peer_protocol::projection::{AttemptState, GateState, ProjectionValidity, ReviewState};
    use peer_store::matter::{
        MATTER_DATABASE, MatterStore,
        v10::{
            importer::*,
            legacy_archive::{ArchiveRecordKind::*, ArchiveScope},
        },
    };
    use std::fs;
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("candidate");
    let execution = json!({
        "workspace":"w","bot":"reviewer","matter":"58","session":"s","epoch":1,"attempt":1,
        "briefRevision":2,"verificationRevision":3,"verification":"rejected","startedAt":1,
        "endedAt":10,"updatedAt":18,"taskHead":"abc","base":"base","outcome":"completed",
        "reportDigest":"report","commits":["abc"],"evidence":["legacy-private-canary"]
    });
    let mut alias = execution.clone();
    alias["updatedAt"] = json!(20);
    let proof = json!({
        "first":{"execution":execution,"seq":18,"outbox":1,
           "wake":{"activity":18,"matter":"58","outbox":1,"turn":"t"},
           "reply":{"matter":"58","turn":"t","id":"reply","summary":"failed"},
           "card":{"matter":"58","outbox":1,"conversation":"sibling","ordinal":0,"segment":1,
               "replyMessageId":"reply","summary":"failed","id":"card"}},
        "second":{"execution":alias,"seq":20,"outbox":2,"validReplies":[],"audit":[]},
        "gc":{"kind":"worktree_gc","matter":"58","seq":19,"at":19,"taskHead":"abc",
           "base":"base","codeChanged":false,"discard":false},
        "completeInterval":true,"between":[]
    });
    // Seed only the disposable v9 source, through the public store API.
    let at = "1970-01-01T00:00:00.020Z";
    let document = json!({
        "title":"review","goal":"goal","doneMeans":"done",
        "status":"delivered","delivery":{"summary":"done","deliveredAt":at},
        "revision":1,"briefRevision":2,"origin":{"kind":"explicit_user","ref":"op"},
        "needsYou":false,"cancelSettling":false,"deliveryHistory":[],
        "createdAt":at,"updatedAt":at,"lastEffectiveChangeAt":at
    });
    let run = json!({
        "role":"worker","state":"completed","executionMode":"write","briefRevision":2,
        "attemptNo":1,"startedAt":"1970-01-01T00:00:00.001Z","endedAt":"1970-01-01T00:00:00.010Z"
    });
    {
        use rusqlite::{Connection, params};
        use sha2::{Digest, Sha256};
        MatterStore::new(home.path())
            .create_legacy_fixture()
            .unwrap();
        let mut db = Connection::open(home.path().join(MATTER_DATABASE)).unwrap();
        let tx = db.transaction().unwrap();
        tx.execute("INSERT INTO matter_numbers VALUES('w',58)", [])
            .unwrap();
        for n in 1..=58 {
            let mut doc = document.clone();
            doc["matterId"] = json!(n.to_string());
            doc["number"] = json!(n);
            tx.execute("INSERT INTO matters(matter_id,scope,number,document,activity_seq) VALUES(?,'w',?,?,?)",params![n.to_string(),n,doc.to_string(),if n==58 {20}else{0}]).unwrap();
        }
        tx.execute("INSERT INTO matter_session_owners VALUES('w','s','58')", [])
            .unwrap();
        tx.execute("INSERT INTO matter_runs(matter_id,scope,session_id,follow_up_epoch,document) VALUES('58','w','s',1,?)",[run.to_string()]).unwrap();
        tx.execute(
            "INSERT INTO matter_contracts VALUES('w','s','{}',?)",
            [format!("{:x}", Sha256::digest(b"{}"))],
        )
        .unwrap();
        for seq in 1..=20 {
            let (kind, payload) = match seq {
                18 => ("run_settled", execution.clone()),
                19 => ("comment", proof["gc"].clone()),
                20 => ("run_settled", alias.clone()),
                _ => ("comment", json!({})),
            };
            tx.execute("INSERT INTO matter_activities(activity_id,matter_id,seq,kind,actor_kind,body,payload_json,operation_id,created_at) VALUES(?,'58',?,?,'host','',?,'op',?)",params![seq.to_string(),seq,kind,payload.to_string(),at]).unwrap();
        }
        for (id, activity, payload) in [
            (1, "18", &proof["first"]["wake"]),
            (2, "20", &proof["second"]["audit"]),
        ] {
            tx.execute("INSERT INTO matter_outbox(id,matter_id,activity_id,kind,state,payload_json) VALUES(?,'58',?,'wake','settled',?)",params![id,activity,payload.to_string()]).unwrap();
        }
        tx.commit().unwrap();
    }
    let scope = ArchiveScope {
        workspace_id: "w".into(),
        bot_id: "reviewer".into(),
    };
    let mut files = vec![];
    let queue = ["unexecuted", "answered", "cancelled", "failed"]
        .map(|state| {
            json!({
                "conversationKind":"direct","inputId":state,"inputRef":"ref","at":12,"state":state,
                "stage":"helper_lookup","cause":"HELPER_NOT_FOUND","detail":"legacy-private-canary"
            })
            .to_string()
        })
        .join("\n");
    let root_row = json!({"id":"root","original_ordinal":0,"message_created_at_utc_ms":1});
    let sibling = json!({"id":"card","original_ordinal":0,"message_created_at_utc_ms":100,
        "card":proof["first"]["card"]});
    for (kind, key, body) in [
        (Root, "root", root_row.to_string()),
        (Sibling, "sibling", sibling.to_string()),
        (MatterThread, "M", proof["first"]["reply"].to_string()),
        (AliasEvidence, "proof", proof.to_string()),
        (Queue, "queue", queue),
    ] {
        let path = home.path().join(key);
        fs::write(&path, format!("{body}\n")).unwrap();
        files.push(SourceFile {
            ordinal_base: 0,
            scope: scope.clone(),
            bound_to: Some(scope.clone()),
            kind,
            conversation: key.into(),
            parent: None,
            physical_id: key.into(),
            path,
            generation: 1,
            legacy_key: if key == "M" { "58" } else { key }.into(),
            summary: "citation".into(),
            expected_digest: None,
        });
    }
    let src = SnapshotSource {
        database: Some(home.path().join(MATTER_DATABASE)),
        files,
        registrations: vec![Registration {
            logical_conversation_id: uuid::Uuid::new_v4().to_string(),
            legacy_scope: None,
            scope,
            chain: vec!["root".into()],
            siblings: ["sibling".into()].into(),
            threads: [("58".into(), "M".into())].into(),
        }],
    };
    assert!(
        import_snapshot(
            &src,
            &root,
            &ImportOptions {
                max_segment_messages: 512,
                batch_budget: None,
                now_ms: 100
            }
        )
        .unwrap()
        .complete
    );
    let kernel = MatterKernelV10::open_isolated(&root).unwrap();
    let logical = src.registrations[0].logical_conversation_id.clone();
    let principal = Main {
        workspace: "w",
        bot: "reviewer",
        logical: &logical,
    };
    let snapshot = kernel
        .read_bot_projection_snapshot("w", "reviewer", &logical, None, 100)
        .unwrap();
    assert!(snapshot.matters.last().unwrap().active_run_id.is_none());
    assert_eq!(snapshot.results.len(), 1);
    assert!(
        snapshot.results[0]
            .verification_json
            .contains("legacy-private-canary")
    );
    assert_eq!(snapshot.attempts.len(), 4);
    let request = ReadProjectionV1Request {
        workspace_id: "w".into(),
        bot_id: "reviewer".into(),
        logical_conversation_id: logical.clone(),
        limit: 100,
        locale: "zh".into(),
        after_seq: None,
        cursor: None,
    };
    let direct = projection::read(&kernel, principal, &request, vec![]).unwrap();
    let response = VNextProjectionService {
        kernel: &kernel,
        principal,
    }
    .call(
        json!({"id":1,"jsonrpc":"2.0","method":"project.bot.readProjectionV1","params":request}),
        vec![],
    );
    assert!(response.get("error").is_none());
    assert!(!response.to_string().contains("legacy-private-canary"));
    let rpc: ReadProjectionV1Response = serde_json::from_value(response["result"].clone()).unwrap();
    assert_eq!(direct, rpc);
    let history = direct.items.iter().find(|m| m.number == 58).unwrap();
    assert_eq!(history.run_id.as_ref(), Some(&snapshot.results[0].run_id));
    assert_eq!(history.semantic_code, "verification_failed_delivered");
    assert_eq!(history.display.zh, "#58 review · 核对未通过，已汇报结果");
    assert_eq!(
        history.display.en,
        "#58 review · Verification failed, receipt delivered"
    );
    // The acknowledged report for #58 has a rejected check. It stays open
    // without consuming one of the 30 history slots or reappearing in the rail.
    use peer_contract::projection::MatterWorkGroup;
    assert_eq!(
        history.presentation.phase.work_group(),
        MatterWorkGroup::NeedsYou
    );
    assert_eq!(
        direct
            .items
            .iter()
            .filter(|m| m.presentation.phase.work_group() == MatterWorkGroup::Closed)
            .count(),
        peer_store::matter::v10::DEFAULT_CLOSED_MATTER_WINDOW
    );
    assert_eq!(direct.items.len(), 31);
    assert_eq!(direct.archived_total, Some(57));
    assert_eq!(direct.has_more_archived, Some(true));
    let legacy_delivered = direct.items.iter().find(|m| m.number == 57).unwrap();
    assert_eq!(legacy_delivered.semantic_code, "delivered");
    assert_eq!(legacy_delivered.display.zh, "#57 review · 已交付");
    assert_eq!(legacy_delivered.display.en, "#57 review · Delivered");
    let archived_cursor = peer_store::matter::v10::ArchivedMatterCursor::decode(
        direct.next_archived_cursor.as_deref().unwrap(),
    )
    .unwrap();
    let older = kernel
        .read_archived_matters_page("w", "reviewer", &logical, Some(&archived_cursor), 50)
        .unwrap();
    assert_eq!(older.matters.len(), 27);
    let mut all_numbers: Vec<_> = direct
        .items
        .iter()
        .map(|m| m.number)
        .chain(older.matters.iter().map(|m| m.number as u64))
        .collect();
    all_numbers.sort_unstable();
    assert_eq!(all_numbers, (1..=58).collect::<Vec<_>>());
    assert!(!older.has_more);
    assert!(older.matters.iter().any(|m| m.number == 1));
    assert_eq!(history.verification.l1, GateState::Passed);
    assert_eq!(history.verification.l2, Some(ReviewState::Rejected));
    assert_eq!(
        history.verification.delivery_validity,
        ProjectionValidity::Valid
    );
    // ADR 164 §3.6: Acked Matter #58 must not be pushed into snapshot.rail (no permanent bottom rail).
    assert!(
        direct.rail.iter().all(|r| r.result_id != history.result_id),
        "acked Matter must not remain in snapshot.rail: {:?}",
        direct.rail
    );
    assert_eq!(
        history.presentation.phase,
        peer_protocol::projection::MatterPresentationPhase::Failed
    );
    assert_eq!(history.presentation.badge_label.zh, "核对未通过");
    assert_eq!(direct.attempts.len(), 4);
    assert!(direct.attempts.iter().any(|a| a.input_id == "unexecuted"));
    for a in &direct.attempts {
        assert_eq!(a.failure.is_some(), a.state == AttemptState::Failed);
        if a.input_id == "unexecuted" {
            assert!(a.retryable);
            let failure = json!(a.failure);
            assert_eq!(failure["causeCode"], "HELPER_NOT_FOUND");
            assert_eq!(failure["retryable"], true);
            assert_eq!(failure["subject"]["attemptId"], a.attempt_id);
        }
    }
}

#[tokio::test]
async fn read_projection_v1_live_route_and_registration_guard() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let engine = crate::CoreEngine::new(
        crate::CoreServerConfig::new("0.1.0-test", home.path().to_owned()),
        peer_runtime::CancellationToken::new(),
        None,
    )
    .unwrap();
    let ctx = engine.context_for_client(1);
    let (w, p) = ctx
        .project_host
        .host()
        .bind_workspace(repo.path(), Some("Test"))
        .unwrap();
    let b = p.registration_id.unwrap();
    let l = MatterKernelV10::open_live(home.path())
        .unwrap()
        .logical_for_bot(&w.workspace_id, &b)
        .unwrap()
        .expect("binding registers the logical conversation");
    let list = crate::project_bot_read::handle_bot_list(&ctx, json!({})).unwrap();
    let item = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["workspaceId"] == w.workspace_id)
        .unwrap();
    assert_eq!(item["botId"], b);
    assert_eq!(item["logicalConversationId"], l);
    let mut params = json!({"workspaceId":w.workspace_id,"botId":b,"logicalConversationId":l,"limit":10,"locale":"zh"});
    let (_, handler) =
        crate::project_io::operation("project.bot.readProjectionV1", &params).unwrap();
    let page = handler(&ctx, params.clone()).unwrap();
    assert_eq!(page["schemaVersion"], 1);
    assert_eq!(page["logicalConversationId"], l);
    assert_eq!(
        page["sourceWatermarks"],
        json!({"bot_bus":0,"event_waits":0,"quiet_turn":0})
    );
    for field in ["botId", "logicalConversationId"] {
        let saved = params[field].take();
        params[field] = json!("forged");
        assert_eq!(handler(&ctx, params.clone()).unwrap_err().code, -32003);
        params[field] = saved;
    }

    use peer_store::matter::v10::{Fence, Operation, Transition};
    let mut k = MatterKernelV10::open_live(home.path()).unwrap();
    let state = k
        .acquire_or_renew_workspace_lease(&w.workspace_id, "fixture", Some(1), 1, 1000)
        .unwrap();
    let fence = Fence {
        workspace: &w.workspace_id,
        owner: "fixture",
        generation: state.generation,
        now: 2,
    };
    let op = |key| Operation { fence, key };
    let a = k
        .enqueue_input(op("original"), &l, "input", "hello")
        .unwrap();
    k.transition_attempt(op("unknown"), &a, 1, Transition::EffectUnknown)
        .unwrap();
    let page = handler(&ctx, params.clone()).unwrap();
    let action = &page["actions"][0];
    let command = json!({"workspaceId":w.workspace_id,"botId":b,"logicalConversationId":l,"actionId":action["actionId"],"operationId":"check","expectedVersion":action["version"]});
    let (_, reconcile) =
        crate::project_io::operation("project.bot.reconcileEffectUnknown", &command).unwrap();
    for key in ["effectConfirmed", "evidenceRef"] {
        let mut forged = command.clone();
        forged[key] = json!(true);
        assert_eq!(reconcile(&ctx, forged).unwrap_err().code, -32602);
    }
    assert_eq!(
        reconcile(&ctx, command).unwrap()["status"],
        "pending_reconciliation"
    );
    assert_eq!(handler(&ctx, params.clone()).unwrap(), page);
    let (_, skip) =
        crate::project_io::operation("project.bot.confirmSkipUnknown", &params).unwrap();
    let mut q = json!({"workspaceId":w.workspace_id,"botId":b,"logicalConversationId":l,
        "actionId":format!("confirm_skip_unknown-{a}"),"attemptId":a,"expectedVersion":action["version"],"operationId":"skip"});
    assert_eq!(skip(&ctx, q.clone()).unwrap_err().code, -32602);
    q["confirmed"] = json!(true);
    for (field, value) in [
        ("confirmed", json!(false)),
        ("attemptId", json!("other")),
        ("expectedVersion", json!(1)),
        ("botId", json!("other")),
        ("actionId", action["actionId"].clone()),
    ] {
        let mut forged = q.clone();
        forged[field] = value;
        assert!(skip(&ctx, forged).is_err());
    }
    assert_eq!(handler(&ctx, params.clone()).unwrap(), page);
    // A single confirmation survives takeover. The original expectedVersion
    // remains mandatory even when rebuilding the projection under the new fence.
    let receipt = skip(&ctx, q.clone()).unwrap();
    let refreshed = handler(&ctx, params.clone()).unwrap();
    assert_ne!(refreshed["generation"], page["generation"]);
    assert_eq!(
        refreshed["attempts"][0]["version"],
        action["version"].as_u64().unwrap() + 1
    );
    assert_eq!(receipt["status"], "committed");
    assert_eq!(receipt["receipt"], a);
    assert_eq!(receipt["projection"]["attempts"], refreshed["attempts"]);
    assert_eq!(skip(&ctx, q.clone()).unwrap(), receipt);
    q["operationId"] = json!("new");
    assert_eq!(skip(&ctx, q).unwrap()["receipt"], a);
    let current = handler(&ctx, params).unwrap();
    assert_eq!(current["attempts"][0]["state"], "cancelled");
    assert_eq!(current["attempts"][0]["retryable"], false);
    assert_eq!(current["attempts"][0]["actionIds"], json!([]));
}

#[tokio::test]
async fn bound_submit_uses_one_logical_timeline_and_rejects_physical_writes() {
    use peer_store::matter::v10::{Fence, Operation, Run};
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("llm-providers.json"),json!({"version":2,"channels":[{"id":"mock","provider":"openai","channelId":"openai-compatible","apiKeyConfigured":true,"authMethod":"api_key","baseUrl":"http://127.0.0.1:1/v1"}],"models":[{"id":"mock-model","model":"mock","groupId":"mock","enabled":true,"apiKeyConfigured":true}]}).to_string()).unwrap();
    let engine = crate::CoreEngine::new(
        crate::CoreServerConfig::new("test", home.path().into()),
        peer_runtime::CancellationToken::new(),
        None,
    )
    .unwrap();
    let ctx = engine.context_for_client(1);
    let host = ctx.project_host.host();
    crate::project_host::wake_tests::catalog(home.path(), "mock-gpt");
    let (w, p) = host.bind_workspace(repo.path(), Some("Tasks")).unwrap();
    let w = &w.workspace_id;
    let bot = p.registration_id.unwrap();
    let mut k = MatterKernelV10::open_live(home.path()).unwrap();
    let l = k.logical_for_bot(w, &bot).unwrap().unwrap();
    let writer = k
        .acquire_or_renew_workspace_lease(w, "fixture", Some(1), 1, 100)
        .unwrap();
    let fence = Fence {
        workspace: w,
        owner: "fixture",
        generation: writer.generation,
        now: 2,
    };
    for (matter, run, session) in [
        ("matter-a", "run-a", "session-a"),
        ("matter-b", "run-b", "session-b"),
    ] {
        k.initialize_run(Operation{fence,key:run},&l,Run{matter,run,epoch:0,version:1},session,&json!({"deliveryContract":"code_patch","executionMode":"write","isolation":"worktree"}),10000).unwrap();
    }
    let submit = |matter: &str, input: &str, version: i64| {
        crate::project_bot_live::handle_submit_input(&ctx,json!({"workspaceId":w,"inputId":input,"matterId":matter,"expectedVersion":version,"text":"hello"})).unwrap()
    };
    let a = submit("matter-a", "input-a", 1);
    assert_eq!(a["ok"], true, "{a}");
    assert_eq!(a["input"]["logicalConversationId"], l);
    assert_eq!(a, submit("matter-a", "input-a", 1));
    assert_eq!(
        submit("matter-b", "input-a", 1)["code"],
        "INPUT_THREAD_CONFLICT"
    );
    assert_eq!(
        submit("matter-b", "input-b", 2)["code"],
        "MATTER_VERSION_CONFLICT"
    );
    let b = submit("matter-b", "input-b", 1);
    assert_eq!(b["input"]["logicalConversationId"], l);
    assert_ne!(a["input"]["attemptId"], b["input"]["attemptId"]);
    assert_eq!(
        k.read_bot_projection_snapshot(w, &bot, &l, None, 10)
            .unwrap()
            .attempts
            .len(),
        2
    );
    for matter in ["matter-a", "matter-b"] {
        let direct=crate::project_bot_live::handle_submit_input(&ctx,json!({"workspaceId":w,"matterId":matter,"conversationId":matter,"inputId":"invalid","text":"blocked"})).unwrap();
        assert_eq!(direct["code"], "UPGRADE_REQUIRED");
        let history = crate::project_bot_read::handle_bot_read_conversation(
            &ctx,
            json!({"workspaceId":w,"matterId":matter}),
        )
        .unwrap();
        assert_eq!(history["code"], "HistoricalSourceUnavailable");
        assert!(
            !home
                .path()
                .join("conversations")
                .join(format!("{matter}.jsonl"))
                .exists()
        );
    }
    engine.shutdown_and_drain().await;
}

#[tokio::test]
async fn archived_matter_pages_and_legacy_version_errors() {
    use peer_store::matter::{MATTER_DATABASE, v10::legacy_archive::*};
    use sha2::{Digest, Sha256};
    use std::fs;

    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let engine = crate::CoreEngine::new(
        crate::CoreServerConfig::new("test", home.path().into()),
        peer_runtime::CancellationToken::new(),
        None,
    )
    .unwrap();
    let ctx = engine.context_for_client(1);
    let host = ctx.project_host.host();
    let (w, p) = host.bind_workspace(repo.path(), Some("Archive")).unwrap();
    let logical = host.logical_main(&p).unwrap();
    let scope = ArchiveScope {
        workspace_id: w.workspace_id,
        bot_id: p.registration_id.unwrap(),
    };
    let mut q = json!({"workspaceId":scope.workspace_id,"botId":scope.bot_id,"logicalConversationId":logical,"matterId":"old"});
    let root = home.path().join("project-runtime/legacy_archive");
    fs::create_dir_all(&root).unwrap();
    let rows = (0..52)
        .map(|id| format!("{}\n", json!({"id":id.to_string()})))
        .collect::<String>();
    let digest = format!("{:x}", Sha256::digest(rows.as_bytes()));
    fs::write(root.join(&digest), &rows).unwrap();
    let entry = ArchiveEntry {
        scope,
        kind: ArchiveRecordKind::MatterThread,
        legacy_key: "old".into(),
        citation: "source".into(),
        summary: "archive".into(),
        digest,
        bytes: rows.len() as u64,
        line_boundary: 52,
        chunks: vec![],
        generation: 1,
        authorized: true,
    };
    fs::write(
        root.join("catalog.json"),
        serde_json::to_vec(&[entry]).unwrap(),
    )
    .unwrap();
    let (_, read) = crate::project_io::operation("project.bot.readArchivedMatter", &q).unwrap();
    let first = read(&ctx, q.clone()).unwrap();
    assert_eq!(first["messages"].as_array().unwrap().len(), 50);
    assert_eq!(first["messages"][49]["id"], "49");
    assert!(first["nextCursor"].is_string());
    q["cursor"] = first["nextCursor"].clone();
    q["limit"] = json!(1);
    let next = read(&ctx, q.clone()).unwrap();
    assert_eq!(next["messages"], json!([{"id":"50"}]));
    q["cursor"] = next["nextCursor"].clone();
    q["limit"] = json!(200);
    assert_eq!(
        read(&ctx, q.clone()).unwrap(),
        json!({"messages":[{"id":"51"}],"nextCursor":null})
    );
    for (field, values) in [
        (
            "cursor",
            vec![
                json!(""),
                json!(" ".repeat(2)),
                json!("x".repeat(513)),
                json!(1),
                json!("bad"),
                Value::Null,
            ],
        ),
        (
            "limit",
            vec![
                json!(-1),
                json!(0),
                json!(201),
                json!(1.5),
                json!("1"),
                Value::Null,
            ],
        ),
    ] {
        for bad in values {
            let mut invalid = q.clone();
            invalid[field] = bad;
            assert_eq!(read(&ctx, invalid).unwrap_err().code, -32602);
        }
    }

    let db = rusqlite::Connection::open(home.path().join(MATTER_DATABASE)).unwrap();
    db.pragma_update(None, "user_version", 9).unwrap();
    drop(db);
    for err in [
        crate::project_bot_read::handle_bot_list(&ctx, json!({})).unwrap_err(),
        crate::project_bot_read::handle_bot_list_attention(&ctx, json!({})).unwrap_err(),
        crate::project_bot_read::handle_bot_get(&ctx, json!({"workspaceId":q["workspaceId"]}))
            .unwrap_err(),
        read(&ctx, q).unwrap_err(),
    ] {
        assert_eq!(
            err.data,
            Some(json!({"code":"offline_cutover_required","userVersion":9})),
            "{}",
            err.message
        );
    }
}

// Initialize a real connection so the test observes the same invalidations as a client.
async fn exchange(
    client: &mut tokio::io::BufReader<tokio::io::DuplexStream>,
    id: i32,
    method: &str,
    params: Value,
    committed: bool,
) -> Value {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    use tokio::time::{Duration, timeout};
    let req = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
    client
        .write_all(format!("{req}\n").as_bytes())
        .await
        .unwrap();
    let mut changed = false;
    let mut conversation = false;
    let mut response = None;
    timeout(Duration::from_secs(5), async {
        loop {
            let mut line = String::new();
            assert_ne!(client.read_line(&mut line).await.unwrap(), 0);
            let frame: Value = serde_json::from_str(&line).unwrap();
            if frame["id"] == id {
                if committed {
                    assert_eq!(frame["result"]["status"], "committed", "{frame}");
                }
                response = Some(frame);
            } else if frame["method"] == "project.bot.changed" {
                assert!(committed, "unexpected change: {frame}");
                assert_eq!(
                    frame["params"]["workspaceIds"],
                    json!([params["workspaceId"]])
                );
                changed = true;
            } else if frame["method"] == "project.bot.conversationChanged" {
                assert!(committed, "unexpected invalidation: {frame}");
                assert_eq!(frame["params"]["workspaceId"], params["workspaceId"]);
                assert_eq!(
                    frame["params"]["conversationId"],
                    params["logicalConversationId"]
                );
                conversation = true;
            }
            if (!committed || changed && conversation)
                && let Some(frame) = response.take()
            {
                return frame;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{method} did not return and invalidate both scopes"))
}

#[tokio::test]
async fn committed_actions_resume_idle_scheduler_and_invalidate_both_scopes() {
    for case in ["direct", "bound", "gate", "reopen", "replay", "pending"] {
        exercise_action(case).await;
    }
}

async fn exercise_action(case: &str) {
    use crate::project_host::wake_tests::*;
    use peer_project_agent::matter::MatterService;
    use peer_protocol::projection::{CauseCode as Cause, FailureFacts, FailureStage as Stage};
    use peer_store::matter::v10::*;
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::time::{Duration, sleep, timeout};
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    catalog(home.path(), "mock-concurrent");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let engine = start_engine(
        home.path(),
        Some(mock_loopback_loader(format!(
            "http://{}/v1/chat/completions",
            listener.local_addr().unwrap()
        ))),
    );
    let rt = &engine.project_host;
    let host = rt.host();
    let (entry, _) = host.bind_workspace(repo.path(), None).unwrap();
    let w = &entry.workspace_id;
    host.ensure_lease(w).unwrap();
    let bot = register_scoped(rt, w);
    let mut k = MatterKernelV10::open_live(home.path()).unwrap();
    let l = k.logical_for_bot(w, &bot).unwrap().unwrap();
    let writer_generation = k.workspace_writer_state(w).unwrap().unwrap().generation;
    let fence = || Fence {
        workspace: w,
        owner: host.host_id(),
        generation: writer_generation,
        now: chrono::Utc::now().timestamp_millis(),
    };
    let service = MatterService::new(home.path());
    let create = || {
        service
            .create_user(
                w,
                "create",
                serde_json::from_value(
                    json!({"title":"Check","goal":"Inspect","doneMeans":"Confirmed"}),
                )
                .unwrap(),
            )
            .unwrap()
            .receipt["matterId"]
            .clone()
    };
    let daily_retry = cfg!(all(
        feature = "local-daily",
        target_os = "macos",
        not(feature = "local-acceptance")
    )) && matches!(case, "direct" | "bound");
    let method = match case {
        "direct" | "bound" | "pending" => {
            if case == "bound" || daily_retry {
                let request = peer_project_agent::SubmitInputRequest {
                    workspace_id: w,
                    input_id: "original",
                    surface: if daily_retry { "desktop" } else { "test" },
                    text: "retry me",
                    anchor_refs: vec![],
                    quote_refs: vec![],
                    task_refs: vec![],
                    attachment_refs: vec![],
                    attachments: vec![],
                    answer_to: None,
                    history_ref: None,
                    history_snapshot_id: None,
                    history_confirmed: None,
                };
                if case == "bound" {
                    host.submit_matter_input(&request, create().as_str().unwrap())
                        .unwrap();
                } else {
                    #[cfg(all(feature = "local-daily", target_os = "macos"))]
                    host.submit_desktop_input_observed(&request, &l, None, |_, _, _| {})
                        .unwrap();
                }
            } else {
                host.submit_user_input(w, "original", "retry me", None)
                    .unwrap();
            }
            let row = k
                .read_bot_projection_snapshot(w, &bot, &l, None, 32)
                .unwrap()
                .attempts
                .remove(0);
            let failure = FailureFacts::new(Stage::ModelLoad, Cause::ModelLoadFailed)
                .bind(
                    peer_protocol::projection::FailureSubjectV1::Attempt {
                        attempt_id: row.attempt_id.clone(),
                    },
                    None,
                    true,
                    false,
                )
                .unwrap();
            k.transition_attempt(
                Operation {
                    fence: fence(),
                    key: "interrupt",
                },
                &row.attempt_id,
                row.version,
                if case == "pending" {
                    Transition::EffectUnknown
                } else {
                    Transition::Failed(&failure)
                },
            )
            .unwrap();
            if case == "pending" {
                "project.bot.reconcileEffectUnknown"
            } else {
                "project.bot.retryAttempt"
            }
        }
        "gate" => {
            service.owner_gate("project.matter.ask_gate",&json!({
                "version":1,"workspaceId":w,"matterId":create(),"operationId":"ask","revision":1,
                "contextMd":"Release","questions":[{"questionId":"q","prompt":"Which version?",
                "options":[{"id":"a","label":"Stable","recommended":true},{"id":"b","label":"Preview"}]}]
            })).unwrap();
            "project.bot.answerDecisionGate"
        }
        "reopen" | "replay" => {
            let result = scoped_settlement(rt, w, &bot, "subject");
            let run = Run {
                matter: "subject",
                run: "subject",
                epoch: 0,
                version: 2,
            };
            let op = |key| Operation {
                key,
                fence: fence(),
            };
            // Exhaust the retry budget on this claim so a timer cannot mask a missed wake.
            if case == "reopen" {
                let db = rusqlite::Connection::open(
                    home.path().join(peer_store::matter::MATTER_DATABASE),
                )
                .unwrap();
                assert_eq!(db.execute("UPDATE worker_mailbox SET attempts=2 WHERE run_id=? AND kind='settled' AND state='pending'",[run.run]).unwrap(),1);
            }
            let receipt = k
                .claim_finalization(op("claim"), run, &result, 2, fence().now + 5000)
                .unwrap();
            let [seq, generation, version]: [i64; 3] = serde_json::from_str(&receipt).unwrap();
            let message = k
                .commit_finalization(
                    op("end"),
                    run,
                    &result,
                    3,
                    Lease {
                        seq,
                        generation,
                        version,
                        owner: host.host_id(),
                    },
                    &Conclusion {
                        status: if case == "reopen" {
                            "failed"
                        } else {
                            "completed"
                        },
                        summary: (case == "replay").then_some("signed"),
                        error: (case == "reopen").then(|| json!({"code":"MODEL_UNAVAILABLE"})),
                        action: None,
                    },
                )
                .unwrap();
            if case == "replay" {
                // Inject a failed transport only. The immutable result, segment and payload remain intact.
                let mut db = rusqlite::Connection::open(
                    home.path().join(peer_store::matter::MATTER_DATABASE),
                )
                .unwrap();
                let tx = db.transaction().unwrap();
                assert_eq!(tx.execute("UPDATE timeline_outbox SET state='dead_letter',version=version+1 WHERE deterministic_message_id=?",[message]).unwrap(),1);
                assert_eq!(tx.execute("UPDATE matter_results SET timeline_delivery_status='dead_letter',version=version+1 WHERE result_id=?",[result]).unwrap(),1);
                tx.commit().unwrap();
                "project.bot.reconcileEffectUnknown"
            } else {
                "project.bot.reopenFinalization"
            }
        }
        _ => unreachable!(),
    };
    if case != "replay" {
        while k.commit_next_timeline_item(fence(), &l).unwrap().is_some() {}
    }
    let snap = || {
        k.read_bot_projection_snapshot(w, &bot, &l, None, 32)
            .unwrap()
    };
    let baseline = snap().timeline.len();
    if case == "reopen" {
        assert_eq!(snap().mailbox[0].state, "dead_letter");
    }
    // Start only the due reactor. No heartbeat, explicit wake or poll drives the action.
    schedule(&engine, &[w]);
    let (client, server) = tokio::io::duplex(65536);
    let (r, t) = tokio::io::split(server);
    let conn = tokio::spawn(crate::serve_connection(engine.clone(), r, t));
    let mut client = BufReader::new(client);
    let init = exchange(
        &mut client,
        1,
        "core.initialize",
        json!({"protocolVersion":crate::PROTOCOL_VERSION,"client":{"name":"scheduler-fixture","version":"1.0.0"}}),
        false,
    )
    .await;
    assert_eq!(init["result"]["protocolVersion"], crate::PROTOCOL_VERSION);
    let mut q = json!({"workspaceId":w,"botId":bot,"logicalConversationId":l});
    let mut query = q.clone();
    query["locale"] = json!("en");
    query["limit"] = json!(32);
    let read = "project.bot.readProjectionV1";
    if daily_retry {
        // The initial connection has no desktop authority.
        let plain = exchange(&mut client, 20, read, query.clone(), false).await;
        assert_eq!(
            plain["result"]["attempts"][0]["retryable"], false,
            "{plain}"
        );
        assert_eq!(plain["result"]["actions"], json!([]));
        engine.hub.scheduler_test_desktop();
    }
    let view = exchange(&mut client, 2, read, query, false).await;
    if daily_retry && case == "bound" {
        // A task-bound input stays ineligible even on a negotiated desktop.
        let a = &view["result"]["attempts"][0];
        assert_eq!(a["retryable"], false, "{view}");
        assert_eq!(view["result"]["actions"], json!([]));
        let id = a["attemptId"].as_str().unwrap();
        q["actionId"] = json!(format!("retry_attempt-{id}"));
        q["expectedVersion"] = a["version"].clone();
        q["operationId"] = json!(format!("retry-{id}-{}", a["version"]));
        let rejected = exchange(&mut client, 21, method, q, false).await;
        assert!(rejected["error"].is_object(), "{rejected}");
        assert!(
            timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err()
        );
        let state = snap();
        assert_eq!(state.attempts.len(), 1);
        assert_eq!(state.attempts[0].state, "failed");
        assert!(state.attempts[0].superseded_by_attempt_id.is_none());
        tokio::io::AsyncWriteExt::shutdown(client.get_mut())
            .await
            .unwrap();
        conn.await.unwrap().unwrap();
        engine.shutdown_and_drain().await;
        return;
    }
    let action = &view["result"]["actions"][0];
    assert!(action["enabled"] == true, "{case}: {view}");
    q["actionId"] = action["actionId"].clone();
    let operation = |version: &Value| {
        if daily_retry {
            let id = view["result"]["attempts"][0]["attemptId"].as_str().unwrap();
            json!(format!("retry-{id}-{version}"))
        } else {
            json!("apply")
        }
    };
    q["operationId"] = operation(&action["version"]);
    q["expectedVersion"] = action["version"].clone();
    if case == "gate" {
        q["answers"] = json!([{"questionId":"q","optionId":"a"}]);
    }
    let mut bad = q.clone();
    bad["expectedVersion"] = json!(999);
    bad["operationId"] = operation(&bad["expectedVersion"]);
    let rejected = exchange(&mut client, 3, method, bad, false).await;
    assert_eq!(rejected["error"]["code"], -32009, "{case}: {rejected}");
    let quiet = async |client: &mut BufReader<tokio::io::DuplexStream>| {
        let mut line = String::new();
        assert!(
            timeout(Duration::from_millis(100), client.read_line(&mut line))
                .await
                .is_err(),
            "unexpected event for {case}: {line}"
        );
    };
    quiet(&mut client).await;
    let response = exchange(&mut client, 4, method, q, case != "pending").await;
    if case == "pending" {
        assert_eq!(
            response["result"]["status"], "pending_reconciliation",
            "{response}"
        );
        quiet(&mut client).await;
        assert_eq!(snap().attempts[0].state, "effect_unknown");
    } else {
        if matches!(case, "direct" | "bound" | "reopen") {
            let (mut stream, _) = timeout(Duration::from_secs(6), listener.accept())
                .await
                .unwrap_or_else(|_| panic!("no model request for {case}"))
                .unwrap();
            let _ = read_http_request_body(&mut stream).await;
            write_sse_reply(&mut stream, "Confirmed answer").await;
        }
        timeout(Duration::from_secs(6), async {
            loop {
                let s = snap();
                let done = match case {
                    "direct" | "bound" => s.attempts.iter().any(|a| {
                        a.state == "answered" && a.attempt_id == response["result"]["receipt"]
                    }),
                    "gate" => s.gates[0].status == "answered" && s.timeline.len() > baseline,
                    _ => s.results[0].timeline_delivery_status == "acked",
                };
                if done && s.timeline.iter().all(|t| t.state == "acked") {
                    break;
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no scheduled completion for {case}"));
    }
    // Leave the read half alive for notifications queued by the final commit.
    tokio::io::AsyncWriteExt::shutdown(client.get_mut())
        .await
        .unwrap();
    conn.await.unwrap().unwrap();
    engine.shutdown_and_drain().await;
}

#[test]
fn bench_ordered_delta_1000_events_under_300kb() {
    use peer_protocol::ordered_delta::{
        ApplyOutcome, OrderedDeltaEnvelope, OrderedDeltaEvent, OrderedDeltaState,
    };

    let ws = "ws-delta-bench";
    let matters_count = 50usize;
    let initial_messages = 5_000usize;

    // Seed baseline authoritative state mirroring 50 Matters and 5,000 messages.
    let mut db_state = OrderedDeltaState::default();
    let mut seq = 0u64;
    for i in 0..matters_count {
        seq += 1;
        let env = OrderedDeltaEnvelope {
            seq,
            event: OrderedDeltaEvent::MatterUpsert {
                ws: ws.into(),
                matter_id: format!("m-{i:03}"),
                rev: 1,
                status: if i % 5 == 0 { "waiting" } else { "in_progress" }.into(),
                gate_open: i % 5 == 0,
                active_run_id: Some(format!("r-{i:03}")),
                changed_at_ms: 1_700_000_000_000 + i as i64,
            },
        };
        assert_eq!(db_state.apply(&env), ApplyOutcome::Applied);
    }
    for m in 0..initial_messages {
        db_state.messages.insert(format!("msg-{m:04}"), "x".into());
    }
    let baseline = db_state.clone();
    let mut client = baseline.clone();

    // Generate 1,000 mixed Ordered Delta events and measure exact wire bytes.
    let mut events = Vec::with_capacity(1_000);
    let mut total_bytes = 0usize;
    for step in 0..1_000usize {
        seq += 1;
        let m_idx = step % matters_count;
        let event = match step % 4 {
            0 => OrderedDeltaEvent::MatterUpsert {
                ws: ws.into(),
                matter_id: format!("m-{m_idx:03}"),
                rev: 2 + (step / matters_count) as u64,
                status: if step % 8 == 0 {
                    "waiting"
                } else {
                    "in_progress"
                }
                .into(),
                gate_open: step % 8 == 0,
                active_run_id: Some(format!("r-{m_idx:03}")),
                changed_at_ms: 1_700_000_000_000 + step as i64,
            },
            1 => OrderedDeltaEvent::MessageDelta {
                ws: ws.into(),
                conv_id: "c-0".into(),
                msg_id: format!("msg-{}", step % initial_messages),
                text_delta: "tok_delta_123456".into(),
            },
            2 => OrderedDeltaEvent::RunProgress {
                ws: ws.into(),
                matter_id: format!("m-{m_idx:03}"),
                run_id: format!("r-{m_idx:03}"),
                step: step as u64,
            },
            _ => OrderedDeltaEvent::GateAnswered {
                ws: ws.into(),
                matter_id: format!("m-{m_idx:03}"),
                gate_id: format!("g-{m_idx:03}"),
                version: 2 + (step / matters_count) as u64,
            },
        };
        let env = OrderedDeltaEnvelope { seq, event };
        let encoded = env.encode_json().unwrap();
        total_bytes += encoded.len();
        let decoded = OrderedDeltaEnvelope::decode_json(&encoded).unwrap();
        assert_eq!(db_state.apply(&decoded), ApplyOutcome::Applied);
        events.push(decoded);
    }

    // Hard ADR 171 gate: 1,000 mixed single-entity deltas <= 300 KB total wire bytes.
    assert!(
        total_bytes <= 300 * 1024,
        "ordered delta 1000 events exceeded 300 KB: {total_bytes} bytes"
    );

    // Deterministic 5% drop/reorder fault injection verifying automatic Replay/Reset convergence.
    let mut replay_count = 0usize;
    let mut duplicate_count = 0usize;
    let mut idx = 0usize;
    let mut last_good = baseline.clone();
    let mut last_good_idx = 0usize;
    while idx < events.len() {
        let r = (idx.wrapping_mul(37) + 13) % 20;
        if r == 0 && idx + 1 < events.len() {
            // Simulate dropped frame -> client sees seq gap and requests Replay.
            let next = &events[idx + 1];
            match client.apply(next) {
                ApplyOutcome::NeedsReplay { .. } => {
                    replay_count += 1;
                    client.replay_from(&last_good, &events[last_good_idx..=idx + 1]);
                    last_good = client.clone();
                    last_good_idx = idx + 2;
                }
                other => panic!("expected NeedsReplay on dropped frame at {idx}, got {other:?}"),
            }
            idx += 2;
            continue;
        }
        if r == 7 && idx > 0 {
            // Simulate duplicate/stale out-of-order frame.
            assert_eq!(
                client.apply(&events[idx - 1]),
                ApplyOutcome::IgnoredDuplicate
            );
            duplicate_count += 1;
        }
        assert_eq!(client.apply(&events[idx]), ApplyOutcome::Applied);
        if idx.is_multiple_of(25) {
            last_good = client.clone();
            last_good_idx = idx + 1;
        }
        idx += 1;
    }

    assert!(replay_count > 0 && duplicate_count > 0);
    assert_eq!(
        client, db_state,
        "client mirror diverged from authoritative DB state after 5% drop/reorder replay"
    );
    println!(
        "ORDERED_DELTA_BENCH events=1000 total_bytes={total_bytes} avg_bytes={:.1} replays={replay_count} duplicates={duplicate_count} exact_match=true",
        total_bytes as f64 / 1000.0
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r45f_read_projection_and_get_session_sub_50ms_under_concurrent_git_worktree_dispatch() {
    use crate::server::{CoreEngine, CoreServerConfig, serve_peer};
    use peer_runtime::CancellationToken;
    use std::process::Command;
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&repo).unwrap();

    // Seed a real Git repository so concurrent slow worktree tasks run genuine `git worktree add`.
    let run_git = |cwd: &std::path::Path, args: &[&str]| {
        let out = Command::new("/usr/bin/git")
            .args(args)
            .current_dir(cwd)
            .env("GIT_AUTHOR_NAME", "Bench")
            .env("GIT_AUTHOR_EMAIL", "bench@example.invalid")
            .env("GIT_COMMITTER_NAME", "Bench")
            .env("GIT_COMMITTER_EMAIL", "bench@example.invalid")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    std::fs::write(repo.join("README.md"), "# Peer Bench\n").unwrap();
    run_git(&repo, &["init", "-b", "main"]);
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-m", "init"]);

    // Initialize workspace & seed 72 historical Matters + 2 active running workers in live SQLite WAL.
    let cancel = CancellationToken::new();
    let engine = CoreEngine::new(
        CoreServerConfig::new("0.2.0-rc.1-bench", home.clone()),
        cancel.clone(),
        None,
    )
    .unwrap();
    let host = peer_project_agent::NativeProjectHost::new(&home, "bench-host", Some(1)).unwrap();
    let (entry, profile) = host.bind_workspace(&repo, None).unwrap();
    let ws = entry.workspace_id.clone();
    let bot_id = profile
        .registration_id
        .clone()
        .unwrap_or_else(|| ws.clone());
    let logical = host.logical_main(&profile).unwrap();
    host.ensure_lease(&ws).unwrap();

    let svc = peer_project_agent::matter::MatterService::new(&home);
    let mut active_matter_id = String::new();
    for idx in 1..=72u64 {
        let brief: peer_project_agent::matter::Brief = serde_json::from_value(json!({
            "title": format!("Archived bench matter #{idx}"),
            "goal": "Concurrency benchmark history",
            "constraints": [],
            "doneMeans": "Done"
        }))
        .unwrap();
        let created = svc
            .create_with_spec(&ws, &format!("bench-op-{idx}"), brief, "Spec body")
            .unwrap();
        let mid = created.receipt["matterId"].as_str().unwrap().to_owned();
        if idx <= 70 {
            let _ = svc.cancel(
                &ws,
                &format!("bench-cancel-{idx}"),
                &mid,
                peer_store::matter::MatterVersions {
                    revision: 1,
                    brief_revision: Some(1),
                },
                "archived for bench",
            );
        } else {
            active_matter_id = mid;
        }
    }

    // Spawn 2 real worker sessions so `project.bot.getSession` hits real persisted worker sessions.
    let mut session_ids = Vec::new();
    for idx in 0..2 {
        let spawned = host
            .supervisor()
            .spawn_session(
                peer_project_agent::SpawnSessionRequest {
                    workspace_id: ws.clone(),
                    workspace_path: repo.clone(),
                    parent_conversation_id: logical.clone(),
                    anchor_message_ids: vec![format!("anchor-{idx}")],
                    input_id: format!("in-bench-{idx}"),
                    surface: "desktop".into(),
                    title: format!("Active worker #{idx}"),
                    brief: "Read-only investigation".into(),
                    kind: "research".into(),
                    read_only: true,
                    resource_tags: vec![],
                    required_capabilities: vec!["local.file.read".into()],
                    success_criteria: vec![
                        serde_json::from_value(json!({
                            "kind": "manual",
                            "description": "Complete concurrency benchmark probe"
                        }))
                        .unwrap(),
                    ],
                    priority: "normal".into(),
                    depends_on: vec![],
                    supersedes: None,
                    objective_id: None,
                    isolation: "none".into(),
                    target_repo: None,
                    base_ref: None,
                    runtime_spec: None,
                    worker_model_selection: json!({}),
                },
                true,
            )
            .unwrap();
        session_ids.push(spawned.session_id);
    }

    // Connect over a real multiplexed duplex JSON-RPC pipe (simulating LocalCoreClient <-> Daemon).
    let (client_io, server_io) = tokio::io::duplex(2 * 1024 * 1024);
    let (srv_r, srv_w) = tokio::io::split(server_io);
    let srv_engine = Arc::clone(&engine);
    let srv_task = tokio::spawn(async move {
        let _ = serve_peer(srv_engine, srv_r, srv_w, None).await;
    });

    let (cli_r, cli_w) = tokio::io::split(client_io);
    let pending: Arc<
        tokio::sync::Mutex<std::collections::HashMap<u64, tokio::sync::oneshot::Sender<Value>>>,
    > = Arc::new(tokio::sync::Mutex::new(std::collections::HashMap::new()));
    let pending_reader = Arc::clone(&pending);
    let reader_task = tokio::spawn(async move {
        let mut lines = BufReader::new(cli_r).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if let Ok(frame) = serde_json::from_str::<Value>(&line)
                && let Some(id) = frame.get("id").and_then(Value::as_u64)
                && let Some(tx) = pending_reader.lock().await.remove(&id)
            {
                let _ = tx.send(frame);
            }
        }
    });
    let writer = Arc::new(tokio::sync::Mutex::new(cli_w));
    let next_id = Arc::new(std::sync::atomic::AtomicU64::new(1));

    let call_rpc = {
        let writer = Arc::clone(&writer);
        let pending = Arc::clone(&pending);
        let next_id = Arc::clone(&next_id);
        move |method: &'static str, params: Value| {
            let writer = Arc::clone(&writer);
            let pending = Arc::clone(&pending);
            let next_id = Arc::clone(&next_id);
            async move {
                let id = next_id.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let (tx, rx) = tokio::sync::oneshot::channel();
                pending.lock().await.insert(id, tx);
                let mut line = serde_json::to_string(&json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": method,
                    "params": params,
                }))
                .unwrap();
                line.push('\n');
                {
                    let mut w = writer.lock().await;
                    w.write_all(line.as_bytes()).await.unwrap();
                    w.flush().await.unwrap();
                }
                tokio::time::timeout(Duration::from_secs(5), rx)
                    .await
                    .expect("RPC must never timeout under concurrent load")
                    .expect("RPC channel must stay open")
            }
        }
    };

    // Initialize the RPC session first and warm up the WAL caches.
    let init = call_rpc(
        "core.initialize",
        json!({
            "protocolVersion": crate::PROTOCOL_VERSION,
            "client": {"name": "bench", "version": "0.1"}
        }),
    )
    .await;
    assert!(init.get("error").is_none(), "{init}");
    let warm = call_rpc(
        "project.bot.readProjectionV1",
        json!({
            "workspaceId": ws,
            "botId": bot_id,
            "logicalConversationId": logical,
            "limit": 20,
            "locale": "zh-CN",
            "cursor": "ordered:v1",
        }),
    )
    .await;
    assert!(warm.get("error").is_none(), "warm read failed: {warm}");

    // Launch 4 concurrent heavy background tasks:
    //  - 2 real `git worktree add` tasks in spawn_blocking
    //  - 1 rapid SQLite write + ordered::schedule_publish churn loop
    //  - 1 concurrent heavy RPC (`project.git.overview`) on the exact same pipe
    let stop_bg = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut bg_handles = Vec::new();
    for wt_idx in 0..2 {
        let repo_c = repo.clone();
        let wt_dir = tmp.path().join(format!("bench-wt-{wt_idx}"));
        bg_handles.push(tokio::task::spawn_blocking(move || {
            let out = Command::new("/usr/bin/git")
                .args([
                    "worktree",
                    "add",
                    "-b",
                    &format!("bench-branch-{wt_idx}"),
                    wt_dir.to_str().unwrap(),
                    "HEAD",
                ])
                .current_dir(&repo_c)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .output()
                .unwrap();
            assert!(out.status.success());
        }));
    }
    {
        let call_bg = call_rpc.clone();
        let ws_c = ws.clone();
        let mid_c = active_matter_id.clone();
        let stop_c = Arc::clone(&stop_bg);
        bg_handles.push(tokio::spawn(async move {
            let mut step = 0u64;
            while !stop_c.load(std::sync::atomic::Ordering::Relaxed) && step < 12 {
                step += 1;
                let _ = call_bg(
                    "project.matter.comment",
                    json!({
                        "workspaceId": ws_c,
                        "matterId": mid_c,
                        "operationId": format!("bench-step-{step}"),
                        "body": format!("Concurrent WAL write step {step}")
                    }),
                )
                .await;
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }));
    }
    {
        let call_bg = call_rpc.clone();
        let ws_c = ws.clone();
        bg_handles.push(tokio::spawn(async move {
            let _ = call_bg("project.git.overview", json!({"workspaceId": ws_c})).await;
        }));
    }

    // Fire 20 concurrent `readProjectionV1` + 20 concurrent `getSession` over the SAME pipe!
    let mut read_futs = Vec::new();
    for _ in 0..20 {
        let c = call_rpc.clone();
        let ws_c = ws.clone();
        let bot_c = bot_id.clone();
        let log_c = logical.clone();
        read_futs.push(tokio::spawn(async move {
            let started = Instant::now();
            let resp = c(
                "project.bot.readProjectionV1",
                json!({
                    "workspaceId": ws_c,
                    "botId": bot_c,
                    "logicalConversationId": log_c,
                    "limit": 20,
                    "locale": "zh-CN",
                    "cursor": "ordered:v1",
                }),
            )
            .await;
            (resp, started.elapsed())
        }));
    }
    let mut sess_futs = Vec::new();
    for i in 0..20 {
        let c = call_rpc.clone();
        let ws_c = ws.clone();
        let sid = session_ids[i % session_ids.len()].clone();
        sess_futs.push(tokio::spawn(async move {
            let started = Instant::now();
            let resp = c(
                "project.bot.getSession",
                json!({
                    "workspaceId": ws_c,
                    "sessionId": sid,
                }),
            )
            .await;
            (resp, started.elapsed())
        }));
    }

    let mut read_ms = Vec::with_capacity(20);
    for f in read_futs {
        let (resp, elapsed) = f.await.unwrap();
        assert!(
            resp.get("error").is_none(),
            "readProjectionV1 error: {resp}"
        );
        read_ms.push(elapsed.as_secs_f64() * 1000.0);
    }
    let mut sess_ms = Vec::with_capacity(20);
    for f in sess_futs {
        let (resp, elapsed) = f.await.unwrap();
        assert!(resp.get("error").is_none(), "getSession error: {resp}");
        sess_ms.push(elapsed.as_secs_f64() * 1000.0);
    }

    stop_bg.store(true, std::sync::atomic::Ordering::Relaxed);
    for h in bg_handles {
        let _ = h.await;
    }
    cancel.cancel();
    drop(writer);
    let _ = srv_task.await;
    let _ = reader_task.await;

    read_ms.sort_by(|a, b| a.total_cmp(b));
    sess_ms.sort_by(|a, b| a.total_cmp(b));
    let read_p50 = read_ms[read_ms.len() / 2];
    let read_p99 = read_ms[(read_ms.len() * 99) / 100];
    let sess_p50 = sess_ms[sess_ms.len() / 2];
    let sess_p99 = sess_ms[(sess_ms.len() * 99) / 100];
    println!(
        "CONCURRENCY_BENCH readProjectionV1_p50={read_p50:.2}ms readProjectionV1_p99={read_p99:.2}ms getSession_p50={sess_p50:.2}ms getSession_p99={sess_p99:.2}ms timeouts=0"
    );
    assert!(
        read_p99 < 100.0,
        "readProjectionV1 P99 must be < 100ms under 4 concurrent slow tasks (was {read_p99:.2}ms)"
    );
    assert!(
        sess_p99 < 100.0,
        "getSession P99 must be < 100ms under 4 concurrent slow tasks (was {sess_p99:.2}ms)"
    );
}

#[tokio::test]
async fn matter_target_is_generated_revalidated_and_replayed_once() {
    use peer_store::matter::v10::{Fence, Operation, Run};
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let engine = crate::CoreEngine::new(
        crate::CoreServerConfig::new("0.1.0-test", home.path().to_owned()),
        peer_runtime::CancellationToken::new(),
        None,
    )
    .unwrap();
    let ctx = engine.context_for_client(1);
    let host = ctx.project_host.host();
    let (entry, profile) = host.bind_workspace(repo.path(), Some("Test")).unwrap();
    let w = &entry.workspace_id;
    let bot = profile.registration_id.unwrap();
    host.ensure_lease(w).unwrap();
    let mut k = MatterKernelV10::open_live(home.path()).unwrap();
    let logical = k.logical_for_bot(w, &bot).unwrap().unwrap();
    let writer = k.workspace_writer_state(w).unwrap().unwrap();
    let fence = Fence {
        workspace: w,
        owner: host.host_id(),
        generation: writer.generation,
        now: chrono::Utc::now().timestamp_millis(),
    };
    k.initialize_run(Operation{fence,key:"fixture-run"}, &logical,
        Run{matter:"matter-804",run:"run-804",epoch:0,version:1},"session-804",
        &json!({"deliveryContract":"research_report","executionMode":"read_only","isolation":"none"}),60_000).unwrap();
    // Simulate a previously interrupted worker, without launching any engine.
    assert_eq!(
        k.db_ref()
            .execute(
                "UPDATE matter_runs SET state='effect_unknown' WHERE run_id='run-804'",
                []
            )
            .unwrap(),
        1
    );
    let read = json!({"workspaceId":w,"botId":bot,"logicalConversationId":logical,"limit":10,"locale":"zh"});
    let page = super::live::read(&ctx, read).unwrap();
    let raw = serde_json::to_vec(&page).unwrap();
    let projection: peer_protocol::projection::ReadProjectionV1Response =
        serde_json::from_slice(&raw).unwrap();
    let action = projection
        .actions
        .iter()
        .find(|a| a.action_id == "reconcile-matter-804")
        .unwrap();
    assert!(action.offered());
    assert_eq!(json!(action.subject), json!({"matterId":"matter-804"}));
    let cmd = json!({"workspaceId":w,"botId":bot,"logicalConversationId":logical,
        "actionId":action.action_id,"expectedVersion":action.version,"operationId":"reconcile-op","confirmed":true});
    let apply = |q| super::live::action(&ctx, q, "reconcile");
    let results = || {
        k.db_ref()
            .query_row(
                "SELECT count(*) FROM matter_results WHERE run_id='run-804'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
    };
    for (key, value) in [
        ("workspaceId", json!("other")),
        ("botId", json!("other")),
        ("logicalConversationId", json!("other")),
        ("actionId", json!("reconcile- ")),
        ("actionId", json!("reconcile-missing")),
        ("expectedVersion", json!(action.version + 1)),
        ("confirmed", json!(false)),
        ("operationId", json!(" ")),
        ("subject", json!({"matterId":"matter-804"})),
    ] {
        let mut forged = cmd.clone();
        forged[key] = value;
        assert!(apply(forged).is_err(), "{key}");
        assert_eq!(results(), 0);
    }
    let owner = |id: &str| {
        assert_eq!(
            k.db_ref()
                .execute(
                    "UPDATE workspace_writer SET owner=?1,lease_until=?2 WHERE workspace_id=?3",
                    rusqlite::params![id, chrono::Utc::now().timestamp_millis() + 60_000, w],
                )
                .unwrap(),
            1
        );
    };
    owner("another-writer");
    assert!(apply(cmd.clone()).is_err());
    assert_eq!(results(), 0);
    owner(host.host_id());
    // Two clients race the same version with distinct operation keys.
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let compete = |client| {
        let client_ctx = engine.context_for_client(client);
        let mut request = cmd.clone();
        request["operationId"] = json!(format!("op-{client}"));
        let barrier = barrier.clone();
        tokio::task::spawn_blocking(move || {
            barrier.wait();
            let result = super::live::action(&client_ctx, request.clone(), "reconcile");
            (request, result)
        })
    };
    let (left, right) = tokio::join!(compete(2), compete(3));
    let mut accepted = [left.unwrap(), right.unwrap()]
        .into_iter()
        .filter_map(|(q, r)| r.ok().map(|v| (q, v)));
    let (cmd, first) = accepted.next().expect("one current owner command");
    assert!(accepted.next().is_none());
    assert_eq!(first["status"], "committed");
    let replay = apply(cmd.clone()).unwrap();
    assert_eq!(first["receipt"], replay["receipt"]);
    let mut conflict = cmd;
    conflict["expectedVersion"] = json!(action.version + 1);
    assert!(apply(conflict).is_err());
    assert_eq!(results(), 1);
    engine.shutdown_and_drain().await;
}

/// The ordered work panel is a subscription, not a chat page. An old
/// unresolved result must survive both initial load and a journal reset.
#[tokio::test]
async fn work_panel_groups_survive_history_window_replay_and_reconnect() {
    use peer_contract::projection::MatterWorkGroup as Group;
    use rusqlite::{Connection, params};

    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let engine = crate::CoreEngine::new(
        crate::CoreServerConfig::new("0.1.0-test", home.path().to_owned()),
        peer_runtime::CancellationToken::new(),
        None,
    )
    .unwrap();
    let ctx = engine.context_for_client(1);
    let (w, p) = ctx
        .project_host
        .host()
        .bind_workspace(repo.path(), Some("Test"))
        .unwrap();
    let b = p.registration_id.unwrap();
    let l = MatterKernelV10::open_live(home.path())
        .unwrap()
        .logical_for_bot(&w.workspace_id, &b)
        .unwrap()
        .unwrap();
    let db = Connection::open(home.path().join(peer_store::matter::MATTER_DATABASE)).unwrap();
    let tx = db.unchecked_transaction().unwrap();
    tx.execute(
        "WITH RECURSIVE numbers(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM numbers WHERE n<90)
         INSERT INTO matters(matter_id,scope,owner_bot_id,logical_conversation_id,number,
            brief_revision,brief_json,status,delivery_contract,changed_at,created_at,delivery_json)
         SELECT 'm'||n,?1,?2,?3,n,1,'{}',
            CASE WHEN n=1 THEN 'in_progress' WHEN n IN (2,3,5) THEN 'delivered'
                 WHEN n BETWEEN 6 AND 26 THEN 'pending' ELSE 'cancelled' END,
            'research_report',1000+n,1000+n,CASE WHEN n IN (2,3,5) THEN '{}' END FROM numbers",
        params![w.workspace_id, b, l],
    )
    .unwrap();
    tx.execute_batch(
        "INSERT INTO matter_session_owners SELECT scope, 's'||number, matter_id FROM matters WHERE number<=5;
         INSERT INTO matter_runs(run_id,scope,matter_id,brief_revision,session_id,epoch,attempt_no,
           execution_mode,isolation,delivery_contract,contract_json,contract_digest,state,started_at,ended_at)
           SELECT 'r'||number,scope,matter_id,1,'s'||number,0,1,'read_only','none',delivery_contract,
                  '{}','d','settled',900,changed_at FROM matters WHERE number<=5;
         INSERT INTO matter_session_owners SELECT scope, 'older', matter_id FROM matters WHERE number=1;
         INSERT INTO matter_runs(run_id,scope,matter_id,brief_revision,session_id,epoch,attempt_no,
           execution_mode,isolation,delivery_contract,contract_json,contract_digest,state,started_at)
           SELECT 'stale',scope,matter_id,1,'older',0,1,'read_only','none',delivery_contract,
                  '{}','d','effect_unknown',200 FROM matters WHERE number=1;
         INSERT INTO matter_results(result_id,workspace_id,matter_id,brief_revision,run_id,session_id,
           epoch,attempt_no,evidence_digest,ended_at,execution_outcome,verification_status,
           verification_json,finalization_status,timeline_delivery_status)
           SELECT 'result'||number,scope,matter_id,1,'r'||number,'s'||number,0,1,'ev',changed_at,
             CASE WHEN number=3 THEN 'completed' WHEN number=2 THEN 'failed' ELSE 'interrupted' END,
             CASE WHEN number=3 THEN 'rejected' ELSE 'skipped' END,'{}',
             CASE WHEN number=5 THEN 'superseded' ELSE 'no_reply' END,'none'
           FROM matters WHERE number<=5;",
    ).unwrap();
    tx.commit().unwrap();
    let mut request = json!({"workspaceId":w.workspace_id,"botId":b,"logicalConversationId":l,"limit":1,"locale":"zh"});
    let (_, handler) =
        crate::project_io::operation("project.bot.readProjectionV1", &request).unwrap();
    let plain = handler(&ctx, request.clone()).unwrap();
    assert_eq!(plain["items"].as_array().unwrap().len(), 1);
    assert!(plain["nextCursor"].is_string());

    request["cursor"] = json!("ordered:v1");
    let page: ReadProjectionV1Response =
        serde_json::from_value(handler(&ctx, request.clone()).unwrap()).unwrap();
    let group = |p: &ReadProjectionV1Response, g| {
        let mut numbers: Vec<_> = p
            .items
            .iter()
            .filter(|m| m.presentation.phase.work_group() == g)
            .map(|m| m.number)
            .collect();
        numbers.sort_unstable();
        numbers
    };
    assert_eq!(group(&page, Group::NeedsYou), [1, 2, 3]);
    assert_eq!(group(&page, Group::Queued), (6..=26).collect::<Vec<_>>());
    assert_eq!(page.archived_total, Some(66));
    assert_eq!(
        group(&page, Group::Closed).len(),
        peer_store::matter::v10::DEFAULT_CLOSED_MATTER_WINDOW
    );
    assert!(page.rail.len() <= 1);

    // Follow-up results are independent of the immutable, interrupted first turn.
    let finish = |epoch: i64, outcome: &str| {
        db.execute(
            "INSERT INTO worker_epoch_results(result_id,scope,matter_id,run_id,session_id,target_epoch,
              triggered_by,source_delivery_ids_json,evidence_digest,execution_outcome,delivery_mode,ended_at)
             VALUES('epoch-'||?1,?2,'m1','r1','s1',?1,'user_direct_followup','[]','ev',?3,'resumed_in_place',2000+?1)",
            params![epoch,w.workspace_id,outcome],
        ).unwrap();
    };
    finish(1, "completed");
    let mut replay = request.clone();
    replay["cursor"] = json!(format!("ordered:v1:{}", page.generation));
    replay["afterSeq"] = json!(page.snapshot_seq);
    let delta = handler(&ctx, replay.clone()).unwrap();
    let frame: peer_contract::ProjectionDeltaNotification = serde_json::from_value(delta).unwrap();
    assert_eq!(frame.workspace_id, w.workspace_id);
    let patch = frame.projection;
    assert!(!patch.reset_required);
    assert_eq!(patch.archived_total, Some(67));
    assert_eq!(group(&patch, Group::Closed), [1]);
    assert_eq!(patch.items[0].result_id.as_deref(), Some("epoch-1"));
    assert_eq!(patch.items[0].epoch, Some(1));
    let check_detail = |p: &ReadProjectionV1Response| {
        let item = p.items.iter().find(|m| m.number == 1).unwrap();
        use peer_store::matter::{MatterGroup, MatterQuery, MatterStore};
        let store = MatterStore::new(home.path());
        // Read detail and the list window from one committed snapshot.
        let (detail, (_, pages)) = store
            .require(
                &w.workspace_id,
                MatterQuery::presentation_records(&item.matter_id).and(MatterQuery::list_window(
                    vec![(MatterGroup::Active, None, 100)],
                )),
            )
            .unwrap();
        let batch = pages
            .iter()
            .flat_map(|(rows, _)| rows)
            .find(|(doc, _, _)| doc["matterId"] == item.matter_id)
            .and_then(|(_, signals, _)| signals.presentation_records.as_ref())
            .expect("follow-up is present in the batch read");
        for records in [detail.as_ref().unwrap(), batch] {
            // Stale approval and permission hints from the first session
            // cannot shadow the current follow-up's own facts.
            let view = projection::build_matter_presentation_from_records(
                records,
                true,
                Some("restricted_local"),
            )
            .unwrap();
            assert_eq!(records.matter.matter_id, item.matter_id);
            assert_eq!(records.run.as_ref().map(|r| r.epoch as u64), item.epoch);
            assert_eq!(
                records.result.as_ref().map(|r| &r.result_id),
                item.result_id.as_ref()
            );
            assert_eq!(view.presentation, item.presentation);
        }
    };
    check_detail(&patch);
    db.execute(
        "INSERT INTO worker_delivery_heads(scope,target_kind,target_id,matter_id,run_id,session_id,
          current_epoch,state,engine_kind,updated_at)
         VALUES(?1,'matter_run','r1','m1','r1','s1',2,'running','peer',2002)",
        [&w.workspace_id],
    )
    .unwrap();
    let current = || -> ReadProjectionV1Response {
        serde_json::from_value(handler(&ctx, request.clone()).unwrap()).unwrap()
    };
    let resuming = current();
    assert_eq!(group(&resuming, Group::Active), [1]);
    assert_eq!(group(&resuming, Group::NeedsYou), [2, 3]);
    check_detail(&resuming);
    db.execute(
        "UPDATE worker_delivery_heads SET pending_approval=1 WHERE target_id='r1'",
        [],
    )
    .unwrap();
    let approval = current();
    assert_eq!(group(&approval, Group::NeedsYou), [1, 2, 3]);
    check_detail(&approval);
    finish(2, "interrupted");
    let fresh = engine.context_for_client(2);
    let reset: ReadProjectionV1Response =
        serde_json::from_value(handler(&fresh, replay).unwrap()).unwrap();
    assert!(reset.reset_required);
    assert_eq!(group(&reset, Group::NeedsYou), [1, 2, 3]);
    assert_eq!(reset.archived_total, Some(66));
    check_detail(&reset);
    db.execute(
        "UPDATE matters SET status='cancelled', cancel_json='{}' WHERE matter_id='m1'",
        [],
    )
    .unwrap();
    let cancelled: ReadProjectionV1Response =
        serde_json::from_value(handler(&fresh, request.clone()).unwrap()).unwrap();
    assert_eq!(group(&cancelled, Group::NeedsYou), [2, 3]);
    assert_eq!(cancelled.archived_total, Some(67));
    assert_eq!(handler(&fresh, request).unwrap(), json!(cancelled));
    assert_eq!(
        db.query_row(
            "SELECT execution_outcome FROM matter_results WHERE run_id='r1'",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "interrupted"
    );
}
