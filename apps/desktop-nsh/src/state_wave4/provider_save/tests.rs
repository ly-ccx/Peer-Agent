//! Exercise the real NSH admission, FIFO, typed LocalCoreClient and publication
//! boundary over a private duplex stream. The scripted peer is not a file writer.
use super::Outcome;
use super::*;
use peer_contract::{directory::*, registry::*};
use peer_core_rpc::{
    CoreCapabilitiesSummary, InitializeResult, LocalCoreClientConfig, LocalCoreEvent,
    PROTOCOL_VERSION, ServerInfo,
};
use std::{collections::VecDeque, sync::Mutex, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

fn conditions(prefix: &str) -> Conditions {
    Conditions {
        rename: Some(format!("{prefix}-n")),
        address: Some(format!("{prefix}-a")),
        complete: Some(format!("{prefix}-c")),
    }
}

fn group() -> DirectoryGroup {
    DirectoryGroup {
        id: "g".into(),
        name: "Original".into(),
        base_url: "https://a.invalid/v1".into(),
        auth_method: "api_key".into(),
        channel_id: "openai-compatible".into(),
        conditions: conditions("g"),
        rows: ["g", "tail"]
            .map(|id| DirectoryRow {
                id: id.into(),
                model: format!("model-{id}"),
                is_default: false,
                conditions: conditions(&format!("r-{id}")),
            })
            .to_vec(),
    }
}

fn view(groups: Vec<DirectoryGroup>, next: u32) -> Value {
    json!(DirectoryView::Conditional {
        version: Version::V1,
        scope: "scope".into(),
        next_operation: next,
        create: "create".into(),
        actions: vec![
            Action::Rename,
            Action::Address,
            Action::EditChannel,
            Action::AddModel,
            Action::RemoveGroup,
            Action::RemoveRow,
            Action::Create,
            Action::CopyRow,
            Action::ChangeModel,
            Action::CopyNew
        ],
        groups
    })
}

fn selection(groups: &[DirectoryGroup]) -> Value {
    let mut rows = Vec::new();
    let mut stamps = json!({});
    for g in groups {
        for i in 0..g.rows.len().max(1) {
            let m = g.rows.get(i);
            let id = m.map_or(&g.id, |r| &r.id);
            rows.push(json!({"id":id,"groupId":g.id,"model":m.map_or("",|r|r.model.as_str()),
              "name":g.name,"baseUrl":g.base_url,"authMethod":g.auth_method,"channelId":g.channel_id,
              "enabled":m.is_some() && id!="tail","isDefault":m.is_some_and(|r|r.is_default)}));
            if m.is_some() {
                stamps[id] = json!({"complete":"select-only","rename":"old","address":"old"});
            }
        }
    }
    json!({"providers":rows,"conditions":stamps,"routingRevision":"route-only"})
}

#[derive(Default)]
struct Peer {
    calls: Vec<(String, Value)>,
    reads: VecDeque<Result<Value, i32>>,
    selections: VecDeque<Value>,
    replies: VecDeque<(Value, bool)>,
    budgets: VecDeque<Value>,
    hold: Option<(
        &'static str,
        tokio::sync::oneshot::Sender<()>,
        tokio::sync::oneshot::Receiver<()>,
    )>,
}
impl Peer {
    fn read(&mut self, groups: Vec<DirectoryGroup>, next: u32) {
        self.selections.push_back(selection(&groups));
        self.reads.push_back(Ok(view(groups, next)));
    }
    fn committed(&mut self, effects: Effects) {
        self.replies.push_back((
            json!(Reply::Committed {
                effects: Box::new(effects)
            }),
            true,
        ));
    }
    fn answer(&mut self, req: &Value) -> (Value, bool) {
        let method = req["method"].as_str().unwrap();
        let args = &req["params"];
        self.calls.push((method.to_owned(), args.clone()));
        let mut event = false;
        let result = match method {
            "core.initialize" => Ok(json!(InitializeResult {
                bound_cdhash: None,
                protocol_version: PROTOCOL_VERSION,
                server: ServerInfo {
                    name: "peer-core".into(),
                    version: "0.2.0".into()
                },
                pid: 4242,
                capabilities: CoreCapabilitiesSummary {
                    project_session_coordination_version: Some(1),
                    domains: vec!["core".into()],
                    planned_domains: vec![],
                    bidirectional_host_calls: true,
                    registered_external_capabilities: vec![]
                },
                memory_writer_guard: None
            })),
            READ_DIRECTORY => self.reads.pop_front().unwrap_or(Err(-32603)),
            PROVIDER_DIRECTORY_READ => self.selections.pop_front().ok_or(-32603),
            MUTATE_DIRECTORY => {
                let (outcome, notify) = self.replies.pop_front().expect("unplanned write");
                event = notify;
                if let Some(code) = outcome["error"].as_i64() {
                    Err(code as i32)
                } else if outcome == "drop" {
                    return (Value::Null, notify);
                } else {
                    Ok(
                        json!({"version":"v1","scope":args["scope"],"operation":args["operation"],
                        "action":args["change"]["action"],"target":args["target"],"outcome":outcome}),
                    )
                }
            }
            CLASSIC_USAGE_CHANNEL_BUDGET | CLASSIC_USAGE_SAVE_CHANNEL_BUDGET => {
                self.budgets.pop_front().ok_or(-32603)
            }
            _ => Err(-32601),
        };
        let frame = match result {
            Ok(val) => json!({"jsonrpc":"2.0","id":req["id"],"result":val}),
            Err(code) => {
                json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":code,"message":"fixture"}})
            }
        };
        let mut frame = frame;
        if frame["result"]["outcome"] == "wrong-op" {
            frame["result"]["operation"] = json!(7);
            frame["result"]["outcome"] = json!({"status":"unchanged"});
        }
        (frame, event)
    }
}

struct Fixture {
    rpc: PeerRpcClient,
    bridge: Arc<RuntimeBridge>,
    peer: Arc<Mutex<Peer>>,
    events: peer_core_rpc::FilteredEventReceiver,
    worker: crate::state::send_check::Inbox,
    _home: tempfile::TempDir,
}

impl Fixture {
    async fn start(peer: Peer) -> Self {
        let home = tempfile::tempdir().unwrap();
        let peer = Arc::new(Mutex::new(peer));
        let stub = peer.clone();
        let (client, server) = tokio::io::duplex(65536);
        let (reader, mut writer) = tokio::io::split(server);
        tokio::spawn(async move {
            let mut lines = BufReader::new(reader).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let req: Value = serde_json::from_str(&line).unwrap();
                if req.get("id").is_none() {
                    continue;
                }
                let (frame, event) = stub.lock().unwrap().answer(&req);
                if event {
                    let notification = json!({"jsonrpc":"2.0","method":LLM_PROVIDERS_CHANGED,"params":{"reason":"update"}});
                    writer
                        .write_all(format!("{notification}\n").as_bytes())
                        .await
                        .unwrap();
                }
                if frame["result"]["outcome"] == "cut" {
                    return;
                }
                let hold = {
                    let mut peer = stub.lock().unwrap();
                    peer.hold.take_if(|(method, _, _)| req["method"] == *method)
                };
                if let Some((_, started, resume)) = hold {
                    started.send(()).unwrap();
                    resume.await.unwrap();
                }
                if !frame.is_null() {
                    writer
                        .write_all(format!("{frame}\n").as_bytes())
                        .await
                        .unwrap();
                }
            }
        });
        let (reader, writer) = tokio::io::split(client);
        let rpc = PeerRpcClient::connect_io(
            reader,
            writer,
            LocalCoreClientConfig::new(home.path())
                .with_request_timeout(Duration::from_millis(500))
                .with_heartbeat_interval(None),
        )
        .await
        .unwrap();
        let events = rpc.subscribe_events().with_state_changes(false);
        let bridge = RuntimeBridge::new_isolated();
        let worker = bridge.test_worker();
        bridge.update_snapshot(|s| {
            s.connected = true;
            s.generation = 1;
            s.locale = "zh".into()
        });
        let ticket = edits::Read::issue(&rpc, &bridge, true, false);
        let read = rpc.read_providers(ticket.source.connection).await;
        bridge.update_snapshot(|s| edits::publish_directory(s, &read));
        Self {
            rpc,
            bridge,
            peer,
            worker,
            events,
            _home: home,
        }
    }
    fn edit(&self, op: &str) -> (LlmProviderRecord, ProviderSave) {
        let s = self.bridge.snapshot();
        let row = s.providers[0].clone();
        let old = ProviderBaseline::capture(&row, s.edits.catalog, false);
        (
            row,
            ProviderSave {
                source: s.edits.source,
                operation: op.into(),
                original: Some(old),
            },
        )
    }
    async fn run(&mut self, cmd: AppCommand) -> bool {
        self.bridge.send_worker_command(cmd);
        let Ok(cmd) = self.worker.try_recv() else {
            return false;
        };
        let pick = matches!(cmd, AppCommand::RemoveProviderModel { .. });
        handle_wave4_worker_command(&self.rpc, &self.bridge, cmd).await;
        if pick {
            self.bridge.settle_pick()
        }
        true
    }
    fn count(&self, key: &str) -> usize {
        self.peer
            .lock()
            .unwrap()
            .calls
            .iter()
            .filter(|(method, _)| method == key)
            .count()
    }
    fn check(&mut self, writes: usize, events: usize) -> Vec<Value> {
        let mut got = 0;
        while let Ok(event) = self.events.try_recv() {
            if matches!(event,LocalCoreEvent::Notification{method,..} if method==LLM_PROVIDERS_CHANGED)
            {
                got += 1
            }
        }
        assert_eq!(got, events);
        let peer = self.peer.lock().unwrap();
        let mut sent = vec![];
        for (method, args) in &peer.calls {
            if method == MUTATE_DIRECTORY {
                sent.push(args.clone());
            } else if method.starts_with("classic.llm.providers.") {
                assert!(
                    matches!(method.as_str(), READ_DIRECTORY | PROVIDER_DIRECTORY_READ),
                    "{method}"
                );
            }
        }
        assert_eq!(sent.len(), writes);
        for (i, req) in sent.iter().enumerate() {
            assert_eq!(req["scope"], "scope");
            assert_eq!(req["operation"], i + 1);
        }
        sent
    }
}

