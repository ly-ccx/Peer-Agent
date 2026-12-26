use super::*;
use crate::{
    rpc::{PeerRpcClient, SettingsSection},
    state::AppCommand,
    state_wave4::{
        edits::{self, ProviderBaseline},
        handle_wave4_worker_command,
        provider_save::{Outcome, ProviderSave},
    },
};
use peer_contract::directory::{
    Change, DirectoryMutation, DirectoryView, Outcome as Reply, Version,
};
use peer_core_rpc::LocalCoreClientConfig;

async fn connect() -> PeerRpcClient {
    let (r, w) = tokio::net::UnixStream::connect("rpc")
        .await
        .unwrap()
        .into_split();
    let cfg = LocalCoreClientConfig::new(std::env::current_dir().unwrap())
        .with_request_timeout(Duration::from_secs(2))
        .with_heartbeat_interval(None);
    PeerRpcClient::connect_io(r, w, cfg).await.unwrap()
}
async fn publish(rpc: &PeerRpcClient, b: &RuntimeBridge) {
    let ticket = edits::Read::issue(rpc, b, true, false);
    let view = rpc.read_providers(ticket.source.connection).await;
    if let Err(e) = &view {
        panic!("directory read failed: {e:?}")
    }
    b.update_snapshot(|s| {
        assert!(ticket.directory(rpc, s));
        edits::publish_directory(s, &view)
    });
}
async fn competing(rpc: &PeerRpcClient, action: &str) {
    let peer_core_rpc::ConnectionState::Connected { generation, .. } = rpc.state() else {
        panic!()
    };
    let DirectoryView::Conditional {
        scope,
        next_operation,
        groups,
        create,
        ..
    } = rpc.inner().read_directory(generation).await.unwrap()
    else {
        panic!()
    };
    let group = &groups[0];
    let (change, target) = match action {
        "replace" => (
            Change::ChangeModel {
                model: "replacement".into(),
            },
            group.rows[0].conditions.complete.clone(),
        ),
        "delete" => (Change::RemoveGroup {}, group.conditions.complete.clone()),
        "create" => (
            Change::Create {
                name: "Original".into(),
                model: "one".into(),
                channel_id: "openai-compatible".into(),
                base_url: "https://a.invalid/v1".into(),
            },
            Some(create),
        ),
        "address" => (
            Change::Address {
                base_url: "https://other.invalid/v1".into(),
            },
            group.conditions.address.clone(),
        ),
        "rename" => (
            Change::Rename {
                name: "External".into(),
            },
            group.conditions.rename.clone(),
        ),
        _ => panic!(),
    };
    let req = DirectoryMutation {
        version: Version::V1,
        scope,
        operation: next_operation,
        target: target.unwrap(),
        change,
    };
    let result = rpc
        .inner()
        .mutate_directory(generation, &req, Default::default())
        .await
        .unwrap();
    assert!(
        matches!(result.outcome, Reply::Committed { .. }),
        "{:?}",
        result.outcome
    );
}

