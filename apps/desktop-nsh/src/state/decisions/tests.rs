use super::*;

#[test]
fn closed_unknown_and_coordination_have_no_answer_authority() {
    use crate::rpc::matter::decode_gate;
    for (raw, state) in [
        (json!({"gateId":"g"}), DecisionGateStatus::Unknown),
        (
            json!({"gateId":"g","status":"expired"}),
            DecisionGateStatus::Expired,
        ),
        (
            json!({"requestId":"r","status":"cancelled","settledAt":"now"}),
            DecisionGateStatus::Cancelled,
        ),
        (
            json!({"requestId":"r","settledAt":"now"}),
            DecisionGateStatus::Unknown,
        ),
        (
            json!({"requestId":"r","settledAt":"now","answerReceiptId":"receipt"}),
            DecisionGateStatus::Answered,
        ),
        (
            json!({"requestId":"r","sourceEventId":"parent-bot","question":"问"}),
            DecisionGateStatus::Open,
        ),
    ] {
        let gate: peer_contract::responses::GateView = serde_json::from_value(raw).unwrap();
        assert_eq!(decode_gate(&gate, "m").unwrap().status, state);
    }
    for raw in [
        json!({"kind":"needs_you","authorRole":"parent_bot"}),
        json!({"requestId":"r","linkedCoordinationRequestId":"coord"}),
        json!({"approvalId":"a"}),
    ] {
        let gate: peer_contract::responses::GateView = serde_json::from_value(raw).unwrap();
        assert!(decode_gate(&gate, "m").is_none())
    }
}

#[test]
fn one_queue_claim_across_both_surfaces() {
    let b = RuntimeBridge::new_isolated();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    *b.worker_tx.lock().unwrap() = Some(tx);
    for _ in 0..2 {
        b.send_worker_command(AppCommand::AnswerDecisionGate {
            workspace_id: "w".into(),
            matter_id: "m".into(),
            gate_id: "g".into(),
            question_id: "q".into(),
            option_id: Some("a".into()),
            text: None,
            binding: "rendered-group".into(),
        });
    }
    assert!(rx.try_recv().is_ok());
    assert!(rx.try_recv().is_err());
}

