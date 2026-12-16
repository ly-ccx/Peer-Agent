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
        Activity, MATTER_DATABASE, MatterStore, MatterStoreResult,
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
    MatterStore::new(home.path())
        .write("w", |tx| -> MatterStoreResult<()> {
            for n in 1..=58 {
                tx.create(&n.to_string(), document.clone())?;
            }
            tx.link_run("58", "s", 1, &run)?;
            tx.freeze_contract("s", &json!({}))?;
            for seq in 1..=20 {
                let (kind, payload) = match seq {
                    18 => ("run_settled", execution.clone()),
                    19 => ("comment", proof["gc"].clone()),
                    20 => ("run_settled", alias.clone()),
                    _ => ("comment", json!({})),
                };
                let mut activity = Activity {
                    activity_id: seq.to_string(),
                    seq,
                    kind: kind.into(),
                    actor_kind: "host".into(),
                    body: String::new(),
                    payload,
                    operation_id: "op".into(),
                    created_at: at.into(),
                };
                tx.activity("58", &mut activity)?;
            }
            for (id, activity, payload) in [
                (1, "18", &proof["first"]["wake"]),
                (2, "20", &proof["second"]["audit"]),
            ] {
                tx.enqueue("58", activity, "wake", payload)?;
                assert!(tx.set_intent_state(id, "pending", "settled")?);
            }
            Ok(())
        })
        .unwrap();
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
    let logical =
        peer_project_agent::vnext::context::digest(json!(["logical", "w", "reviewer"]).to_string());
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