fn effects(group: Option<DirectoryGroup>) -> Effects {
    Effects {
        group_id: "g".into(),
        added: vec![],
        removed: vec![],
        changed: vec![],
        defaults: vec![],
        group,
        compensation: None,
    }
}

#[tokio::test]
async fn six_removals_keep_the_original_menu_and_real_row() {
    for case in [
        "sealchange",
        "sealdelete",
        "sealrecreate",
        "rowRemove",
        "rowNormal",
        "sealnormal",
    ] {
        let mut peer = Peer::default();
        let g = group();
        let row = case.starts_with("row");
        peer.read(vec![g.clone()], 1);
        let mut after = g.clone();
        let success = matches!(case, "rowNormal" | "sealnormal");
        let current = match case {
            "sealchange" | "rowRemove" => {
                after.rows[0].model = "replacement".into();
                vec![after]
            }
            "sealrecreate" => {
                after.id = "another".into();
                after.rows[0].id = "new".into();
                vec![after]
            }
            "rowNormal" => {
                after.rows.remove(0);
                after.conditions = conditions("after");
                after.rows[0].conditions = conditions("after-tail");
                vec![after]
            }
            _ => vec![],
        };
        if success {
            let mut result = effects(current.first().cloned());
            result.removed = if row {
                vec!["g".into()]
            } else {
                vec!["g".into(), "tail".into()]
            };
            peer.committed(result);
        } else {
            peer.replies
                .push_back((json!({"status":"rejected","reason":"stale"}), false));
        }
        peer.read(current.clone(), 2);
        let mut f = Fixture::start(peer).await;
        let (draft, edit) = f.edit(case);
        let cmd = if row {
            AppCommand::RemoveProviderModel {
                provider_id: "g".into(),
                edit,
            }
        } else {
            AppCommand::RemoveProvider(edit)
        };
        assert!(f.run(cmd).await, "{case}");
        let sent = f.check(1, usize::from(success));
        assert_eq!(sent[0]["target"], if row { "r-g-c" } else { "g-c" });
        assert_eq!(
            sent[0]["change"]["action"],
            if row { "removeRow" } else { "removeGroup" }
        );
        let state = f.bridge.snapshot();
        assert_eq!(state.settings_saved.is_some(), success, "{case}");
        assert_eq!(state.providers.len(), current.len());
        assert_eq!(draft.model_entries[0].model, "model-g");
        if let Some(g) = current.first() {
            assert_eq!(state.providers[0].group_id, g.id);
            assert_eq!(state.providers[0].model_entries[0].model, g.rows[0].model);
        }
        if !success {
            assert_eq!(state.command_error.as_deref(), Some(changed(&state)))
        }
    }
}

