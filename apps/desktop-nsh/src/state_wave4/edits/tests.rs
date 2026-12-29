use super::*;
use peer_contract::directory::{
    Change, DirectoryMutation, DirectoryView, Outcome as Reply, Version,
};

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
    connected(engine, home).await
}

async fn connected(engine: std::sync::Arc<CoreEngine>, home: &std::path::Path) -> PeerRpcClient {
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
    let (engine, home) = peer_core_rpc::server::isolated_model_edits(true);
    let file = home.join("llm-providers.json");
    let rpc = connected(engine.clone(), &home).await;
    let other = connected(engine, &home).await;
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
    other_change(&other, Change::RemoveRow {}).await;
    let y = other_change(&other, Change::AddModel { model: "y".into() }).await;
    assert!(!y.is_empty());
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
    let (engine, home) = peer_core_rpc::server::isolated_model_edits(false);
    let rpc = connected(engine.clone(), &home).await;
    let other = connected(engine, &home).await;
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 1;
    });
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
    other_change(
        &other,
        Change::Rename {
            name: "Another".into(),
        },
    )
    .await;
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
    let (engine, home) = peer_core_rpc::server::isolated_model_edits(false);
    let rpc = connected(engine.clone(), &home).await;
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 1;
    });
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

#[test]
fn retry_intent_enforces_exact_cause_source_and_revision_invariants() {
    let source = Source {
        client: 1,
        connection: 2,
        generation: 1,
        attachment: 3,
    };
    let rev = BTreeMap::from([("appearance.mode".into(), "rev-a".into())]);
    let mut orig = Intent::new(source);
    orig.push(&rev, "appearance.mode", json!("dark"));

    let mut snap = RuntimeSnapshot {
        connected: true,
        ..Default::default()
    };
    snap.edits.source = source;
    snap.edits.preference_capability = PreferenceCapability::Conditional;
    snap.edits.revisions = rev.clone();

    // Non-retryable causes must NEVER permit same-value retry.
    for kind in [
        FailureKind::InvalidInput,
        FailureKind::Conflict,
        FailureKind::Unsupported,
        FailureKind::Unauthorized,
        FailureKind::Unknown,
    ] {
        let failure = PreferenceFailure {
            op: orig.operation,
            kind,
            source,
            fields: orig.keys(),
            message: "err".into(),
            retry: Some(Box::new(orig.clone())),
        };
        assert!(
            failure.retry_intent(&snap).is_none(),
            "non-retryable {kind:?} must never allow retry"
        );
    }

    // TransientNotWritten permits ONE safe retry ONLY on same live source & matching rev.
    let failure = PreferenceFailure {
        op: orig.operation,
        kind: FailureKind::TransientNotWritten,
        source,
        fields: orig.keys(),
        message: "busy".into(),
        retry: Some(Box::new(orig.clone())),
    };
    let retry = failure
        .retry_intent(&snap)
        .expect("transient uncommitted failure on matching live source allows retry");
    assert_ne!(retry.operation, orig.operation);
    assert_eq!(retry.source, source);
    assert_eq!(retry.changes, orig.changes);

    // Rev change, source change, disconnect, or newer queued write immediately revokes retry.
    let mut moved_rev = snap.clone();
    moved_rev
        .edits
        .revisions
        .insert("appearance.mode".into(), "rev-b".into());
    assert!(failure.retry_intent(&moved_rev).is_none());

    let mut moved_source = snap.clone();
    moved_source.edits.source.connection = 3;
    assert!(failure.retry_intent(&moved_source).is_none());

    let mut disconnected = snap.clone();
    disconnected.connected = false;
    assert!(failure.retry_intent(&disconnected).is_none());

    let mut queued = snap.clone();
    queued
        .edits
        .queued_writer
        .insert("appearance.mode".into(), retry.operation);
    assert!(failure.retry_intent(&queued).is_none());
}

#[test]
fn clear_abandoned_failures_and_theme_intent_chain_invariants() {
    let source = Source {
        client: 1,
        connection: 1,
        generation: 1,
        attachment: 0,
    };
    let mut snap = RuntimeSnapshot {
        connected: true,
        ..Default::default()
    };
    snap.edits.source = source;
    snap.edits
        .revisions
        .insert("appearance.mode".into(), "rev-0".into());

    // Rapid double theme_intent shares a single predecessor chain.
    let first = theme_intent(&mut snap, SettingsAppearanceMode::Dark);
    let second = theme_intent(&mut snap, SettingsAppearanceMode::Light);
    assert!(first.predecessors.is_empty());
    assert_eq!(
        second.predecessors.get("appearance.mode"),
        Some(&first.operation)
    );
    assert_eq!(
        snap.edits.queued_writer.get("appearance.mode"),
        Some(&second.operation)
    );

    // Settled failure clears on Settings close without touching in-flight or unrelated errors.
    snap.edits.settle(first.operation, first.keys(), false);
    assert!(snap.edits.settled >= first.operation);
    snap.command_error = Some("conflict".into());
    snap.edits.preference_failure = Some(PreferenceFailure {
        op: first.operation,
        kind: FailureKind::Conflict,
        source,
        fields: first.keys(),
        message: "conflict".into(),
        retry: None,
    });
    // Mark a second op as still in-flight (> settled)
    snap.edits
        .failed
        .insert("appearance.diffStyle".into(), second.operation + 10);
    clear_abandoned_failures(&mut snap);
    assert!(!snap.edits.failed.contains_key("appearance.mode"));
    assert!(snap.edits.failed.contains_key("appearance.diffStyle"));
    assert!(snap.edits.preference_failure.is_none());
    assert!(snap.command_error.is_none());

    // Unrelated domain command_error must not be cleared.
    snap.command_error = Some("provider error".into());
    clear_abandoned_failures(&mut snap);
    assert_eq!(snap.command_error.as_deref(), Some("provider error"));
}

#[derive(Clone, Default)]
struct R2WireCounters {
    read_for_edit: usize,
    client_sent_apply: usize,
    server_received_apply: usize,
    server_committed_apply: usize,
    provider_mutate_sent: usize,
    provider_mutate_committed: usize,
}

#[derive(Clone)]
enum R2ApplyFault {
    DisconnectBeforeForward {
        nth: usize,
    },
    DropBeforeForward {
        nth: usize,
    },
    DropReplyAfterCommit {
        nth: usize,
    },
    CorruptOperation {
        nth: usize,
    },
    CorruptFields {
        nth: usize,
    },
    CorruptLeafValue {
        nth: usize,
        field: &'static str,
        value: Value,
    },
    StripRevision {
        nth: usize,
        field: &'static str,
    },
    HoldBeforeError {
        nth: usize,
        reached: Arc<tokio::sync::Notify>,
        gate: Arc<tokio::sync::Notify>,
        code: i64,
        message: &'static str,
    },
    HoldReplyAfterCommit {
        nth: usize,
        reached: Arc<tokio::sync::Notify>,
        gate: Arc<tokio::sync::Notify>,
    },
}

#[derive(Clone, Default)]
struct R2ProxyFaults {
    read_for_edit_error: Option<(i64, &'static str)>,
    fail_next_read_for_edit: Option<(i64, &'static str)>,
    settings_get_error: Option<(i64, &'static str)>,
    apply_faults: Vec<R2ApplyFault>,
}

struct R2DirectoryMock {
    home: std::path::PathBuf,
    scope: String,
    name: String,
    base_url: String,
    next_operation: u32,
    seq: u64,
    reject_next_mutate: bool,
}

impl R2DirectoryMock {
    fn new(home: std::path::PathBuf, name: &str) -> Self {
        let m = Self {
            home,
            scope: "scope-r2-real-provider".into(),
            name: name.into(),
            base_url: "https://alpha.invalid/v1".into(),
            next_operation: 1,
            seq: 1,
            reject_next_mutate: false,
        };
        m.write_disk();
        m
    }

    fn write_disk(&self) {
        let doc = json!({
            "version": 2,
            "channels": [{
                "id": "g1",
                "name": self.name,
                "channelId": "openai-compatible",
                "provider": "openai",
                "authMethod": "api_key",
                "baseUrl": self.base_url
            }],
            "models": [{
                "id": "m1",
                "groupId": "g1",
                "model": "fixture-a",
                "isDefault": true,
                "enabled": true
            }]
        });
        std::fs::write(self.home.join("llm-providers.json"), doc.to_string()).unwrap();
    }

    fn fresh_ref(&mut self, prefix: &str) -> String {
        self.seq += 1;
        format!("{prefix}-{}", self.seq)
    }

    fn read_view(&mut self) -> peer_contract::directory::DirectoryView {
        use peer_contract::directory::{
            Action, Conditions, DirectoryGroup, DirectoryRow, DirectoryView, Version,
        };
        let create = self.fresh_ref("cr");
        let g_complete = self.fresh_ref("gc");
        let g_rename = self.fresh_ref("gr");
        let g_addr = self.fresh_ref("ga");
        let r_complete = self.fresh_ref("rc");
        let r_rename = self.fresh_ref("rr");
        let r_addr = self.fresh_ref("ra");
        DirectoryView::Conditional {
            version: Version::V1,
            scope: self.scope.clone(),
            next_operation: self.next_operation,
            actions: vec![
                Action::Rename,
                Action::Address,
                Action::EditChannel,
                Action::ChangeModel,
                Action::AddModel,
                Action::RemoveRow,
                Action::RemoveGroup,
                Action::Create,
            ],
            create,
            groups: vec![DirectoryGroup {
                id: "g1".into(),
                name: self.name.clone(),
                channel_id: "openai-compatible".into(),
                base_url: self.base_url.clone(),
                auth_method: "api_key".into(),
                conditions: Conditions {
                    complete: Some(g_complete),
                    rename: Some(g_rename),
                    address: Some(g_addr),
                },
                rows: vec![DirectoryRow {
                    id: "m1".into(),
                    model: "fixture-a".into(),
                    is_default: true,
                    conditions: Conditions {
                        complete: Some(r_complete),
                        rename: Some(r_rename),
                        address: Some(r_addr),
                    },
                }],
            }],
        }
    }

    fn mutate(
        &mut self,
        req: &peer_contract::directory::DirectoryMutation,
    ) -> peer_contract::directory::DirectoryResult {
        use peer_contract::directory::{
            Change, Conditions, DirectoryGroup, DirectoryResult, DirectoryRow, Effects,
            Outcome as DirOutcome, Reason,
        };
        self.next_operation += 1;
        if self.reject_next_mutate {
            self.reject_next_mutate = false;
            return DirectoryResult {
                version: req.version,
                scope: req.scope.clone(),
                operation: req.operation,
                target: req.target.clone(),
                action: req.change.action(),
                outcome: DirOutcome::Rejected {
                    reason: Reason::Stale,
                },
            };
        }
        let outcome = match &req.change {
            Change::Rename { name } => {
                self.name.clone_from(name);
                self.write_disk();
                let g_rename = self.fresh_ref("gr-next");
                let r_rename = self.fresh_ref("rr-next");
                DirOutcome::Committed {
                    effects: Box::new(Effects {
                        group_id: "g1".into(),
                        added: vec![],
                        removed: vec![],
                        changed: vec!["m1".into()],
                        defaults: vec!["m1".into()],
                        group: Some(DirectoryGroup {
                            id: "g1".into(),
                            name: self.name.clone(),
                            channel_id: "openai-compatible".into(),
                            base_url: self.base_url.clone(),
                            auth_method: "api_key".into(),
                            conditions: Conditions {
                                complete: None,
                                rename: Some(g_rename),
                                address: None,
                            },
                            rows: vec![DirectoryRow {
                                id: "m1".into(),
                                model: "fixture-a".into(),
                                is_default: true,
                                conditions: Conditions {
                                    complete: None,
                                    rename: Some(r_rename),
                                    address: None,
                                },
                            }],
                        }),
                        compensation: None,
                    }),
                }
            }
            _ => DirOutcome::Rejected {
                reason: Reason::Unsupported,
            },
        };
        DirectoryResult {
            version: req.version,
            scope: req.scope.clone(),
            operation: req.operation,
            target: req.target.clone(),
            action: req.change.action(),
            outcome,
        }
    }
}

struct R2Tap {
    counters: std::sync::Mutex<R2WireCounters>,
    faults: std::sync::Mutex<R2ProxyFaults>,
    directory: std::sync::Mutex<Option<R2DirectoryMock>>,
}

impl R2Tap {
    fn new(faults: R2ProxyFaults, directory: Option<R2DirectoryMock>) -> Arc<Self> {
        Arc::new(Self {
            counters: std::sync::Mutex::new(R2WireCounters::default()),
            faults: std::sync::Mutex::new(faults),
            directory: std::sync::Mutex::new(directory),
        })
    }

    fn counts(&self) -> R2WireCounters {
        self.counters.lock().unwrap().clone()
    }

    fn set_faults(&self, faults: R2ProxyFaults) {
        *self.faults.lock().unwrap() = faults;
    }
}

async fn seed_r2_engine_with_diff(
    home: &std::path::Path,
    mode: &str,
    diff_style: Option<Option<&str>>,
) -> Arc<CoreEngine> {
    let engine = CoreEngine::new(
        CoreServerConfig::new(env!("CARGO_PKG_VERSION"), home.into()),
        Default::default(),
        None,
    )
    .unwrap();
    let (a, b) = tokio::io::duplex(256 * 1024);
    let (sr, sw) = tokio::io::split(a);
    tokio::spawn(serve_connection(Arc::clone(&engine), sr, sw));
    let (cr, cw) = tokio::io::split(b);
    let rpc = PeerRpcClient::from_client(
        LocalCoreClient::connect_io(
            cr,
            cw,
            LocalCoreClientConfig::new(home).with_heartbeat_interval(None),
        )
        .await
        .unwrap(),
    );
    rpc.update_settings_patch(json!({ "locale": "zh-CN" }))
        .await
        .unwrap();
    let rev = read(&rpc).await.unwrap().revisions;
    let mut pairs: Vec<(&str, Value)> = vec![
        ("appearance.mode", json!(mode)),
        ("git.branchPrefix", json!("base/")),
    ];
    if let Some(Some(style)) = diff_style {
        pairs.push(("appearance.diffStyle", json!(style)));
    }
    let changes = pairs
        .into_iter()
        .map(|(field, val)| PreferenceChange {
            field: field.into(),
            expected: rev[field].clone(),
            change: PreferenceAction::Set(serde_json::from_value(val).unwrap()),
        })
        .collect();
    let _ = rpc
        .call::<peer_contract::registry::ApplyPreferences>(&ApplyPreferencesParams {
            operation: "r2-seed".into(),
            changes,
        })
        .await
        .unwrap();
    if matches!(diff_style, Some(None)) {
        let path = home.join("settings.json");
        let mut doc: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        doc["appearance"]["diffStyle"] = Value::Null;
        std::fs::write(&path, serde_json::to_vec_pretty(&doc).unwrap()).unwrap();
    }
    engine
}

async fn seed_r2_engine(home: &std::path::Path, mode: &str) -> Arc<CoreEngine> {
    seed_r2_engine_with_diff(home, mode, Some(Some("unified"))).await
}

fn read_raw_settings_file(home: &std::path::Path) -> Value {
    let raw = std::fs::read_to_string(home.join("settings.json")).unwrap();
    serde_json::from_str(&raw).unwrap()
}

async fn connect_tapped(
    engine: Arc<CoreEngine>,
    home: &std::path::Path,
    tap: Arc<R2Tap>,
    timeout: std::time::Duration,
) -> PeerRpcClient {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let (client_end, tap_client_end) = tokio::io::duplex(512 * 1024);
    let (tap_server_end, server_end) = tokio::io::duplex(512 * 1024);
    let (srv_r, srv_w) = tokio::io::split(server_end);
    tokio::spawn(serve_connection(engine, srv_r, srv_w));

    let (c_read, c_write) = tokio::io::split(tap_client_end);
    let (s_read, s_write) = tokio::io::split(tap_server_end);
    let c_write = Arc::new(tokio::sync::Mutex::new(c_write));
    let s_write = Arc::new(tokio::sync::Mutex::new(s_write));
    let pending: Arc<std::sync::Mutex<std::collections::HashMap<Value, (String, usize)>>> =
        Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
    let drop_notify = Arc::new(tokio::sync::Notify::new());

    {
        let tap = Arc::clone(&tap);
        let c_write = Arc::clone(&c_write);
        let s_write = Arc::clone(&s_write);
        let pending = Arc::clone(&pending);
        let drop_c2s = Arc::clone(&drop_notify);
        tokio::spawn(async move {
            let mut lines = BufReader::new(c_read).lines();
            loop {
                let next = tokio::select! {
                    biased;
                    _ = drop_c2s.notified() => break,
                    line = lines.next_line() => line,
                };
                let Ok(Some(line)) = next else {
                    break;
                };
                if line.trim().is_empty() {
                    continue;
                }
                let Ok(val) = serde_json::from_str::<Value>(&line) else {
                    let mut w = s_write.lock().await;
                    if w.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                        break;
                    }
                    let _ = w.flush().await;
                    continue;
                };
                let method = val
                    .get("method")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let id = val.get("id").cloned();

                if method == peer_contract::registry::READ_DIRECTORY
                    && let Some(req_id) = id.clone()
                {
                    let maybe_view = tap
                        .directory
                        .lock()
                        .unwrap()
                        .as_mut()
                        .map(R2DirectoryMock::read_view);
                    if let Some(view) = maybe_view {
                        let resp = json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "result": view,
                        });
                        let mut w = c_write.lock().await;
                        let _ = w.write_all(format!("{resp}\n").as_bytes()).await;
                        let _ = w.flush().await;
                        continue;
                    }
                }

                if method == peer_contract::registry::MUTATE_DIRECTORY
                    && let Some(req_id) = id.clone()
                {
                    let maybe_res = {
                        let mut dir_guard = tap.directory.lock().unwrap();
                        dir_guard.as_mut().map(|dir| {
                            let req: peer_contract::directory::DirectoryMutation =
                                serde_json::from_value(val["params"].clone()).unwrap();
                            dir.mutate(&req)
                        })
                    };
                    if let Some(res) = maybe_res {
                        {
                            let mut c = tap.counters.lock().unwrap();
                            c.provider_mutate_sent += 1;
                            if matches!(
                                res.outcome,
                                peer_contract::directory::Outcome::Committed { .. }
                            ) {
                                c.provider_mutate_committed += 1;
                            }
                        }
                        let resp = json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "result": res,
                        });
                        let mut w = c_write.lock().await;
                        let _ = w.write_all(format!("{resp}\n").as_bytes()).await;
                        let _ = w.flush().await;
                        continue;
                    }
                }

                if method == peer_contract::registry::READ_PREFERENCES {
                    tap.counters.lock().unwrap().read_for_edit += 1;
                    let injected = {
                        let mut f = tap.faults.lock().unwrap();
                        f.fail_next_read_for_edit.take().or(f.read_for_edit_error)
                    };
                    if let Some((code, msg)) = injected
                        && let Some(req_id) = id
                    {
                        let resp = json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "error": { "code": code, "message": msg }
                        });
                        let mut w = c_write.lock().await;
                        let _ = w.write_all(format!("{resp}\n").as_bytes()).await;
                        let _ = w.flush().await;
                        continue;
                    }
                }

                if method == peer_contract::registry::SETTINGS_GET {
                    let injected = tap.faults.lock().unwrap().settings_get_error;
                    if let Some((code, msg)) = injected
                        && let Some(req_id) = id
                    {
                        let resp = json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "error": { "code": code, "message": msg }
                        });
                        let mut w = c_write.lock().await;
                        let _ = w.write_all(format!("{resp}\n").as_bytes()).await;
                        let _ = w.flush().await;
                        continue;
                    }
                }

                if method == peer_contract::registry::APPLY_PREFERENCES {
                    let nth = {
                        let mut c = tap.counters.lock().unwrap();
                        c.client_sent_apply += 1;
                        c.client_sent_apply
                    };
                    let faults = tap.faults.lock().unwrap().apply_faults.clone();
                    let mut handled = false;
                    let mut cut = false;
                    for fault in faults {
                        match fault {
                            R2ApplyFault::DisconnectBeforeForward { nth: target }
                                if target == nth =>
                            {
                                cut = true;
                                handled = true;
                                break;
                            }
                            R2ApplyFault::DropBeforeForward { nth: target } if target == nth => {
                                handled = true;
                                break;
                            }
                            R2ApplyFault::HoldBeforeError {
                                nth: target,
                                reached,
                                gate,
                                code,
                                message,
                            } if target == nth => {
                                let cw = Arc::clone(&c_write);
                                let req_id = id.clone();
                                tokio::spawn(async move {
                                    reached.notify_one();
                                    gate.notified().await;
                                    if let Some(req_id) = req_id {
                                        let resp = json!({
                                            "jsonrpc": "2.0",
                                            "id": req_id,
                                            "error": { "code": code, "message": message }
                                        });
                                        let mut w = cw.lock().await;
                                        let _ = w.write_all(format!("{resp}\n").as_bytes()).await;
                                        let _ = w.flush().await;
                                    }
                                });
                                handled = true;
                                break;
                            }
                            _ => {}
                        }
                    }
                    if cut {
                        drop_c2s.notify_waiters();
                        break;
                    }
                    if handled {
                        continue;
                    }
                    if let Some(req_id) = id {
                        pending
                            .lock()
                            .unwrap()
                            .insert(req_id, (method.clone(), nth));
                    }
                    tap.counters.lock().unwrap().server_received_apply += 1;
                } else if let Some(req_id) = id {
                    pending.lock().unwrap().insert(req_id, (method, 0));
                }

                let mut w = s_write.lock().await;
                if w.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                    break;
                }
                let _ = w.flush().await;
            }
            drop_c2s.notify_waiters();
        });
    }

    {
        let tap = Arc::clone(&tap);
        let c_write = Arc::clone(&c_write);
        let pending = Arc::clone(&pending);
        let drop_s2c = Arc::clone(&drop_notify);
        tokio::spawn(async move {
            let mut lines = BufReader::new(s_read).lines();
            loop {
                let next = tokio::select! {
                    biased;
                    _ = drop_s2c.notified() => break,
                    line = lines.next_line() => line,
                };
                let Ok(Some(line)) = next else {
                    break;
                };
                if line.trim().is_empty() {
                    continue;
                }
                let Ok(mut val) = serde_json::from_str::<Value>(&line) else {
                    let mut w = c_write.lock().await;
                    if w.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                        break;
                    }
                    let _ = w.flush().await;
                    continue;
                };
                let entry = val
                    .get("id")
                    .and_then(|id| pending.lock().unwrap().remove(id));
                if let Some((method, nth)) = entry
                    && method == peer_contract::registry::APPLY_PREFERENCES
                {
                    if val.get("result").is_some() {
                        tap.counters.lock().unwrap().server_committed_apply += 1;
                    }
                    let faults = tap.faults.lock().unwrap().apply_faults.clone();
                    let mut drop_reply = false;
                    let mut hold_gate: Option<(
                        Arc<tokio::sync::Notify>,
                        Arc<tokio::sync::Notify>,
                    )> = None;
                    for fault in faults {
                        match fault {
                            R2ApplyFault::DropReplyAfterCommit { nth: target } if target == nth => {
                                drop_reply = true;
                            }
                            R2ApplyFault::CorruptOperation { nth: target } if target == nth => {
                                if let Some(res) = val.get_mut("result") {
                                    res["operation"] = json!("tampered-operation");
                                }
                            }
                            R2ApplyFault::CorruptFields { nth: target } if target == nth => {
                                if let Some(res) = val.get_mut("result") {
                                    res["fields"] = json!(["appearance.diffStyle"]);
                                }
                            }
                            R2ApplyFault::CorruptLeafValue {
                                nth: target,
                                field,
                                value,
                            } if target == nth => {
                                if let Some(settings) =
                                    val.pointer_mut("/result/confirmed/settings")
                                {
                                    if let Some((k, f)) = field.split_once('.') {
                                        settings[k][f] = value.clone();
                                    } else {
                                        settings[field] = value.clone();
                                    }
                                }
                            }
                            R2ApplyFault::StripRevision { nth: target, field } if target == nth => {
                                if let Some(revs) = val.pointer_mut("/result/confirmed/revisions")
                                    && let Some(obj) = revs.as_object_mut()
                                {
                                    obj.insert(field.into(), json!(""));
                                }
                            }
                            R2ApplyFault::HoldReplyAfterCommit {
                                nth: target,
                                reached,
                                gate,
                            } if target == nth => {
                                hold_gate = Some((reached, gate));
                            }
                            _ => {}
                        }
                    }
                    if drop_reply {
                        continue;
                    }
                    if let Some((reached, gate)) = hold_gate {
                        let cw = Arc::clone(&c_write);
                        let payload = format!("{val}\n");
                        tokio::spawn(async move {
                            reached.notify_one();
                            gate.notified().await;
                            let mut w = cw.lock().await;
                            let _ = w.write_all(payload.as_bytes()).await;
                            let _ = w.flush().await;
                        });
                        continue;
                    }
                }
                let mut w = c_write.lock().await;
                if w.write_all(format!("{val}\n").as_bytes()).await.is_err() {
                    break;
                }
                let _ = w.flush().await;
            }
            drop_s2c.notify_waiters();
        });
    }

    let (cr, cw) = tokio::io::split(client_end);
    PeerRpcClient::from_client(
        LocalCoreClient::connect_io(
            cr,
            cw,
            LocalCoreClientConfig::new(home)
                .with_heartbeat_interval(None)
                .with_request_timeout(timeout),
        )
        .await
        .unwrap(),
    )
}

