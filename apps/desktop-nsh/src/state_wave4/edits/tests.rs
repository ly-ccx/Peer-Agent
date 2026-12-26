use super::*;
use peer_core_rpc::{
    CoreEngine, CoreServerConfig, LocalCoreClient, LocalCoreClientConfig, serve_connection,
};

async fn connect(home: &std::path::Path) -> PeerRpcClient {
    let engine = CoreEngine::new(
        CoreServerConfig::new(env!("CARGO_PKG_VERSION"), home.into()),
        Default::default(),
        None,
    )
    .unwrap();
    let (a, b) = tokio::io::duplex(1024 * 1024);
    let (r, w) = tokio::io::split(a);
    tokio::spawn(serve_connection(engine, r, w));
    let (r, w) = tokio::io::split(b);
    PeerRpcClient::from_client(
        LocalCoreClient::connect_io(
            r,
            w,
            LocalCoreClientConfig::new(home).with_heartbeat_interval(None),
        )
        .await
        .unwrap(),
    )
}

#[tokio::test]
async fn same_generation_different_client_and_reverse_reads_cannot_publish() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let (a, b) = (connect(a.path()).await, connect(b.path()).await);
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 1;
    });
    let old = Read::issue(&a, &bridge, true, true);
    assert!(old.directory(&a, &bridge.snapshot()));
    let later = Read::issue(&a, &bridge, true, false);
    assert!(!old.directory(&a, &bridge.snapshot()));
    assert!(old.preferences(&a, &bridge.snapshot()));
    assert!(later.directory(&a, &bridge.snapshot()));
    bridge.update_snapshot(|s| s.edits.directory += 1);
    assert!(!later.directory(&a, &bridge.snapshot()));
    let other = Read::issue(&b, &bridge, true, true);
    assert_eq!(old.source.connection, other.source.connection);
    assert_ne!(old.source.client, other.source.client);
    assert!(!old.preferences(&a, &bridge.snapshot()));
    assert!(other.directory(&b, &bridge.snapshot()));
    let back = Read::issue(&a, &bridge, true, true);
    assert!(!old.preferences(&a, &bridge.snapshot()));
    assert!(back.preferences(&a, &bridge.snapshot()));
    bridge.update_snapshot(|s| s.connected = false);
    assert!(!back.directory(&a, &bridge.snapshot()));
}

#[tokio::test]
async fn stale_desktop_default_action_cannot_replace_a_real_entry_with_the_same_group_id() {
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("llm-providers.json");
    let config = |id: &str| {
        json!({"version":2,
        "channels":(["N","X"].map(|k|json!({"id":k,"provider":"openai","channelId":"openai-compatible","name":k,"baseUrl":"https://example.invalid/v1","authMethod":"api_key"}))),
        "models":[{"id":"N","groupId":"N","model":"n","isDefault":true,"enabled":true},
        {"id":id,"groupId":"X","model":"x","isDefault":false,"enabled":true}]})
    };
    std::fs::write(&file, config("X").to_string()).unwrap();
    let rpc = connect(home.path()).await;
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 1;
    });
    refresh_providers_and_catalog(&rpc, &bridge).await;
    let command = |id: &str| AppCommand::SetDefaultProviderModel {
        source: bridge.snapshot().edits.source,
        provider_id: id.into(),
        group_id: "X".into(),
        expected: bridge.snapshot().edits.conditions[id].complete.clone(),
    };
    let stale = command("X");
    rpc.llm_provider_remove("X").await.unwrap();
    let added = rpc
        .llm_provider_add_model("X", json!({"model":"y"}))
        .await
        .unwrap();
    let y = added
        .iter()
        .find(|m| m.model.as_deref() == Some("y"))
        .unwrap()
        .id
        .clone();
    assert_ne!(y, "X");
    let before = std::fs::read(&file).unwrap();
    handle_wave4_worker_command(&rpc, &bridge, stale).await;
    let current = bridge.snapshot();
    assert!(current.command_error.is_some());
    assert_eq!(std::fs::read(&file).unwrap(), before);
    assert!(
        current
            .providers
            .iter()
            .any(|p| p.group_id == "N" && p.is_default)
    );
    handle_wave4_worker_command(&rpc, &bridge, command(&y)).await;
    let current = bridge.snapshot();
    assert!(
        current.command_error.is_none(),
        "{:?}",
        current.command_error
    );
    assert_eq!(
        current
            .providers
            .iter()
            .flat_map(|p| &p.model_entries)
            .filter(|m| m.is_default)
            .map(|m| &m.id)
            .collect::<Vec<_>>(),
        vec![&y]
    );
}