fn issue(g: &mut DirectoryGroup, tag: &str, leaf: Option<Action>, full: bool) {
    let fresh = |id: &str| {
        let mut c = conditions(&format!("{tag}-{id}"));
        if leaf == Some(Action::Rename) {
            c.address = None
        }
        if leaf == Some(Action::Address) {
            c.rename = None
        }
        if !full {
            c.complete = None
        }
        c
    };
    g.conditions = fresh("group");
    for m in &mut g.rows {
        m.conditions = fresh(&m.id)
    }
}

fn edited(g: &DirectoryGroup, action: Action, tag: &str, full: bool) -> Effects {
    let mut reply = g.clone();
    issue(&mut reply, tag, Some(action), full);
    let mut result = effects(Some(reply));
    result.changed = g.rows.iter().map(|r| r.id.clone()).collect();
    result
}

#[tokio::test]
async fn continuous_leaves_both_orders_revert_and_disabled_tail() {
    use Action::{Address, EditChannel, Rename};
    for (a, b) in [
        (Rename, Rename),
        (Address, Address),
        (Rename, Address),
        (Address, Rename),
        (EditChannel, Rename),
    ] {
        let mut peer = Peer::default();
        let mut g = group();
        peer.read(vec![g.clone()], 1);
        let mut steps = vec![];
        for (index, action) in [a, b].into_iter().enumerate() {
            let name = if index == 0 { "New" } else { "Original" };
            let address = if index == 0 {
                "https://b.invalid/v1"
            } else {
                "https://a.invalid/v1"
            };
            if action != Address {
                g.name = if g.name == name { "Again" } else { name }.into();
            }
            if action != Rename {
                g.base_url = if g.base_url == address {
                    "https://c.invalid/v1"
                } else {
                    address
                }
                .into();
            }
            let tag = format!("commit{index}");
            peer.committed(edited(&g, action, &tag, true));
            issue(&mut g, &format!("read{index}"), None, true);
            peer.read(vec![g.clone()], index as u32 + 2);
            steps.push(g.clone());
        }
        let mut f = Fixture::start(peer).await;
        let (mut draft, mut edit) = f.edit("save");
        let original = draft.clone();
        for (i, step) in steps.iter().enumerate() {
            edit.operation = i.to_string();
            draft.name.clone_from(&step.name);
            draft.base_url.clone_from(&step.base_url);
            assert!(
                f.run(AppCommand::SaveProvider(
                    Box::new(draft.clone()),
                    edit.clone()
                ))
                .await
            );
            let s = f.bridge.snapshot();
            assert!(s.settings_saved.is_some(), "{:?}", s.command_error);
            let Outcome::Confirmed(next) = &s.edits.providers.results["g"].1 else {
                panic!("unconfirmed")
            };
            edit.original = Some(*next.clone());
            assert_eq!(s.providers[0].name, step.name);
            assert_eq!(s.providers[0].base_url, step.base_url);
            assert!(!s.providers[0].model_entries[1].enabled);
        }
        let sent = f.check(2, 2);
        assert_eq!(
            sent[0]["target"],
            match a {
                Rename => "g-n",
                Address => "g-a",
                _ => "g-c",
            }
        );
        assert_eq!(
            sent[1]["target"],
            match (a, b) {
                (Rename, Address) => "g-a",
                (Address, Rename) => "g-n",
                (_, Rename) => "commit0-group-n",
                _ => "commit0-group-a",
            }
        );
        assert_eq!(sent[1]["change"].as_object().unwrap().len(), 2);
        assert_eq!(original.name, "Original");
    }
}