async fn cold_read_settings(home: &std::path::Path) -> Value {
    let rpc = connect(home).await;
    let view = read(&rpc).await.unwrap();
    serde_json::to_value(&view.settings).unwrap()
}

fn make_pref_intent(bridge: &RuntimeBridge, field: &str, value: Value) -> Intent {
    let mut edit = None;
    bridge.update_snapshot(|s| {
        let mut intent = Intent::new(s.edits.source);
        intent.push(&s.edits.revisions, field, value);
        register_intent(s, &mut intent);
        edit = Some(intent);
    });
    edit.unwrap()
}

#[tokio::test]
async fn f01_same_client_reconnect_preserves_owned_failure_and_fast_reconnect_race() {
    let home = tempfile::tempdir().unwrap();
    let engine = seed_r2_engine(home.path(), "light").await;
    let reached1 = Arc::new(tokio::sync::Notify::new());
    let gate = Arc::new(tokio::sync::Notify::new());
    let tap = R2Tap::new(
        R2ProxyFaults {
            apply_faults: vec![R2ApplyFault::HoldBeforeError {
                nth: 1,
                reached: Arc::clone(&reached1),
                gate: Arc::clone(&gate),
                code: -32000,
                message: "TRANSPORT_INTERRUPTED",
            }],
            ..Default::default()
        },
        None,
    );
    let rpc = connect_tapped(
        Arc::clone(&engine),
        home.path(),
        Arc::clone(&tap),
        std::time::Duration::from_secs(4),
    )
    .await;
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 1;
        s.locale = "zh-CN".into();
    });
    hydrate_wave4_domains_rpc(&rpc, &bridge).await;

    // 1. Start op1 on gen 1 (held on wire), then fast-reconnect same client to gen 2 BEFORE op1 errors.
    let op1 = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
    let rpc_op1 = rpc.clone();
    let bridge_op1 = Arc::clone(&bridge);
    let op1_task = tokio::spawn(async move {
        handle_wave4_worker_command(
            &rpc_op1,
            &bridge_op1,
            AppCommand::SavePreferencesAt { seq: 1, edit: op1 },
        )
        .await;
    });
    reached1.notified().await;

    // Same-client fast reconnect (generation 1 -> 2, same rpc.instance()).
    bridge.update_snapshot(|s| s.generation = 2);
    let _ = Read::issue(&rpc, &bridge, true, true);
    hydrate_wave4_domains_rpc(&rpc, &bridge).await;

    // Release op1 error after reconnect while unsuperseded.
    gate.notify_one();
    op1_task.await.unwrap();
    let snap = bridge.snapshot();
    assert!(
        snap.edits.preference_failure.is_some(),
        "unsuperseded fast-reconnect error must not be swallowed or orphaned"
    );
    assert_eq!(
        snap.edits.preference_failure.as_ref().unwrap().kind,
        FailureKind::Unknown
    );
    assert!(
        snap.edits
            .preference_failure
            .as_ref()
            .unwrap()
            .retry
            .is_none()
    );
    assert!(snap.edits.owns_command_error(snap.command_error.as_deref()));
    assert!(snap.settings_saved.is_none());
    assert_eq!(snap.appearance_seq, 1);

    // 2. Another same-client reconnect (gen 2 -> 3) preserves owned preference_failure (no orphan).
    bridge.update_snapshot(|s| s.generation = 3);
    let _ = Read::issue(&rpc, &bridge, true, true);
    let snap_reconn = bridge.snapshot();
    assert!(snap_reconn.edits.preference_failure.is_some());
    assert!(
        snap_reconn
            .edits
            .owns_command_error(snap_reconn.command_error.as_deref())
    );

    // Reopen clears abandoned failure cleanly (no orphan command_error left behind).
    bridge.update_snapshot(clear_abandoned_failures);
    let snap_reopen = bridge.snapshot();
    assert!(snap_reopen.edits.preference_failure.is_none());
    assert!(snap_reopen.command_error.is_none());

    // 3. Superseded fast-reconnect race: op2 commits on gen 4 before late op_old errors -> op2 stays clean.
    hydrate_wave4_domains_rpc(&rpc, &bridge).await;
    let reached2 = Arc::new(tokio::sync::Notify::new());
    let gate2 = Arc::new(tokio::sync::Notify::new());
    let next_nth = tap.counts().client_sent_apply + 1;
    tap.set_faults(R2ProxyFaults {
        apply_faults: vec![R2ApplyFault::HoldBeforeError {
            nth: next_nth,
            reached: Arc::clone(&reached2),
            gate: Arc::clone(&gate2),
            code: -32000,
            message: "STALE_DISCONNECT",
        }],
        ..Default::default()
    });
    let op_old = make_pref_intent(&bridge, "appearance.mode", json!("system"));
    let rpc_old = rpc.clone();
    let bridge_old = Arc::clone(&bridge);
    let old_task = tokio::spawn(async move {
        handle_wave4_worker_command(
            &rpc_old,
            &bridge_old,
            AppCommand::SavePreferencesAt {
                seq: 2,
                edit: op_old,
            },
        )
        .await;
    });
    reached2.notified().await;

    bridge.update_snapshot(|s| s.generation = 4);
    let _ = Read::issue(&rpc, &bridge, true, true);
    hydrate_wave4_domains_rpc(&rpc, &bridge).await;
    let op_new = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 3,
            edit: op_new,
        },
    )
    .await;
    assert!(bridge.snapshot().settings_saved.is_some());

    gate2.notify_one();
    old_task.await.unwrap();
    let final_snap = bridge.snapshot();
    assert!(
        final_snap.edits.preference_failure.is_none(),
        "superseded stale error must not overwrite newer committed op"
    );
    assert!(final_snap.command_error.is_none());
    assert!(final_snap.settings_saved.is_some());
    assert_eq!(
        cold_read_settings(home.path()).await["appearance"]["mode"],
        "dark"
    );
}

#[tokio::test]
async fn f02_pre_commit_disconnect_isolated_counts_refresh_reopen_and_new_selection() {
    let home = tempfile::tempdir().unwrap();
    let engine = seed_r2_engine(home.path(), "light").await;
    let tap = R2Tap::new(
        R2ProxyFaults {
            apply_faults: vec![R2ApplyFault::DisconnectBeforeForward { nth: 1 }],
            ..Default::default()
        },
        None,
    );
    let rpc1 = connect_tapped(
        Arc::clone(&engine),
        home.path(),
        Arc::clone(&tap),
        std::time::Duration::from_secs(4),
    )
    .await;
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 1;
        s.locale = "zh-CN".into();
    });
    // Use unbound preference refresh here because this test intentionally reconnects
    // with a fresh replacement PeerRpcClient instance (`rpc2`) after the transport cut.
    refresh(&rpc1, &bridge).await;
    let reads_before = tap.counts().read_for_edit;

    let edit1 = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
    handle_wave4_worker_command(
        &rpc1,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 1,
            edit: edit1,
        },
    )
    .await;
    let c1 = tap.counts();
    assert_eq!(c1.client_sent_apply, 1);
    assert_eq!(c1.server_received_apply, 0);
    assert_eq!(c1.server_committed_apply, 0);
    let s1 = bridge.snapshot();
    assert_eq!(
        s1.edits.preference_failure.as_ref().map(|f| f.kind),
        Some(FailureKind::Unknown)
    );
    assert!(
        s1.edits
            .preference_failure
            .as_ref()
            .unwrap()
            .retry
            .is_none()
    );
    assert!(s1.settings_saved.is_none());
    assert_eq!(
        cold_read_settings(home.path()).await["appearance"]["mode"],
        "light"
    );

    // Reconnect + RefreshSettings: read count increments, 0 automatic retries.
    tap.set_faults(R2ProxyFaults::default());
    let rpc2 = connect_tapped(
        Arc::clone(&engine),
        home.path(),
        Arc::clone(&tap),
        std::time::Duration::from_secs(4),
    )
    .await;
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 2;
    });
    handle_wave4_worker_command(&rpc2, &bridge, AppCommand::RefreshSettings).await;
    let c2 = tap.counts();
    assert!(c2.read_for_edit > reads_before);
    assert_eq!(c2.client_sent_apply, 1);
    assert_eq!(c2.server_committed_apply, 0);

    // Reopen + explicit new selection commits cleanly.
    bridge.update_snapshot(clear_abandoned_failures);
    assert!(bridge.snapshot().edits.preference_failure.is_none());
    let edit2 = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
    handle_wave4_worker_command(
        &rpc2,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 2,
            edit: edit2,
        },
    )
    .await;
    let c3 = tap.counts();
    assert_eq!(c3.client_sent_apply, 2);
    assert_eq!(c3.server_received_apply, 1);
    assert_eq!(c3.server_committed_apply, 1);
    assert!(bridge.snapshot().settings_saved.is_some());
    assert!(bridge.snapshot().command_error.is_none());
    assert_eq!(
        cold_read_settings(home.path()).await["appearance"]["mode"],
        "dark"
    );
}

#[tokio::test]
async fn f02_uncommitted_timeout_isolated_counts_refresh_reopen_and_new_selection() {
    let home = tempfile::tempdir().unwrap();
    let engine = seed_r2_engine(home.path(), "light").await;
    let tap = R2Tap::new(
        R2ProxyFaults {
            apply_faults: vec![R2ApplyFault::DropBeforeForward { nth: 1 }],
            ..Default::default()
        },
        None,
    );
    let rpc = connect_tapped(
        Arc::clone(&engine),
        home.path(),
        Arc::clone(&tap),
        std::time::Duration::from_millis(250),
    )
    .await;
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 1;
        s.locale = "zh-CN".into();
    });
    hydrate_wave4_domains_rpc(&rpc, &bridge).await;

    let edit1 = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 1,
            edit: edit1,
        },
    )
    .await;
    let c1 = tap.counts();
    assert_eq!(c1.client_sent_apply, 1);
    assert_eq!(c1.server_received_apply, 0);
    assert_eq!(c1.server_committed_apply, 0);
    let s1 = bridge.snapshot();
    assert_eq!(
        s1.edits.preference_failure.as_ref().map(|f| f.kind),
        Some(FailureKind::Unknown)
    );
    assert!(
        s1.edits
            .preference_failure
            .as_ref()
            .unwrap()
            .retry
            .is_none()
    );
    assert!(s1.settings_saved.is_none());
    assert_eq!(
        cold_read_settings(home.path()).await["appearance"]["mode"],
        "light"
    );

    // Explicit refresh: reads Core without re-sending applyChanges.
    tap.set_faults(R2ProxyFaults::default());
    let reads_mid = tap.counts().read_for_edit;
    handle_wave4_worker_command(&rpc, &bridge, AppCommand::RefreshSettings).await;
    let c2 = tap.counts();
    assert_eq!(c2.read_for_edit, reads_mid + 1);
    assert_eq!(c2.client_sent_apply, 1);
    assert_eq!(c2.server_committed_apply, 0);

    // Reopen clears failure; explicit new selection commits.
    bridge.update_snapshot(clear_abandoned_failures);
    assert!(bridge.snapshot().edits.preference_failure.is_none());
    assert!(bridge.snapshot().command_error.is_none());
    let edit2 = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 2,
            edit: edit2,
        },
    )
    .await;
    let c3 = tap.counts();
    assert_eq!(c3.client_sent_apply, 2);
    assert_eq!(c3.server_received_apply, 1);
    assert_eq!(c3.server_committed_apply, 1);
    assert!(bridge.snapshot().settings_saved.is_some());
    assert_eq!(
        cold_read_settings(home.path()).await["appearance"]["mode"],
        "dark"
    );
}

#[tokio::test]
async fn f02_post_commit_timeout_isolated_counts_refresh_reopen_and_new_selection() {
    let home = tempfile::tempdir().unwrap();
    let engine = seed_r2_engine(home.path(), "light").await;
    let tap = R2Tap::new(
        R2ProxyFaults {
            apply_faults: vec![R2ApplyFault::DropReplyAfterCommit { nth: 1 }],
            ..Default::default()
        },
        None,
    );
    let rpc = connect_tapped(
        Arc::clone(&engine),
        home.path(),
        Arc::clone(&tap),
        std::time::Duration::from_millis(250),
    )
    .await;
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 1;
        s.locale = "zh-CN".into();
    });
    hydrate_wave4_domains_rpc(&rpc, &bridge).await;

    let edit1 = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 1,
            edit: edit1,
        },
    )
    .await;
    let c1 = tap.counts();
    assert_eq!(c1.client_sent_apply, 1);
    assert_eq!(c1.server_received_apply, 1);
    assert_eq!(c1.server_committed_apply, 1);
    let s1 = bridge.snapshot();
    assert_eq!(
        s1.edits.preference_failure.as_ref().map(|f| f.kind),
        Some(FailureKind::Unknown)
    );
    assert!(
        s1.edits
            .preference_failure
            .as_ref()
            .unwrap()
            .retry
            .is_none()
    );
    assert!(s1.settings_saved.is_none());
    assert_eq!(
        cold_read_settings(home.path()).await["appearance"]["mode"],
        "dark"
    );

    // Explicit refresh reconciles confirmed mode to Dark with 0 extra writes.
    tap.set_faults(R2ProxyFaults::default());
    let reads_mid = tap.counts().read_for_edit;
    handle_wave4_worker_command(&rpc, &bridge, AppCommand::RefreshSettings).await;
    let c2 = tap.counts();
    assert_eq!(c2.read_for_edit, reads_mid + 1);
    assert_eq!(c2.client_sent_apply, 1);
    assert_eq!(c2.server_committed_apply, 1);
    assert_eq!(
        bridge.snapshot().settings_state.appearance_mode,
        SettingsAppearanceMode::Dark
    );

    // Reopen + explicit new selection (Light) commits cleanly.
    bridge.update_snapshot(clear_abandoned_failures);
    let edit2 = make_pref_intent(&bridge, "appearance.mode", json!("light"));
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 2,
            edit: edit2,
        },
    )
    .await;
    let c3 = tap.counts();
    assert_eq!(c3.client_sent_apply, 2);
    assert_eq!(c3.server_received_apply, 2);
    assert_eq!(c3.server_committed_apply, 2);
    assert!(bridge.snapshot().settings_saved.is_some());
    assert_eq!(
        cold_read_settings(home.path()).await["appearance"]["mode"],
        "light"
    );
}

#[tokio::test]
async fn f02_receipt_mismatch_subcases_never_claim_saved_or_cache_unverified_last_writer() {
    let cases: Vec<(&str, R2ApplyFault)> = vec![
        ("operation", R2ApplyFault::CorruptOperation { nth: 1 }),
        ("fields", R2ApplyFault::CorruptFields { nth: 1 }),
        (
            "leaf_value",
            R2ApplyFault::CorruptLeafValue {
                nth: 1,
                field: "appearance.mode",
                value: json!("light"),
            },
        ),
        (
            "empty_revision",
            R2ApplyFault::StripRevision {
                nth: 1,
                field: "appearance.mode",
            },
        ),
    ];

    for (label, fault) in cases {
        let home = tempfile::tempdir().unwrap();
        let engine = seed_r2_engine(home.path(), "light").await;
        let tap = R2Tap::new(
            R2ProxyFaults {
                apply_faults: vec![fault],
                ..Default::default()
            },
            None,
        );
        let rpc = connect_tapped(
            Arc::clone(&engine),
            home.path(),
            Arc::clone(&tap),
            std::time::Duration::from_secs(4),
        )
        .await;
        let bridge = RuntimeBridge::new_isolated();
        bridge.update_snapshot(|s| {
            s.connected = true;
            s.generation = 1;
            s.locale = "zh-CN".into();
        });
        hydrate_wave4_domains_rpc(&rpc, &bridge).await;

        let edit1 = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
        handle_wave4_worker_command(
            &rpc,
            &bridge,
            AppCommand::SavePreferencesAt {
                seq: 1,
                edit: edit1,
            },
        )
        .await;
        let c1 = tap.counts();
        assert_eq!(c1.client_sent_apply, 1, "{label}");
        assert_eq!(c1.server_committed_apply, 1, "{label}");
        let s1 = bridge.snapshot();
        assert_eq!(
            s1.edits.preference_failure.as_ref().map(|f| f.kind),
            Some(FailureKind::Unknown),
            "{label}"
        );
        assert!(
            s1.edits
                .preference_failure
                .as_ref()
                .unwrap()
                .retry
                .is_none(),
            "{label}"
        );
        assert!(s1.settings_saved.is_none(), "{label}");
        assert!(
            !s1.edits.last_writer.contains_key("appearance.mode"),
            "{label}: unverified receipt must not populate last_writer"
        );

        // Refresh (0 writes) + reopen + explicit new selection (Light).
        tap.set_faults(R2ProxyFaults::default());
        let reads_mid = tap.counts().read_for_edit;
        handle_wave4_worker_command(&rpc, &bridge, AppCommand::RefreshSettings).await;
        assert_eq!(tap.counts().read_for_edit, reads_mid + 1, "{label}");
        assert_eq!(tap.counts().client_sent_apply, 1, "{label}");
        bridge.update_snapshot(clear_abandoned_failures);
        let edit2 = make_pref_intent(&bridge, "appearance.mode", json!("light"));
        handle_wave4_worker_command(
            &rpc,
            &bridge,
            AppCommand::SavePreferencesAt {
                seq: 2,
                edit: edit2,
            },
        )
        .await;
        assert_eq!(tap.counts().client_sent_apply, 2, "{label}");
        assert!(bridge.snapshot().settings_saved.is_some(), "{label}");
        assert_eq!(
            cold_read_settings(home.path()).await["appearance"]["mode"],
            "light",
            "{label}"
        );
    }

    // PreferenceAction::Reset receipt mismatch (tampered non-null value for a Reset change).
    {
        let home = tempfile::tempdir().unwrap();
        let engine = seed_r2_engine(home.path(), "light").await;
        let tap = R2Tap::new(
            R2ProxyFaults {
                apply_faults: vec![R2ApplyFault::CorruptLeafValue {
                    nth: 2,
                    field: "replyLanguage",
                    value: json!("en"),
                }],
                ..Default::default()
            },
            None,
        );
        let rpc = connect_tapped(
            Arc::clone(&engine),
            home.path(),
            Arc::clone(&tap),
            std::time::Duration::from_secs(4),
        )
        .await;
        let bridge = RuntimeBridge::new_isolated();
        bridge.update_snapshot(|s| {
            s.connected = true;
            s.generation = 1;
            s.locale = "zh-CN".into();
        });
        hydrate_wave4_domains_rpc(&rpc, &bridge).await;

        let set_lang = make_pref_intent(&bridge, "replyLanguage", json!("en"));
        handle_wave4_worker_command(
            &rpc,
            &bridge,
            AppCommand::SavePreferencesAt {
                seq: 1,
                edit: set_lang,
            },
        )
        .await;
        assert!(bridge.snapshot().settings_saved.is_some());

        let mut reset_edit = None;
        bridge.update_snapshot(|s| {
            let mut intent = Intent::new(s.edits.source);
            intent.changes.push(PreferenceChange {
                field: "replyLanguage".into(),
                expected: s.edits.revisions["replyLanguage"].clone(),
                change: PreferenceAction::Reset,
            });
            register_intent(s, &mut intent);
            reset_edit = Some(intent);
        });
        let reset_edit = reset_edit.unwrap();
        let reset_op = reset_edit.operation;
        handle_wave4_worker_command(
            &rpc,
            &bridge,
            AppCommand::SavePreferencesAt {
                seq: 2,
                edit: reset_edit,
            },
        )
        .await;
        let snap = bridge.snapshot();
        assert_eq!(
            snap.edits.preference_failure.as_ref().map(|f| f.kind),
            Some(FailureKind::Unknown)
        );
        assert!(snap.settings_saved.is_none());
        assert_ne!(
            snap.edits.last_writer.get("replyLanguage").map(|(o, _)| *o),
            Some(reset_op)
        );
    }

    // Racing notification + reconcile read failure must NOT leave premature last_writer.
    let home = tempfile::tempdir().unwrap();
    let engine = seed_r2_engine(home.path(), "light").await;
    let reached = Arc::new(tokio::sync::Notify::new());
    let gate = Arc::new(tokio::sync::Notify::new());
    let tap = R2Tap::new(
        R2ProxyFaults {
            apply_faults: vec![R2ApplyFault::HoldReplyAfterCommit {
                nth: 1,
                reached: Arc::clone(&reached),
                gate: Arc::clone(&gate),
            }],
            ..Default::default()
        },
        None,
    );
    let rpc = connect_tapped(
        Arc::clone(&engine),
        home.path(),
        Arc::clone(&tap),
        std::time::Duration::from_secs(4),
    )
    .await;
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 1;
        s.locale = "zh-CN".into();
    });
    hydrate_wave4_domains_rpc(&rpc, &bridge).await;

    let edit1 = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
    let op1 = edit1.operation;
    let rpc_w = rpc.clone();
    let bridge_w = Arc::clone(&bridge);
    let task = tokio::spawn(async move {
        handle_wave4_worker_command(
            &rpc_w,
            &bridge_w,
            AppCommand::SavePreferencesAt {
                seq: 1,
                edit: edit1,
            },
        )
        .await;
    });
    reached.notified().await;
    // Simulate a racing notification that bumped s.edits.preferences without observing op1's revision,
    // and fail the reconciliation read once.
    bridge.update_snapshot(|s| s.edits.preferences += 1);
    tap.set_faults(R2ProxyFaults {
        fail_next_read_for_edit: Some((-32000, "RECONCILE_READ_FAILED")),
        ..Default::default()
    });
    gate.notify_one();
    task.await.unwrap();
    let snap = bridge.snapshot();
    assert_eq!(
        snap.edits.preference_failure.as_ref().map(|f| f.kind),
        Some(FailureKind::Unknown)
    );
    assert!(snap.settings_saved.is_none());
    assert_ne!(
        snap.edits
            .last_writer
            .get("appearance.mode")
            .map(|(o, _)| *o),
        Some(op1),
        "failed reconcile must not cache unverified op in last_writer"
    );
    assert_eq!(snap.edits.failed.get("appearance.mode"), Some(&op1));
}

