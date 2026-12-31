use super::*;

#[test]
fn item329_external_image_admission_no_orphan_blobs_empty_thread_and_handoff_placeholders() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    let (dir, _ws_dir, host, profile) = bind();
    let workspace = profile.workspace_id.clone();
    let codex_binding = install(dir.path(), None);
    let store = RuntimeInstanceStore::new(dir.path());
    for (manifest_id, instance_id) in [
        ("antigravity_acp", "antigravity-acp-default"),
        ("claude_code", "claude-code-default"),
    ] {
        let mut settings = preset(ManifestCatalog::get(manifest_id).unwrap()).settings;
        settings.instance_id = instance_id.into();
        store
            .upsert(RuntimeInstanceUpsertInput {
                expected_revision: Some(store.list().unwrap().revision),
                instance: settings,
            })
            .unwrap();
    }
    let acp_binding = RuntimeBinding {
        kind: RuntimeKind::Acp,
        instance_id: Some("antigravity-acp-default".into()),
        acp_product_id: Some("antigravity_acp".into()),
        ..RuntimeBinding::default()
    };
    let claude_binding = RuntimeBinding {
        kind: RuntimeKind::ClaudeCode,
        instance_id: Some("claude-code-default".into()),
        ..RuntimeBinding::default()
    };

    let mut large_png = b"\x89PNG\r\n\x1a\n".to_vec();
    large_png.resize(
        crate::attachments::INLINE_IMAGE_THRESHOLD_BYTES + 2048,
        0x7A,
    );
    let large_png_url = format!("data:image/png;base64,{}", STANDARD.encode(&large_png));
    let valid_large_image = json!({
        "id": "img-large",
        "name": "screenshot.png",
        "mimeType": "image/png",
        "size": large_png.len(),
        "kind": "image",
        "dataUrl": large_png_url,
    });
    let fake_large_png = json!({
        "id": "img-bad",
        "name": "tampered.png",
        "mimeType": "image/png",
        "size": 40_000,
        "kind": "image",
        "dataUrl": format!("data:image/png;base64,{}", STANDARD.encode(vec![0x41u8; 40_000])),
    });

    let blob_dir = dir
        .path()
        .join("project-runtime")
        .join(&workspace)
        .join("attachment-blobs");

    // 1. Rejected external input (tampered PNG magic) MUST leave zero orphan blobs on disk.
    let mut bad_req = input(&workspace, "bad-img-1", "?");
    bad_req.attachments = vec![fake_large_png];
    let err = host
        .submit_user_input_with_runtime(&bad_req, Some(&acp_binding))
        .unwrap_err();
    assert_eq!(err.code, "CONVERSATION_ATTACHMENT_MIME_UNSUPPORTED");
    assert!(
        !blob_dir.exists() || std::fs::read_dir(&blob_dir).unwrap().next().is_none(),
        "rejected submission must not leave orphan blobs"
    );

    // 2. Cached Some(false) ACP engine rejects images with CONVERSATION_RUNTIME_IMAGE_UNSUPPORTED and leaves no orphan blob.
    let acp_selection =
        DirectRuntimeSelection::resolve_or_discovered(dir.path(), &acp_binding).unwrap();
    peer_runtime::harness::record_image_input_support(&acp_selection.instance, Some(false));
    let mut denied_req = input(&workspace, "denied-img-1", "?");
    denied_req.attachments = vec![valid_large_image.clone()];
    let err = host
        .submit_user_input_with_runtime(&denied_req, Some(&acp_binding))
        .unwrap_err();
    assert_eq!(err.code, "CONVERSATION_RUNTIME_IMAGE_UNSUPPORTED");
    assert!(
        !blob_dir.exists() || std::fs::read_dir(&blob_dir).unwrap().next().is_none(),
        "image-unsupported rejection must not leave orphan blobs"
    );

    // 3. Image-capable ACP, Codex, and ClaudeCode engines all accept valid images.
    peer_runtime::harness::record_image_input_support(&acp_selection.instance, Some(true));
    let mut ok_acp = input(&workspace, "ok-img-acp", "?");
    ok_acp.attachments = vec![valid_large_image.clone()];
    let accepted_acp = host
        .submit_user_input_with_runtime(&ok_acp, Some(&acp_binding))
        .unwrap();
    assert_eq!(
        accepted_acp.locked_runtime.as_ref().unwrap().kind,
        RuntimeKind::Acp
    );
    assert!(blob_dir.exists() && std::fs::read_dir(&blob_dir).unwrap().next().is_some());

    finish_input(&host, &profile, Some("accepted"));
    host.set_direct_thread_runtime(&workspace, None, &codex_binding)
        .unwrap();
    let mut ok_codex = input(&workspace, "ok-img-codex", "look");
    ok_codex.attachments = vec![valid_large_image.clone()];
    let accepted_codex = host
        .submit_user_input_with_runtime(&ok_codex, Some(&codex_binding))
        .unwrap();
    assert_eq!(
        accepted_codex.locked_runtime.as_ref().unwrap().kind,
        RuntimeKind::Codex
    );

    finish_input(&host, &profile, Some("accepted"));
    host.set_direct_thread_runtime(&workspace, None, &claude_binding)
        .unwrap();
    let mut ok_claude = input(&workspace, "ok-img-claude", "");
    ok_claude.attachments = vec![valid_large_image.clone()];
    let accepted_claude = host
        .submit_user_input_with_runtime(&ok_claude, Some(&claude_binding))
        .unwrap();
    assert_eq!(
        accepted_claude.locked_runtime.as_ref().unwrap().kind,
        RuntimeKind::ClaudeCode
    );

    // 4. RuntimeState::Empty with default external runtime MUST NOT silently downgrade to Peer.
    let (dir2, _ws_dir2, host2, profile2) = bind();
    let _codex2 = install(dir2.path(), None);
    let store2 = RuntimeInstanceStore::new(dir2.path());
    let snapshot2 = store2.list().unwrap();
    store2
        .set_default("codex-default", snapshot2.revision)
        .unwrap();
    let mut first_img_turn = input(
        &profile2.workspace_id,
        "empty-default-codex",
        "first turn with screenshot",
    );
    first_img_turn.attachments = vec![valid_large_image.clone()];
    let routed = host2
        .submit_user_input_with_runtime(&first_img_turn, None)
        .unwrap();
    assert_eq!(
        routed.locked_runtime.as_ref().unwrap().kind,
        RuntimeKind::Codex,
        "default external engine supporting images must not downgrade to peer-builtin"
    );

    // 5. HandoffFacts::observe preserves [attached image: ...] for image+text and image-only turns without leaking base64.
    let mut facts = HandoffFacts::default();
    facts.observe(&json!({
        "role": "user",
        "kind": "user_input",
        "content": "Why is this grey?",
        "attachments": [valid_large_image],
    }));
    facts.observe(&json!({
        "role": "user",
        "kind": "user_input",
        "content": "",
        "attachments": [{
            "kind": "image",
            "name": "only-shot.png",
            "mimeType": "image/png",
            "dataUrl": large_png_url,
        }],
    }));
    let joined = facts.recent.join("\n");
    assert!(joined.contains("Why is this grey? [attached image: screenshot.png, image/png]"));
    assert!(joined.contains("[attached image: only-shot.png, image/png]"));
    assert!(!joined.contains("base64"));
    assert!(!joined.contains("iVBOR"));
    assert_eq!(facts.goal, "[attached image: only-shot.png, image/png]");
}

