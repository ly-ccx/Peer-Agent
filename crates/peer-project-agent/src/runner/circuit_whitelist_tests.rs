use super::*;

#[test]
fn non_provider_errors_never_open_provider_circuit_breaker() {
    let home = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    let host = crate::NativeProjectHost::new(home.path(), "test", Some(1)).unwrap();
    let (entry, profile) = host.bind_workspace(ws.path(), Some("Breaker Bot")).unwrap();
    let workspace_id = entry.workspace_id;
    let conversation_id = profile.agent_conversation_id.unwrap();
    let conv_store = ConversationStore::new(home.path());
    let runner = host.runner();
    let cancel = CancellationToken::new();
    let anchors = vec!["input-1".to_owned()];
    let provider_scope = "provider:openai";
    let now_ms = 1_760_000_000_000_i64;

    let make_ctx = |turn_id: &'static str| TurnFailureCtx {
        runtime: None,
        model_provider: "openai",
        matter_id: None,
        interruption: Mutex::new(None),
        conv_store: &conv_store,
        workspace_id: &workspace_id,
        conversation_id: &conversation_id,
        turn_id,
        turn_kind: "user",
        input_anchors: &anchors,
        provider_scope,
        now_ms,
        preempted: None,
        failure_hold: Mutex::new(None),
        failure_card_in_thread: AtomicBool::new(false),
        failure_card_write_failed: AtomicBool::new(false),
        halt_foreground: AtomicBool::new(false),
        count_circuit: AtomicBool::new(false),
        provider_code: Mutex::new(None),
        provider_param: Mutex::new(None),
    };

    // Repeat non-provider failures well past the breaker threshold
    for (idx, code) in [
        "empty_model_response",
        "empty_model_response",
        "empty_model_response",
        "empty_model_response",
        "empty_model_response",
        "permission_denied",
        "permission_denied",
        "permission_denied",
        "permission_denied",
        "permission_denied",
        "unsupported_tool_response",
        "work_budget_limited",
        "yield_checkpoint_unavailable",
        "execution_outcome_unknown",
    ]
    .into_iter()
    .enumerate()
    {
        let turn_id: &'static str = Box::leak(format!("turn-non-provider-{idx}").into_boxed_str());
        let ctx = make_ctx(turn_id);
        let end = runner.record_turn_failure(&ctx, code, &cancel);
        assert!(
            matches!(end, TurnEndKind::Failed { .. }),
            "expected Failed for {code}, got {end:?}"
        );
    }

    // Provider circuit must still be open for admission (not tripped!)
    let admitted = runner
        .breaker_store
        .admit(&workspace_id, false, Some(provider_scope), now_ms)
        .unwrap();
    assert!(
        matches!(admitted, CircuitAdmit::Admitted { .. }),
        "non-provider failures must never trip the provider circuit breaker: {admitted:?}"
    );

    // Contrast: genuine provider transport/5xx errors via record_model_turn_failure DO trip it
    let provider_err = ModelError {
        transport_kind: None,
        code: "model_http_error",
        observation: None,
        context_overflow_status: None,
        http_status: Some(503),
        sse_event_kind: None,
        provider_code: Some("service_unavailable"),
        failure_phase: Some(peer_runtime::model::ModelFailurePhase::Headers),
        retry_after_ms: None,
        attempts_used: 1,
        http_detail: None,
        provider_param: None,
    };
    assert!(provider_err.counts_toward_provider_circuit());
    let mut tripped = false;
    for idx in 0..8 {
        let turn_id: &'static str = Box::leak(format!("turn-provider-{idx}").into_boxed_str());
        let ctx = make_ctx(turn_id);
        let _ = runner.record_model_turn_failure(&ctx, &provider_err, &cancel);
        if matches!(
            runner
                .breaker_store
                .admit(&workspace_id, false, Some(provider_scope), now_ms)
                .unwrap(),
            CircuitAdmit::Blocked { .. }
        ) {
            tripped = true;
            break;
        }
    }
    assert!(
        tripped,
        "real provider 503 failures should trip the circuit breaker"
    );
}