#[tokio::test]
async fn f03a_real_provider_save_and_preference_errors_interleave_bidirectionally() {
    use provider_save::{ProviderSave, Writes};

    let home = tempfile::tempdir().unwrap();
    let engine = seed_r2_engine(home.path(), "light").await;
    let dir_mock = R2DirectoryMock::new(home.path().to_path_buf(), "Fixture-Alpha");
    let tap = R2Tap::new(R2ProxyFaults::default(), Some(dir_mock));
    let rpc = connect_tapped(
        Arc::clone(&engine),
        home.path(),
        Arc::clone(&tap),
        std::time::Duration::from_secs(4),
    )
    .await;
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 1;
        s.locale = "zh-CN".into();
    });
    hydrate_wave4_domains_rpc(&rpc, &bridge).await;
    refresh_providers_and_catalog(&rpc, &bridge).await;

    // 1. Trigger a REAL preference conflict on appearance.mode via an external Core client.
    let ext = connect(home.path()).await;
    let ext_rev = read(&ext).await.unwrap().revisions;
    let _ = ext
        .call::<peer_contract::registry::ApplyPreferences>(&ApplyPreferencesParams {
            operation: "ext-f03a-conflict".into(),
            changes: vec![PreferenceChange {
                field: "appearance.mode".into(),
                expected: ext_rev["appearance.mode"].clone(),
                change: PreferenceAction::Set(serde_json::from_value(json!("system")).unwrap()),
            }],
        })
        .await
        .unwrap();
    let stale_pref = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 1,
            edit: stale_pref,
        },
    )
    .await;
    let s_pref_fail = bridge.snapshot();
    assert_eq!(
        s_pref_fail
            .edits
            .preference_failure
            .as_ref()
            .map(|f| f.kind),
        Some(FailureKind::Conflict)
    );
    let pref_err_msg = s_pref_fail.command_error.clone().unwrap();

    // 2. While preference failure is active, execute a REAL AppCommand::SaveProvider through
    //    Writes::admit_command + handle_wave4_worker_command + provider_save::save.
    let mut row = s_pref_fail.providers[0].clone();
    let baseline = ProviderBaseline::capture(&row, s_pref_fail.edits.catalog.clone(), false);
    row.name = "Fixture-Beta".into();
    let prov_cmd = AppCommand::SaveProvider(
        Box::new(row.clone()),
        ProviderSave {
            source: s_pref_fail.edits.source,
            operation: "r2-prov-ok".into(),
            original: Some(baseline),
        },
    );
    let mut admitted = false;
    bridge.update_snapshot(|s| {
        admitted = Writes::admit_command(s, &prov_cmd);
    });
    assert!(admitted, "real SaveProvider must be admitted cleanly");
    handle_wave4_worker_command(&rpc, &bridge, prov_cmd).await;
    let s_after_prov = bridge.snapshot();
    assert_eq!(tap.counts().provider_mutate_committed, 1);
    assert_eq!(s_after_prov.providers[0].name, "Fixture-Beta");
    assert!(
        s_after_prov.settings_saved.is_some(),
        "real SaveProvider Confirmed must show saved even with unrelated preference failure"
    );
    assert_eq!(
        s_after_prov.edits.saved_domain,
        Some(SavedDomain::Providers)
    );
    assert_eq!(
        s_after_prov.command_error.as_deref(),
        Some(pref_err_msg.as_str()),
        "real SaveProvider must not wipe active preference error"
    );
    assert!(s_after_prov.edits.preference_failure.is_some());

    // 3. Reverse direction: clear preference failure, trigger a REAL SaveProvider rejection,
    //    then commit a REAL preference save (appearance.diffStyle = split) -> must preserve provider_error!
    bridge.update_snapshot(clear_abandoned_failures);
    tap.directory
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .reject_next_mutate = true;
    let s_ready = bridge.snapshot();
    let mut row2 = s_ready.providers[0].clone();
    let baseline2 = ProviderBaseline::capture(&row2, s_ready.edits.catalog.clone(), false);
    row2.name = "Fixture-Conflict".into();
    let prov_fail_cmd = AppCommand::SaveProvider(
        Box::new(row2),
        ProviderSave {
            source: s_ready.edits.source,
            operation: "r2-prov-reject".into(),
            original: Some(baseline2),
        },
    );
    let mut admitted2 = false;
    bridge.update_snapshot(|s| {
        admitted2 = Writes::admit_command(s, &prov_fail_cmd);
    });
    assert!(admitted2);
    handle_wave4_worker_command(&rpc, &bridge, prov_fail_cmd).await;
    let s_prov_err = bridge.snapshot();
    assert!(s_prov_err.edits.provider_error.is_some());
    assert_eq!(s_prov_err.command_error, s_prov_err.edits.provider_error);
    let prov_err_msg = s_prov_err.edits.provider_error.clone().unwrap();

    // Commit real preference edit while provider_error is active.
    let split_edit = make_pref_intent(&bridge, "appearance.diffStyle", json!("split"));
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 2,
            edit: split_edit,
        },
    )
    .await;
    let s_both = bridge.snapshot();
    assert!(s_both.settings_saved.is_some());
    assert_eq!(s_both.edits.saved_domain, Some(SavedDomain::Preferences));
    assert_eq!(
        s_both.edits.provider_error.as_deref(),
        Some(prov_err_msg.as_str())
    );
    assert_eq!(
        s_both.command_error.as_deref(),
        Some(prov_err_msg.as_str()),
        "preference save success must not wipe active provider_error"
    );
    assert_eq!(
        cold_read_settings(home.path()).await["appearance"]["diffStyle"],
        "split"
    );

    // 4. Dual-domain DismissCommandError clears only the owning domain and restores the other.
    let bad_pref = Intent::new(s_both.edits.source);
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 3,
            edit: bad_pref,
        },
    )
    .await;
    assert!(bridge.snapshot().edits.preference_failure.is_some());
    handle_wave4_worker_command(&rpc, &bridge, AppCommand::DismissCommandError).await;
    let s_after_dismiss = bridge.snapshot();
    assert!(s_after_dismiss.edits.preference_failure.is_none());
    assert_eq!(
        s_after_dismiss.command_error.as_deref(),
        Some(prov_err_msg.as_str())
    );
    handle_wave4_worker_command(&rpc, &bridge, AppCommand::DismissCommandError).await;
    assert!(bridge.snapshot().edits.provider_error.is_none());
    assert!(bridge.snapshot().command_error.is_none());
}

#[tokio::test]
async fn f03b_full_aba_two_homes_cold_read_isolation_and_oncelock_guard() {
    let home_a = tempfile::tempdir().unwrap();
    let home_b = tempfile::tempdir().unwrap();
    let engine_a = seed_r2_engine(home_a.path(), "light").await;
    let engine_b = seed_r2_engine(home_b.path(), "light").await;
    let tap_a = R2Tap::new(R2ProxyFaults::default(), None);
    let tap_b = R2Tap::new(R2ProxyFaults::default(), None);
    let rpc_a = connect_tapped(
        Arc::clone(&engine_a),
        home_a.path(),
        Arc::clone(&tap_a),
        std::time::Duration::from_secs(4),
    )
    .await;
    let rpc_b = connect_tapped(
        Arc::clone(&engine_b),
        home_b.path(),
        Arc::clone(&tap_b),
        std::time::Duration::from_secs(4),
    )
    .await;

    // Verify OnceLock attach_reader contract on BOTH direct attach_reader and hydrate_wave4_domains_rpc:
    // once bound to rpc_a, rpc_b cannot overwrite the OnceLock, issue reads, refresh, or mutate snapshot.
    let locked_bridge = RuntimeBridge::new_isolated();
    locked_bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 1;
        s.locale = "zh-CN".into();
    });
    hydrate_wave4_domains_rpc(&rpc_a, &locked_bridge).await;
    assert!(locked_bridge.current_reader(&rpc_a));
    assert!(!locked_bridge.current_reader(&rpc_b));
    locked_bridge.attach_reader(&rpc_b);
    assert!(
        locked_bridge.current_reader(&rpc_a) && !locked_bridge.current_reader(&rpc_b),
        "OnceLock read_client must never be overwritten by a second attach_reader"
    );
    let locked_before = locked_bridge.snapshot();
    let blocked_ticket = Read::issue(&rpc_b, &locked_bridge, true, true);
    assert_eq!(blocked_ticket.source.connection, 0);
    assert_eq!(blocked_ticket.preferences, 0);
    hydrate_wave4_domains_rpc(&rpc_b, &locked_bridge).await;
    refresh(&rpc_b, &locked_bridge).await;
    assert_eq!(
        locked_bridge.snapshot().edits.source.client,
        rpc_a.instance(),
        "foreign client must not take over an OnceLock-bound bridge"
    );
    assert_eq!(
        locked_bridge.snapshot().settings_state.appearance_mode,
        locked_before.settings_state.appearance_mode
    );

    // Unbound bridge exercises full A -> B -> A switching across both homes via `edits::refresh`
    // (which does not bind OnceLock) with cold reads on BOTH homes on every leg.
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 1;
        s.locale = "zh-CN".into();
    });

    // Leg A1: hydrate A via refresh, commit dark on home_a, capture stale intent on A1.
    refresh(&rpc_a, &bridge).await;
    let edit_a1 = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
    let stale_a1_intent = make_pref_intent(&bridge, "git.branchPrefix", json!("stale-a1/"));
    handle_wave4_worker_command(
        &rpc_a,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 1,
            edit: edit_a1,
        },
    )
    .await;
    assert_eq!(
        cold_read_settings(home_a.path()).await["appearance"]["mode"],
        "dark"
    );
    assert_eq!(
        cold_read_settings(home_b.path()).await["appearance"]["mode"],
        "light"
    );

    // Leg B: switch to B, reject stale A1 intent, commit system + split on home_b.
    refresh(&rpc_b, &bridge).await;
    assert_eq!(bridge.snapshot().edits.source.client, rpc_b.instance());
    handle_wave4_worker_command(
        &rpc_a,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 2,
            edit: stale_a1_intent.clone(),
        },
    )
    .await;
    let edit_b_mode = make_pref_intent(&bridge, "appearance.mode", json!("system"));
    let edit_b_diff = make_pref_intent(&bridge, "appearance.diffStyle", json!("split"));
    handle_wave4_worker_command(
        &rpc_b,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 1,
            edit: edit_b_mode,
        },
    )
    .await;
    handle_wave4_worker_command(
        &rpc_b,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 2,
            edit: edit_b_diff,
        },
    )
    .await;
    let stale_b_intent = make_pref_intent(&bridge, "git.branchPrefix", json!("stale-b/"));
    let cold_a_after_b = cold_read_settings(home_a.path()).await;
    let cold_b_after_b = cold_read_settings(home_b.path()).await;
    assert_eq!(cold_a_after_b["appearance"]["mode"], "dark");
    assert_eq!(cold_a_after_b["appearance"]["diffStyle"], "unified");
    assert_eq!(cold_a_after_b["git"]["branchPrefix"], "base/");
    assert_eq!(cold_b_after_b["appearance"]["mode"], "system");
    assert_eq!(cold_b_after_b["appearance"]["diffStyle"], "split");

    // Leg A2: return to A, verify stale A1 AND stale B intents cannot write or publish, commit branchPrefix on A.
    refresh(&rpc_a, &bridge).await;
    assert_eq!(bridge.snapshot().edits.source.client, rpc_a.instance());
    assert!(bridge.snapshot().edits.source.attachment >= 2);
    handle_wave4_worker_command(
        &rpc_a,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 3,
            edit: stale_a1_intent,
        },
    )
    .await;
    handle_wave4_worker_command(
        &rpc_b,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 3,
            edit: stale_b_intent,
        },
    )
    .await;
    assert_eq!(
        cold_read_settings(home_a.path()).await["git"]["branchPrefix"],
        "base/"
    );
    assert_eq!(
        cold_read_settings(home_b.path()).await["git"]["branchPrefix"],
        "base/"
    );

    bridge.update_snapshot(clear_abandoned_failures);
    let edit_a2 = make_pref_intent(&bridge, "git.branchPrefix", json!("a-back/"));
    handle_wave4_worker_command(
        &rpc_a,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 4,
            edit: edit_a2,
        },
    )
    .await;
    let cold_a_final = cold_read_settings(home_a.path()).await;
    let cold_b_final = cold_read_settings(home_b.path()).await;
    assert_eq!(cold_a_final["appearance"]["mode"], "dark");
    assert_eq!(cold_a_final["appearance"]["diffStyle"], "unified");
    assert_eq!(cold_a_final["git"]["branchPrefix"], "a-back/");
    assert_eq!(cold_b_final["appearance"]["mode"], "system");
    assert_eq!(cold_b_final["appearance"]["diffStyle"], "split");
    assert_eq!(cold_b_final["git"]["branchPrefix"], "base/");
}

#[tokio::test]
async fn f03b_aba_absent_null_explicit_and_attach_reader_stale_reply_isolation() {
    // 1. Absent key control: home_a has NO appearance.diffStyle on disk (display default is Unified).
    //    Full A -> B -> A must keep home_a's diffStyle absent on disk with ZERO accidental writes.
    {
        let home_a = tempfile::tempdir().unwrap();
        let home_b = tempfile::tempdir().unwrap();
        let engine_a = seed_r2_engine_with_diff(home_a.path(), "light", None).await;
        let engine_b = seed_r2_engine_with_diff(home_b.path(), "light", None).await;
        assert!(
            !read_raw_settings_file(home_a.path())["appearance"]
                .as_object()
                .unwrap()
                .contains_key("diffStyle"),
            "control home_a must start with absent appearance.diffStyle"
        );
        let tap_a = R2Tap::new(R2ProxyFaults::default(), None);
        let tap_b = R2Tap::new(R2ProxyFaults::default(), None);
        let rpc_a = connect_tapped(
            Arc::clone(&engine_a),
            home_a.path(),
            Arc::clone(&tap_a),
            std::time::Duration::from_secs(4),
        )
        .await;
        let rpc_b = connect_tapped(
            Arc::clone(&engine_b),
            home_b.path(),
            Arc::clone(&tap_b),
            std::time::Duration::from_secs(4),
        )
        .await;
        let bridge = RuntimeBridge::new_isolated();
        bridge.update_snapshot(|s| {
            s.connected = true;
            s.generation = 1;
            s.locale = "zh-CN".into();
        });

        refresh(&rpc_a, &bridge).await;
        assert_eq!(
            bridge.snapshot().settings_state.diff_style,
            crate::rpc::AppearanceDiffStyle::Unified,
            "UI display defaults to Unified even when diffStyle key is absent on disk"
        );
        assert_eq!(tap_a.counts().client_sent_apply, 0);

        let edit_a_dark = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
        handle_wave4_worker_command(
            &rpc_a,
            &bridge,
            AppCommand::SavePreferencesAt {
                seq: 1,
                edit: edit_a_dark,
            },
        )
        .await;
        assert_eq!(tap_a.counts().client_sent_apply, 1);

        // Switch to B and commit split on home_b.
        refresh(&rpc_b, &bridge).await;
        let edit_b_split = make_pref_intent(&bridge, "appearance.diffStyle", json!("split"));
        handle_wave4_worker_command(
            &rpc_b,
            &bridge,
            AppCommand::SavePreferencesAt {
                seq: 1,
                edit: edit_b_split,
            },
        )
        .await;
        assert_eq!(tap_b.counts().client_sent_apply, 1);

        // Return to A and commit light on home_a.
        refresh(&rpc_a, &bridge).await;
        let edit_a_light = make_pref_intent(&bridge, "appearance.mode", json!("light"));
        handle_wave4_worker_command(
            &rpc_a,
            &bridge,
            AppCommand::SavePreferencesAt {
                seq: 2,
                edit: edit_a_light,
            },
        )
        .await;
        assert_eq!(tap_a.counts().client_sent_apply, 2);

        let raw_a = read_raw_settings_file(home_a.path());
        let raw_b = read_raw_settings_file(home_b.path());
        assert!(
            !raw_a["appearance"]
                .as_object()
                .unwrap()
                .contains_key("diffStyle"),
            "home_a absent diffStyle must remain absent on disk (no accidental write): {raw_a}"
        );
        assert_eq!(raw_a["appearance"]["mode"], "light");
        assert_eq!(raw_b["appearance"]["diffStyle"], "split");
        assert_eq!(
            cold_read_settings(home_a.path()).await["appearance"]["diffStyle"],
            Value::Null
        );
        assert_eq!(
            cold_read_settings(home_b.path()).await["appearance"]["diffStyle"],
            "split"
        );
    }

    // 2. Explicit JSON null control: explicit null stays null across unrelated edits,
    //    and can later be set explicitly through official SavePreferencesAt.
    {
        let home = tempfile::tempdir().unwrap();
        let engine = seed_r2_engine_with_diff(home.path(), "light", Some(None)).await;
        assert_eq!(
            read_raw_settings_file(home.path())["appearance"].get("diffStyle"),
            Some(&Value::Null),
            "fixture must start with explicit JSON null diffStyle"
        );
        let tap = R2Tap::new(R2ProxyFaults::default(), None);
        let rpc = connect_tapped(
            Arc::clone(&engine),
            home.path(),
            Arc::clone(&tap),
            std::time::Duration::from_secs(4),
        )
        .await;
        let bridge = RuntimeBridge::new_isolated();
        bridge.update_snapshot(|s| {
            s.connected = true;
            s.generation = 1;
            s.locale = "zh-CN".into();
        });
        refresh(&rpc, &bridge).await;
        assert_eq!(
            bridge.snapshot().settings_state.diff_style,
            crate::rpc::AppearanceDiffStyle::Unified
        );
        let edit_mode = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
        handle_wave4_worker_command(
            &rpc,
            &bridge,
            AppCommand::SavePreferencesAt {
                seq: 1,
                edit: edit_mode,
            },
        )
        .await;
        assert_eq!(tap.counts().client_sent_apply, 1);
        assert_eq!(
            read_raw_settings_file(home.path())["appearance"].get("diffStyle"),
            Some(&Value::Null),
            "unrelated edit must preserve explicit null diffStyle without rewriting it"
        );
        assert_eq!(
            cold_read_settings(home.path()).await["appearance"]["diffStyle"],
            Value::Null
        );

        let edit_diff = make_pref_intent(&bridge, "appearance.diffStyle", json!("unified"));
        handle_wave4_worker_command(
            &rpc,
            &bridge,
            AppCommand::SavePreferencesAt {
                seq: 2,
                edit: edit_diff,
            },
        )
        .await;
        assert_eq!(tap.counts().client_sent_apply, 2);
        assert_eq!(
            read_raw_settings_file(home.path())["appearance"].get("diffStyle"),
            Some(&json!("unified"))
        );
        assert_eq!(
            cold_read_settings(home.path()).await["appearance"]["diffStyle"],
            "unified"
        );
    }

    // 3. Explicit "unified" set via official entry (not hidden in seed) with clean write counts,
    //    followed by full A -> B -> A and cold verification of both homes.
    {
        let home_a = tempfile::tempdir().unwrap();
        let home_b = tempfile::tempdir().unwrap();
        let engine_a = seed_r2_engine_with_diff(home_a.path(), "light", None).await;
        let engine_b = seed_r2_engine_with_diff(home_b.path(), "light", None).await;
        let tap_a = R2Tap::new(R2ProxyFaults::default(), None);
        let tap_b = R2Tap::new(R2ProxyFaults::default(), None);
        let rpc_a = connect_tapped(
            Arc::clone(&engine_a),
            home_a.path(),
            Arc::clone(&tap_a),
            std::time::Duration::from_secs(4),
        )
        .await;
        let rpc_b = connect_tapped(
            Arc::clone(&engine_b),
            home_b.path(),
            Arc::clone(&tap_b),
            std::time::Duration::from_secs(4),
        )
        .await;
        let bridge = RuntimeBridge::new_isolated();
        bridge.update_snapshot(|s| {
            s.connected = true;
            s.generation = 1;
            s.locale = "zh-CN".into();
        });
        refresh(&rpc_a, &bridge).await;
        assert_eq!(tap_a.counts().client_sent_apply, 0);
        let explicit_unified = make_pref_intent(&bridge, "appearance.diffStyle", json!("unified"));
        handle_wave4_worker_command(
            &rpc_a,
            &bridge,
            AppCommand::SavePreferencesAt {
                seq: 1,
                edit: explicit_unified,
            },
        )
        .await;
        assert_eq!(tap_a.counts().client_sent_apply, 1);
        assert_eq!(tap_a.counts().server_committed_apply, 1);
        assert_eq!(
            read_raw_settings_file(home_a.path())["appearance"]["diffStyle"],
            "unified"
        );

        refresh(&rpc_b, &bridge).await;
        let edit_b = make_pref_intent(&bridge, "appearance.diffStyle", json!("split"));
        handle_wave4_worker_command(
            &rpc_b,
            &bridge,
            AppCommand::SavePreferencesAt {
                seq: 1,
                edit: edit_b,
            },
        )
        .await;
        assert_eq!(tap_b.counts().client_sent_apply, 1);

        refresh(&rpc_a, &bridge).await;
        let edit_a_back = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
        handle_wave4_worker_command(
            &rpc_a,
            &bridge,
            AppCommand::SavePreferencesAt {
                seq: 2,
                edit: edit_a_back,
            },
        )
        .await;
        assert_eq!(tap_a.counts().client_sent_apply, 2);
        assert_eq!(
            read_raw_settings_file(home_a.path())["appearance"]["diffStyle"],
            "unified"
        );
        assert_eq!(
            read_raw_settings_file(home_a.path())["appearance"]["mode"],
            "dark"
        );
        assert_eq!(
            read_raw_settings_file(home_b.path())["appearance"]["diffStyle"],
            "split"
        );
        assert_eq!(
            cold_read_settings(home_a.path()).await["appearance"]["diffStyle"],
            "unified"
        );
        assert_eq!(
            cold_read_settings(home_b.path()).await["appearance"]["diffStyle"],
            "split"
        );
    }

    // 4. Real attach_reader + OnceLock ownership: stale reply from old generation on bound reader
    //    must NOT affect new generation state or overwrite newer commit.
    {
        let home = tempfile::tempdir().unwrap();
        let engine = seed_r2_engine_with_diff(home.path(), "light", None).await;
        let reached = Arc::new(tokio::sync::Notify::new());
        let gate = Arc::new(tokio::sync::Notify::new());
        let tap = R2Tap::new(
            R2ProxyFaults {
                apply_faults: vec![R2ApplyFault::HoldReplyAfterCommit {
                    nth: 1,
                    reached: Arc::clone(&reached),
                    gate: Arc::clone(&gate),
                }],
                ..Default::default()
            },
            None,
        );
        let rpc = connect_tapped(
            Arc::clone(&engine),
            home.path(),
            Arc::clone(&tap),
            std::time::Duration::from_secs(4),
        )
        .await;
        let bridge = RuntimeBridge::new_isolated();
        bridge.update_snapshot(|s| {
            s.connected = true;
            s.generation = 1;
            s.locale = "zh-CN".into();
        });
        bridge.attach_reader(&rpc);
        assert!(bridge.current_reader(&rpc));
        refresh(&rpc, &bridge).await;

        let op_old = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
        let rpc_old = rpc.clone();
        let bridge_old = Arc::clone(&bridge);
        let old_task = tokio::spawn(async move {
            handle_wave4_worker_command(
                &rpc_old,
                &bridge_old,
                AppCommand::SavePreferencesAt {
                    seq: 1,
                    edit: op_old,
                },
            )
            .await;
        });
        reached.notified().await;

        // Reconnect same bound reader to generation 2 and commit "system".
        bridge.update_snapshot(|s| s.generation = 2);
        refresh(&rpc, &bridge).await;
        assert!(bridge.current_reader(&rpc));
        let op_new = make_pref_intent(&bridge, "appearance.mode", json!("system"));
        handle_wave4_worker_command(
            &rpc,
            &bridge,
            AppCommand::SavePreferencesAt {
                seq: 2,
                edit: op_new,
            },
        )
        .await;
        assert_eq!(
            bridge.snapshot().settings_state.appearance_mode,
            SettingsAppearanceMode::System
        );

        // Release stale gen-1 reply -> must NOT regress mode, error, or saved state on gen 2.
        gate.notify_one();
        old_task.await.unwrap();
        let after = bridge.snapshot();
        assert_eq!(
            after.settings_state.appearance_mode,
            SettingsAppearanceMode::System
        );
        assert!(after.edits.preference_failure.is_none());
        assert!(after.command_error.is_none());
        assert!(after.settings_saved.is_some());
        assert_eq!(
            cold_read_settings(home.path()).await["appearance"]["mode"],
            "system"
        );
    }
}