#[test]
fn only_changed_values_are_sent_and_unrelated_success_cannot_erase_rejection() {
    let mut draft = FullSettingsState {
        git_branch_prefix: "prefix".into(),
        ..Default::default()
    };
    draft.modified.insert("git.branchPrefix".into());
    let rev = BTreeMap::from([("git.branchPrefix".into(), "old".into())]);
    let a = Intent::capture(&draft, Source::default(), &rev, &Default::default());
    assert_eq!(a.keys(), ["git.branchPrefix"]);
    assert_eq!(json!(a.changes[0])["change"]["value"], "prefix");
    let mut edits = Publication::default();
    edits.settle(a.operation, a.keys(), false);
    edits.settle(a.operation + 1, vec!["appearance.mode".into()], true);
    assert_eq!(edits.failed.get("git.branchPrefix"), Some(&a.operation));
    edits.settle(a.operation + 2, a.keys(), true);
    assert!(edits.failed.is_empty());
}
#[test]
fn provider_patch_does_not_resend_unedited_sibling() {
    let mut row = LlmProviderRecord {
        id: "X".into(),
        group_id: "G".into(),
        name: "N".into(),
        base_url: "https://old.invalid".into(),
        ..Default::default()
    };
    let frozen = ProviderBaseline::from(
        &row,
        Some(ProviderConditions {
            rename: "n".into(),
            address: "a".into(),
            complete: "c".into(),
        }),
    );
    row.name = "New".into();
    assert_eq!(
        frozen.patch(&row),
        Some(json!({"selection":{"expected":"n","id":"X","groupId":"G"},"name":"New"}))
    );
    row.name = "N".into();
    row.base_url = "https://new.invalid".into();
    assert_eq!(
        frozen.patch(&row),
        Some(json!({"selection":{"expected":"a","id":"X","groupId":"G"},"baseUrl":row.base_url}))
    );
    row.id = "Y".into();
    assert_eq!(frozen.patch(&row), None);
}

#[tokio::test]
async fn provider_save_advances_only_its_confirmed_fields_and_stops_after_conflict() {
    use provider_save::{Outcome, ProviderSave, Writes};
    let home = tempfile::tempdir().unwrap();
    let rpc = connect(home.path()).await;
    let other = connect(home.path()).await;
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 1;
    });
    rpc.llm_provider_add(json!({"channelId":"openai-compatible","provider":"openai","authMethod":"api_key","name":"A","baseUrl":"https://a.invalid/v1","model":"m"})).await.unwrap();
    refresh_providers_and_catalog(&rpc, &bridge).await;
    let state = bridge.snapshot();
    let mut row = state.providers[0].clone();
    let source = state.edits.source;
    let mut basis = ProviderBaseline::capture(&row, state.edits.catalog.clone(), false);
    let start = basis.clone();
    for (op, name, url) in [
        ("one", "B", "https://a.invalid/v1"),
        ("two", "C", "https://a.invalid/v1"),
        ("three", "C", "https://b.invalid/v1"),
        ("four", "C", "https://a.invalid/v1"),
        ("five", "A", "https://a.invalid/v1"),
    ] {
        row.name = name.into();
        row.base_url = url.into();
        let edit = ProviderSave {
            source,
            operation: op.into(),
            original: Some(basis.clone()),
        };
        bridge.update_snapshot(|s| {
            assert!(Writes::admit(s, &row, &edit));
            assert!(!Writes::admit(s, &row, &edit));
        });
        provider_save::save(&rpc, &bridge, row.clone(), edit).await;
        let current = bridge.snapshot();
        let (ack, result) = &current.edits.providers.results[&row.id];
        assert_eq!(op, ack);
        let Outcome::Confirmed(next) = result else {
            panic!("unconfirmed {op}")
        };
        assert_eq!((&next.name, &next.url), (&row.name, &row.base_url));
        assert_eq!(next.patch(&row), None);
        basis = next.as_ref().clone();
    }
    let external = directory(&other).await.unwrap();
    let external_name = external.selection.conditions[&row.id].rename.clone();
    other.checked_request::<peer_contract::registry::ProviderApply>(json!({
        "selection":{"id":row.id,"groupId":row.group_id,"expected":external_name},"name":"Another"
    })).await.unwrap();
    refresh_providers_and_catalog(&rpc, &bridge).await;
    row.name = "Keep draft".into();
    let edit = ProviderSave {
        source,
        operation: "old".into(),
        original: Some(basis),
    };
    bridge.update_snapshot(|s| assert!(Writes::admit(s, &row, &edit)));
    provider_save::save(&rpc, &bridge, row.clone(), edit.clone()).await;
    assert_eq!(
        bridge.snapshot().edits.providers.results[&row.id].1,
        Outcome::Rejected
    );
    assert_eq!(bridge.snapshot().providers[0].name, "Another");
    bridge.update_snapshot(|s| {
        assert!(Writes::admit(s, &row, &edit));
        Writes::finish(s, Outcome::Unknown);
        assert!(!Writes::admit(s, &row, &edit));
    });
    refresh_providers_and_catalog(&other, &bridge).await;
    provider_save::save(&rpc, &bridge, row.clone(), edit.clone()).await;
    bridge.update_snapshot(|s| assert!(!Writes::admit(s, &row, &edit)));
    assert!(bridge.snapshot().edits.providers.results.is_empty());
    assert_eq!(bridge.snapshot().providers[0].name, "Another");
    assert_eq!(start.name, "A");
}