#[test]
fn explicit_runtime_rotation_transfers_public_history_and_resume_requires_a_proven_predecessor() {
    let (data, directory, host, profile) = bind();
    let codex = install(data.path(), None);
    let store = RuntimeInstanceStore::new(data.path());
    let mut acp_settings = preset(ManifestCatalog::get("antigravity_acp").unwrap()).settings;
    acp_settings.instance_id = "antigravity-acp-default".into();
    store
        .upsert(RuntimeInstanceUpsertInput {
            expected_revision: Some(store.list().unwrap().revision),
            instance: acp_settings,
        })
        .unwrap();
    let acp = RuntimeBinding {
        kind: RuntimeKind::Acp,
        instance_id: Some("antigravity-acp-default".into()),
        acp_product_id: Some("antigravity_acp".into()),
        model: Some("gemini-4-neon".into()),
        effort: Some("high".into()),
        ..Default::default()
    };
    let workspace = profile.workspace_id.clone();
    let conv = profile.agent_conversation_id.clone().unwrap();
    let ws_path = directory.path().canonicalize().unwrap();
    fs::write(ws_path.join("notes.rs"), "pub fn note() {}\n").unwrap();

    // 1. Existing Peer Core conversation switches in-place to Codex via set_direct_thread_runtime and submit.
    let peer_turn = host
        .submit_user_input_with_runtime(
            &input(
                &workspace,
                "t1-peer",
                "Ship seamless switch.\nDecision: Keep one thread.\nFile: notes.rs",
            ),
            Some(&RuntimeBinding::default()),
        )
        .unwrap();
    assert_eq!(peer_turn.locked_runtime.unwrap().kind, RuntimeKind::Peer);
    assert_eq!(
        host.set_direct_thread_runtime(&workspace, Some(&conv), &acp)
            .unwrap_err()
            .code,
        "BOT_TURN_IN_FLIGHT"
    );
    finish_input(
        &host,
        &profile,
        Some("Peer Core checked notes.rs. Authorization: Bearer super-secret-token-xyz"),
    );
    let logical = host.logical_main(&profile).unwrap();
    for (idx, engine, session, want) in [
        (1, &codex, "codex-sess-1", None),
        (2, &codex, "codex-sess-1", Some("codex-sess-1")),
        (3, &acp, "acp-sess-1", None),
        (4, &codex, "codex-sess-2", None),
    ] {
        let persisted = host
            .set_direct_thread_runtime(&workspace, Some(&conv), engine)
            .unwrap();
        assert_eq!(persisted["conversationId"], logical);
        assert_eq!(
            persisted["threadRuntime"]["lockedRuntime"]["instanceId"],
            engine.instance_id.as_deref().unwrap()
        );
        if engine.kind == RuntimeKind::Acp {
            assert_eq!(
                persisted["threadRuntime"]["runtimeCandidate"]["model"],
                "gemini-4-neon"
            );
        }
        let turn = format!("external-{idx}");
        let input = host
            .submit_user_input_with_runtime(
                &input(&workspace, &turn, "Continue review."),
                Some(engine),
            )
            .unwrap();
        let lock = input.locked_runtime.as_ref().unwrap();
        let mut fg = Foreground::open(&host, &profile).unwrap();
        let fence = fg.fence(&host, &workspace).unwrap();
        let keys: [String; 3] = std::array::from_fn(|_| uuid::Uuid::new_v4().to_string());
        let op = |n: usize| db::Operation {
            key: &keys[n],
            fence,
        };
        let mut claim = fg
            .kernel
            .claim_next_due_input(op(0), &logical, fence.now + 90000)
            .unwrap()
            .unwrap();
        fg.kernel
            .transition_attempt(
                op(1),
                &claim.attempt_id,
                claim.version,
                db::Transition::Running(&turn),
            )
            .unwrap();
        claim.version += 1;
        let ctx = crate::runner::logical::LogicalTurn::for_input(
            data.path(),
            &crate::runner::LogicalInputTurn {
                fence,
                bot: &fg.bot,
                logical: &logical,
                claim: &claim,
                turn: &turn,
                worker_selection: json!({}),
            },
            fg.head.generation,
        )
        .unwrap();
        let prep = ctx
            .scoped(|| {
                crate::runtime_binding::prepare_external_direct_turn(
                    &host.conversations,
                    &ws_path,
                    &logical,
                    &input,
                    &lock.manifest_id,
                    |id| id.runtime_instance_id == lock.instance_id,
                    crate::runtime_binding::ExternalResumeMode::DispatchSession,
                )
            })
            .unwrap();
        assert_eq!(prep.resume_session_id.as_deref(), want);
        if want.is_some() {
            assert_eq!(prep.prompt, input.text);
            assert!(!prep.prompt.contains("notes.rs"));
        } else {
            assert!(prep.prompt.contains("Ship seamless switch."));
            assert_eq!(prep.prompt.matches("Decision: Keep one thread.").count(), 1);
            assert!(prep.prompt.contains("File: notes.rs"));
            assert!(prep.prompt.ends_with(&input.text));
            assert!(!prep.prompt.contains("codex-sess-1"));
            assert!(!prep.prompt.contains("acp-sess-1"));
        }
        assert!(!prep.prompt.contains("super-secret-token-xyz"));
        let c = db::ForegroundExecution {
            fence,
            bot: &fg.bot,
            logical: &logical,
            generation: fg.head.generation,
            attempt: &claim.attempt_id,
            turn: &turn,
            lease_generation: claim.lease_generation,
        };
        for (phase, status) in [("dispatch", "dispatched"), ("terminal", "completed")] {
            fg.kernel.record_foreground_transport(c,&json!({"kind":"direct_tool_step","turnId":turn,"id":phase,"runtimeIdentity":{"controlFingerprint":"current","runRuntimeKind":lock.kind,"runtimeInstanceId":lock.instance_id,"manifestId":lock.manifest_id,"instanceConfigFingerprint":lock.account_scope_fingerprint,"runId":turn,"turnId":turn,"attemptId":turn},"runtimeProtocol":{"phase":phase,"sessionId":session,"status":status}})).unwrap();
        }
        fg.kernel
            .commit_turn_answer(op(2), &fg.bot, &logical, &claim, "Review complete.")
            .unwrap();
        while fg
            .kernel
            .commit_next_timeline_item(fence, &logical)
            .unwrap()
            .is_some()
        {}
    }
    assert_eq!(host.logical_main(&profile).unwrap(), logical);
}