#[tokio::test]
async fn f04a_capability_distinguishes_unauthorized_refresh_failure_and_legacy_unsupported() {
    let home = tempfile::tempdir().unwrap();
    let engine = seed_r2_engine(home.path(), "light").await;
    let tap = R2Tap::new(
        R2ProxyFaults {
            read_for_edit_error: Some((-32005, "UNAUTHORIZED")),
            ..Default::default()
        },
        None,
    );
    let rpc = connect_tapped(
        Arc::clone(&engine),
        home.path(),
        Arc::clone(&tap),
        std::time::Duration::from_secs(4),
    )
    .await;
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 1;
        s.locale = "zh-CN".into();
    });

    // 1. -32005 Unauthorized -> DismissCommandError -> next write is STILL Unauthorized (NOT Unsupported), 0 writes.
    hydrate_wave4_domains_rpc(&rpc, &bridge).await;
    assert_eq!(
        bridge.snapshot().edits.preference_capability,
        PreferenceCapability::Unauthorized
    );
    assert!(bridge.snapshot().edits.last_read_error.is_some());
    assert!(
        bridge
            .snapshot()
            .settings_domain_errors
            .contains_key("settings")
    );
    handle_wave4_worker_command(&rpc, &bridge, AppCommand::DismissCommandError).await;
    assert!(bridge.snapshot().command_error.is_none());
    let edit_unauth = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 1,
            edit: edit_unauth,
        },
    )
    .await;
    assert_eq!(
        bridge
            .snapshot()
            .edits
            .preference_failure
            .as_ref()
            .map(|f| f.kind),
        Some(FailureKind::Unauthorized)
    );
    assert_eq!(tap.counts().client_sent_apply, 0);

    // 2. Same source: transient RefreshSettings failure (-32000) AFTER explicit Unauthorized
    //    MUST NOT infer recovered auth, legacy unsupported, or write permission.
    //    Latest read failure is recorded as evidence, capability stays Unauthorized, 0 writes.
    tap.set_faults(R2ProxyFaults {
        read_for_edit_error: Some((-32000, "INTERNAL_READ_FAILURE")),
        ..Default::default()
    });
    handle_wave4_worker_command(&rpc, &bridge, AppCommand::RefreshSettings).await;
    let after_transient_under_unauth = bridge.snapshot();
    assert_eq!(
        after_transient_under_unauth.edits.preference_capability,
        PreferenceCapability::Unauthorized,
        "transient read error after Unauthorized on same source must keep Unauthorized"
    );
    assert!(
        after_transient_under_unauth
            .edits
            .last_read_error
            .as_deref()
            .is_some_and(|e| e.contains("INTERNAL_READ_FAILURE")),
        "latest read failure must be recorded as evidence: {:?}",
        after_transient_under_unauth.edits.last_read_error
    );
    assert!(
        after_transient_under_unauth
            .settings_domain_errors
            .contains_key("settings")
    );
    let edit_still_unauth = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 2,
            edit: edit_still_unauth,
        },
    )
    .await;
    assert_eq!(
        bridge
            .snapshot()
            .edits
            .preference_failure
            .as_ref()
            .map(|f| f.kind),
        Some(FailureKind::Unauthorized)
    );
    assert_eq!(tap.counts().client_sent_apply, 0);

    // 3. Restoring a real authorized conditional read restores Conditional, clears read error, and commits.
    tap.set_faults(R2ProxyFaults::default());
    handle_wave4_worker_command(&rpc, &bridge, AppCommand::RefreshSettings).await;
    let recovered = bridge.snapshot();
    assert_eq!(
        recovered.edits.preference_capability,
        PreferenceCapability::Conditional
    );
    assert!(recovered.edits.last_read_error.is_none());
    assert!(!recovered.settings_domain_errors.contains_key("settings"));
    bridge.update_snapshot(clear_abandoned_failures);
    let edit_ok = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 3,
            edit: edit_ok,
        },
    )
    .await;
    assert_eq!(tap.counts().client_sent_apply, 1);
    assert_eq!(tap.counts().server_committed_apply, 1);
    assert!(bridge.snapshot().settings_saved.is_some());
    assert_eq!(
        cold_read_settings(home.path()).await["appearance"]["mode"],
        "dark"
    );

    // 4. AFTER valid recovery to Conditional, a subsequent -32000 read failure transitions to ReadFailed
    //    and next write returns Unknown (NOT Unsupported and NOT Unauthorized), 0 extra writes.
    tap.set_faults(R2ProxyFaults {
        read_for_edit_error: Some((-32000, "POST_RECOVERY_READ_FAILURE")),
        ..Default::default()
    });
    handle_wave4_worker_command(&rpc, &bridge, AppCommand::RefreshSettings).await;
    let after_post_recovery_fail = bridge.snapshot();
    assert_eq!(
        after_post_recovery_fail.edits.preference_capability,
        PreferenceCapability::ReadFailed
    );
    assert!(
        after_post_recovery_fail
            .edits
            .last_read_error
            .as_deref()
            .is_some_and(|e| e.contains("POST_RECOVERY_READ_FAILURE"))
    );
    let edit_read_fail = make_pref_intent(&bridge, "appearance.mode", json!("light"));
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 4,
            edit: edit_read_fail,
        },
    )
    .await;
    assert_eq!(
        bridge
            .snapshot()
            .edits
            .preference_failure
            .as_ref()
            .map(|f| f.kind),
        Some(FailureKind::Unknown)
    );
    assert_eq!(tap.counts().client_sent_apply, 1);

    // 5. Real Old Core (-32601 on readForEdit + valid authorized legacy settings.get) -> LegacyUnsupported -> Unsupported, 0 extra writes.
    tap.set_faults(R2ProxyFaults {
        read_for_edit_error: Some((-32601, "Method not found")),
        ..Default::default()
    });
    handle_wave4_worker_command(&rpc, &bridge, AppCommand::RefreshSettings).await;
    assert_eq!(
        bridge.snapshot().edits.preference_capability,
        PreferenceCapability::LegacyUnsupported
    );
    assert!(bridge.snapshot().edits.last_read_error.is_none());
    let edit_legacy = make_pref_intent(&bridge, "appearance.mode", json!("light"));
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 5,
            edit: edit_legacy,
        },
    )
    .await;
    assert_eq!(
        bridge
            .snapshot()
            .edits
            .preference_failure
            .as_ref()
            .map(|f| f.kind),
        Some(FailureKind::Unsupported)
    );
    assert_eq!(tap.counts().client_sent_apply, 1);
}

#[tokio::test]
async fn f04a_independent_read_error_priority_and_source_switch_cases() {
    // Case 1: First read fails (Unknown -> -32000 -> ReadFailed -> write returns Unknown, 0 writes).
    {
        let home = tempfile::tempdir().unwrap();
        let engine = seed_r2_engine(home.path(), "light").await;
        let tap = R2Tap::new(
            R2ProxyFaults {
                read_for_edit_error: Some((-32000, "INITIAL_READ_TIMEOUT")),
                ..Default::default()
            },
            None,
        );
        let rpc = connect_tapped(
            Arc::clone(&engine),
            home.path(),
            Arc::clone(&tap),
            std::time::Duration::from_secs(4),
        )
        .await;
        let bridge = RuntimeBridge::new_isolated();
        bridge.update_snapshot(|s| {
            s.connected = true;
            s.generation = 1;
            s.locale = "zh-CN".into();
        });
        refresh(&rpc, &bridge).await;
        let snap = bridge.snapshot();
        assert_eq!(
            snap.edits.preference_capability,
            PreferenceCapability::ReadFailed
        );
        assert!(
            snap.edits
                .last_read_error
                .as_deref()
                .is_some_and(|e| e.contains("INITIAL_READ_TIMEOUT"))
        );
        let edit = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
        handle_wave4_worker_command(
            &rpc,
            &bridge,
            AppCommand::SavePreferencesAt { seq: 1, edit },
        )
        .await;
        assert_eq!(
            bridge
                .snapshot()
                .edits
                .preference_failure
                .as_ref()
                .map(|f| f.kind),
            Some(FailureKind::Unknown)
        );
        assert_eq!(tap.counts().client_sent_apply, 0);
    }

    // Case 2: Authorized (Conditional) -> transient read fails (-32000) -> ReadFailed -> write returns Unknown, 0 writes.
    {
        let home = tempfile::tempdir().unwrap();
        let engine = seed_r2_engine(home.path(), "light").await;
        let tap = R2Tap::new(R2ProxyFaults::default(), None);
        let rpc = connect_tapped(
            Arc::clone(&engine),
            home.path(),
            Arc::clone(&tap),
            std::time::Duration::from_secs(4),
        )
        .await;
        let bridge = RuntimeBridge::new_isolated();
        bridge.update_snapshot(|s| {
            s.connected = true;
            s.generation = 1;
            s.locale = "zh-CN".into();
        });
        refresh(&rpc, &bridge).await;
        assert_eq!(
            bridge.snapshot().edits.preference_capability,
            PreferenceCapability::Conditional
        );

        tap.set_faults(R2ProxyFaults {
            read_for_edit_error: Some((-32000, "AUTH_THEN_TRANSIENT")),
            ..Default::default()
        });
        refresh(&rpc, &bridge).await;
        let snap = bridge.snapshot();
        assert_eq!(
            snap.edits.preference_capability,
            PreferenceCapability::ReadFailed
        );
        assert!(
            snap.edits
                .last_read_error
                .as_deref()
                .is_some_and(|e| e.contains("AUTH_THEN_TRANSIENT"))
        );
        let edit = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
        handle_wave4_worker_command(
            &rpc,
            &bridge,
            AppCommand::SavePreferencesAt { seq: 1, edit },
        )
        .await;
        assert_eq!(
            bridge
                .snapshot()
                .edits
                .preference_failure
                .as_ref()
                .map(|f| f.kind),
            Some(FailureKind::Unknown)
        );
        assert_eq!(tap.counts().client_sent_apply, 0);
    }

    // Case 3: Unauthorized -> transient read fails (-32000) AND legacy probe where settings.get is also -32005
    //         -> MUST stay Unauthorized, never allow writes or infer LegacyUnsupported; stale pre-revocation
    //         intent with non-empty expected MUST ALSO be blocked with 0 writes.
    {
        let home = tempfile::tempdir().unwrap();
        let engine = seed_r2_engine(home.path(), "light").await;
        let tap = R2Tap::new(R2ProxyFaults::default(), None);
        let rpc = connect_tapped(
            Arc::clone(&engine),
            home.path(),
            Arc::clone(&tap),
            std::time::Duration::from_secs(4),
        )
        .await;
        let bridge = RuntimeBridge::new_isolated();
        bridge.update_snapshot(|s| {
            s.connected = true;
            s.generation = 1;
            s.locale = "zh-CN".into();
        });
        refresh(&rpc, &bridge).await;
        let stale_pre_revoke_intent = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
        assert!(
            !stale_pre_revoke_intent.changes[0].expected.is_empty(),
            "stale intent carries a pre-revocation expected revision"
        );

        tap.set_faults(R2ProxyFaults {
            read_for_edit_error: Some((-32005, "UNAUTHORIZED")),
            ..Default::default()
        });
        refresh(&rpc, &bridge).await;
        assert_eq!(
            bridge.snapshot().edits.preference_capability,
            PreferenceCapability::Unauthorized
        );

        // Subsequent transient -32000 read failure cannot erase Unauthorized.
        tap.set_faults(R2ProxyFaults {
            read_for_edit_error: Some((-32000, "TRANSIENT_AFTER_UNAUTH")),
            ..Default::default()
        });
        refresh(&rpc, &bridge).await;
        assert_eq!(
            bridge.snapshot().edits.preference_capability,
            PreferenceCapability::Unauthorized
        );
        assert!(
            bridge
                .snapshot()
                .edits
                .last_read_error
                .as_deref()
                .is_some_and(|e| e.contains("TRANSIENT_AFTER_UNAUTH"))
        );

        // Even -32601 on readForEdit + -32005 on settings.get must stay Unauthorized, NOT LegacyUnsupported.
        tap.set_faults(R2ProxyFaults {
            read_for_edit_error: Some((-32601, "Method not found")),
            settings_get_error: Some((-32005, "UNAUTHORIZED")),
            ..Default::default()
        });
        refresh(&rpc, &bridge).await;
        assert_eq!(
            bridge.snapshot().edits.preference_capability,
            PreferenceCapability::Unauthorized
        );

        // Even a stale intent that captured non-empty `expected` before revocation cannot write!
        handle_wave4_worker_command(
            &rpc,
            &bridge,
            AppCommand::SavePreferencesAt {
                seq: 1,
                edit: stale_pre_revoke_intent,
            },
        )
        .await;
        assert_eq!(
            bridge
                .snapshot()
                .edits
                .preference_failure
                .as_ref()
                .map(|f| f.kind),
            Some(FailureKind::Unauthorized)
        );
        assert_eq!(tap.counts().client_sent_apply, 0);
    }

    // Case 4: Unauthorized -> valid recovery -> Conditional -> subsequent -32000 -> ReadFailed -> Unknown (0 writes).
    {
        let home = tempfile::tempdir().unwrap();
        let engine = seed_r2_engine(home.path(), "light").await;
        let tap = R2Tap::new(
            R2ProxyFaults {
                read_for_edit_error: Some((-32005, "UNAUTHORIZED")),
                ..Default::default()
            },
            None,
        );
        let rpc = connect_tapped(
            Arc::clone(&engine),
            home.path(),
            Arc::clone(&tap),
            std::time::Duration::from_secs(4),
        )
        .await;
        let bridge = RuntimeBridge::new_isolated();
        bridge.update_snapshot(|s| {
            s.connected = true;
            s.generation = 1;
            s.locale = "zh-CN".into();
        });
        refresh(&rpc, &bridge).await;
        assert_eq!(
            bridge.snapshot().edits.preference_capability,
            PreferenceCapability::Unauthorized
        );

        tap.set_faults(R2ProxyFaults::default());
        refresh(&rpc, &bridge).await;
        assert_eq!(
            bridge.snapshot().edits.preference_capability,
            PreferenceCapability::Conditional
        );
        assert!(bridge.snapshot().edits.last_read_error.is_none());

        tap.set_faults(R2ProxyFaults {
            read_for_edit_error: Some((-32000, "AFTER_VALID_RECOVERY")),
            ..Default::default()
        });
        refresh(&rpc, &bridge).await;
        assert_eq!(
            bridge.snapshot().edits.preference_capability,
            PreferenceCapability::ReadFailed
        );
        let edit = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
        handle_wave4_worker_command(
            &rpc,
            &bridge,
            AppCommand::SavePreferencesAt { seq: 1, edit },
        )
        .await;
        assert_eq!(
            bridge
                .snapshot()
                .edits
                .preference_failure
                .as_ref()
                .map(|f| f.kind),
            Some(FailureKind::Unknown)
        );
        assert_eq!(tap.counts().client_sent_apply, 0);
    }

    // Case 5: Switch to another source: Source A is Unauthorized; switching to Source B where read fails (-32000)
    //         starts fresh on Source B -> ReadFailed -> write returns Unknown (NOT Source A's Unauthorized), 0 writes.
    {
        let home_a = tempfile::tempdir().unwrap();
        let home_b = tempfile::tempdir().unwrap();
        let engine_a = seed_r2_engine(home_a.path(), "light").await;
        let engine_b = seed_r2_engine(home_b.path(), "light").await;
        let tap_a = R2Tap::new(
            R2ProxyFaults {
                read_for_edit_error: Some((-32005, "UNAUTHORIZED_A")),
                ..Default::default()
            },
            None,
        );
        let tap_b = R2Tap::new(
            R2ProxyFaults {
                read_for_edit_error: Some((-32000, "TRANSIENT_B")),
                ..Default::default()
            },
            None,
        );
        let rpc_a = connect_tapped(
            Arc::clone(&engine_a),
            home_a.path(),
            Arc::clone(&tap_a),
            std::time::Duration::from_secs(4),
        )
        .await;
        let rpc_b = connect_tapped(
            Arc::clone(&engine_b),
            home_b.path(),
            Arc::clone(&tap_b),
            std::time::Duration::from_secs(4),
        )
        .await;
        let bridge = RuntimeBridge::new_isolated();
        bridge.update_snapshot(|s| {
            s.connected = true;
            s.generation = 1;
            s.locale = "zh-CN".into();
        });

        refresh(&rpc_a, &bridge).await;
        assert_eq!(
            bridge.snapshot().edits.preference_capability,
            PreferenceCapability::Unauthorized
        );

        refresh(&rpc_b, &bridge).await;
        let snap_b = bridge.snapshot();
        assert_eq!(snap_b.edits.source.client, rpc_b.instance());
        assert_eq!(
            snap_b.edits.preference_capability,
            PreferenceCapability::ReadFailed,
            "switching to another source must not carry over old source's Unauthorized"
        );
        assert!(
            snap_b
                .edits
                .last_read_error
                .as_deref()
                .is_some_and(|e| e.contains("TRANSIENT_B"))
        );
        let edit_b = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
        handle_wave4_worker_command(
            &rpc_b,
            &bridge,
            AppCommand::SavePreferencesAt {
                seq: 1,
                edit: edit_b,
            },
        )
        .await;
        assert_eq!(
            bridge
                .snapshot()
                .edits
                .preference_failure
                .as_ref()
                .map(|f| f.kind),
            Some(FailureKind::Unknown)
        );
        assert_eq!(tap_a.counts().client_sent_apply, 0);
        assert_eq!(tap_b.counts().client_sent_apply, 0);
    }
}

#[tokio::test]
async fn r4_stale_nonempty_expected_blocked_across_read_failed_legacy_unauthorized_and_unknown() {
    // Subcases A-D: capture real non-empty `expected` while Conditional (single field, shortcut
    // `theme_intent`, mixed [non-empty, empty], and invalid emergencyStopHotkey mixed batch),
    // then degrade capability on the same source and assert 0 `settings.applyChanges` writes,
    // exact FailureKind priority, no retry, and unchanged cold read + raw settings.json bytes.
    {
        let home = tempfile::tempdir().unwrap();
        let engine = seed_r2_engine(home.path(), "light").await;
        let tap = R2Tap::new(R2ProxyFaults::default(), None);
        let rpc = connect_tapped(
            Arc::clone(&engine),
            home.path(),
            Arc::clone(&tap),
            std::time::Duration::from_secs(4),
        )
        .await;
        let bridge = RuntimeBridge::new_isolated();
        bridge.update_snapshot(|s| {
            s.connected = true;
            s.generation = 1;
            s.locale = "zh-CN".into();
        });
        refresh(&rpc, &bridge).await;
        assert_eq!(
            bridge.snapshot().edits.preference_capability,
            PreferenceCapability::Conditional
        );

        // Complete one-time format initialization before measuring write attempts.
        rpc.get_settings_raw().await.unwrap();
        let initial_bytes = std::fs::read(home.path().join("settings.json")).unwrap();
        let initial_revs = bridge.snapshot().edits.revisions.clone();
        let source = bridge.snapshot().edits.source;
        assert!(!initial_revs["git.branchPrefix"].is_empty());
        assert!(!initial_revs["appearance.mode"].is_empty());

        let build_stale_intents = || -> (Intent, Intent, Intent, Intent) {
            let mut nonempty_text = Intent::new(source);
            nonempty_text.push(&initial_revs, "git.branchPrefix", json!("stale/"));
            assert!(!nonempty_text.changes[0].expected.is_empty());

            let mut shortcut_theme = Intent::new(source);
            shortcut_theme.push(&initial_revs, "appearance.mode", json!("dark"));
            assert!(!shortcut_theme.changes[0].expected.is_empty());

            let mut empty_expected = Intent::new(source);
            empty_expected.push(&BTreeMap::new(), "appearance.mode", json!("dark"));
            assert!(empty_expected.changes[0].expected.is_empty());

            // Mixed batch: non-empty invalid emergencyStopHotkey + empty git.branchPrefix.
            // Capability gate MUST take precedence over per-field validation (must not report InvalidInput).
            let mut mixed_with_hotkey = Intent::new(source);
            mixed_with_hotkey.changes.push(PreferenceChange {
                field: "emergencyStopHotkey".into(),
                expected: initial_revs["appearance.mode"].clone(),
                change: PreferenceAction::Set(serde_json::from_value(json!("not-a-key")).unwrap()),
            });
            mixed_with_hotkey.push(&BTreeMap::new(), "git.branchPrefix", json!("mixed/"));
            (
                nonempty_text,
                shortcut_theme,
                empty_expected,
                mixed_with_hotkey,
            )
        };

        // A. Post-read ReadFailed (-32000) MUST block non-empty, shortcut, empty, and mixed expected.
        tap.set_faults(R2ProxyFaults {
            read_for_edit_error: Some((-32000, "R4_POST_READ_FAILED")),
            ..Default::default()
        });
        refresh(&rpc, &bridge).await;
        assert_eq!(
            bridge.snapshot().edits.preference_capability,
            PreferenceCapability::ReadFailed
        );
        let (stale_text, stale_theme, empty_exp, mixed_exp) = build_stale_intents();
        for (idx, edit) in [stale_text, stale_theme, empty_exp, mixed_exp]
            .into_iter()
            .enumerate()
        {
            handle_wave4_worker_command(
                &rpc,
                &bridge,
                AppCommand::SavePreferencesAt {
                    seq: (idx + 1) as u64,
                    edit,
                },
            )
            .await;
            let snap = bridge.snapshot();
            assert_eq!(
                snap.edits.preference_failure.as_ref().map(|f| f.kind),
                Some(FailureKind::Unknown),
                "ReadFailed case {idx} must report Unknown without sending"
            );
            assert!(
                snap.edits
                    .preference_failure
                    .as_ref()
                    .unwrap()
                    .retry_intent(&snap)
                    .is_none()
            );
            assert!(snap.settings_saved.is_none());
        }
        assert_eq!(
            tap.counts().client_sent_apply,
            0,
            "ReadFailed must send zero settings.applyChanges even for stale non-empty expected"
        );
        assert_eq!(
            std::fs::read(home.path().join("settings.json")).unwrap(),
            initial_bytes
        );

        // B. LegacyUnsupported (-32601 on readForEdit -> settings.get fallback) MUST block
        //    non-empty, shortcut, empty, and mixed expected with FailureKind::Unsupported & 0 writes.
        tap.set_faults(R2ProxyFaults {
            read_for_edit_error: Some((-32601, "Method not found")),
            ..Default::default()
        });
        refresh(&rpc, &bridge).await;
        assert_eq!(
            bridge.snapshot().edits.preference_capability,
            PreferenceCapability::LegacyUnsupported
        );
        let (stale_text, stale_theme, empty_exp, mixed_exp) = build_stale_intents();
        for (idx, edit) in [stale_text, stale_theme, empty_exp, mixed_exp]
            .into_iter()
            .enumerate()
        {
            handle_wave4_worker_command(
                &rpc,
                &bridge,
                AppCommand::SavePreferencesAt {
                    seq: (idx + 10) as u64,
                    edit,
                },
            )
            .await;
            let snap = bridge.snapshot();
            assert_eq!(
                snap.edits.preference_failure.as_ref().map(|f| f.kind),
                Some(FailureKind::Unsupported),
                "LegacyUnsupported case {idx} must report Unsupported without sending"
            );
            assert!(
                snap.edits
                    .preference_failure
                    .as_ref()
                    .unwrap()
                    .retry_intent(&snap)
                    .is_none()
            );
        }
        assert_eq!(
            tap.counts().client_sent_apply,
            0,
            "LegacyUnsupported must send zero settings.applyChanges even for stale non-empty expected"
        );
        assert_eq!(
            std::fs::read(home.path().join("settings.json")).unwrap(),
            initial_bytes
        );

        // C. Unauthorized (-32005) followed by transient (-32000) and (-32601 + -32005) MUST
        //    keep Unauthorized priority across non-empty, shortcut, empty, and mixed expected.
        tap.set_faults(R2ProxyFaults {
            read_for_edit_error: Some((-32005, "R4_UNAUTHORIZED")),
            ..Default::default()
        });
        refresh(&rpc, &bridge).await;
        assert_eq!(
            bridge.snapshot().edits.preference_capability,
            PreferenceCapability::Unauthorized
        );
        tap.set_faults(R2ProxyFaults {
            read_for_edit_error: Some((-32000, "R4_TRANSIENT_AFTER_UNAUTH")),
            ..Default::default()
        });
        refresh(&rpc, &bridge).await;
        assert_eq!(
            bridge.snapshot().edits.preference_capability,
            PreferenceCapability::Unauthorized
        );
        assert!(
            bridge
                .snapshot()
                .edits
                .last_read_error
                .as_deref()
                .is_some_and(|e| e.contains("R4_TRANSIENT_AFTER_UNAUTH"))
        );
        let (stale_text, stale_theme, empty_exp, mixed_exp) = build_stale_intents();
        for (idx, edit) in [stale_text, stale_theme, empty_exp, mixed_exp]
            .into_iter()
            .enumerate()
        {
            handle_wave4_worker_command(
                &rpc,
                &bridge,
                AppCommand::SavePreferencesAt {
                    seq: (idx + 20) as u64,
                    edit,
                },
            )
            .await;
            let snap = bridge.snapshot();
            assert_eq!(
                snap.edits.preference_failure.as_ref().map(|f| f.kind),
                Some(FailureKind::Unauthorized),
                "Unauthorized+transient case {idx} must keep Unauthorized priority"
            );
        }
        assert_eq!(tap.counts().client_sent_apply, 0);
        assert_eq!(
            std::fs::read(home.path().join("settings.json")).unwrap(),
            initial_bytes
        );

        // D. LegacyUnsupported discovered on write #1 (-32601) MUST block queued write #2
        //    that already captured non-empty expected from Conditional.
        tap.set_faults(R2ProxyFaults::default());
        refresh(&rpc, &bridge).await;
        assert_eq!(
            bridge.snapshot().edits.preference_capability,
            PreferenceCapability::Conditional
        );
        let (queued_1, queued_2) = {
            let mut q1 = None;
            let mut q2 = None;
            bridge.update_snapshot(|s| {
                q1 = Some(theme_intent(s, SettingsAppearanceMode::Dark));
                q2 = Some(theme_intent(s, SettingsAppearanceMode::Light));
            });
            (q1.unwrap(), q2.unwrap())
        };
        assert!(!queued_1.changes[0].expected.is_empty());
        assert!(!queued_2.changes[0].expected.is_empty());
        let reached = Arc::new(tokio::sync::Notify::new());
        let gate = Arc::new(tokio::sync::Notify::new());
        tap.set_faults(R2ProxyFaults {
            apply_faults: vec![R2ApplyFault::HoldBeforeError {
                nth: 1,
                reached: Arc::clone(&reached),
                gate: Arc::clone(&gate),
                code: -32601,
                message: "Method not found",
            }],
            ..Default::default()
        });
        let rpc_1 = rpc.clone();
        let bridge_1 = Arc::clone(&bridge);
        let t1 = tokio::spawn(async move {
            handle_wave4_worker_command(
                &rpc_1,
                &bridge_1,
                AppCommand::SavePreferencesAt {
                    seq: 30,
                    edit: queued_1,
                },
            )
            .await;
        });
        reached.notified().await;
        gate.notify_one();
        t1.await.unwrap();
        assert_eq!(
            bridge.snapshot().edits.preference_capability,
            PreferenceCapability::LegacyUnsupported
        );
        assert!(bridge.snapshot().edits.last_writer.is_empty());
        assert!(bridge.snapshot().edits.queued_writer.is_empty());
        assert_eq!(tap.counts().client_sent_apply, 1);

        // Queued write #2 carries pre-error non-empty expected -> MUST be rejected locally (0 extra RPCs).
        handle_wave4_worker_command(
            &rpc,
            &bridge,
            AppCommand::SavePreferencesAt {
                seq: 31,
                edit: queued_2,
            },
        )
        .await;
        assert_eq!(
            bridge
                .snapshot()
                .edits
                .preference_failure
                .as_ref()
                .map(|f| f.kind),
            Some(FailureKind::Unsupported)
        );
        assert_eq!(
            tap.counts().client_sent_apply,
            1,
            "queued write #2 with stale non-empty expected must NOT be sent after -32601"
        );
        let cold = cold_read_settings(home.path()).await;
        assert_eq!(cold["appearance"]["mode"], "light");
        assert_eq!(cold["git"]["branchPrefix"], "base/");
    }

    // Subcase E: Fresh source in PreferenceCapability::Unknown (before first readForEdit)
    // MUST block even a non-empty expected intent with 0 writes.
    {
        let home = tempfile::tempdir().unwrap();
        let engine = seed_r2_engine(home.path(), "light").await;
        let tap = R2Tap::new(R2ProxyFaults::default(), None);
        let rpc = connect_tapped(
            Arc::clone(&engine),
            home.path(),
            Arc::clone(&tap),
            std::time::Duration::from_secs(4),
        )
        .await;
        let bridge = RuntimeBridge::new_isolated();
        bridge.update_snapshot(|s| {
            s.connected = true;
            s.generation = 1;
            s.locale = "zh-CN".into();
        });
        let ticket = Read::issue(&rpc, &bridge, false, false);
        assert_eq!(
            bridge.snapshot().edits.preference_capability,
            PreferenceCapability::Unknown
        );
        let mut stale_on_unknown = Intent::new(ticket.source);
        stale_on_unknown.changes.push(PreferenceChange {
            field: "appearance.mode".into(),
            expected: "stale-non-empty-rev".into(),
            change: PreferenceAction::Set(serde_json::from_value(json!("dark")).unwrap()),
        });
        handle_wave4_worker_command(
            &rpc,
            &bridge,
            AppCommand::SavePreferencesAt {
                seq: 1,
                edit: stale_on_unknown,
            },
        )
        .await;
        assert_eq!(
            bridge
                .snapshot()
                .edits
                .preference_failure
                .as_ref()
                .map(|f| f.kind),
            Some(FailureKind::Unknown)
        );
        assert_eq!(
            tap.counts().client_sent_apply,
            0,
            "PreferenceCapability::Unknown must send 0 writes even when expected is non-empty"
        );
        assert_eq!(
            cold_read_settings(home.path()).await["appearance"]["mode"],
            "light"
        );
    }
}