#[tokio::test]
async fn provider_disconnect_and_revocation_invalidate_pending_before_late_reply() {
    use provider_save::{Outcome, ProviderSave, Writes};
    let home = tempfile::tempdir().unwrap();
    let rpc = connect(home.path()).await;
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 1;
    });
    rpc.llm_provider_add(json!({"channelId":"openai-compatible","provider":"openai","authMethod":"api_key","name":"A","baseUrl":"https://a.invalid/v1","model":"m"})).await.unwrap();
    refresh_providers_and_catalog(&rpc, &bridge).await;
    let state = bridge.snapshot();
    let mut row = state.providers[0].clone();
    let edit = ProviderSave {
        source: state.edits.source,
        operation: "stale".into(),
        original: Some(ProviderBaseline::capture(
            &row,
            state.edits.catalog.clone(),
            false,
        )),
    };
    row.name = "B".into();
    bridge.update_snapshot(|s| assert!(Writes::admit(s, &row, &edit)));
    let request = provider_save::save(&rpc, &bridge, row.clone(), edit.clone());
    tokio::pin!(request);
    std::future::poll_fn(|cx| {
        assert!(request.as_mut().poll(cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    // The pinned future owns the directory lane until the test resumes it.
    // Send a read barrier directly on the same connection, outside that lane.
    let _ = rpc
        .inner()
        .read_directory(edit.source.connection)
        .await
        .unwrap();
    bridge.update_snapshot(|s| install_directory(s, None));
    assert!(bridge.snapshot().providers.is_empty());
    assert_eq!(
        bridge.snapshot().edits.providers.results[&row.id].1,
        Outcome::Unknown
    );
    bridge.update_snapshot(|s| s.connected = false);
    request.await;
    assert!(bridge.snapshot().edits.providers.results.is_empty());
    assert!(bridge.snapshot().settings_saved.is_none());
    assert!(bridge.snapshot().providers.is_empty());
}

// Old-client preconditions from all three original regressions must remain
// rejected even with a well-formed request and an existing selection stamp.
#[tokio::test]
async fn original_edits_legacy_changes_have_no_implicit_write_authority() {
    use peer_core_rpc::{LocalCoreError, LocalCoreEvent};
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("llm-providers.json");
    let rpc = connect(home.path()).await;
    let mut events = rpc.subscribe_events().with_state_changes(false);
    let add = || {
        rpc.llm_provider_add(json!({"channelId":"openai-compatible","provider":"openai","authMethod":"api_key","name":"A","baseUrl":"https://a.invalid/v1","model":"m"}))
    };
    let denied = |e: LocalCoreError| {
        assert!(
            matches!(e,LocalCoreError::Rpc(ref x) if x.code==-32600 && x.message=="CONDITIONAL_EDIT_REQUIRED"),
            "{e:?}"
        );
    };
    for _ in 0..2 {
        denied(add().await.unwrap_err());
        assert!(!path.exists());
    }
    let config = json!({"version":2,
        "channels":(["N","X"].map(|k|json!({"id":k,"provider":"openai","channelId":"openai-compatible","name":k,"baseUrl":"https://example.invalid/v1","authMethod":"api_key"}))),
        "models":[{"id":"N","groupId":"N","model":"n","isDefault":true,"enabled":true},
        {"id":"X","groupId":"X","model":"x","isDefault":false,"enabled":true}]});
    std::fs::write(&path, config.to_string()).unwrap();
    let original = || {
        (
            std::fs::read(&path).unwrap(),
            std::fs::metadata(&path).unwrap().modified().unwrap(),
        )
    };
    let before = original();
    let read = directory(&rpc).await.unwrap();
    assert!(read.catalog.is_none());
    denied(rpc.llm_provider_remove("X").await.unwrap_err());
    assert_eq!(before, original());
    denied(
        rpc.llm_provider_add_model("X", json!({"model":"y"}))
            .await
            .unwrap_err(),
    );
    assert_eq!(before, original());
    std::fs::write(&path,json!({"version":2,"channels":[{"id":"g","name":"A","channelId":"openai-compatible","provider":"openai","authMethod":"api_key","baseUrl":"https://a.invalid/v1"}],"models":[{"id":"m","groupId":"g","model":"m","isDefault":true,"enabled":true}]}).to_string()).unwrap();
    let before = original();
    let read = directory(&rpc).await.unwrap();
    denied(rpc.checked_request::<peer_contract::registry::ProviderApply>(json!({
        "selection":{"id":"m","groupId":"g","expected":read.selection.conditions["m"].rename},"name":"Another"
    })).await.unwrap_err());
    assert_eq!(before, original());
    assert!(directory(&rpc).await.unwrap().catalog.is_none());
    while let Ok(e) = events.try_recv() {
        assert!(
            !matches!(e, LocalCoreEvent::Notification{method,..} if method==peer_contract::registry::LLM_PROVIDERS_CHANGED)
        );
    }
    println!(
        "default legacy add*2 remove add_model applyChanges denied, missing root intact, existing bytes + mtime unchanged, notifications=0"
    );
}