#[tokio::test]
async fn same_value_read_cannot_settle_an_unknown_or_wrong_receipt() {
    for fault in [
        "operation",
        "partial",
        "unknown",
        "wrong-group",
        "value",
        "tail",
        "changed",
        "defaults",
        "duplicate",
        "missing-leaf",
        "unrelated",
        "lost",
        "jump",
        "read-old",
        "header-order",
        "split-tail",
    ] {
        let mut peer = Peer::default();
        let mut g = group();
        peer.read(vec![g.clone()], 1);
        let old = g.clone();
        g.name = "Saved".into();
        let mut reply = edited(&g, Action::Rename, "new", true);
        match fault {
            "wrong-group" => reply.group_id = "x".into(),
            "value" => reply.group.as_mut().unwrap().name = "Not saved".into(),
            "tail" => reply.group.as_mut().unwrap().rows.reverse(),
            "changed" => {
                reply.changed.pop();
            }
            "defaults" => reply.defaults.push("tail".into()),
            "duplicate" => reply.changed.push("g".into()),
            "missing-leaf" => reply.group.as_mut().unwrap().conditions.rename = None,
            "unrelated" => reply.added.push("g".into()),
            _ => {}
        }
        let frame = match fault {
            "lost" => json!("drop"),
            "operation" => json!("wrong-op"),
            "partial" | "unknown" => json!({"status":fault,"reason":"unavailable"}),
            _ => json!(Reply::Committed {
                effects: Box::new(reply)
            }),
        };
        peer.replies.push_back((frame, true));
        peer.read(
            vec![if fault == "read-old" { old } else { g.clone() }],
            if fault == "jump" { 4 } else { 2 },
        );
        if fault == "split-tail" {
            peer.selections[1]["providers"][1]["name"] = json!("Original");
        }
        if fault == "header-order" {
            peer.selections[1]["providers"][1]["customHeaders"] =
                json!({"x-test":"two","X-test":"one"});
        }
        let mut f = Fixture::start(peer).await;
        let (mut draft, edit) = f.edit("save");
        draft.name = "Saved".into();
        let cmd = AppCommand::SaveProvider(Box::new(draft.clone()), edit);
        assert!(f.run(cmd.clone()).await, "{fault}");
        let state = f.bridge.snapshot();
        assert!(state.settings_saved.is_none(), "{fault}");
        assert_eq!(
            state.edits.providers.results["g"].1,
            Outcome::Unknown,
            "{fault}"
        );
        assert_eq!(state.command_error.as_deref(), Some(uncertain(&state)));
        assert_eq!(draft.name, "Saved");
        assert!(!f.run(cmd).await);
        f.check(1, 1);
    }
}