#[tokio::test]
async fn r4_source_switch_recovery_conflict_retry_and_independent_domains() {
    // 1. Source/connection switch & disconnect block stale non-empty expected with 0 writes.
    let home_a = tempfile::tempdir().unwrap();
    let home_b = tempfile::tempdir().unwrap();
    let engine_a = seed_r2_engine(home_a.path(), "light").await;
    let engine_b = seed_r2_engine(home_b.path(), "light").await;
    let tap_a = R2Tap::new(R2ProxyFaults::default(), None);
    let tap_b = R2Tap::new(R2ProxyFaults::default(), None);
    let rpc_a = connect_tapped(
        Arc::clone(&engine_a),
        home_a.path(),
        Arc::clone(&tap_a),
        std::time::Duration::from_secs(4),
    )
    .await;
    let rpc_b = connect_tapped(
        Arc::clone(&engine_b),
        home_b.path(),
        Arc::clone(&tap_b),
        std::time::Duration::from_secs(4),
    )
    .await;
    let global = peer_project_agent::NativeProjectHost::new(home_a.path(), "headless", None)
        .unwrap()
        .ensure_global_bot()
        .unwrap();
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        crate::state::apply_wave1_verification_fixture(s);
        s.bots[0].workspace_id = global.profile.workspace_id.clone();
        s.connected = true;
        s.generation = 1;
        s.locale = "zh-CN".into();
    });

    refresh(&rpc_a, &bridge).await;
    let stale_from_a = make_pref_intent(&bridge, "git.branchPrefix", json!("from-a/"));
    assert!(!stale_from_a.changes[0].expected.is_empty());

    refresh(&rpc_b, &bridge).await;
    handle_wave4_worker_command(
        &rpc_b,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 1,
            edit: stale_from_a,
        },
    )
    .await;
    assert_eq!(tap_a.counts().client_sent_apply, 0);
    assert_eq!(tap_b.counts().client_sent_apply, 0);
    assert_eq!(
        cold_read_settings(home_a.path()).await["git"]["branchPrefix"],
        "base/"
    );
    assert_eq!(
        cold_read_settings(home_b.path()).await["git"]["branchPrefix"],
        "base/"
    );

    // 2. Disconnect blocks non-empty expected on current source with 0 writes.
    let stale_before_disc = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
    bridge.update_snapshot(|s| s.connected = false);
    handle_wave4_worker_command(
        &rpc_b,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 2,
            edit: stale_before_disc,
        },
    )
    .await;
    assert_eq!(tap_b.counts().client_sent_apply, 0);
    assert_eq!(
        bridge
            .snapshot()
            .edits
            .preference_failure
            .as_ref()
            .map(|f| f.kind),
        Some(FailureKind::Unknown)
    );

    // 3. Reconnect back to rpc_a -> ReadFailed -> recovery (0 auto-writes) ->
    //    real atomic PREFERENCE_CONFLICT preserved -> reopen + single explicit reselect commits once!
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 2;
    });
    tap_a.set_faults(R2ProxyFaults {
        read_for_edit_error: Some((-32000, "TEMP_READ_ERR")),
        ..Default::default()
    });
    refresh(&rpc_a, &bridge).await;
    assert_eq!(
        bridge.snapshot().edits.preference_capability,
        PreferenceCapability::ReadFailed
    );
    tap_a.set_faults(R2ProxyFaults::default());
    refresh(&rpc_a, &bridge).await;
    assert_eq!(
        bridge.snapshot().edits.preference_capability,
        PreferenceCapability::Conditional
    );
    assert_eq!(
        tap_a.counts().client_sent_apply,
        0,
        "recovery refresh must never auto-write"
    );

    // Capture edit on current rev, then external client modifies git.branchPrefix -> real Conflict preserved!
    let edit_conflict = make_pref_intent(&bridge, "git.branchPrefix", json!("draft/"));
    let ext = connect(home_a.path()).await;
    let ext_rev = read(&ext).await.unwrap().revisions;
    let _ = ext
        .call::<peer_contract::registry::ApplyPreferences>(&ApplyPreferencesParams {
            operation: "r4-ext-conflict".into(),
            changes: vec![PreferenceChange {
                field: "git.branchPrefix".into(),
                expected: ext_rev["git.branchPrefix"].clone(),
                change: PreferenceAction::Set(serde_json::from_value(json!("ext/")).unwrap()),
            }],
        })
        .await
        .unwrap();
    handle_wave4_worker_command(
        &rpc_a,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 3,
            edit: edit_conflict,
        },
    )
    .await;
    assert_eq!(tap_a.counts().client_sent_apply, 1);
    assert_eq!(tap_a.counts().server_committed_apply, 0);
    assert_eq!(
        bridge
            .snapshot()
            .edits
            .preference_failure
            .as_ref()
            .map(|f| f.kind),
        Some(FailureKind::Conflict),
        "real atomic field conflict must be preserved under Conditional"
    );
    assert_eq!(
        bridge.snapshot().settings_state.git_branch_prefix,
        "ext/",
        "conflict refresh must project external confirmed baseline"
    );
    assert_eq!(
        cold_read_settings(home_a.path()).await["git"]["branchPrefix"],
        "ext/"
    );

    // Reopen + explicit new selection commits exactly once on fresh baseline.
    bridge.update_snapshot(clear_abandoned_failures);
    let edit_reselect = make_pref_intent(&bridge, "git.branchPrefix", json!("final/"));
    handle_wave4_worker_command(
        &rpc_a,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 4,
            edit: edit_reselect,
        },
    )
    .await;
    assert_eq!(tap_a.counts().client_sent_apply, 2);
    assert_eq!(tap_a.counts().server_committed_apply, 1);
    assert!(bridge.snapshot().settings_saved.is_some());
    assert_eq!(
        cold_read_settings(home_a.path()).await["git"]["branchPrefix"],
        "final/"
    );

    // 4. Mixed [non-empty, empty] expected under Conditional is rejected atomically with 0 writes.
    let mut mixed_cond = Intent::new(bridge.snapshot().edits.source);
    mixed_cond.push(
        &bridge.snapshot().edits.revisions,
        "appearance.mode",
        json!("dark"),
    );
    mixed_cond.push(&BTreeMap::new(), "appearance.diffStyle", json!("split"));
    handle_wave4_worker_command(
        &rpc_a,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 5,
            edit: mixed_cond,
        },
    )
    .await;
    assert_eq!(tap_a.counts().client_sent_apply, 2);
    assert_eq!(
        bridge
            .snapshot()
            .edits
            .preference_failure
            .as_ref()
            .map(|f| f.kind),
        Some(FailureKind::Unknown)
    );
    assert_eq!(
        cold_read_settings(home_a.path()).await["appearance"]["mode"],
        "light"
    );

    // 5. Explicit `retry_intent` revocation across Unauthorized / LegacyUnsupported / ReadFailed.
    {
        let snap_base = bridge.snapshot();
        let mut retry_orig = Intent::new(snap_base.edits.source);
        retry_orig.push(&snap_base.edits.revisions, "appearance.mode", json!("dark"));
        let failure = PreferenceFailure {
            op: retry_orig.operation,
            kind: FailureKind::TransientNotWritten,
            source: snap_base.edits.source,
            fields: retry_orig.keys(),
            message: "busy".into(),
            retry: Some(Box::new(retry_orig)),
        };
        assert!(failure.retry_intent(&snap_base).is_some());
        for blocked_cap in [
            PreferenceCapability::Unauthorized,
            PreferenceCapability::LegacyUnsupported,
            PreferenceCapability::ReadFailed,
        ] {
            let mut degraded = snap_base.clone();
            degraded.edits.preference_capability = blocked_cap;
            assert!(
                failure.retry_intent(&degraded).is_none(),
                "retry_intent must return None under {blocked_cap:?} even if revisions map were stale"
            );
        }
    }

    // 6. Independent domains (`SetLocale` and `project.memory.*` autoCurate/learn) still obey
    //    their own contracts while preference_capability is LegacyUnsupported, whereas a mixed
    //    intent carrying preference `changes` + `auto_curate` is blocked before either executes.
    tap_a.set_faults(R2ProxyFaults {
        read_for_edit_error: Some((-32601, "Method not found")),
        ..Default::default()
    });
    refresh(&rpc_a, &bridge).await;
    assert_eq!(
        bridge.snapshot().edits.preference_capability,
        PreferenceCapability::LegacyUnsupported
    );

    // Independent SetLocale succeeds on its own contract (0 applyChanges).
    handle_wave4_worker_command(
        &rpc_a,
        &bridge,
        AppCommand::SetLocale {
            revision: 1,
            locale: "en-US".into(),
        },
    )
    .await;
    assert_eq!(tap_a.counts().client_sent_apply, 2);
    assert_eq!(cold_read_settings(home_a.path()).await["locale"], "en-US");

    // Independent autoCurate + learn (empty `changes`) succeeds through `project.memory.*`.
    let mut mem_only = Intent::new(bridge.snapshot().edits.source);
    mem_only.auto_curate = Some(false);
    mem_only.learn = Some(false);
    handle_wave4_worker_command(
        &rpc_a,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 6,
            edit: mem_only,
        },
    )
    .await;
    assert_eq!(tap_a.counts().client_sent_apply, 2);
    assert!(
        bridge
            .snapshot()
            .edits
            .preference_failure
            .as_ref()
            .is_none_or(|x| x.op != bridge.snapshot().edits.settled),
        "memory {:?}",
        bridge.snapshot().command_error
    );
    let raw_after_mem = read_raw_settings_file(home_a.path());
    assert_eq!(raw_after_mem["memory"]["autoCurate"], json!(false));
    assert_eq!(raw_after_mem["memory"]["learnPreferences"], json!(false));

    // Combined preference change + auto_curate under LegacyUnsupported MUST reject before both.
    let mut mixed_pref_and_mem = Intent::new(bridge.snapshot().edits.source);
    mixed_pref_and_mem.changes.push(PreferenceChange {
        field: "appearance.mode".into(),
        expected: "stale-rev".into(),
        change: PreferenceAction::Set(serde_json::from_value(json!("dark")).unwrap()),
    });
    mixed_pref_and_mem.auto_curate = Some(true);
    handle_wave4_worker_command(
        &rpc_a,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 7,
            edit: mixed_pref_and_mem,
        },
    )
    .await;
    assert_eq!(tap_a.counts().client_sent_apply, 2);
    assert_eq!(
        bridge
            .snapshot()
            .edits
            .preference_failure
            .as_ref()
            .map(|f| f.kind),
        Some(FailureKind::Unsupported)
    );
    let raw_after_mixed = read_raw_settings_file(home_a.path());
    assert_eq!(
        raw_after_mixed["memory"]["autoCurate"],
        json!(false),
        "blocked combined intent must not partially commit memory switches"
    );
}

#[tokio::test]
async fn r4_publish_legacy_clears_writer_chains_and_blocks_stale_retry_execution() {
    let home = tempfile::tempdir().unwrap();
    let engine = seed_r2_engine(home.path(), "light").await;
    let tap = R2Tap::new(R2ProxyFaults::default(), None);
    let rpc = connect_tapped(
        Arc::clone(&engine),
        home.path(),
        Arc::clone(&tap),
        std::time::Duration::from_secs(4),
    )
    .await;
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 1;
        s.locale = "zh-CN".into();
    });
    refresh(&rpc, &bridge).await;

    // Commit once so last_writer is populated, then simulate a cloned retry_intent captured
    // before capability degrades via empty-revisions publish (LegacyUnsupported).
    let first = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 1,
            edit: first,
        },
    )
    .await;
    assert_eq!(tap.counts().client_sent_apply, 1);
    assert!(
        bridge
            .snapshot()
            .edits
            .last_writer
            .contains_key("appearance.mode")
    );

    let stale_retry = make_pref_intent(&bridge, "appearance.mode", json!("light"));
    assert!(!stale_retry.changes[0].expected.is_empty());

    // Empty-revisions publish transitions to LegacyUnsupported and clears last_writer/queued_writer.
    let empty_view = PreferenceView {
        settings: rpc.get_settings_raw().await.unwrap(),
        revisions: Default::default(),
    };
    bridge.update_snapshot(|s| publish(s, &empty_view));
    let snap = bridge.snapshot();
    assert_eq!(
        snap.edits.preference_capability,
        PreferenceCapability::LegacyUnsupported
    );
    assert!(snap.edits.last_writer.is_empty());
    assert!(snap.edits.queued_writer.is_empty());

    // Submitting the previously captured retry intent MUST be blocked with 0 extra RPCs.
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 2,
            edit: stale_retry,
        },
    )
    .await;
    assert_eq!(tap.counts().client_sent_apply, 1);
    assert_eq!(
        bridge
            .snapshot()
            .edits
            .preference_failure
            .as_ref()
            .map(|f| f.kind),
        Some(FailureKind::Unsupported)
    );
    assert_eq!(
        cold_read_settings(home.path()).await["appearance"]["mode"],
        "dark"
    );
}

#[tokio::test]
async fn r5_retry_intent_conditional_positive_and_unknown_nonempty_rejected() {
    // Paired Conditional positive control + Unknown non-empty revisions negative control.
    // Preserves frozen legacy `retry_intent_enforces_exact_cause_source_and_revision_invariants`
    // verbatim while proving `retry_intent` and `edits::write` enforce the identical predicate.
    let source = Source {
        client: 1,
        connection: 2,
        generation: 1,
        attachment: 3,
    };
    let rev = BTreeMap::from([("appearance.mode".into(), "rev-a".into())]);
    let mut orig = Intent::new(source);
    orig.push(&rev, "appearance.mode", json!("dark"));

    let mut snap = RuntimeSnapshot {
        connected: true,
        ..Default::default()
    };
    snap.edits.source = source;
    snap.edits.revisions = rev.clone();
    snap.edits.preference_capability = PreferenceCapability::Conditional;

    for kind in [
        FailureKind::InvalidInput,
        FailureKind::Conflict,
        FailureKind::Unsupported,
        FailureKind::Unauthorized,
        FailureKind::Unknown,
    ] {
        let failure = PreferenceFailure {
            op: orig.operation,
            kind,
            source,
            fields: orig.keys(),
            message: "err".into(),
            retry: Some(Box::new(orig.clone())),
        };
        assert!(
            failure.retry_intent(&snap).is_none(),
            "non-retryable {kind:?} must never allow retry even under Conditional"
        );
    }

    let failure = PreferenceFailure {
        op: orig.operation,
        kind: FailureKind::TransientNotWritten,
        source,
        fields: orig.keys(),
        message: "busy".into(),
        retry: Some(Box::new(orig.clone())),
    };
    let retry = failure
        .retry_intent(&snap)
        .expect("Conditional + TransientNotWritten + matching live rev allows safe retry");
    assert_ne!(retry.operation, orig.operation);
    assert_eq!(retry.source, source);
    assert_eq!(retry.changes, orig.changes);

    // Non-Conditional capabilities MUST reject retry even when `revisions` is non-empty & matching.
    for blocked in [
        PreferenceCapability::Unknown,
        PreferenceCapability::ReadFailed,
        PreferenceCapability::LegacyUnsupported,
        PreferenceCapability::Unauthorized,
    ] {
        let mut degraded = snap.clone();
        degraded.edits.preference_capability = blocked;
        assert!(
            failure.retry_intent(&degraded).is_none(),
            "{blocked:?} with non-empty revisions must NEVER offer retry"
        );
    }

    // Rev change, source change, disconnect, newer queued_writer, or newer last_writer revokes retry.
    let mut moved_rev = snap.clone();
    moved_rev
        .edits
        .revisions
        .insert("appearance.mode".into(), "rev-b".into());
    assert!(failure.retry_intent(&moved_rev).is_none());

    let mut moved_source = snap.clone();
    moved_source.edits.source.connection = 3;
    assert!(failure.retry_intent(&moved_source).is_none());

    let mut disconnected = snap.clone();
    disconnected.connected = false;
    assert!(failure.retry_intent(&disconnected).is_none());

    let mut queued = snap.clone();
    queued
        .edits
        .queued_writer
        .insert("appearance.mode".into(), retry.operation);
    assert!(failure.retry_intent(&queued).is_none());

    let mut newer_confirmed = snap.clone();
    newer_confirmed
        .edits
        .last_writer
        .insert("appearance.mode".into(), (retry.operation, "rev-a".into()));
    assert!(failure.retry_intent(&newer_confirmed).is_none());

    // Publish advancing affected field strips `failure.retry` permanently (even if ABA reverts rev),
    // whereas an unrelated field change leaves `failure.retry` intact.
    let mut pub_snap = snap.clone();
    pub_snap.edits.preference_failure = Some(failure.clone());
    let unrelated_view = PreferenceView {
        settings: serde_json::from_value(json!({})).unwrap(),
        revisions: BTreeMap::from([
            ("appearance.mode".into(), "rev-a".into()),
            ("git.branchPrefix".into(), "rev-g-new".into()),
        ]),
    };
    publish(&mut pub_snap, &unrelated_view);
    assert!(
        pub_snap
            .edits
            .preference_failure
            .as_ref()
            .and_then(|f| f.retry_intent(&pub_snap))
            .is_some(),
        "unrelated field advancement must keep valid retry intact"
    );
    let moved_view = PreferenceView {
        settings: serde_json::from_value(json!({})).unwrap(),
        revisions: BTreeMap::from([("appearance.mode".into(), "rev-b".into())]),
    };
    publish(&mut pub_snap, &moved_view);
    assert!(
        pub_snap
            .edits
            .preference_failure
            .as_ref()
            .unwrap()
            .retry
            .is_none(),
        "external advancement on affected field must permanently clear retry"
    );
    let aba_view = PreferenceView {
        settings: serde_json::from_value(json!({})).unwrap(),
        revisions: BTreeMap::from([("appearance.mode".into(), "rev-a".into())]),
    };
    publish(&mut pub_snap, &aba_view);
    assert!(
        pub_snap
            .edits
            .preference_failure
            .as_ref()
            .and_then(|f| f.retry_intent(&pub_snap))
            .is_none(),
        "ABA revert after external advancement must never resurrect stripped retry"
    );

    // End-to-end negative proof: Unknown with non-empty revisions on real duplex Core
    // blocks both retry_intent and edits::write with 0 wire writes.
    let home = tempfile::tempdir().unwrap();
    let engine = seed_r2_engine(home.path(), "light").await;
    let tap = R2Tap::new(R2ProxyFaults::default(), None);
    let rpc = connect_tapped(
        Arc::clone(&engine),
        home.path(),
        Arc::clone(&tap),
        std::time::Duration::from_secs(4),
    )
    .await;
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 1;
        s.locale = "zh-CN".into();
    });
    refresh(&rpc, &bridge).await;
    let real_revs = bridge.snapshot().edits.revisions.clone();
    let real_src = bridge.snapshot().edits.source;
    let mut unknown_intent = Intent::new(real_src);
    unknown_intent.push(&real_revs, "appearance.mode", json!("dark"));
    bridge.update_snapshot(|s| {
        s.edits.preference_capability = PreferenceCapability::Unknown;
        s.edits.revisions = real_revs.clone();
        s.edits.preference_failure = Some(PreferenceFailure {
            op: unknown_intent.operation,
            kind: FailureKind::TransientNotWritten,
            source: real_src,
            fields: unknown_intent.keys(),
            message: "busy".into(),
            retry: Some(Box::new(unknown_intent.clone())),
        });
    });
    let unk_snap = bridge.snapshot();
    assert!(!unk_snap.edits.revisions.is_empty());
    assert!(
        unk_snap
            .edits
            .preference_failure
            .as_ref()
            .unwrap()
            .retry_intent(&unk_snap)
            .is_none()
    );
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 1,
            edit: unknown_intent,
        },
    )
    .await;
    assert_eq!(tap.counts().client_sent_apply, 0);
    assert_eq!(
        bridge
            .snapshot()
            .edits
            .preference_failure
            .as_ref()
            .map(|f| f.kind),
        Some(FailureKind::Unknown)
    );
    assert_eq!(
        cold_read_settings(home.path()).await["appearance"]["mode"],
        "light"
    );
}