#[test]
fn paged_decisions_follow_turn_without_mutating_source() {
    let mut t = ConversationThreadState::default();
    let card = DecisionGateCardModel {
        gate_id: "g".into(),
        matter_id: "m".into(),
        question_id: "q".into(),
        source_turn: Some("t".into()),
        ..Default::default()
    };
    t.decisions.push(card.clone());
    assert_eq!(t.display_rows()[0].id, card.row_id());
    assert!(t.messages.is_empty());
    for id in ["t", "new"] {
        t.messages.push(ConversationMessage {
            id: id.into(),
            turn_id: Some(id.into()),
            ..Default::default()
        });
    }
    assert_eq!(t.display_rows()[1].id, card.row_id());
    assert_eq!(t.messages.len(), 2);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r35_real_core_cold_gate_and_legacy_without_opening_right_panel() {
    use peer_core_rpc::{
        CoreEngine, CoreServerConfig, LocalCoreClientConfig, TransportMode, serve_connection,
    };
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap().join(".peer-agent");
    let root = home.parent().unwrap().join("Project Bot");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let engine = CoreEngine::new(
        CoreServerConfig::new("0.2.0-test", home.clone()),
        Default::default(),
        None,
    )
    .unwrap();
    let connect = || {
        let engine = engine.clone();
        let home = home.clone();
        async move {
            let (client, server) = tokio::io::duplex(65536);
            let (sr, sw) = tokio::io::split(server);
            let task = tokio::spawn(serve_connection(engine, sr, sw));
            let (cr, cw) = tokio::io::split(client);
            let rpc = PeerRpcClient::connect_io(
                cr,
                cw,
                LocalCoreClientConfig::new(&home)
                    .with_transport(TransportMode::Stdio)
                    .with_heartbeat_interval(None),
            )
            .await
            .unwrap();
            (rpc, task)
        }
    };
    let (rpc, task) = connect().await;
    let created = rpc
        .inner()
        .request(
            "project.bot.create",
            json!({"path":root,"startFamiliarize":false}),
        )
        .await
        .unwrap();
    let ws = created["workspaceId"]
        .as_str()
        .or_else(|| created["profile"]["workspaceId"].as_str())
        .unwrap()
        .to_owned();
    let bridge = RuntimeBridge::new_isolated();
    bridge.attach_reader(&rpc);
    let call = |method, params| rpc.inner().request(method, params);
    assert_eq!(
        call("project.bot.hostConfigure", json!({"enabled":true}))
            .await
            .unwrap()["enabled"],
        true
    );
    let boot = rpc.bootstrap().await.unwrap();
    apply_bootstrap(&bridge, boot);
    let service = peer_project_agent::matter::MatterService::new(&home);
    for legacy in [false, true] {
        let made=call("project.matter.create",json!({"workspaceId":ws,"operationId":format!("create-{legacy}"),"brief":{"title":"Test","goal":"Choose","doneMeans":"Deliver"}})).await.unwrap();
        let mid = made["matterId"].as_str().unwrap();
        let opts = json!([{"id":"yes","label":"Yes","recommended":true},{"id":"no","label":"No","recommended":false}]);
        if legacy {
            let r=call("project.matter.update",json!({"workspaceId":ws,"matterId":mid,"revision":1,"operationId":"ask-legacy","patch":{"decision":{"context":"Test","question":"Proceed?","options":opts}}})).await.unwrap();
            assert_eq!(r["ok"], true, "{r}");
        } else {
            service.owner_gate("project.matter.ask_gate",&json!({"workspaceId":ws,"matterId":mid,"version":1,"revision":1,"operationId":"ask","contextMd":"Test","questions":[{"questionId":"q","prompt":"Proceed?","options":opts}]})).unwrap();
        }
        hydrate_single_projection(&rpc, &bridge, &ws).await;
        let snap = bridge.snapshot();
        let d = &snap.matter_details[mid];
        assert!(d.decision_only);
        let g = d.open_gate.as_ref().unwrap();
        let thread = &snap.conversations[&ws];
        assert_eq!(
            thread.needs_you_banner.as_ref().unwrap().action_id,
            g.row_id()
        );
        let mut req = AnswerDecisionRequest {
            binding: g.binding.clone(),
            workspace_id: ws.clone(),
            matter_id: mid.into(),
            gate_id: g.gate_id.clone(),
            question_id: g.question_id.clone(),
            option_id: Some("yes".into()),
            text: None,
        };
        let mut stale = snap.clone();
        req.binding.push('x');
        assert!(request(&mut stale, &req).is_none());
        req.binding.clone_from(&g.binding);
        let (method, body) =
            request(&mut stale, &req).expect("action must match the projected matter");
        assert_eq!(
            method,
            if legacy {
                "project.matter.answer_decision"
            } else {
                "project.bot.answerDecisionGate"
            }
        );
        assert_eq!(body.get("inputId").is_some(), legacy);
        let observer = RuntimeBridge::new_isolated();
        let (other, observer_task) = connect().await;
        observer.attach_reader(&other);
        apply_bootstrap(&observer, other.bootstrap().await.unwrap());
        hydrate_single_projection(&other, &observer, &ws).await;
        hydrate_matter_detail(&other, &observer, &ws, mid, HydrationOrigin::BackgroundSync).await;
        assert!(!observer.snapshot().matter_details[mid].decision_only);
        assert!(observer.snapshot().matter_details[mid].open_gate.is_some());
        submit(&rpc, &bridge, req.clone()).await;
        let mut dirty = index::Dirty::default();
        for rev in [3, 2, 1, 3] {
            dirty.mark(&observer.snapshot(), &ws, mid, rev);
        }
        assert!(dirty.pending());
        dirty.drain_one(&other, &observer).await;
        assert!(
            !dirty.pending(),
            "legacy={legacy} bridge_err={:?} obs_detail={:?} obs_proj_seq={:?}",
            bridge.snapshot().command_error,
            observer
                .snapshot()
                .matter_details
                .get(mid)
                .map(|d| (d.revision, d.open_gate.is_some())),
            observer
                .snapshot()
                .projections
                .get(&ws)
                .map(|p| p.wire.snapshot_seq)
        );
        observer_task.abort();
        let updated = observer.snapshot();
        assert!(!updated.matter_details[mid].decision_only);
        assert!(updated.matter_details[mid].open_gate.is_none());
        assert!(updated.conversations[&ws].needs_you_banner.is_none());
        let mut after = bridge.snapshot();
        assert!(
            after.matter_details[mid].open_gate.is_none(),
            "{:?}",
            after.command_error
        );
        assert!(after.conversations[&ws].needs_you_banner.is_none());
        assert_eq!(
            after.matter_details[mid]
                .last_answered_gate
                .as_ref()
                .unwrap()
                .answered_summary
                .as_deref(),
            Some("Yes")
        );
        assert!(request(&mut after, &req).is_none());
        index::accept(&mut after, d.clone());
        assert!(after.matter_details[mid].open_gate.is_none());
        let (fresh, fresh_task) = connect().await;
        let restarted = fresh
            .decision_detail(&MatterGetRequest {
                workspace_id: ws.clone(),
                matter_id: mid.into(),
                after_seq: None,
                activity_limit: 50,
                run_limit: 1,
            })
            .await
            .unwrap()
            .unwrap();
        fresh_task.abort();
        assert!(restarted.open_gate.is_none());
        assert_eq!(
            restarted
                .last_answered_gate
                .unwrap()
                .answered_summary
                .as_deref(),
            Some("Yes")
        );
    }
    task.abort();
    engine.shutdown_and_drain().await;
}

#[test]
fn r45_settled_decision_anchors_chronologically_and_unanchored_does_not_stick_to_bottom() {
    let mut thread = ConversationThreadState::default();
    let msg = |id: &str, iso: &str| {
        let mut m = ConversationMessage {
            id: id.into(),
            role: ConversationRole::Assistant,
            ..Default::default()
        };
        m.details.created_ms = crate::local_time::instant(iso).map(|d| d.timestamp_millis());
        m
    };
    thread.messages = vec![
        msg("m-1640", "2026-12-24T08:40:00Z"),
        msg("m-1642", "2026-12-24T08:42:00Z"),
        msg("m-1648", "2026-12-24T08:48:00Z"),
        msg("m-1649", "2026-12-24T08:49:00Z"),
    ]
    .into();
    thread.decisions = vec![
        DecisionGateCardModel {
            gate_id: "g-settled".into(),
            matter_id: "m-71".into(),
            question_id: "q-1".into(),
            prompt: "策略选择".into(),
            status: DecisionGateStatus::Answered,
            created_at: "2026-12-24T08:43:30Z".into(),
            answered_time: Some("2026-12-24T08:44:00Z".into()),
            ..Default::default()
        },
        DecisionGateCardModel {
            gate_id: "g-unanchored".into(),
            matter_id: "m-60".into(),
            question_id: "q-2".into(),
            prompt: "无时间戳旧回执".into(),
            status: DecisionGateStatus::Answered,
            created_at: String::new(),
            answered_time: None,
            ..Default::default()
        },
    ];
    let rows = thread.display_rows();
    let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
    let settled_pos = ids
        .iter()
        .position(|id| id.contains("g-settled"))
        .expect("settled gate must appear");
    let m1642_pos = ids.iter().position(|id| id == "m-1642").unwrap();
    let m1648_pos = ids.iter().position(|id| id == "m-1648").unwrap();
    let m1649_pos = ids.iter().position(|id| id == "m-1649").unwrap();
    assert!(
        m1642_pos < settled_pos && settled_pos < m1648_pos && m1648_pos < m1649_pos,
        "unexpected order: {ids:?}"
    );
    assert!(
        !ids.iter().any(|id| id.contains("g-unanchored")),
        "unanchored legacy settled receipt must not stick to bottom: {ids:?}"
    );
}