#[tokio::test]
async fn rejected_operations_consume_numbers_and_old_form_never_takes_new_stamps() {
    let mut peer = Peer::default();
    let mut g = group();
    peer.read(vec![g.clone()], 1);
    for i in 2..=3 {
        g.name = "Other".into();
        issue(&mut g, &format!("other{i}"), None, true);
        peer.replies
            .push_back((json!({"status":"rejected","reason":"stale"}), false));
        peer.read(vec![g.clone()], i);
    }
    let mut f = Fixture::start(peer).await;
    let (mut row, mut edit) = f.edit("first");
    row.name = "My draft".into();
    for op in ["first", "second"] {
        edit.operation = op.into();
        assert!(
            f.run(AppCommand::SaveProvider(
                Box::new(row.clone()),
                edit.clone()
            ))
            .await
        );
        let s = f.bridge.snapshot();
        assert_eq!(s.edits.providers.results["g"].1, Outcome::Rejected);
        assert_eq!(s.providers[0].name, "Other");
        assert_eq!(row.name, "My draft");
    }
    for req in f.check(2, 0) {
        assert_eq!(req["target"], "g-n");
    }
}

#[tokio::test]
async fn old_core_no_write_probe_no_side_effecting_reads_and_no_fallback_on_denial() {
    for code in [-32601, -32003, -32005, -32603] {
        let mut peer = Peer::default();
        peer.reads.push_back(Err(code));
        peer.selections.push_back(selection(&[group()]));
        let mut f = Fixture::start(peer).await;
        assert_eq!(
            f.count(PROVIDER_DIRECTORY_READ),
            usize::from(code == -32601)
        );
        assert!(f.bridge.snapshot().edits.catalog.is_none());
        if code == -32601 {
            let (_, edit) = f.edit("delete");
            assert!(!f.run(AppCommand::RemoveProvider(edit)).await);
            let s = f.bridge.snapshot();
            assert_eq!(s.command_error.as_deref(), Some(read_only(&s)));
        } else {
            assert!(f.bridge.snapshot().providers.is_empty())
        }
        f.check(0, 0);
    }
}

#[tokio::test]
async fn cancellation_before_send_wizard_and_credential_combinations_do_not_allocate() {
    let mut peer = Peer::default();
    peer.read(vec![group()], 1);
    peer.replies
        .push_back((json!({"status":"rejected","reason":"denied"}), false));
    let mut f = Fixture::start(peer).await;
    let (mut row, edit) = f.edit("save");
    row.name = "New".into();
    row.api_key_masked = "simulated".into();
    assert!(
        !f.run(AppCommand::SaveProvider(
            Box::new(row.clone()),
            edit.clone()
        ))
        .await
    );
    assert!(
        f.run(AppCommand::QuickAddProviderAndVerify(
            crate::state::QuickProviderConnectInput {
                model: "sample".into(),
                channel_id: "openai-compatible".into(),
                name: "New".into(),
                base_url: row.base_url.clone(),
                service_template_id: String::new(),
                api_key: String::new(),
            }
        ))
        .await
    );
    let feedback = f.bridge.snapshot().quick_provider_feedback.unwrap();
    assert!(!feedback.ok && !feedback.pending);
    f.check(0, 0);
    row.api_key_masked.clear();
    let cmd = AppCommand::SaveProvider(Box::new(row.clone()), edit);
    f.bridge.send_worker_command(cmd.clone());
    let cancelled = f.worker.try_recv().unwrap();
    f.bridge
        .update_snapshot(|s| Writes::finish(s, Outcome::Rejected));
    handle_wave4_worker_command(&f.rpc, &f.bridge, cancelled).await;
    f.check(0, 0);
    assert!(f.run(cmd).await);
    f.check(1, 0);
    assert_eq!(row.name, "New");
    assert!(f.bridge.snapshot().providers.is_empty());
}