#[tokio::test]
async fn r5_external_publish_advancement_no_regression_cross_field_and_basis_checks() {
    let home = tempfile::tempdir().unwrap();
    let engine = seed_r2_engine(home.path(), "light").await;
    let tap = R2Tap::new(R2ProxyFaults::default(), None);
    let rpc = connect_tapped(
        Arc::clone(&engine),
        home.path(),
        Arc::clone(&tap),
        std::time::Duration::from_secs(4),
    )
    .await;
    let ext = connect(home.path()).await;
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 1;
        s.locale = "zh-CN".into();
    });
    refresh(&rpc, &bridge).await;

    // 1. Consecutive local edits on same field safely chain via direct causal `last_writer`,
    //    and `settle(..., true)` removes settled `queued_writer` entries.
    let (local_1, local_2) = {
        let mut a = None;
        let mut b = None;
        bridge.update_snapshot(|s| {
            a = Some(theme_intent(s, SettingsAppearanceMode::Dark));
            b = Some(theme_intent(s, SettingsAppearanceMode::Light));
        });
        (a.unwrap(), b.unwrap())
    };
    assert_eq!(
        local_2.predecessors.get("appearance.mode"),
        Some(&local_1.operation)
    );
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 1,
            edit: local_1,
        },
    )
    .await;
    assert_eq!(
        bridge.snapshot().edits.queued_writer.get("appearance.mode"),
        Some(&local_2.operation),
        "settling op1 must preserve still-queued op2"
    );
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 2,
            edit: local_2,
        },
    )
    .await;
    assert!(
        bridge.snapshot().edits.queued_writer.is_empty(),
        "settling final queued op clears queued_writer"
    );
    assert!(
        bridge
            .snapshot()
            .edits
            .last_writer
            .contains_key("appearance.mode")
    );
    assert_eq!(tap.counts().server_committed_apply, 2);
    assert_eq!(
        cold_read_settings(home.path()).await["appearance"]["mode"],
        "light"
    );

    // 2. Commit local `appearance.mode = dark` AND `git.branchPrefix = "local/"` so both fields
    //    populate `last_writer`. Then external client advances ONLY `appearance.mode -> system`.
    let local_dark = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 3,
            edit: local_dark,
        },
    )
    .await;
    let local_git = make_pref_intent(&bridge, "git.branchPrefix", json!("local/"));
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 4,
            edit: local_git,
        },
    )
    .await;
    let snap_before_ext = bridge.snapshot();
    assert!(
        snap_before_ext
            .edits
            .last_writer
            .contains_key("appearance.mode")
    );
    assert!(
        snap_before_ext
            .edits
            .last_writer
            .contains_key("git.branchPrefix")
    );
    let local_dark_rev = snap_before_ext.edits.revisions["appearance.mode"].clone();
    let local_git_op = snap_before_ext.edits.last_writer["git.branchPrefix"].0;

    // Queue a cross-field local git edit BEFORE external client modifies appearance.mode.
    let queued_git_next = make_pref_intent(&bridge, "git.branchPrefix", json!("local2/"));
    assert_eq!(
        queued_git_next.predecessors.get("git.branchPrefix"),
        Some(&local_git_op)
    );

    let ext_revs = read(&ext).await.unwrap().revisions;
    let _ = ext
        .call::<peer_contract::registry::ApplyPreferences>(&ApplyPreferencesParams {
            operation: "r5-ext-mode-system".into(),
            changes: vec![PreferenceChange {
                field: "appearance.mode".into(),
                expected: ext_revs["appearance.mode"].clone(),
                change: PreferenceAction::Set(serde_json::from_value(json!("system")).unwrap()),
            }],
        })
        .await
        .unwrap();
    refresh(&rpc, &bridge).await;

    let snap_after_ext = bridge.snapshot();
    assert_ne!(
        snap_after_ext.edits.revisions["appearance.mode"], local_dark_rev,
        "external advancement must advance appearance.mode revision"
    );
    assert!(
        !snap_after_ext
            .edits
            .last_writer
            .contains_key("appearance.mode"),
        "publish must evict stale last_writer for externally-advanced appearance.mode"
    );
    assert!(
        snap_after_ext
            .edits
            .last_writer
            .contains_key("git.branchPrefix"),
        "publish must preserve untouched last_writer for cross-field git.branchPrefix"
    );
    assert_eq!(
        snap_after_ext.edits.queued_writer.get("git.branchPrefix"),
        Some(&queued_git_next.operation),
        "publish must preserve still-queued cross-field writer"
    );

    // Fresh local edit on appearance.mode (captured on rev2) MUST NOT regress to local_dark_rev!
    let fresh_mode = make_pref_intent(&bridge, "appearance.mode", json!("light"));
    assert!(fresh_mode.predecessors.is_empty());
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 5,
            edit: fresh_mode,
        },
    )
    .await;
    assert!(
        bridge.snapshot().edits.preference_failure.is_none(),
        "fresh edit after external advancement must commit cleanly without version regression"
    );
    assert_eq!(
        cold_read_settings(home.path()).await["appearance"]["mode"],
        "light"
    );

    // Cross-field queued git edit MUST still commit cleanly!
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 6,
            edit: queued_git_next,
        },
    )
    .await;
    assert!(bridge.snapshot().edits.preference_failure.is_none());
    assert_eq!(
        cold_read_settings(home.path()).await["git"]["branchPrefix"],
        "local2/"
    );

    // 3. Simultaneous external edit while local queued edit holds old expected:
    //    publish MUST NOT blindly upgrade the queued draft; Core rejects with Conflict!
    let stale_queued_mode = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
    let ext_revs2 = read(&ext).await.unwrap().revisions;
    let _ = ext
        .call::<peer_contract::registry::ApplyPreferences>(&ApplyPreferencesParams {
            operation: "r5-ext-simultaneous".into(),
            changes: vec![PreferenceChange {
                field: "appearance.mode".into(),
                expected: ext_revs2["appearance.mode"].clone(),
                change: PreferenceAction::Set(serde_json::from_value(json!("system")).unwrap()),
            }],
        })
        .await
        .unwrap();
    refresh(&rpc, &bridge).await;
    assert_eq!(
        bridge.snapshot().edits.queued_writer.get("appearance.mode"),
        Some(&stale_queued_mode.operation),
        "still-queued local op remains tracked until settled"
    );
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 7,
            edit: stale_queued_mode,
        },
    )
    .await;
    assert_eq!(
        bridge
            .snapshot()
            .edits
            .preference_failure
            .as_ref()
            .map(|f| f.kind),
        Some(FailureKind::Conflict)
    );
    assert!(bridge.snapshot().edits.queued_writer.is_empty());
    assert_eq!(
        cold_read_settings(home.path()).await["appearance"]["mode"],
        "system",
        "external simultaneous edit must never be overwritten by blind draft upgrade"
    );

    // 4. Missing original editing basis (`expected == ""`) MUST be rejected even when
    //    `last_writer` holds a valid predecessor on the same Conditional source.
    bridge.update_snapshot(clear_abandoned_failures);
    let good_mode = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
    let good_op = good_mode.operation;
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 8,
            edit: good_mode,
        },
    )
    .await;
    assert_eq!(
        bridge
            .snapshot()
            .edits
            .last_writer
            .get("appearance.mode")
            .map(|(op, _)| *op),
        Some(good_op)
    );
    let sent_before_empty = tap.counts().client_sent_apply;
    let mut empty_basis = Intent::new(bridge.snapshot().edits.source);
    empty_basis.push(&BTreeMap::new(), "appearance.mode", json!("light"));
    empty_basis
        .predecessors
        .insert("appearance.mode".into(), good_op);
    assert!(empty_basis.changes[0].expected.is_empty());
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 9,
            edit: empty_basis,
        },
    )
    .await;
    assert_eq!(
        tap.counts().client_sent_apply,
        sent_before_empty,
        "empty original editing basis must be rejected locally even with matching predecessor"
    );
    assert_eq!(
        bridge
            .snapshot()
            .edits
            .preference_failure
            .as_ref()
            .map(|f| f.kind),
        Some(FailureKind::Unknown)
    );
    assert_eq!(
        cold_read_settings(home.path()).await["appearance"]["mode"],
        "dark"
    );
}

#[tokio::test]
async fn r5_read_failed_recovery_writer_cleanup_post_commit_drop_and_mixed_precheck() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let home = tempfile::tempdir().unwrap();
    let engine = seed_r2_engine(home.path(), "light").await;
    let tap = R2Tap::new(R2ProxyFaults::default(), None);
    let rpc = connect_tapped(
        Arc::clone(&engine),
        home.path(),
        Arc::clone(&tap),
        std::time::Duration::from_millis(300),
    )
    .await;
    let ext = connect(home.path()).await;
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 1;
        s.locale = "zh-CN".into();
    });
    refresh(&rpc, &bridge).await;

    // 1. ReadFailed MUST clear revisions, last_writer, queued_writer, and strip preference_failure.retry.
    let ok_edit = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 1,
            edit: ok_edit,
        },
    )
    .await;
    let pending_edit = make_pref_intent(&bridge, "appearance.mode", json!("light"));
    let src = bridge.snapshot().edits.source;
    bridge.update_snapshot(|s| {
        s.edits.preference_failure = Some(PreferenceFailure {
            op: pending_edit.operation,
            kind: FailureKind::TransientNotWritten,
            source: src,
            fields: pending_edit.keys(),
            message: "busy".into(),
            retry: Some(Box::new(pending_edit.clone())),
        });
    });
    assert!(!bridge.snapshot().edits.queued_writer.is_empty());
    assert!(!bridge.snapshot().edits.last_writer.is_empty());

    tap.set_faults(R2ProxyFaults {
        read_for_edit_error: Some((-32000, "R5_READ_FAIL")),
        ..Default::default()
    });
    refresh(&rpc, &bridge).await;
    let rf_snap = bridge.snapshot();
    assert_eq!(
        rf_snap.edits.preference_capability,
        PreferenceCapability::ReadFailed
    );
    assert!(rf_snap.edits.revisions.is_empty());
    assert!(rf_snap.edits.last_writer.is_empty());
    assert!(
        rf_snap.edits.queued_writer.is_empty(),
        "ReadFailed must clear queued_writer consistently with Unauthorized and LegacyUnsupported"
    );
    assert!(
        rf_snap
            .edits
            .preference_failure
            .as_ref()
            .unwrap()
            .retry
            .is_none(),
        "ReadFailed must strip stale retry while preserving failure attribution"
    );

    // Recovering to Conditional triggers 0 auto-writes, leaves queued_writer empty, and does NOT resurrect retry.
    let sent_before_rec = tap.counts().client_sent_apply;
    tap.set_faults(R2ProxyFaults::default());
    refresh(&rpc, &bridge).await;
    let rec_snap = bridge.snapshot();
    assert_eq!(
        rec_snap.edits.preference_capability,
        PreferenceCapability::Conditional
    );
    assert_eq!(tap.counts().client_sent_apply, sent_before_rec);
    assert!(rec_snap.edits.queued_writer.is_empty());
    assert!(
        rec_snap
            .edits
            .preference_failure
            .as_ref()
            .and_then(|f| f.retry_intent(&rec_snap))
            .is_none()
    );
    bridge.update_snapshot(clear_abandoned_failures);

    // 2. Post-commit reply drop: Core commits `light`, reply drops -> timeout -> refresh sees `light`,
    //    but `last_writer` MUST NOT record unverified op; a queued chained op2 holding old `rev_dark`
    //    MUST get Conflict (never blind upgrade to `rev_light`).
    let next_apply_nth = tap.counts().client_sent_apply + 1;
    tap.set_faults(R2ProxyFaults {
        apply_faults: vec![R2ApplyFault::DropReplyAfterCommit {
            nth: next_apply_nth,
        }],
        ..Default::default()
    });
    let (drop_op1, chained_op2) = {
        let mut a = None;
        let mut b = None;
        bridge.update_snapshot(|s| {
            a = Some(theme_intent(s, SettingsAppearanceMode::Light));
            b = Some(theme_intent(s, SettingsAppearanceMode::System));
        });
        (a.unwrap(), b.unwrap())
    };
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 2,
            edit: drop_op1,
        },
    )
    .await;
    assert_eq!(
        bridge
            .snapshot()
            .edits
            .preference_failure
            .as_ref()
            .map(|f| f.kind),
        Some(FailureKind::Unknown)
    );
    assert!(
        !bridge
            .snapshot()
            .edits
            .last_writer
            .contains_key("appearance.mode"),
        "post-commit dropped reply must never record unverified last_writer"
    );
    assert_eq!(
        cold_read_settings(home.path()).await["appearance"]["mode"],
        "light"
    );

    tap.set_faults(R2ProxyFaults::default());
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 3,
            edit: chained_op2,
        },
    )
    .await;
    assert_eq!(
        bridge
            .snapshot()
            .edits
            .preference_failure
            .as_ref()
            .map(|f| f.kind),
        Some(FailureKind::Conflict),
        "chained op after unverified dropped reply must conflict rather than blindly upgrading"
    );
    assert_eq!(
        cold_read_settings(home.path()).await["appearance"]["mode"],
        "light"
    );

    // 3. Racing notification before held reply:
    //    External client advances `appearance.mode -> system` and refreshes BEFORE op_held reply lands
    //    -> reconcile sees newer external rev -> returns Unknown, never overwrites newer state or last_writer.
    bridge.update_snapshot(clear_abandoned_failures);
    let reached = Arc::new(tokio::sync::Notify::new());
    let gate = Arc::new(tokio::sync::Notify::new());
    let held_nth = tap.counts().client_sent_apply + 1;
    tap.set_faults(R2ProxyFaults {
        apply_faults: vec![R2ApplyFault::HoldReplyAfterCommit {
            nth: held_nth,
            reached: Arc::clone(&reached),
            gate: Arc::clone(&gate),
        }],
        ..Default::default()
    });
    let op_held = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
    let rpc_held = rpc.clone();
    let bridge_held = Arc::clone(&bridge);
    let held_task = tokio::spawn(async move {
        handle_wave4_worker_command(
            &rpc_held,
            &bridge_held,
            AppCommand::SavePreferencesAt {
                seq: 4,
                edit: op_held,
            },
        )
        .await;
    });
    reached.notified().await;
    let ext_revs = read(&ext).await.unwrap().revisions;
    let _ = ext
        .call::<peer_contract::registry::ApplyPreferences>(&ApplyPreferencesParams {
            operation: "r5-ext-before-held-reply".into(),
            changes: vec![PreferenceChange {
                field: "appearance.mode".into(),
                expected: ext_revs["appearance.mode"].clone(),
                change: PreferenceAction::Set(serde_json::from_value(json!("system")).unwrap()),
            }],
        })
        .await
        .unwrap();
    tap.set_faults(R2ProxyFaults::default());
    refresh(&rpc, &bridge).await;
    assert_eq!(
        bridge.snapshot().settings_state.appearance_mode,
        SettingsAppearanceMode::System
    );
    gate.notify_one();
    held_task.await.unwrap();
    assert_eq!(
        bridge.snapshot().settings_state.appearance_mode,
        SettingsAppearanceMode::System,
        "late reply must never overwrite newer external state"
    );
    assert!(
        !bridge
            .snapshot()
            .edits
            .last_writer
            .contains_key("appearance.mode")
    );
    assert_eq!(
        bridge
            .snapshot()
            .edits
            .preference_failure
            .as_ref()
            .map(|f| f.kind),
        Some(FailureKind::Unknown)
    );

    // 4. Mixed command pre-checks prevent partial preference writes:
    //    4a) Missing `bots` workspace rejects BEFORE `settings.applyChanges` (0 writes).
    bridge.update_snapshot(clear_abandoned_failures);
    let sent_before_mixed = tap.counts().client_sent_apply;
    let mut mixed_no_bots = make_pref_intent(&bridge, "appearance.mode", json!("light"));
    mixed_no_bots.auto_curate = Some(false);
    assert!(bridge.snapshot().bots.is_empty());
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 5,
            edit: mixed_no_bots,
        },
    )
    .await;
    assert_eq!(
        tap.counts().client_sent_apply,
        sent_before_mixed,
        "mixed command with missing bots workspace must reject before settings.applyChanges"
    );
    assert_eq!(
        bridge
            .snapshot()
            .edits
            .preference_failure
            .as_ref()
            .map(|f| f.kind),
        Some(FailureKind::InvalidInput)
    );
    assert_eq!(
        cold_read_settings(home.path()).await["appearance"]["mode"],
        "system"
    );

    //    4b) Memory `project.memory.list` Unauthorized (-32005) on a mixed batch rejects BEFORE
    //        `settings.applyChanges` (0 partial preference writes!).
    let mem_home = tempfile::tempdir().unwrap();
    let mem_engine = seed_r2_engine(mem_home.path(), "light").await;
    let apply_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mem_list_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mem_rpc = {
        let (client_end, tap_client) = tokio::io::duplex(256 * 1024);
        let (tap_server, server_end) = tokio::io::duplex(256 * 1024);
        let (sr, sw) = tokio::io::split(server_end);
        tokio::spawn(serve_connection(Arc::clone(&mem_engine), sr, sw));
        let (c_read, c_write) = tokio::io::split(tap_client);
        let (s_read, mut s_write) = tokio::io::split(tap_server);
        let c_write = Arc::new(tokio::sync::Mutex::new(c_write));
        let c_write_s2c = Arc::clone(&c_write);
        let apply_c = Arc::clone(&apply_count);
        let list_c = Arc::clone(&mem_list_count);
        tokio::spawn(async move {
            let mut lines = BufReader::new(c_read).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if line.trim().is_empty() {
                    continue;
                }
                if let Ok(val) = serde_json::from_str::<Value>(&line) {
                    let method = val["method"].as_str().unwrap_or("");
                    if method == peer_contract::registry::APPLY_PREFERENCES {
                        apply_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                    if method == peer_contract::registry::PROJECT_MEMORY_LIST
                        && let Some(req_id) = val.get("id").cloned()
                    {
                        list_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        let resp = json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "error": {
                                "code": peer_contract::errors::CODE_UNAUTHORIZED,
                                "message": "MEMORY_UNAUTHORIZED"
                            }
                        });
                        let mut w = c_write.lock().await;
                        let _ = w.write_all(format!("{resp}\n").as_bytes()).await;
                        let _ = w.flush().await;
                        continue;
                    }
                }
                if s_write
                    .write_all(format!("{line}\n").as_bytes())
                    .await
                    .is_err()
                {
                    break;
                }
                let _ = s_write.flush().await;
            }
        });
        tokio::spawn(async move {
            let mut lines = BufReader::new(s_read).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if line.trim().is_empty() {
                    continue;
                }
                let mut w = c_write_s2c.lock().await;
                if w.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                    break;
                }
                let _ = w.flush().await;
            }
        });
        let (cr, cw) = tokio::io::split(client_end);
        PeerRpcClient::from_client(
            LocalCoreClient::connect_io(
                cr,
                cw,
                LocalCoreClientConfig::new(mem_home.path()).with_heartbeat_interval(None),
            )
            .await
            .unwrap(),
        )
    };
    let mem_bridge = RuntimeBridge::new_isolated();
    mem_bridge.update_snapshot(|s| {
        crate::state::apply_wave1_verification_fixture(s);
        s.connected = true;
        s.generation = 1;
        s.locale = "zh-CN".into();
    });
    refresh(&mem_rpc, &mem_bridge).await;
    let mut mixed_mem_denied = make_pref_intent(&mem_bridge, "appearance.mode", json!("dark"));
    mixed_mem_denied.auto_curate = Some(false);
    handle_wave4_worker_command(
        &mem_rpc,
        &mem_bridge,
        AppCommand::SavePreferencesAt {
            seq: 1,
            edit: mixed_mem_denied,
        },
    )
    .await;
    assert_eq!(mem_list_count.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(
        apply_count.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "mixed batch with unauthorized memory pre-check must send 0 settings.applyChanges"
    );
    assert_eq!(
        mem_bridge
            .snapshot()
            .edits
            .preference_failure
            .as_ref()
            .map(|f| f.kind),
        Some(FailureKind::Unauthorized)
    );
    assert_eq!(
        cold_read_settings(mem_home.path()).await["appearance"]["mode"],
        "light"
    );
}