#[test]
#[ignore = "invoked only by the matching private Core test"]
fn joint_desktop() {
    let case = std::env::var("JOINT_CASE").unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let rpc = rt.block_on(connect());
    let other = rt.block_on(connect());
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.connected = true;
        s.generation = 1;
        s.locale = "zh".into()
    });
    if case.starts_with("old") {
        let read = edits::Read::issue(&rpc, &bridge, true, false);
        let view = rt.block_on(rpc.read_providers(read.source.connection));
        println!("legacy read ok={}", view.is_ok());
        assert_eq!(view.is_ok(), case == "oldMissing");
        bridge.update_snapshot(|s| edits::publish_directory(s, &view));
        assert!(bridge.snapshot().edits.catalog.is_none());
        if case != "oldMissing" {
            return;
        }
    } else {
        rt.block_on(publish(&rpc, &bridge));
    }
    let initial = bridge.snapshot();
    let mut row = initial
        .providers
        .iter()
        .find(|p| p.group_id == "g")
        .unwrap()
        .clone();
    let mut edit = ProviderSave {
        source: initial.edits.source,
        operation: "original".into(),
        original: Some(ProviderBaseline::capture(
            &row,
            initial.edits.catalog.clone(),
            false,
        )),
    };
    let old = edit.source;
    let mut worker = bridge.test_worker();
    let mut run = |cmd: AppCommand| {
        let pick = matches!(cmd, AppCommand::RemoveProviderModel { .. });
        bridge.send_worker_command(cmd);
        let Ok(cmd) = worker.try_recv() else {
            return false;
        };
        rt.block_on(handle_wave4_worker_command(&rpc, &bridge, cmd));
        if pick {
            bridge.settle_pick()
        }
        let s = bridge.snapshot();
        println!(
            "worker saved={} error={:?} rows={} uncertain={}",
            s.settings_saved.is_some(),
            s.command_error,
            s.providers.len(),
            s.edits.uncertain
        );
        true
    };
    match case.as_str() {
        "same" | "sameSilent" | "held" => {
            let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
            let (mut app, b, _) = mount_with(
                json!({"messages":[{"id":"r","kind":"agent_reply","content":"设置"}]}),
                1280.,
                bridge.clone(),
            );
            b.update_snapshot(|s| {
                s.locale = "zh".into();
            });
            rt.block_on(publish(&rpc, &b));
            let before = b.snapshot();
            b.send_ui_command(AppCommand::OpenSettingsSection(SettingsSection::Providers));
            app.wait_for("保存渠道").unwrap();
            let mut inbox = b.test_worker();
            app.clear("provider-name").unwrap();
            app.type_text("provider-name", "Draft").unwrap();
            let field = app.screen().id("provider-name").unwrap();
            if case != "held" {
                if case == "same" {
                    rt.block_on(competing(&other, "rename"))
                }
                rt.block_on(publish(&rpc, &b));
                app.wait(Duration::from_millis(120)).unwrap();
                app.press(if case == "same" {
                    "External"
                } else {
                    "Original"
                })
                .unwrap();
                assert_eq!(app.screen().id("provider-name").unwrap(), field);
                assert_eq!(
                    app.screen().input_text("provider-name").unwrap(),
                    Some("Draft")
                );
            }
            app.press("保存渠道").unwrap();
            let cmd = inbox.try_recv().unwrap();
            let AppCommand::SaveProvider(input, owner) = &cmd else {
                panic!()
            };
            let original = owner.original.as_ref().unwrap();
            let retained = original.catalog == before.edits.catalog;
            println!(
                "UI input={} baseline={} original_ref={retained}",
                input.name, original.name
            );
            if case == "held" {
                app.clear("provider-name").unwrap();
                app.type_text("provider-name", "Newer").unwrap();
            }
            rt.block_on(handle_wave4_worker_command(&rpc, &b, cmd));
            app.wait(Duration::from_millis(120)).unwrap();
            let screen = app.screen();
            let draft = screen.input_text("provider-name").unwrap();
            let now = b.snapshot();
            println!(
                "UI draft={draft:?} observed={} saved={} err={:?}",
                now.providers[0].name,
                now.settings_saved.is_some(),
                now.command_error
            );
            assert_eq!(draft, Some(if case == "held" { "Newer" } else { "Draft" }));
            assert!(retained, "same item rebound a draft");
            if case == "same" {
                assert_eq!(now.providers[0].name, "External");
                assert_eq!(now.edits.providers.results["g"].1, Outcome::Rejected);
            } else {
                assert_eq!(now.providers[0].name, "Draft");
                assert!(now.settings_saved.is_some());
            }
        }
        "late" => {
            row.name = "Draft".into();
            let mut inbox = bridge.test_worker();
            bridge.send_worker_command(AppCommand::SaveProvider(Box::new(row.clone()), edit));
            let cmd = inbox.try_recv().unwrap();
            rt.block_on(async {
                let flip = async {
                    tokio::time::sleep(Duration::from_millis(80)).await;
                    bridge.update_snapshot(|s| s.connected = false);
                    bridge.update_snapshot(|s| {
                        s.connected = true;
                        s.generation += 1
                    });
                    publish(&other, &bridge).await;
                };
                let _ = tokio::join!(handle_wave4_worker_command(&rpc, &bridge, cmd), flip);
            });
            let current = bridge.snapshot();
            assert!(!old.valid(&rpc, &current));
            assert!(current.settings_saved.is_none());
            assert!(current.edits.providers.results.is_empty());
            assert_eq!(current.providers[0].name, "Draft");
        }
        "aba" | "abaDelete" => {
            row.name = "my draft".into();
            let ticket = edits::Read::issue(&rpc, &bridge, true, false);
            rt.block_on(publish(&other, &bridge));
            let mid = bridge.snapshot().edits.source;
            rt.block_on(publish(&rpc, &bridge));
            let now = bridge.snapshot();
            assert_ne!(mid.client, old.client);
            assert_eq!(mid.connection, old.connection);
            let valid = old.valid(&rpc, &now);
            let sent = run(if case == "abaDelete" {
                AppCommand::RemoveProvider(edit)
            } else {
                AppCommand::SaveProvider(Box::new(row.clone()), edit)
            });
            println!(
                "draft={} old={old:?} mid={mid:?} current={:?} old_ticket={} ownership={valid} sent={sent}",
                row.name,
                now.edits.source,
                ticket.directory(&rpc, &now)
            );
            assert!(!ticket.directory(&rpc, &now));
            assert!(!valid && !sent, "revived owner across client change");
        }
        "sealchange" | "sealdelete" | "sealrecreate" | "rowRemove" | "rowNormal" | "last"
        | "sealnormal" | "successor" | "empty" => {
            let stale = matches!(
                case.as_str(),
                "sealchange" | "sealdelete" | "sealrecreate" | "rowRemove"
            );
            if stale {
                if matches!(case.as_str(), "sealchange" | "rowRemove") {
                    rt.block_on(competing(&other, "replace"))
                } else {
                    rt.block_on(competing(&other, "delete"));
                    if case == "sealrecreate" {
                        rt.block_on(competing(&other, "create"))
                    }
                }
            }
            let by_row = case.starts_with("row") || case == "last";
            assert!(run(if by_row {
                AppCommand::RemoveProviderModel {
                    provider_id: "g".into(),
                    edit,
                }
            } else {
                AppCommand::RemoveProvider(edit)
            }));
            let now = bridge.snapshot();
            assert_eq!(now.settings_saved.is_some(), !stale);
            if stale {
                assert_eq!(now.edits.providers.results["g"].1, Outcome::Rejected);
            } else {
                assert_eq!(now.edits.providers.results["g"].1, Outcome::Removed);
            }
        }
        "first" => {
            assert!(run(AppCommand::AddProviderModel {
                edit,
                model: "first".into(),
                label: None
            }));
            let s = bridge.snapshot();
            assert!(matches!(
                s.edits.providers.results["g"].1,
                Outcome::ModelAdded(_)
            ));
        }
        "default" | "oldMissing" | "duplicateReply" | "largeReply" | "revoke" | "lost"
        | "sibling" | "siblingReverse" | "sameLeaf" => {
            if case == "default" {
                assert!(initial.edits.catalog.is_none())
            }
            if case == "sibling" {
                rt.block_on(competing(&other, "address"))
            }
            if matches!(case.as_str(), "siblingReverse" | "sameLeaf") {
                rt.block_on(competing(&other, "rename"))
            }
            if case == "siblingReverse" {
                row.base_url = "https://b.invalid/v1".into()
            } else {
                row.name = "Draft".into()
            }
            let cmd = AppCommand::SaveProvider(Box::new(row.clone()), edit);
            assert_eq!(
                run(cmd.clone()),
                !matches!(case.as_str(), "default" | "oldMissing")
            );
            let s = bridge.snapshot();
            if matches!(case.as_str(), "duplicateReply" | "largeReply" | "lost") {
                assert_eq!(s.edits.providers.results["g"].1, Outcome::Unknown);
                assert!(!run(cmd));
            } else if case == "revoke" {
                assert!(s.providers.is_empty() && s.edits.catalog.is_none());
                assert!(!run(cmd));
            } else if matches!(case.as_str(), "default" | "oldMissing" | "sameLeaf") {
                assert!(s.settings_saved.is_none());
            } else {
                assert!(s.settings_saved.is_some());
            }
            println!("local input name={} addr={}", row.name, row.base_url);
        }
        "NN" | "AA" | "NA" | "AN" | "both" => {
            for (i, act) in case.chars().take(2).enumerate() {
                if act == 'N' || case == "both" {
                    row.name = if i == 0 || case == "AN" {
                        "New"
                    } else {
                        "Original"
                    }
                    .into()
                }
                if act == 'A' || (case == "both" && i == 0) {
                    row.base_url = if i == 0 || case == "NA" {
                        "https://b.invalid/v1"
                    } else {
                        "https://a.invalid/v1"
                    }
                    .into()
                }
                edit.operation = i.to_string();
                assert!(run(AppCommand::SaveProvider(
                    Box::new(row.clone()),
                    edit.clone()
                )));
                let s = bridge.snapshot();
                let Outcome::Confirmed(next) = &s.edits.providers.results["g"].1 else {
                    panic!("unconfirmed")
                };
                assert_eq!(s.providers[0].name, row.name);
                assert_eq!(s.providers[0].base_url, row.base_url);
                assert!(!s.providers[0].model_entries[1].enabled);
                edit.original = Some(*next.clone());
            }
        }
        _ => panic!("invalid case"),
    }
}