#[test]
fn held_reply_keeps_the_next_input_in_the_real_settings_form() {
    use crate::ui::conversation_tests::{SERIAL, mount_with};
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut peer = Peer::default();
    let mut g = group();
    peer.read(vec![g.clone()], 1);
    for (i, name) in ["First", "Second"].into_iter().enumerate() {
        g.name = name.into();
        peer.committed(edited(&g, Action::Rename, &format!("commit{i}"), true));
        issue(&mut g, &format!("view{i}"), None, true);
        peer.read(vec![g.clone()], i as u32 + 2);
    }
    let mut f = rt.block_on(Fixture::start(peer));
    let initial = f.bridge.snapshot();
    let (mut app, b, _) = mount_with(
        json!({"messages":[{"id":"r","kind":"agent_reply","content":"设置"}]}),
        1280.,
        f.bridge.clone(),
    );
    b.update_snapshot(|s| {
        s.providers = initial.providers;
        s.edits = initial.edits;
        s.generation = initial.generation;
        s.locale = "zh".into()
    });
    b.send_ui_command(AppCommand::OpenSettingsSection(
        crate::rpc::SettingsSection::Providers,
    ));
    app.wait_for("保存渠道").unwrap();
    let mut worker = b.test_worker();
    app.clear("provider-name").unwrap();
    app.type_text("provider-name", "First").unwrap();
    app.press("保存渠道").unwrap();
    let first = worker.try_recv().unwrap();
    app.clear("provider-name").unwrap();
    app.type_text("provider-name", "Second").unwrap();
    assert_eq!(
        app.screen().input_text("provider-name").unwrap(),
        Some("Second")
    );
    rt.block_on(handle_wave4_worker_command(&f.rpc, &b, first));
    app.wait(Duration::from_millis(120)).unwrap();
    assert_eq!(b.snapshot().providers[0].name, "First");
    assert_eq!(
        app.screen().input_text("provider-name").unwrap(),
        Some("Second")
    );
    app.press("保存渠道").unwrap();
    rt.block_on(handle_wave4_worker_command(
        &f.rpc,
        &b,
        worker.try_recv().unwrap(),
    ));
    app.wait(Duration::from_millis(120)).unwrap();
    assert_eq!(b.snapshot().providers[0].name, "Second");
    app.press("保存渠道").unwrap();
    assert!(worker.try_recv().is_err());
    let calls = f.check(2, 2);
    assert_eq!(calls[1]["target"], "commit0-group-n");
}

#[tokio::test]
async fn sibling_changes_never_replace_the_unedited_leaf_or_its_origin() {
    for action in [Action::Rename, Action::Address] {
        let mut peer = Peer::default();
        let old = group();
        peer.read(vec![old.clone()], 1);
        let mut g = old.clone();
        g.name = "Other".into();
        g.base_url = "https://b.invalid/v1".into();
        peer.committed(edited(&g, action, "issued", false));
        issue(&mut g, "fresh", None, true);
        peer.read(vec![g.clone()], 2);
        let mut f = Fixture::start(peer).await;
        let (mut draft, edit) = f.edit("first");
        if action == Action::Rename {
            draft.name.clone_from(&g.name)
        } else {
            draft.base_url.clone_from(&g.base_url)
        }
        assert!(
            f.run(AppCommand::SaveProvider(Box::new(draft.clone()), edit))
                .await
        );
        let s = f.bridge.snapshot();
        let Outcome::Confirmed(next) = &s.edits.providers.results["g"].1 else {
            panic!("missing receipt")
        };
        assert_eq!((&next.name, &next.url), (&draft.name, &draft.base_url));
        assert_eq!(
            (&s.providers[0].name, &s.providers[0].base_url),
            (&g.name, &g.base_url)
        );
        let basis = next.catalog.as_ref().unwrap().group("g").unwrap();
        assert!(basis.conditions.complete.is_none());
        let (untouched, expected) = if action == Action::Rename {
            (&basis.conditions.address, &old.conditions.address)
        } else {
            (&basis.conditions.rename, &old.conditions.rename)
        };
        assert_eq!(untouched, expected);
        assert!(Intent::bind(next, None, Change::RemoveGroup {}).is_none());
        f.check(1, 1);
    }
}

fn other() -> DirectoryGroup {
    let mut d = group();
    d.name = "Destination".into();
    d.id = "dest".into();
    d.rows.truncate(1);
    d.rows[0].id = "row-d".into();
    d.rows[0].model = "dest-model".into();
    issue(&mut d, "dest", None, true);
    d
}