#[tokio::test]
async fn r5_preference_tx_queue_degradation_and_inflight_control() {
    // Mirrors the production serial `preference_tx` consumer in `state.rs:2052-2059, 3165-3179`
    // using `RuntimeBridge::test_worker()` (unit-test harness; does not launch real daemon socket).
    let home = tempfile::tempdir().unwrap();
    let engine = seed_r2_engine(home.path(), "light").await;
    let reached = Arc::new(tokio::sync::Notify::new());
    let gate = Arc::new(tokio::sync::Notify::new());
    let tap = R2Tap::new(
        R2ProxyFaults {
            apply_faults: vec![R2ApplyFault::HoldBeforeError {
                nth: 1,
                reached: Arc::clone(&reached),
                gate: Arc::clone(&gate),
                code: i64::from(peer_contract::errors::CODE_UNAUTHORIZED),
                message: "R5_QUEUE_REVOKED",
            }],
            ..Default::default()
        },
        None,
    );
    let rpc = connect_tapped(
        Arc::clone(&engine),
        home.path(),
        Arc::clone(&tap),
        std::time::Duration::from_secs(4),
    )
    .await;
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 1;
        s.locale = "zh-CN".into();
    });
    refresh(&rpc, &bridge).await;

    let mut worker_rx = bridge.test_worker();
    let (preference_tx, mut preference_rx) = tokio::sync::mpsc::unbounded_channel::<AppCommand>();
    let done_tx = Arc::new(tokio::sync::Notify::new());
    let completed = Arc::new(std::sync::atomic::AtomicUsize::new(0));

    let consumer_rpc = rpc.clone();
    let consumer_bridge = Arc::clone(&bridge);
    let consumer_done = Arc::clone(&done_tx);
    let consumer_count = Arc::clone(&completed);
    let consumer = tokio::spawn(async move {
        while let Some(cmd) = preference_rx.recv().await {
            Box::pin(handle_wave4_worker_command(
                &consumer_rpc,
                &consumer_bridge,
                cmd,
            ))
            .await;
            consumer_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            consumer_done.notify_waiters();
        }
    });

    let router_bridge = Arc::clone(&bridge);
    let router = tokio::spawn(async move {
        while let Some(cmd) = worker_rx.recv().await {
            match cmd {
                cmd @ (AppCommand::SavePreferencesAt { .. }
                | AppCommand::SetLocale { .. }
                | AppCommand::SetEmergencyStopHotkey(_)
                | AppCommand::SetSyncRuntimeQuotas(_)) => {
                    let _ = preference_tx.send(cmd);
                }
                AppCommand::SetTheme(mode) => {
                    let pref_mode = if mode == crate::ui::theme::FrostTheme::Paper {
                        SettingsAppearanceMode::Light
                    } else {
                        SettingsAppearanceMode::Dark
                    };
                    let mut queued = None;
                    router_bridge.update_snapshot(|s| {
                        let edit = theme_intent(s, pref_mode);
                        queued = Some((s.appearance_seq, edit));
                    });
                    if let Some((seq, edit)) = queued {
                        let _ = preference_tx.send(AppCommand::SavePreferencesAt { seq, edit });
                    }
                }
                _ => {}
            }
        }
    });

    // 1. Enqueue two chained ToggleTheme saves into `preference_tx`. Op1 hits -32005 Unauthorized
    //    on Core -> revokes writers & capability -> queued Op2 (carrying non-empty expected) MUST
    //    be rejected inside atomic lock with 0 extra wire writes.
    let (q1, q2) = {
        let mut a = None;
        let mut b = None;
        bridge.update_snapshot(|s| {
            a = Some(theme_intent(s, SettingsAppearanceMode::Dark));
            b = Some(theme_intent(s, SettingsAppearanceMode::Light));
        });
        (a.unwrap(), b.unwrap())
    };
    bridge.send_worker_command(AppCommand::SavePreferencesAt { seq: 1, edit: q1 });
    bridge.send_worker_command(AppCommand::SavePreferencesAt { seq: 2, edit: q2 });
    reached.notified().await;
    gate.notify_one();

    while completed.load(std::sync::atomic::Ordering::SeqCst) < 2 {
        done_tx.notified().await;
    }
    assert_eq!(
        tap.counts().client_sent_apply,
        1,
        "queued op2 must NOT cross wire after op1 triggers Unauthorized"
    );
    assert_eq!(
        bridge.snapshot().edits.preference_capability,
        PreferenceCapability::Unauthorized
    );
    assert!(bridge.snapshot().edits.queued_writer.is_empty());
    assert_eq!(
        bridge
            .snapshot()
            .edits
            .preference_failure
            .as_ref()
            .map(|f| f.kind),
        Some(FailureKind::Unauthorized)
    );

    // 2. Recover to Conditional (0 auto-writes), enqueue SetTheme(Obsidian) + SetTheme(Paper) +
    //    independent SetLocale via `preference_tx` -> sequential commits in order.
    tap.set_faults(R2ProxyFaults::default());
    refresh(&rpc, &bridge).await;
    assert_eq!(
        bridge.snapshot().edits.preference_capability,
        PreferenceCapability::Conditional
    );
    assert_eq!(tap.counts().client_sent_apply, 1);

    bridge.send_worker_command(AppCommand::SetTheme(crate::ui::theme::FrostTheme::Obsidian));
    bridge.send_worker_command(AppCommand::SetTheme(crate::ui::theme::FrostTheme::Paper));
    bridge.send_worker_command(AppCommand::SetLocale {
        revision: 1,
        locale: "en-US".into(),
    });
    while completed.load(std::sync::atomic::Ordering::SeqCst) < 5 {
        done_tx.notified().await;
    }
    assert_eq!(tap.counts().client_sent_apply, 3);
    assert_eq!(tap.counts().server_committed_apply, 2);
    assert!(bridge.snapshot().edits.queued_writer.is_empty());
    let final_cold = cold_read_settings(home.path()).await;
    assert_eq!(final_cold["appearance"]["mode"], "light");
    assert_eq!(final_cold["locale"], "en-US");

    // 3. Under LegacyUnsupported, independent SetLocale queued in `preference_tx` still succeeds
    //    while SetTheme is blocked with 0 extra applyChanges.
    tap.set_faults(R2ProxyFaults {
        read_for_edit_error: Some((-32601, "Method not found")),
        ..Default::default()
    });
    refresh(&rpc, &bridge).await;
    assert_eq!(
        bridge.snapshot().edits.preference_capability,
        PreferenceCapability::LegacyUnsupported
    );
    bridge.send_worker_command(AppCommand::SetTheme(crate::ui::theme::FrostTheme::Obsidian));
    bridge.send_worker_command(AppCommand::SetLocale {
        revision: 2,
        locale: "zh-CN".into(),
    });
    while completed.load(std::sync::atomic::Ordering::SeqCst) < 7 {
        done_tx.notified().await;
    }
    assert_eq!(tap.counts().client_sent_apply, 3);
    assert_eq!(
        bridge
            .snapshot()
            .edits
            .preference_failure
            .as_ref()
            .map(|f| f.kind),
        Some(FailureKind::Unsupported)
    );
    assert_eq!(cold_read_settings(home.path()).await["locale"], "zh-CN");

    router.abort();
    consumer.abort();
}

#[tokio::test]
async fn r6_ce02_same_value_regression_and_non_same_value_cross_entry_interleavings() {
    // Part 1: Preserved original CE-02 same-value sample (`light` -> Dark -> Light -> System).
    // Even where Core content SHA-256 happens to match `rev("light")` after Op2 cycles back,
    // `register_intent` MUST still link Op3 to authoritative `queued_writer` (Op2), NOT stale
    // caller-side `settings_prev` (Op1).
    {
        let home = tempfile::tempdir().unwrap();
        let engine = seed_r2_engine(home.path(), "light").await;
        let tap = R2Tap::new(R2ProxyFaults::default(), None);
        let rpc = connect_tapped(
            Arc::clone(&engine),
            home.path(),
            Arc::clone(&tap),
            std::time::Duration::from_secs(4),
        )
        .await;
        let bridge = RuntimeBridge::new_isolated();
        bridge.update_snapshot(|s| {
            s.connected = true;
            s.generation = 1;
            s.locale = "zh-CN".into();
        });
        refresh(&rpc, &bridge).await;

        let snap0 = bridge.snapshot();
        let source = snap0.edits.source;
        let baseline_revs = snap0.edits.revisions.clone();
        let mut settings_prev = BTreeMap::<String, u64>::new();

        let mut d1 = snap0.settings_state.clone();
        d1.appearance_mode = SettingsAppearanceMode::Dark;
        d1.modified.insert("appearance.mode".into());
        let mut op1 = Intent::capture(&d1, source, &baseline_revs, &settings_prev);
        settings_prev.insert("appearance.mode".into(), op1.operation);
        bridge.update_snapshot(|s| register_intent(s, &mut op1));

        let mut op2 = None;
        bridge.update_snapshot(|s| {
            op2 = Some(theme_intent(s, SettingsAppearanceMode::Light));
        });
        let op2 = op2.unwrap();
        assert_eq!(
            op2.predecessors.get("appearance.mode"),
            Some(&op1.operation)
        );

        let mut d3 = d1.clone();
        d3.appearance_mode = SettingsAppearanceMode::System;
        d3.modified.clear();
        d3.modified.insert("appearance.mode".into());
        let mut op3 = Intent::capture(&d3, source, &baseline_revs, &settings_prev);
        bridge.update_snapshot(|s| register_intent(s, &mut op3));
        assert_eq!(
            op3.predecessors.get("appearance.mode"),
            Some(&op2.operation),
            "CE-02 same-value sample: Op3 must chain to authoritative queued Op2, not stale parallel Op1"
        );

        for (seq, edit) in [(1, op1), (2, op2), (3, op3)] {
            handle_wave4_worker_command(&rpc, &bridge, AppCommand::SavePreferencesAt { seq, edit })
                .await;
        }
        assert!(bridge.snapshot().edits.preference_failure.is_none());
        assert_eq!(
            cold_read_settings(home.path()).await["appearance"]["mode"],
            "system"
        );
    }

    // Part 2: Non-same-value exposing contrast (`system` -> Dark -> Light -> System).
    // On `168bd0b5c`, Op2 writes `light` whose SHA-256 != `rev("system")`, so stale caller
    // `settings_prev = {mode: op1}` directly triggers Core `PREFERENCE_CONFLICT` on Op3.
    {
        let home = tempfile::tempdir().unwrap();
        let engine = seed_r2_engine(home.path(), "system").await;
        let tap = R2Tap::new(R2ProxyFaults::default(), None);
        let rpc = connect_tapped(
            Arc::clone(&engine),
            home.path(),
            Arc::clone(&tap),
            std::time::Duration::from_secs(4),
        )
        .await;
        let bridge = RuntimeBridge::new_isolated();
        bridge.update_snapshot(|s| {
            s.connected = true;
            s.generation = 1;
            s.locale = "zh-CN".into();
        });
        refresh(&rpc, &bridge).await;

        let snap0 = bridge.snapshot();
        let source = snap0.edits.source;
        let baseline_revs = snap0.edits.revisions.clone();
        let mut settings_prev = BTreeMap::<String, u64>::new();

        let mut d1 = snap0.settings_state.clone();
        d1.appearance_mode = SettingsAppearanceMode::Dark;
        d1.modified.insert("appearance.mode".into());
        let mut op1 = Intent::capture(&d1, source, &baseline_revs, &settings_prev);
        settings_prev.insert("appearance.mode".into(), op1.operation);
        bridge.update_snapshot(|s| register_intent(s, &mut op1));

        let mut op2 = None;
        bridge.update_snapshot(|s| {
            op2 = Some(theme_intent(s, SettingsAppearanceMode::Light));
        });
        let op2 = op2.unwrap();

        let mut d3 = d1.clone();
        d3.appearance_mode = SettingsAppearanceMode::System;
        d3.modified.clear();
        d3.modified.insert("appearance.mode".into());
        let mut op3 = Intent::capture(&d3, source, &baseline_revs, &settings_prev);
        bridge.update_snapshot(|s| register_intent(s, &mut op3));
        assert_eq!(
            op3.predecessors.get("appearance.mode"),
            Some(&op2.operation)
        );

        for (seq, edit) in [(1, op1), (2, op2), (3, op3)] {
            handle_wave4_worker_command(&rpc, &bridge, AppCommand::SavePreferencesAt { seq, edit })
                .await;
        }
        assert!(
            bridge.snapshot().edits.preference_failure.is_none(),
            "CE-02 non-same-value contrast must commit cleanly without false PREFERENCE_CONFLICT: {:?}",
            bridge.snapshot().edits.preference_failure
        );
        assert_eq!(tap.counts().server_committed_apply, 3);
        assert_eq!(
            cold_read_settings(home.path()).await["appearance"]["mode"],
            "system"
        );

        // Part 3: Reverse interleaving (`ToggleTheme -> Settings -> ToggleTheme`) and
        // toggle-and-revert (`system -> dark -> light -> dark`) share the same chain.
        let snap1 = bridge.snapshot();
        let s1 = snap1.edits.source;
        let revs1 = snap1.edits.revisions.clone();
        let mut r1 = None;
        bridge.update_snapshot(|s| {
            r1 = Some(theme_intent(s, SettingsAppearanceMode::Dark));
        });
        let r1 = r1.unwrap();

        let mut d_mid = snap1.settings_state.clone();
        d_mid.appearance_mode = SettingsAppearanceMode::Light;
        d_mid.modified.clear();
        d_mid.modified.insert("appearance.mode".into());
        let mut r2 = Intent::capture(&d_mid, s1, &revs1, &BTreeMap::new());
        bridge.update_snapshot(|s| register_intent(s, &mut r2));
        assert_eq!(r2.predecessors.get("appearance.mode"), Some(&r1.operation));

        let mut r3 = None;
        bridge.update_snapshot(|s| {
            r3 = Some(theme_intent(s, SettingsAppearanceMode::Dark));
        });
        let r3 = r3.unwrap();
        assert_eq!(r3.predecessors.get("appearance.mode"), Some(&r2.operation));

        for (seq, edit) in [(4, r1), (5, r2), (6, r3)] {
            handle_wave4_worker_command(&rpc, &bridge, AppCommand::SavePreferencesAt { seq, edit })
                .await;
        }
        assert!(bridge.snapshot().edits.preference_failure.is_none());
        assert_eq!(tap.counts().server_committed_apply, 6);
        assert_eq!(
            cold_read_settings(home.path()).await["appearance"]["mode"],
            "dark"
        );

        // Part 4: Disconnected `ToggleTheme` / `register_intent` must NOT leak `queued_writer`.
        bridge.update_snapshot(|s| {
            s.connected = false;
            s.edits.source.connection = 0;
        });
        let mut disc_edit = None;
        bridge.update_snapshot(|s| {
            disc_edit = Some(theme_intent(s, SettingsAppearanceMode::Light));
        });
        assert!(disc_edit.unwrap().predecessors.is_empty());
        assert!(
            bridge.snapshot().edits.queued_writer.is_empty(),
            "disconnected ToggleTheme must never pollute queued_writer"
        );
    }
}

#[tokio::test]
async fn r6_ce02_delayed_draft_preserves_basis_no_blind_follow_async_fail_revoke_and_partial_overlap()
 {
    let home = tempfile::tempdir().unwrap();
    let engine = seed_r2_engine(home.path(), "system").await;
    let tap = R2Tap::new(R2ProxyFaults::default(), None);
    let rpc = connect_tapped(
        Arc::clone(&engine),
        home.path(),
        Arc::clone(&tap),
        std::time::Duration::from_secs(4),
    )
    .await;
    let ext = connect(home.path()).await;
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 1;
        s.locale = "zh-CN".into();
    });
    refresh(&rpc, &bridge).await;

    // 1. Delayed stale draft captured on `rev_system` MUST NOT blindly chain onto a
    //    subsequently committed local `last_writer` (`dark`, `rev_dark != rev_system`).
    let snap0 = bridge.snapshot();
    let src0 = snap0.edits.source;
    let stale_revs = snap0.edits.revisions.clone();

    let mut toggle_op = None;
    bridge.update_snapshot(|s| {
        toggle_op = Some(theme_intent(s, SettingsAppearanceMode::Dark));
    });
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 1,
            edit: toggle_op.unwrap(),
        },
    )
    .await;
    assert_eq!(
        cold_read_settings(home.path()).await["appearance"]["mode"],
        "dark"
    );
    assert!(
        bridge
            .snapshot()
            .edits
            .last_writer
            .contains_key("appearance.mode")
    );

    let mut delayed_draft = snap0.settings_state.clone();
    delayed_draft.appearance_mode = SettingsAppearanceMode::Light;
    delayed_draft.modified.clear();
    delayed_draft.modified.insert("appearance.mode".into());
    let mut delayed_intent = Intent::capture(&delayed_draft, src0, &stale_revs, &BTreeMap::new());
    bridge.update_snapshot(|s| register_intent(s, &mut delayed_intent));
    assert!(
        delayed_intent.predecessors.is_empty(),
        "delayed draft on superseded rev_system must NEVER blindly chain onto committed last_writer"
    );
    assert!(
        bridge.snapshot().edits.queued_writer.is_empty(),
        "stale delayed draft with mismatched basis must not hijack queued_writer"
    );
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 2,
            edit: delayed_intent,
        },
    )
    .await;
    assert_eq!(
        bridge
            .snapshot()
            .edits
            .preference_failure
            .as_ref()
            .map(|f| f.kind),
        Some(FailureKind::Conflict),
        "stale delayed draft must conflict on Core rather than overwriting committed Dark"
    );
    assert_eq!(
        cold_read_settings(home.path()).await["appearance"]["mode"],
        "dark"
    );

    // 2. Out-of-order older `operation` ID must never overwrite `queued_writer` or chain
    //    (rejects naive `max(op)` / unguarded insertion).
    bridge.update_snapshot(clear_abandoned_failures);
    let snap_cur = bridge.snapshot();
    let mut older_op = Intent::new(snap_cur.edits.source);
    older_op.push(&snap_cur.edits.revisions, "appearance.mode", json!("light"));
    let mut newer_op = Intent::new(snap_cur.edits.source);
    newer_op.push(
        &snap_cur.edits.revisions,
        "appearance.mode",
        json!("system"),
    );
    assert!(older_op.operation < newer_op.operation);

    bridge.update_snapshot(|s| {
        register_intent(s, &mut newer_op);
        register_intent(s, &mut older_op);
    });
    assert!(older_op.predecessors.is_empty());
    assert_eq!(
        bridge.snapshot().edits.queued_writer.get("appearance.mode"),
        Some(&newer_op.operation)
    );
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 3,
            edit: newer_op,
        },
    )
    .await;
    assert!(bridge.snapshot().edits.queued_writer.is_empty());
    bridge.update_snapshot(|s| register_intent(s, &mut older_op));
    assert!(
        bridge.snapshot().edits.queued_writer.is_empty(),
        "older op below confirmed last_writer must never re-enter queued_writer"
    );

    // 3. Async mid-chain failure & revocation:
    //    3a) Op1 commits (`system -> light`), Op2 fails (`InvalidInput` -32602), queued Op3
    //        (predecessor = Op2) MUST NOT skip failed Op2 to upgrade from Op1!
    let (m1, m2, m3) = {
        let mut a = None;
        let mut b = None;
        let mut c = None;
        bridge.update_snapshot(|s| {
            a = Some(theme_intent(s, SettingsAppearanceMode::Light));
            b = Some(theme_intent(s, SettingsAppearanceMode::Dark));
            c = Some(theme_intent(s, SettingsAppearanceMode::System));
        });
        (a.unwrap(), b.unwrap(), c.unwrap())
    };
    let next_apply = tap.counts().client_sent_apply + 2;
    let reached = Arc::new(tokio::sync::Notify::new());
    let gate = Arc::new(tokio::sync::Notify::new());
    tap.set_faults(R2ProxyFaults {
        apply_faults: vec![R2ApplyFault::HoldBeforeError {
            nth: next_apply,
            reached: Arc::clone(&reached),
            gate: Arc::clone(&gate),
            code: -32602,
            message: "R6_MID_CHAIN_INVALID",
        }],
        ..Default::default()
    });
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt { seq: 4, edit: m1 },
    )
    .await;
    let rpc_m2 = rpc.clone();
    let bridge_m2 = Arc::clone(&bridge);
    let m2_task = tokio::spawn(async move {
        handle_wave4_worker_command(
            &rpc_m2,
            &bridge_m2,
            AppCommand::SavePreferencesAt { seq: 5, edit: m2 },
        )
        .await;
    });
    reached.notified().await;
    gate.notify_one();
    m2_task.await.unwrap();
    tap.set_faults(R2ProxyFaults::default());
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt { seq: 6, edit: m3 },
    )
    .await;
    assert_eq!(
        bridge
            .snapshot()
            .edits
            .preference_failure
            .as_ref()
            .map(|f| f.kind),
        Some(FailureKind::Conflict),
        "Op3 must not skip failed predecessor Op2 to blindly upgrade past Op1"
    );
    assert_eq!(
        cold_read_settings(home.path()).await["appearance"]["mode"],
        "light"
    );

    //    3b) Mid-chain Unauthorized (-32005) revokes writers and blocks queued follower with 0 RPC.
    bridge.update_snapshot(clear_abandoned_failures);
    let (u1, u2) = {
        let mut a = None;
        let mut b = None;
        bridge.update_snapshot(|s| {
            a = Some(theme_intent(s, SettingsAppearanceMode::Dark));
            b = Some(theme_intent(s, SettingsAppearanceMode::System));
        });
        (a.unwrap(), b.unwrap())
    };
    let unauth_nth = tap.counts().client_sent_apply + 1;
    let u_reached = Arc::new(tokio::sync::Notify::new());
    let u_gate = Arc::new(tokio::sync::Notify::new());
    tap.set_faults(R2ProxyFaults {
        apply_faults: vec![R2ApplyFault::HoldBeforeError {
            nth: unauth_nth,
            reached: Arc::clone(&u_reached),
            gate: Arc::clone(&u_gate),
            code: i64::from(peer_contract::errors::CODE_UNAUTHORIZED),
            message: "R6_MID_CHAIN_UNAUTH",
        }],
        ..Default::default()
    });
    let rpc_u1 = rpc.clone();
    let bridge_u1 = Arc::clone(&bridge);
    let u1_task = tokio::spawn(async move {
        handle_wave4_worker_command(
            &rpc_u1,
            &bridge_u1,
            AppCommand::SavePreferencesAt { seq: 7, edit: u1 },
        )
        .await;
    });
    u_reached.notified().await;
    u_gate.notify_one();
    u1_task.await.unwrap();
    let sent_after_u1 = tap.counts().client_sent_apply;
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt { seq: 8, edit: u2 },
    )
    .await;
    assert_eq!(
        tap.counts().client_sent_apply,
        sent_after_u1,
        "queued follower after Unauthorized must send 0 wire writes"
    );
    assert_eq!(
        bridge.snapshot().edits.preference_capability,
        PreferenceCapability::Unauthorized
    );
    tap.set_faults(R2ProxyFaults::default());
    refresh(&rpc, &bridge).await;
    assert_eq!(
        bridge.snapshot().edits.preference_capability,
        PreferenceCapability::Conditional
    );
    assert_eq!(
        tap.counts().client_sent_apply,
        sent_after_u1,
        "recovery refresh must trigger 0 automatic resends"
    );

    // 4. Multi-field partial overlap:
    //    Batch1 `{appearance.mode, git.branchPrefix}` conflicts because external moved `mode`.
    //    Batch2 `{git.branchPrefix, appearance.diffStyle}` succeeds -> `git.branchPrefix` MUST be
    //    pruned from BOTH `s.edits.failed` AND `s.edits.preference_failure.fields`, while
    //    `appearance.mode` remains preserved in both and `settings_saved` stays `None`.
    bridge.update_snapshot(clear_abandoned_failures);
    let snap_ov = bridge.snapshot();
    let mut batch1 = Intent::new(snap_ov.edits.source);
    batch1.push(&snap_ov.edits.revisions, "appearance.mode", json!("dark"));
    batch1.push(&snap_ov.edits.revisions, "git.branchPrefix", json!("b1/"));
    bridge.update_snapshot(|s| register_intent(s, &mut batch1));

    let ext_r = read(&ext).await.unwrap().revisions;
    let _ = ext
        .call::<peer_contract::registry::ApplyPreferences>(&ApplyPreferencesParams {
            operation: "r6-ext-overlap-mode".into(),
            changes: vec![PreferenceChange {
                field: "appearance.mode".into(),
                expected: ext_r["appearance.mode"].clone(),
                change: PreferenceAction::Set(serde_json::from_value(json!("system")).unwrap()),
            }],
        })
        .await
        .unwrap();

    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 9,
            edit: batch1,
        },
    )
    .await;
    let after_b1 = bridge.snapshot();
    assert_eq!(
        after_b1.edits.preference_failure.as_ref().map(|f| f.kind),
        Some(FailureKind::Conflict)
    );
    assert!(after_b1.edits.failed.contains_key("appearance.mode"));
    assert!(after_b1.edits.failed.contains_key("git.branchPrefix"));

    let mut batch2 = Intent::new(after_b1.edits.source);
    batch2.push(&after_b1.edits.revisions, "git.branchPrefix", json!("b2/"));
    batch2.push(
        &after_b1.edits.revisions,
        "appearance.diffStyle",
        json!("split"),
    );
    bridge.update_snapshot(|s| register_intent(s, &mut batch2));
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 10,
            edit: batch2,
        },
    )
    .await;

    let after_b2 = bridge.snapshot();
    assert!(
        after_b2.edits.failed.contains_key("appearance.mode"),
        "still-failed mode must remain tracked"
    );
    assert!(
        !after_b2.edits.failed.contains_key("git.branchPrefix"),
        "confirmed overlapping git.branchPrefix must be cleared from failed"
    );
    let pf = after_b2
        .edits
        .preference_failure
        .as_ref()
        .expect("mode failure remains active");
    assert!(
        pf.fields.iter().any(|f| f == "appearance.mode"),
        "preference_failure.fields must keep unresolved appearance.mode"
    );
    assert!(
        !pf.fields.iter().any(|f| f == "git.branchPrefix"),
        "preference_failure.fields must prune confirmed overlapping git.branchPrefix: {:?}",
        pf.fields
    );
    assert!(
        after_b2.settings_saved.is_none(),
        "must not flash Saved while appearance.mode remains failed"
    );
    let cold_final = cold_read_settings(home.path()).await;
    assert_eq!(cold_final["appearance"]["mode"], "system");
    assert_eq!(cold_final["git"]["branchPrefix"], "b2/");
    assert_eq!(cold_final["appearance"]["diffStyle"], "split");
}

