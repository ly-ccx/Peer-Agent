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
    assert_eq!(history.display.zh, "#58 核对未通过，已汇报结果");
    assert_eq!(
        history.display.en,
        "#58 Verification failed, receipt delivered"
    );
    assert_eq!(history.verification.l1, GateState::Passed);
    assert_eq!(history.verification.l2, Some(ReviewState::Rejected));
    assert_eq!(
        history.verification.delivery_validity,
        ProjectionValidity::Valid
    );
    let rail = &direct.rail[0];
    assert_eq!(rail.actor_label, "reviewer");
    assert_eq!(rail.result_id, history.result_id);
    assert!(rail.folded_into_message_id.is_some());
    assert_eq!(
        rail.folded_into_message_id,
        snapshot.results[0].timeline_message_id
    );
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
    assert_eq!(handler(&ctx, params).unwrap(), page);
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