#[tokio::test]
async fn delete_last_keeps_empty_group_and_default_successor_only_when_proven() {
    for case in ["last", "cross", "wrong", "empty", "disabled"] {
        let mut peer = Peer::default();
        let mut g = group();
        g.rows.truncate(1);
        g.rows[0].is_default = true;
        let mut d = other();
        if case == "empty" {
            g.rows.clear()
        }
        let cross = matches!(case, "cross" | "wrong" | "disabled");
        if case == "disabled" {
            d.rows[0].id = "tail".into()
        }
        peer.read(
            if cross {
                vec![g.clone(), d.clone()]
            } else {
                vec![g.clone()]
            },
            1,
        );
        let mut reply = effects(None);
        reply.removed = g.rows.iter().map(|r| r.id.clone()).collect();
        let actual = if cross {
            d.rows[0].is_default = true;
            reply.defaults = vec![d.rows[0].id.clone()];
            if case != "wrong" {
                reply.changed = reply.defaults.clone()
            }
            vec![d]
        } else if case == "last" {
            g.rows.clear();
            issue(&mut g, "after", None, true);
            reply.group = Some(g.clone());
            vec![g]
        } else {
            vec![]
        };
        peer.committed(reply);
        peer.read(actual.clone(), 2);
        let mut f = Fixture::start(peer).await;
        let (draft, edit) = f.edit("delete");
        let cmd = if case == "last" {
            AppCommand::RemoveProviderModel {
                provider_id: "g".into(),
                edit,
            }
        } else {
            AppCommand::RemoveProvider(edit)
        };
        assert!(f.run(cmd).await);
        let s = f.bridge.snapshot();
        assert_eq!(
            s.edits.uncertain,
            matches!(case, "wrong" | "disabled"),
            "{case}"
        );
        assert_eq!(s.providers.len(), actual.len());
        if case == "last" {
            assert!(s.providers[0].model_entries.is_empty());
            assert_eq!(s.providers[0].group_id, "g")
        }
        if case == "cross" {
            assert!(s.providers[0].is_default)
        }
        assert_eq!(draft.name, "Original");
        f.check(1, 1);
    }
}

#[tokio::test]
async fn full_actions_check_each_row_fresh_references_and_both_copy_ends() {
    for case in [
        "copy",
        "copyNew",
        "stale-src",
        "stale-dst",
        "wrong-src",
        "change",
        "add",
        "replace",
        "add-empty",
        "create",
        "old-ref",
    ] {
        let mut peer = Peer::default();
        let mut src = group();
        if case == "add-empty" {
            src.rows.clear()
        }
        let mut dest = other();
        let to_new = matches!(case, "copyNew" | "create");
        let copy = matches!(
            case,
            "copy" | "copyNew" | "stale-src" | "stale-dst" | "wrong-src"
        );
        let start = if case == "create" {
            vec![]
        } else if copy && !to_new {
            vec![src.clone(), dest.clone()]
        } else {
            vec![src.clone()]
        };
        peer.read(start, 1);
        let mut f = Fixture::start(peer).await;
        let (mut draft, mut edit) = if case == "create" {
            let p = decode_providers_list(
                &serde_json::from_value::<peer_contract::responses::ProviderDirectory>(selection(
                    &[src.clone()],
                ))
                .unwrap()
                .providers,
            )
            .remove(0);
            let s = f.bridge.snapshot();
            let old = ProviderBaseline::capture(&p, s.edits.catalog, true);
            (
                p,
                ProviderSave {
                    source: s.edits.source,
                    operation: case.into(),
                    original: Some(old),
                },
            )
        } else {
            f.edit(case)
        };
        let stale = case.starts_with("stale");
        let model = if copy { "model-g" } else { "new-model" };
        let dest_target = dest.conditions.complete.clone().unwrap();
        if to_new {
            dest.id = "new-group".into();
            dest.name = "New".into();
            dest.rows.clear()
        }
        let target = if copy || to_new { &mut dest } else { &mut src };
        let mut reply = effects(None);
        reply.group_id.clone_from(&target.id);
        if case == "change" {
            target.rows[1].model = model.into();
            reply.changed.push("tail".into());
        } else if !stale {
            let new_id = if case == "replace" { "tail" } else { "new-id" };
            reply.added.push(new_id.into());
            let first = matches!(case, "create" | "add-empty");
            if first {
                reply.defaults = reply.added.clone()
            }
            target.rows.push(DirectoryRow {
                id: new_id.into(),
                model: model.into(),
                is_default: first,
                conditions: Default::default(),
            });
        }
        issue(target, "commit", None, true);
        reply.group = Some(target.clone());
        if case == "old-ref" {
            reply.group.as_mut().unwrap().conditions.complete = Some("g-c".into());
        }
        issue(target, "read", None, true);
        if case == "stale-src" || case == "wrong-src" {
            src.rows[0].model = "changed".into();
        }
        if case == "stale-dst" {
            dest.name = "changed".into();
        }
        let actual = if case == "create" {
            vec![dest]
        } else if copy {
            vec![src, dest]
        } else {
            vec![src]
        };
        {
            let mut peer = f.peer.lock().unwrap();
            if stale {
                peer.replies
                    .push_back((json!({"status":"rejected","reason":"stale"}), false))
            } else {
                peer.committed(reply)
            }
            peer.read(actual.clone(), 2);
        }
        if copy || case == "change" {
            // No extra UI command for actions which have no existing control.
            let (row, change) = match case {
                "change" => (
                    "tail",
                    Change::ChangeModel {
                        model: model.into(),
                    },
                ),
                "copyNew" => ("g", Change::CopyNew { name: "New".into() }),
                _ => (
                    "g",
                    Change::CopyRow {
                        destination: dest_target.clone(),
                    },
                ),
            };
            let intent = Intent::bind(edit.original.as_ref().unwrap(), Some(row), change).unwrap();
            f.bridge
                .update_snapshot(|s| assert!(Writes::start(s, &edit, Some(&intent), false)));
            edit.send(&f.rpc, &f.bridge, Some(intent)).await;
        } else if case == "create" {
            draft.name = "New".into();
            draft.models = vec![model.into()];
            edit.operation = "create".into();
            assert!(
                f.run(AppCommand::SaveProvider(Box::new(draft.clone()), edit))
                    .await
            );
        } else {
            assert!(
                f.run(AppCommand::AddProviderModel {
                    edit,
                    model: model.into(),
                    label: None
                })
                .await
            );
        }
        let s = f.bridge.snapshot();
        let calls = f.check(1, usize::from(!stale));
        if copy && !to_new {
            assert_eq!(calls[0]["target"], "r-g-c");
            assert_eq!(calls[0]["change"]["destination"], dest_target);
        }
        let outcome = &s.edits.providers.results["g"].1;
        if stale {
            assert_eq!(outcome, &Outcome::Rejected);
            assert_eq!(s.command_error.as_deref(), Some(changed(&s)));
            assert_eq!(draft.name, "Original");
        } else if matches!(case, "wrong-src" | "old-ref" | "replace") {
            assert_eq!(outcome, &Outcome::Unknown, "{case}");
            assert!(s.settings_saved.is_none());
        } else {
            let (Outcome::ModelAdded(next) | Outcome::Confirmed(next)) = outcome else {
                panic!("{case}: {outcome:?}")
            };
            let g = next.catalog.as_ref().unwrap();
            assert!(g.create.is_empty());
            assert_eq!(next.group, actual.last().unwrap().id);
            assert_eq!(
                g.group(&next.group).unwrap().conditions.complete.as_deref(),
                Some("commit-group-c")
            );
            assert_eq!(
                s.providers
                    .last()
                    .unwrap()
                    .model_entries
                    .last()
                    .unwrap()
                    .model,
                model
            );
            assert!(s.settings_saved.is_some());
        }
    }
}