#[tokio::test]
async fn r6_ce03_mixed_precheck_rejects_unsafe_memory_and_allows_valid_old_core_and_independent_domains()
 {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let home = tempfile::tempdir().unwrap();
    let engine = seed_r2_engine(home.path(), "light").await;
    let apply_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let list_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let switch_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let list_override: Arc<std::sync::Mutex<Option<Value>>> = Arc::new(std::sync::Mutex::new(None));
    let strip_policy_epoch = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let read_legacy_404 = Arc::new(std::sync::atomic::AtomicBool::new(false));

    let rpc = {
        let (client_end, tap_client) = tokio::io::duplex(256 * 1024);
        let (tap_server, server_end) = tokio::io::duplex(256 * 1024);
        let (sr, sw) = tokio::io::split(server_end);
        tokio::spawn(serve_connection(Arc::clone(&engine), sr, sw));
        let (c_read, c_write) = tokio::io::split(tap_client);
        let (s_read, mut s_write) = tokio::io::split(tap_server);
        let c_write = Arc::new(tokio::sync::Mutex::new(c_write));
        let c_write_s2c = Arc::clone(&c_write);
        let ac = Arc::clone(&apply_count);
        let lc = Arc::clone(&list_count);
        let sc = Arc::clone(&switch_count);
        let lo = Arc::clone(&list_override);
        let sp = Arc::clone(&strip_policy_epoch);
        let rl = Arc::clone(&read_legacy_404);
        tokio::spawn(async move {
            let mut lines = BufReader::new(c_read).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if line.trim().is_empty() {
                    continue;
                }
                if let Ok(val) = serde_json::from_str::<Value>(&line) {
                    let method = val["method"].as_str().unwrap_or("");
                    if method == peer_contract::registry::READ_PREFERENCES
                        && rl.load(std::sync::atomic::Ordering::SeqCst)
                        && let Some(req_id) = val.get("id").cloned()
                    {
                        let resp = json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "error": { "code": -32601, "message": "Method not found" }
                        });
                        let mut w = c_write.lock().await;
                        let _ = w.write_all(format!("{resp}\n").as_bytes()).await;
                        let _ = w.flush().await;
                        continue;
                    }
                    if method == peer_contract::registry::APPLY_PREFERENCES {
                        ac.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                    if method == peer_contract::registry::PROJECT_MEMORY_SET_SWITCHES {
                        sc.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                    if method == peer_contract::registry::PROJECT_MEMORY_LIST {
                        lc.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        let custom = lo.lock().unwrap().clone();
                        if let Some(result_body) = custom
                            && let Some(req_id) = val.get("id").cloned()
                        {
                            let resp = json!({
                                "jsonrpc": "2.0",
                                "id": req_id,
                                "result": result_body,
                            });
                            let mut w = c_write.lock().await;
                            let _ = w.write_all(format!("{resp}\n").as_bytes()).await;
                            let _ = w.flush().await;
                            continue;
                        }
                    }
                }
                if s_write
                    .write_all(format!("{line}\n").as_bytes())
                    .await
                    .is_err()
                {
                    break;
                }
                let _ = s_write.flush().await;
            }
        });
        tokio::spawn(async move {
            let mut lines = BufReader::new(s_read).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if line.trim().is_empty() {
                    continue;
                }
                let out_line = if sp.load(std::sync::atomic::Ordering::SeqCst)
                    && let Ok(mut val) = serde_json::from_str::<Value>(&line)
                    && let Some(policy) = val
                        .get_mut("result")
                        .and_then(|r| r.get_mut("policy"))
                        .and_then(Value::as_object_mut)
                {
                    policy.remove("policyEpoch");
                    policy.remove("globalEnabled");
                    policy.remove("reasonCodes");
                    val.to_string()
                } else {
                    line
                };
                let mut w = c_write_s2c.lock().await;
                if w.write_all(format!("{out_line}\n").as_bytes())
                    .await
                    .is_err()
                {
                    break;
                }
                let _ = w.flush().await;
            }
        });
        let (cr, cw) = tokio::io::split(client_end);
        PeerRpcClient::from_client(
            LocalCoreClient::connect_io(
                cr,
                cw,
                LocalCoreClientConfig::new(home.path()).with_heartbeat_interval(None),
            )
            .await
            .unwrap(),
        )
    };

    peer_project_agent::NativeProjectHost::new(home.path(), "headless", None)
        .unwrap()
        .ensure_global_bot()
        .unwrap();
    let boot = rpc.bootstrap().await.unwrap();
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.bots = boot.bots.clone();
        if s.bots.is_empty() {
            s.bots.push(crate::rpc::BotListItem {
                workspace_id: "__global__".into(),
                ..Default::default()
            });
        }
        s.connected = true;
        s.generation = boot.connection_generation.max(1);
        s.locale = "zh-CN".into();
    });
    refresh(&rpc, &bridge).await;
    let initial = bridge.snapshot();
    let ws = initial
        .bots
        .iter()
        .find(|b| b.is_global())
        .or_else(|| initial.bots.first())
        .unwrap()
        .workspace_id
        .clone();

    // 1. Unsafe memory precheck payloads MUST block BEFORE `settings.applyChanges` (0 writes!):
    //    (a) `ok: false` (even if policy is present),
    //    (b) `settingsRevision: "unavailable"`,
    //    (c) empty/whitespace `settingsRevision`,
    //    (d) `policyEpoch: 0` (Core closed/un-gated),
    //    (e) `reasonCodes: ["invalid_memory_settings"]`.
    let unsafe_cases = [
        (
            "ok_false",
            json!({
                "ok": false,
                "code": "memory_policy_unavailable",
                "policy": {
                    "workspaceId": ws,
                    "settingsRevision": "deadbeef",
                    "policyEpoch": 2
                }
            }),
        ),
        (
            "unavailable_revision",
            json!({
                "ok": true,
                "items": [],
                "policy": {
                    "workspaceId": ws,
                    "settingsRevision": "unavailable",
                    "policyEpoch": 2
                }
            }),
        ),
        (
            "empty_revision",
            json!({
                "ok": true,
                "items": [],
                "policy": {
                    "workspaceId": ws,
                    "settingsRevision": "   ",
                    "policyEpoch": 2
                }
            }),
        ),
        (
            "zero_policy_epoch",
            json!({
                "ok": true,
                "items": [],
                "policy": {
                    "workspaceId": ws,
                    "settingsRevision": "deadbeef",
                    "policyEpoch": 0
                }
            }),
        ),
        (
            "invalid_memory_settings_reason",
            json!({
                "ok": true,
                "items": [],
                "policy": {
                    "workspaceId": ws,
                    "settingsRevision": "deadbeef",
                    "policyEpoch": 3,
                    "reasonCodes": ["invalid_memory_settings"]
                }
            }),
        ),
    ];

    for (idx, (label, payload)) in unsafe_cases.into_iter().enumerate() {
        bridge.update_snapshot(clear_abandoned_failures);
        *list_override.lock().unwrap() = Some(payload);
        let mut mixed = make_pref_intent(
            &bridge,
            "systemInstructions",
            json!(format!("blocked-{label}")),
        );
        mixed.auto_curate = Some(false);
        handle_wave4_worker_command(
            &rpc,
            &bridge,
            AppCommand::SavePreferencesAt {
                seq: (idx + 1) as u64,
                edit: mixed,
            },
        )
        .await;
        assert_eq!(
            apply_count.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "CE-03 precheck case `{label}` must reject BEFORE settings.applyChanges"
        );
        assert_eq!(
            switch_count.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "CE-03 precheck case `{label}` must send 0 project.memory.setSwitches"
        );
        assert_eq!(
            bridge
                .snapshot()
                .edits
                .preference_failure
                .as_ref()
                .map(|f| f.kind),
            Some(FailureKind::Unknown),
            "CE-03 precheck case `{label}` must surface FailureKind::Unknown"
        );
        assert!(
            cold_read_settings(home.path())
                .await
                .get("systemInstructions")
                .is_none()
        );
    }

    // 2. Independent pure preference MUST NOT be blocked even while memory policy is `unavailable`!
    bridge.update_snapshot(clear_abandoned_failures);
    *list_override.lock().unwrap() = Some(json!({
        "ok": true,
        "items": [],
        "policy": {
            "workspaceId": ws,
            "settingsRevision": "unavailable",
            "policyEpoch": 0
        }
    }));
    let list_before_pure_pref = list_count.load(std::sync::atomic::Ordering::SeqCst);
    let pure_pref = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 10,
            edit: pure_pref,
        },
    )
    .await;
    assert_eq!(
        list_count.load(std::sync::atomic::Ordering::SeqCst),
        list_before_pure_pref,
        "pure preference write must never call project.memory.list"
    );
    assert_eq!(apply_count.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(bridge.snapshot().edits.preference_failure.is_none());
    assert_eq!(
        cold_read_settings(home.path()).await["appearance"]["mode"],
        "dark"
    );

    // 3. Valid older Core omitting optional `policyEpoch` (and `globalEnabled`/`reasonCodes`)
    //    while returning `ok: true` + real `settingsRevision` MUST NOT be falsely blocked on
    //    either pure-memory OR mixed preference+memory writes!
    *list_override.lock().unwrap() = None;
    strip_policy_epoch.store(true, std::sync::atomic::Ordering::SeqCst);
    let mut mem_only_old_core = Intent::new(bridge.snapshot().edits.source);
    mem_only_old_core.auto_curate = Some(false);
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 11,
            edit: mem_only_old_core,
        },
    )
    .await;
    assert_eq!(
        switch_count.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "valid older Core with omitted policyEpoch must NOT be blocked on pure memory write"
    );
    assert!(bridge.snapshot().edits.preference_failure.is_none());

    // Mixed write against valid older Core omitting `policyEpoch` on BOTH precheck and
    // post-apply `project.memory.list` reads must also succeed end-to-end.
    refresh(&rpc, &bridge).await;
    let mut mixed_old_core = make_pref_intent(&bridge, "systemInstructions", json!("old-core-ok"));
    mixed_old_core.learn = Some(false);
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 12,
            edit: mixed_old_core,
        },
    )
    .await;
    assert_eq!(apply_count.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert_eq!(switch_count.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert!(bridge.snapshot().edits.preference_failure.is_none());
    let cold_after_mixed = cold_read_settings(home.path()).await;
    assert_eq!(cold_after_mixed["systemInstructions"], "old-core-ok");
    assert_eq!(cold_after_mixed["memory"]["learnPreferences"], json!(false));
    strip_policy_epoch.store(false, std::sync::atomic::Ordering::SeqCst);

    // 4. Independent pure memory under `LegacyUnsupported` preference capability remains unblocked.
    read_legacy_404.store(true, std::sync::atomic::Ordering::SeqCst);
    refresh(&rpc, &bridge).await;
    assert_eq!(
        bridge.snapshot().edits.preference_capability,
        PreferenceCapability::LegacyUnsupported
    );
    let mut pure_mem_legacy = Intent::new(bridge.snapshot().edits.source);
    pure_mem_legacy.auto_curate = Some(true);
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 13,
            edit: pure_mem_legacy,
        },
    )
    .await;
    assert_eq!(
        apply_count.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "pure memory under LegacyUnsupported must send 0 settings.applyChanges"
    );
    assert_eq!(switch_count.load(std::sync::atomic::Ordering::SeqCst), 3);
    assert_eq!(
        cold_read_settings(home.path()).await["memory"]["autoCurate"],
        json!(true)
    );
}

#[tokio::test]
async fn r6_ce04_duplicate_confirmed_op_blocked_and_queue_failure_boundary_b_contract() {
    let home = tempfile::tempdir().unwrap();
    let engine = seed_r2_engine(home.path(), "light").await;
    let tap = R2Tap::new(R2ProxyFaults::default(), None);
    let rpc = connect_tapped(
        Arc::clone(&engine),
        home.path(),
        Arc::clone(&tap),
        std::time::Duration::from_secs(4),
    )
    .await;
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 1;
        s.locale = "zh-CN".into();
    });
    refresh(&rpc, &bridge).await;

    // 1. Direct duplicate `operation` replay defense inside `edits::write`:
    //    Replaying the exact same already-confirmed `operation` MUST send 0 extra wire RPCs
    //    and never regress committed disk state.
    let mut op1 = make_pref_intent(&bridge, "appearance.mode", json!("dark"));
    let duplicate_clone = op1.clone();
    bridge.update_snapshot(|s| register_intent(s, &mut op1));
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt { seq: 1, edit: op1 },
    )
    .await;
    assert_eq!(tap.counts().client_sent_apply, 1);
    assert_eq!(
        cold_read_settings(home.path()).await["appearance"]["mode"],
        "dark"
    );

    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 2,
            edit: duplicate_clone,
        },
    )
    .await;
    assert_eq!(
        tap.counts().client_sent_apply,
        1,
        "replaying already-confirmed operation ID must be blocked locally with 0 extra wire RPCs"
    );
    assert_eq!(
        cold_read_settings(home.path()).await["appearance"]["mode"],
        "dark"
    );

    // 2. Boundary B contrast (two-stage channel closure / queue enqueue failure):
    //    With no live worker receiver (`worker_tx == None` or dropped `worker_rx`),
    //    `send_worker_command(SavePreferencesAt)` never panics, never fabricates `settings_saved`,
    //    and preserves failed draft state (`failed`/`preference_failure`).
    //    NOTE: Because `state.rs:1853` (`let _ = tx.send(cmd)`) and `state.rs:3165`
    //    (`let _ = preference_tx.send(cmd)`) are outside the 3-file scope, pre-registered
    //    `queued_writer` is NOT automatically rolled back on silent channel drop (documented
    //    explicitly as Boundary B, NOT claimed closed-loop).
    let closed_bridge = RuntimeBridge::new_isolated();
    let worker_rx = closed_bridge.test_worker();
    drop(worker_rx);
    let src = Source {
        client: 9,
        connection: 1,
        generation: 1,
        attachment: 0,
    };
    let rev = BTreeMap::from([("appearance.mode".into(), "rev-b".into())]);
    let mut orig = Intent::new(src);
    orig.push(&rev, "appearance.mode", json!("dark"));
    closed_bridge.update_snapshot(|s| {
        s.connected = true;
        s.edits.source = src;
        s.edits.revisions = rev.clone();
        s.edits.preference_capability = PreferenceCapability::Conditional;
        s.edits
            .failed
            .insert("appearance.mode".into(), orig.operation);
        s.edits.preference_failure = Some(PreferenceFailure {
            op: orig.operation,
            kind: FailureKind::TransientNotWritten,
            source: src,
            fields: orig.keys(),
            message: "busy".into(),
            retry: Some(Box::new(orig.clone())),
        });
    });
    let mut retry = closed_bridge
        .snapshot()
        .edits
        .preference_failure
        .as_ref()
        .unwrap()
        .retry_intent(&closed_bridge.snapshot())
        .expect("retry allowed before send");
    closed_bridge.update_snapshot(|s| register_intent(s, &mut retry));
    closed_bridge.send_worker_command(AppCommand::SavePreferencesAt {
        seq: 1,
        edit: retry.clone(),
    });
    let after_closed = closed_bridge.snapshot();
    assert!(
        after_closed.settings_saved.is_none(),
        "closed worker queue must never fabricate settings_saved"
    );
    assert!(
        after_closed.edits.failed.contains_key("appearance.mode"),
        "closed worker queue must preserve failed draft tracking"
    );
    assert_eq!(
        after_closed.edits.queued_writer.get("appearance.mode"),
        Some(&retry.operation),
        "Boundary B proof: without state.rs atomic send-or-rollback, dropped channel leaves queued_writer until refresh/reconnect"
    );
}

/// Even a return to the same content does not make a superseded retry safe.
#[tokio::test]
async fn r6_contrast_ce01_aba_skipped_intermediate() {
    let home = tempfile::tempdir().unwrap();
    let engine = seed_r2_engine(home.path(), "dark").await;
    let tap = R2Tap::new(R2ProxyFaults::default(), None);
    let rpc = connect_tapped(
        Arc::clone(&engine),
        home.path(),
        Arc::clone(&tap),
        std::time::Duration::from_secs(4),
    )
    .await;
    let ext = connect(home.path()).await;
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 1;
        s.locale = "zh-CN".into();
    });
    refresh(&rpc, &bridge).await;

    let op1 = make_pref_intent(&bridge, "appearance.mode", json!("light"));
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt { seq: 1, edit: op1 },
    )
    .await;
    assert!(
        bridge
            .snapshot()
            .edits
            .last_writer
            .contains_key("appearance.mode")
    );

    let snap_a = bridge.snapshot();
    let rev_a = snap_a.edits.revisions["appearance.mode"].clone();
    let mut retry_orig = Intent::new(snap_a.edits.source);
    retry_orig.push(&snap_a.edits.revisions, "appearance.mode", json!("dark"));
    bridge.update_snapshot(|s| {
        s.edits.preference_failure = Some(PreferenceFailure {
            op: retry_orig.operation,
            kind: FailureKind::TransientNotWritten,
            source: snap_a.edits.source,
            fields: retry_orig.keys(),
            message: "busy".into(),
            retry: Some(Box::new(retry_orig.clone())),
        });
    });

    let ext_r1 = read(&ext).await.unwrap().revisions;
    let _ = ext
        .call::<peer_contract::registry::ApplyPreferences>(&ApplyPreferencesParams {
            operation: "r6-ce01-ext-b".into(),
            changes: vec![PreferenceChange {
                field: "appearance.mode".into(),
                expected: ext_r1["appearance.mode"].clone(),
                change: PreferenceAction::Set(serde_json::from_value(json!("system")).unwrap()),
            }],
        })
        .await
        .unwrap();
    let t1 = Read::issue(&rpc, &bridge, false, true);
    let res_b = read_with_capability(&rpc).await;

    let ext_r2 = read(&ext).await.unwrap().revisions;
    let _ = ext
        .call::<peer_contract::registry::ApplyPreferences>(&ApplyPreferencesParams {
            operation: "r6-ce01-ext-a".into(),
            changes: vec![PreferenceChange {
                field: "appearance.mode".into(),
                expected: ext_r2["appearance.mode"].clone(),
                change: PreferenceAction::Set(serde_json::from_value(json!("light")).unwrap()),
            }],
        })
        .await
        .unwrap();

    refresh(&rpc, &bridge).await;
    bridge.update_snapshot(|s| {
        if t1.preferences(&rpc, s) {
            publish_read_result(s, &res_b);
        }
    });

    let after = bridge.snapshot();
    assert_eq!(after.edits.revisions["appearance.mode"], rev_a);
    assert!(
        !after.edits.last_writer.contains_key("appearance.mode"),
        "CE-01: A->B->A content-hash equality must not prove stale local last_writer"
    );
    assert!(
        after
            .edits
            .preference_failure
            .as_ref()
            .and_then(|f| f.retry_intent(&after))
            .is_none(),
        "CE-01: A->B->A must not leave stale retry_intent alive"
    );
}

/// A memory switch error must not relabel committed preferences as failed.
#[tokio::test]
async fn r6_contrast_ce03_post_apply_partial_commit() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let home = tempfile::tempdir().unwrap();
    let engine = seed_r2_engine(home.path(), "light").await;
    let apply_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let switch_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let rpc = {
        let (client_end, tap_client) = tokio::io::duplex(256 * 1024);
        let (tap_server, server_end) = tokio::io::duplex(256 * 1024);
        let (srv_r, srv_w) = tokio::io::split(server_end);
        tokio::spawn(serve_connection(Arc::clone(&engine), srv_r, srv_w));
        let (c_read, c_write) = tokio::io::split(tap_client);
        let (s_read, mut s_write) = tokio::io::split(tap_server);
        let c_write = Arc::new(tokio::sync::Mutex::new(c_write));
        let c_write_s2c = Arc::clone(&c_write);
        let ac = Arc::clone(&apply_count);
        let sc = Arc::clone(&switch_count);
        tokio::spawn(async move {
            let mut lines = BufReader::new(c_read).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if line.trim().is_empty() {
                    continue;
                }
                if let Ok(val) = serde_json::from_str::<Value>(&line) {
                    let method = val["method"].as_str().unwrap_or("");
                    if method == peer_contract::registry::APPLY_PREFERENCES {
                        ac.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                    if method == peer_contract::registry::PROJECT_MEMORY_SET_SWITCHES
                        && let Some(req_id) = val.get("id").cloned()
                    {
                        sc.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        let resp = json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "error": {
                                "code": peer_contract::errors::CODE_UNAUTHORIZED,
                                "message": "MEMORY_UNAUTH_POST_APPLY"
                            }
                        });
                        let mut w = c_write.lock().await;
                        let _ = w.write_all(format!("{resp}\n").as_bytes()).await;
                        let _ = w.flush().await;
                        continue;
                    }
                }
                if s_write
                    .write_all(format!("{line}\n").as_bytes())
                    .await
                    .is_err()
                {
                    break;
                }
                let _ = s_write.flush().await;
            }
        });
        tokio::spawn(async move {
            let mut lines = BufReader::new(s_read).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if line.trim().is_empty() {
                    continue;
                }
                let mut w = c_write_s2c.lock().await;
                if w.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                    break;
                }
                let _ = w.flush().await;
            }
        });
        let (cr, cw) = tokio::io::split(client_end);
        PeerRpcClient::from_client(
            LocalCoreClient::connect_io(
                cr,
                cw,
                LocalCoreClientConfig::new(home.path()).with_heartbeat_interval(None),
            )
            .await
            .unwrap(),
        )
    };

    peer_project_agent::NativeProjectHost::new(home.path(), "headless", None)
        .unwrap()
        .ensure_global_bot()
        .unwrap();
    let boot = rpc.bootstrap().await.unwrap();
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.bots = boot.bots.clone();
        if s.bots.is_empty() {
            s.bots.push(crate::rpc::BotListItem {
                workspace_id: "__global__".into(),
                ..Default::default()
            });
        }
        s.connected = true;
        s.generation = boot.connection_generation.max(1);
        s.locale = "zh-CN".into();
    });
    refresh(&rpc, &bridge).await;

    let mut mixed = None;
    bridge.update_snapshot(|s| {
        let mut intent = Intent::new(s.edits.source);
        intent.push(
            &s.edits.revisions,
            "systemInstructions",
            json!("keep concise"),
        );
        intent.auto_curate = Some(false);
        register_intent(s, &mut intent);
        mixed = Some(intent);
    });
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        AppCommand::SavePreferencesAt {
            seq: 1,
            edit: mixed.unwrap(),
        },
    )
    .await;

    assert_eq!(apply_count.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(switch_count.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(
        cold_read_settings(home.path()).await["systemInstructions"],
        "keep concise"
    );
    let failure = bridge
        .snapshot()
        .edits
        .preference_failure
        .expect("memory half failed");
    assert!(
        !failure.fields.iter().any(|f| f == "systemInstructions"),
        "CE-03: committed systemInstructions still listed in failed fields: {:?}",
        failure.fields
    );
    assert!(
        !failure.message.contains("修改未提交"),
        "CE-03: message still claims uncommitted when systemInstructions is on disk: {}",
        failure.message
    );
}

pub(crate) async fn other_change(other: &PeerRpcClient, change: Change) -> String {
    let peer_core_rpc::ConnectionState::Connected { generation, .. } = other.state() else {
        panic!()
    };
    let DirectoryView::Conditional {
        groups,
        scope,
        next_operation,
        ..
    } = other.inner().read_directory(generation).await.unwrap()
    else {
        panic!()
    };
    let g = groups.last().unwrap();
    let target = match &change {
        Change::RemoveRow {} => {
            assert_eq!(g.rows[0].id, "X");
            g.rows[0].conditions.complete.clone()
        }
        Change::AddModel { .. } => {
            assert!(g.rows.is_empty());
            g.conditions.complete.clone()
        }
        Change::Rename { .. } => g.conditions.rename.clone(),
        _ => panic!(),
    }
    .unwrap();
    let req = DirectoryMutation {
        version: Version::V1,
        scope,
        operation: next_operation,
        target,
        change,
    };
    let res = other
        .inner()
        .mutate_directory(generation, &req, Default::default())
        .await
        .unwrap();
    let Reply::Committed { effects } = res.outcome else {
        panic!("B not committed")
    };
    if matches!(req.change, Change::RemoveRow {}) {
        assert_eq!(effects.group_id, "X");
        assert_eq!(effects.removed, ["X"]);
        assert!(effects.group.as_ref().unwrap().rows.is_empty());
    }
    effects.added.first().cloned().unwrap_or_default()
}