#[tokio::test]
async fn budget_cas_verifies_amount_and_discards_an_older_ticket() {
    for case in ["ok", "amount", "revision", "stale", "readonly"] {
        let mut peer = Peer::default();
        peer.read(vec![group()], 1);
        let budget = |r: &str, amount: &str| json!({"periodKey":"2026-12","revision":r,"config":{"enabled":true,"monthlyLimitUsd":amount}});
        peer.budgets
            .push_back(budget(if case == "stale" { "r0" } else { "r1" }, "10.00"));
        peer.budgets.push_back(json!({"revision":"r2"}));
        peer.budgets.push_back(budget(
            if case == "revision" { "r3" } else { "r2" },
            if case == "amount" { "999.00" } else { "102.00" },
        ));
        if case == "ok" {
            peer.read(vec![group()], 1);
            peer.budgets.push_back(budget("r2", "102.00"));
        }
        let mut f = Fixture::start(peer).await;
        f.bridge.update_snapshot(|s| {
            s.providers[0].budget_revision = "r1".into();
            s.providers[0].monthly_budget_limit = Some("10.00".into());
            if case == "readonly" {
                s.edits.catalog = None
            }
        });
        let (draft, edit) = f.edit(case);
        let ticket = edits::Read::issue(&f.rpc, &f.bridge, false, false);
        let cmd = AppCommand::SaveChannelBudget {
            edit,
            provider_id: "g".into(),
            monthly_limit: "102".into(),
            currency: "USD".into(),
            calibration_note: None,
        };
        assert_eq!(f.run(cmd).await, case != "readonly");
        if case != "readonly" {
            edits::budgets(&f.rpc, &f.bridge, ticket).await
        }
        let s = f.bridge.snapshot();
        assert_eq!(
            s.settings_saved.is_some(),
            case == "ok",
            "{case}: {:?}",
            s.command_error
        );
        assert_eq!(
            s.providers[0].budget_revision,
            if case == "ok" { "r2" } else { "r1" }
        );
        assert_eq!(draft.budget_revision, "r1");
        assert_eq!(
            f.count(CLASSIC_USAGE_SAVE_CHANNEL_BUDGET),
            usize::from(!matches!(case, "stale" | "readonly"))
        );
        assert_eq!(
            f.count(CLASSIC_USAGE_CHANNEL_BUDGET),
            match case {
                "stale" => 1,
                "readonly" => 0,
                "ok" => 3, // Original, exact CAS readback, refreshed catalog.
                _ => 2,
            }
        );
        f.check(0, 0);
    }
}

mod ownership;
