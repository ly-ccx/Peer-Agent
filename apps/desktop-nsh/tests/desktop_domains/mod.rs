use super::*;
use peer_desktop_nsh::rpc::{
    GroupChatPatch, GroupMentionSpan, SendGroupChatRequest, UpdateGroupChatRequest,
    decode_installed_skills, decode_mcp_servers, decode_routines_list,
};
async fn connect(home: &Path, binary: &Path) -> PeerRpcClient {
    PeerRpcClient::connect(
        LocalCoreClientConfig::new(home)
            .with_transport(TransportMode::Daemon)
            .with_binary_path(binary)
            .with_client_info("peer-desktop", env!("CARGO_PKG_VERSION"))
            .with_expected_version(env!("CARGO_PKG_VERSION"))
            .with_reverse_host(build_nsh_reverse_host_handler(|_| Ok(()), |_| {})),
    )
    .await
    .unwrap()
}
#[tokio::test]
async fn desktop_daemon_surfaces() {
    let Some(binary) = locate_peer_native_binary() else {
        return;
    };
    let tmp = TempDir::new().unwrap();
    let home = tmp.path();
    let folder = TempDir::new().unwrap();
    let rpc = connect(home, &binary).await;
    let global = rpc.ensure_global_bot().await.unwrap().workspace_id;
    let global_policy = rpc.bot_memory(&global).await.unwrap();
    assert!(
        rpc.project_memory_set_switches(
            &global,
            !global_policy.global_memory_enabled,
            global_policy.project_memory_enabled,
            &global_policy
        )
        .await
        .unwrap()
        .ok
    );
    let flipped = rpc.bot_memory(&global).await.unwrap();
    assert_ne!(
        flipped.global_memory_enabled,
        global_policy.global_memory_enabled
    );
    assert!(
        rpc.project_memory_set_switches(
            &global,
            global_policy.global_memory_enabled,
            global_policy.project_memory_enabled,
            &flipped
        )
        .await
        .unwrap()
        .ok
    );
    let bridge = RuntimeBridge::updater_settings_bridge(rpc.clone());
    hydrate_wave4_domains_rpc(&rpc, &bridge).await;
    let snap = bridge.snapshot();
    assert!(
        !snap.remote_access.unavailable
            && !snap.remote_access.enabled
            && !snap.remote_access.listening
    );
    assert!(!snap.security_state.computer_use_enabled);
    let st = rpc.remote_access_status().await.unwrap();
    assert!(st.lan_listener.is_none() && st.direct_listener.is_none());
    assert!(
        rpc.remote_access_list_devices()
            .await
            .unwrap()
            .devices
            .is_empty()
    );
    let enabled=rpc.remote_access_set_config(json!({"expectedRevision":st.revision,"enabled":true,"lanDiscoveryEnabled":false,"directEndpoints":["https://127.0.0.1/peer"],"directBindAddress":"127.0.0.1:0"})).await.unwrap();
    assert!(enabled.direct_listener.is_some());
    let offer = rpc.remote_access_create_pairing().await.unwrap();
    assert!(!offer.pairing_id.is_empty());
    let qr = peer_desktop_nsh::ui::qr::QrMatrix::encode(&offer.uri).unwrap();
    assert!(qr.dark_count() > 0);
    assert!(!offer.uri.is_empty() && offer.ttl_ms > 0);
    assert!(
        rpc.remote_access_set_config(json!({"expectedRevision":st.revision,"enabled":false}))
            .await
            .is_err()
    );
    let off = rpc
        .remote_access_set_config(json!({"expectedRevision":enabled.revision,"enabled":false}))
        .await
        .unwrap();
    assert!(off.direct_listener.is_none() && !off.enabled);
    use peer_desktop_nsh::{state::AppCommand, state_wave4::handle_wave4_worker_command};
    let create = |folder_path: String| AppCommand::CreateOnboardingBot {
        display_name: "设计".into(),
        folder_path: Some(folder_path),
        avatar: BotAvatarModel::Generated {
            shape: "star".into(),
            color: "#6474e5".into(),
            head: Some("crown".into()),
            neck: None,
            backdrop: Some(true),
            variant: None,
        },
    };
    handle_wave4_worker_command(&rpc, &bridge, create(String::new())).await;
    assert!(bridge.snapshot().command_error.is_some());
    assert!(!bridge.drain_ui_commands().iter().any(|cmd| matches!(
        cmd,
        AppCommand::SetOnboardingModalOpen(false) | AppCommand::SelectWorkspace(_)
    )));
    assert_eq!(rpc.list_bots().await.unwrap().items.len(), 1);
    handle_wave4_worker_command(
        &rpc,
        &bridge,
        create(folder.path().to_string_lossy().into_owned()),
    )
    .await;
    let snap = bridge.snapshot();
    assert!(snap.command_error.is_none(), "{:?}", snap.command_error);
    let ws = snap
        .bots
        .iter()
        .find(|b| b.display_name() == "设计")
        .unwrap()
        .workspace_id
        .clone();
    let commands = bridge.drain_ui_commands();
    assert!(
        commands
            .iter()
            .any(|cmd| matches!(cmd, AppCommand::SetOnboardingModalOpen(false)))
    );
    assert!(
        commands
            .iter()
            .any(|cmd| matches!(cmd,AppCommand::SelectWorkspace(id) if *id==ws))
    );
    assert!(commands.iter().any(|cmd| matches!(
        cmd,
        AppCommand::SetRightPanelRoute(peer_desktop_nsh::state::RightPanelRoute::Workbench(_))
    )));
    let replacement = TempDir::new().unwrap();
    let changed = rpc
        .rebind_folder(&ws, replacement.path().to_str().unwrap())
        .await
        .unwrap();
    assert!(changed.ok, "{changed:?}");
    use peer_desktop_nsh::rpc::WorkspaceAccessLevel;
    let (before, rev) = rpc.access_revision(&ws).await.unwrap();
    let level = if before == WorkspaceAccessLevel::AskBeforeLocal {
        WorkspaceAccessLevel::ReadOnly
    } else {
        WorkspaceAccessLevel::AskBeforeLocal
    };
    assert!(rpc.update_access_policy(&ws, level, rev).await.unwrap().ok);
    assert_eq!(
        rpc.update_access_policy(&ws, before, rev)
            .await
            .unwrap()
            .code
            .as_deref(),
        Some("POLICY_CONFLICT")
    );
    assert_eq!(rpc.read_access_policy(&ws).await.unwrap(), level);
    let second_folder = TempDir::new().unwrap();
    let second = rpc
        .create_folder_bot("工程", second_folder.path().to_str().unwrap())
        .await
        .unwrap()
        .workspace_id;
    assert!(rpc.update_bot_profile(json!({"workspaceId":ws,"displayName":"设计师","avatarParts":{"shape":"star","color":"#6474e5","head":"crown","backdrop":true}})).await.unwrap().ok);
    let mem = rpc.bot_memory(&ws).await.unwrap();
    assert!(
        rpc.project_memory_set_switches(&ws, mem.global_memory_enabled, false, &mem)
            .await
            .unwrap()
            .ok
    );
    let created = rpc
        .create_group_chat(&CreateGroupChatRequest {
            operation_id: "create-team".into(),
            title: "协作讨论".into(),
            member_bot_ids: vec![ws.clone(), second.clone()],
            description: None,
            coordinator_bot_id: Some(ws.clone()),
        })
        .await
        .unwrap();
    assert!(created.ok, "{created:?}");
    let meta = created.meta.unwrap();
    let updated = rpc
        .update_group_chat(&UpdateGroupChatRequest {
            operation_id: "edit-team".into(),
            group_chat_id: meta.id.clone(),
            expected_revision: meta.revision,
            patch: GroupChatPatch {
                member_bot_ids: Some(vec![ws.clone(), second, global.clone()]),
                title: None,
                description: None,
                coordinator_bot_id: None,
            },
        })
        .await
        .unwrap();
    assert!(updated.ok, "{updated:?}");
    let expanded = updated.meta.unwrap();
    assert_eq!(expanded.member_bot_ids.len(), 3);
    let reduced = rpc
        .update_group_chat(&UpdateGroupChatRequest {
            operation_id: "remove-member".into(),
            group_chat_id: meta.id.clone(),
            expected_revision: expanded.revision,
            patch: GroupChatPatch {
                member_bot_ids: Some(meta.member_bot_ids.clone()),
                title: None,
                description: None,
                coordinator_bot_id: None,
            },
        })
        .await
        .unwrap();
    assert!(reduced.ok, "{reduced:?}");
    assert_eq!(reduced.meta.unwrap().member_bot_ids, meta.member_bot_ids);
    let sent = rpc
        .send_group_message(&SendGroupChatRequest {
            attachments: vec![],
            group_chat_id: meta.id.clone(),
            operation_id: "send-team".into(),
            input_id: "input-team".into(),
            text: "@设计师 请检查新版布局".into(),
            mentions: vec![GroupMentionSpan {
                bot_id: ws.clone(),
                start: 0,
                end: 4,
            }],
            answer_to: None,
            on_busy: "queue".into(),
        })
        .await
        .unwrap();
    assert!(sent.ok, "{sent:?}");
    let win = rpc
        .read_group_window(&meta.id, None, None, 30)
        .await
        .unwrap();
    assert!(
        win.events
            .iter()
            .any(|e| e.text.contains("新版布局") && e.mentions.len() == 1),
        "{win:?}"
    );
    let routine=rpc.routine_create(json!({"operationId":"create-daily","definition":{"name":"每日项目回顾","prompt":"汇总项目进展","targetKind":"bot","targetId":ws,"trigger":{"kind":"cron","expression":"0 9 * * *","timezone":"Asia/Shanghai"},"enabled":true,"outputMode":"chat_only","misfirePolicy":"skip_to_next"}})).await.unwrap();
    assert!(routine.ok, "{routine:?}");
    let mut item = decode_routines_list(&rpc.routines_list().await.unwrap()).remove(0);
    for flag in [false, true] {
        let result = rpc
            .toggle_routine(
                &item.id,
                item.revision,
                flag,
                if flag { "resume-daily" } else { "pause-daily" },
            )
            .await
            .unwrap();
        assert!(result.ok, "{result:?}");
        item = decode_routines_list(&rpc.routines_list().await.unwrap()).remove(0);
        assert_ne!(item.paused, flag);
    }
    let server=rpc.inner().request("classic.mcp.install",json!({"id":"local-demo","displayName":"项目索引","transport":"streamable_http","serverUrl":"https://127.0.0.1/mcp","enabled":false})).await.unwrap();
    assert_eq!(server["id"], "local-demo", "{server}");
    for flag in [true, false] {
        let response = rpc.mcp_set_enabled("local-demo", flag).await.unwrap();
        assert!(
            response.id == "local-demo" && response.enabled == Some(flag),
            "{response:?}"
        );
        assert!(
            decode_mcp_servers(&rpc.mcp_list_installed().await.unwrap(), None)
                .iter()
                .any(|s| s.server_id == "local-demo" && s.enabled == flag)
        );
    }
    // Stored ZIP containing a single SKILL.md with name "review".
    let archive = "UEsDBBQAAAAAAAAAIQCG5X9rZgAAAGYAAAAIAAAAU0tJTEwubWQtLS0KbmFtZTogcmV2aWV3CmRlc2NyaXB0aW9uOiDmo4Dmn6Xlt6XkvZzljLrlhoXnmoTlj5jmm7TlubbmsYfmgLvlj5HnjrDjgIIKLS0tCumYheivu+W9k+WJjeWPmOabtOOAggpQSwECFAMUAAAAAAAAACEAhuV/a2YAAABmAAAACAAAAAAAAAAAAAAAgAEAAAAAU0tJTEwubWRQSwUGAAAAAAEAAQA2AAAAjAAAAAAA";
    let uploaded = rpc.upload_skill(archive.into(), None).await.unwrap();
    assert!(uploaded.skill_id.is_some(), "{uploaded:?}");
    let skills = rpc.skills_list().await.unwrap();
    let skill = decode_installed_skills(&skills)
        .into_iter()
        .find(|s| s.name == "review")
        .unwrap_or_else(|| panic!("{skills:?}"));
    for flag in [false, true] {
        let list = rpc
            .skill_set_enabled(&skill.skill_id, None, flag)
            .await
            .unwrap();
        assert!(
            decode_installed_skills(&list)
                .iter()
                .any(|s| s.skill_id == skill.skill_id && s.enabled == flag),
            "{list:?}"
        );
    }
    let selected = rpc
        .roster_with_paths(&[], None)
        .await
        .unwrap()
        .into_iter()
        .find(|b| !b.is_global())
        .unwrap();
    let pin_keys = vec![format!("bot:{global}"), selected.roster_key()];
    let widths = [274u16, 368];
    for order in [pin_keys.clone(), pin_keys[..1].to_vec(), pin_keys.clone()] {
        handle_wave4_worker_command(&rpc, &bridge, AppCommand::SavePins(order.clone())).await;
        assert_eq!(bridge.snapshot().pin_order, order);
        assert_eq!(
            rpc.get_settings_raw().await.unwrap().desktop_roster_pins,
            Some(order)
        );
    }
    handle_wave4_worker_command(&rpc, &bridge, AppCommand::SaveColumns(widths)).await;
    assert_eq!(bridge.snapshot().column_widths, Some(widths));
    rpc.shutdown_daemon().await.unwrap();
    let rpc = connect(home, &binary).await;
    let restored = rpc.get_settings_raw().await.unwrap();
    assert_eq!(restored.desktop_roster_pins, Some(pin_keys));
    assert_eq!(restored.desktop_column_widths.map(|w| w.0), Some(widths));
    let bot = rpc
        .roster_with_paths(&[], Some(&ws))
        .await
        .unwrap()
        .into_iter()
        .find(|b| b.workspace_id == ws)
        .unwrap();
    assert_eq!(
        Path::new(&bot.path).canonicalize().unwrap(),
        replacement.path().canonicalize().unwrap()
    );
    assert_eq!(bot.display_name(), "设计师");
    assert!(
        matches!(bot.profile.avatar,Some(BotAvatarModel::Generated{head:Some(ref h),..}) if h=="crown")
    );
    assert!(!rpc.bot_memory(&ws).await.unwrap().project_memory_enabled);
    assert!(!rpc.remote_access_status().await.unwrap().enabled);
    if let (Some(app), Some(out)) = (
        std::env::var_os("PEER_SURFACES_APP"),
        std::env::var_os("PEER_SURFACES_OUT"),
    ) {
        let queued=rpc.inner().request("project.bot.submitInput",json!({"workspaceId":selected.workspace_id,"surface":"desktop","inputId":"queue-observation","text":"请核对新版布局的验收记录。"})).await.unwrap();
        assert_eq!(queued["ok"], true, "{queued}");
        let status = std::process::Command::new(app)
            .env_clear()
            .env("HOME", home)
            .env("TMPDIR", home)
            .env("PEER_HOME", home)
            .env("PEER_AGENT_HOME", home)
            .env("PEER_DATA_HOME", home)
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("PEER_CORE_BINARY_PATH", &binary)
            .env(
                "PEER_CREDENTIAL_HELPER_PATH",
                binary.with_file_name("peer-credential-helper"),
            )
            .env("PEER_NSH_CAPTURE_DIR", out)
            .env("PEER_NSH_CAPTURE_SUITE", "surfaces")
            .status()
            .unwrap();
        assert!(status.success());
    }
    assert_eq!(
        rpc.uninstall_skill(&skill.skill_id, None).await.unwrap().ok,
        Some(true)
    );
    assert!(decode_installed_skills(&rpc.skills_list().await.unwrap()).is_empty());
    assert!(
        rpc.uninstall_server("local-demo")
            .await
            .unwrap()
            .servers
            .unwrap_or_default()
            .is_empty()
    );
    assert!(decode_mcp_servers(&rpc.mcp_list_installed().await.unwrap(), None).is_empty());
    let run = rpc
        .routine_run_now(&item.id, item.revision, "run-daily")
        .await
        .unwrap();
    assert!(run.ok, "{run:?}");
    let del = rpc
        .routine_delete(&item.id, item.revision, "remove-daily")
        .await
        .unwrap();
    assert!(del.ok, "{del:?}");
    assert!(del.routine.as_ref().is_some_and(|r| r.archived), "{del:?}");
    assert!(decode_routines_list(&rpc.routines_list().await.unwrap()).is_empty());
    rpc.shutdown_daemon().await.unwrap();
}

// Project creation is the command that registers a new folder bot. A policy
// read or re-opening the same folder may not grant or reset permissions.
#[tokio::test]
async fn folder_bot_is_ready_on_first_open_and_keeps_its_revoked_access() {
    use peer_desktop_nsh::rpc::WorkspaceAccessLevel::{AskBeforeLocal, ReadOnly};
    let Some(binary) = locate_peer_native_binary() else {
        return;
    };
    let home = TempDir::new().unwrap();
    let project = TempDir::new().unwrap();
    let path = project.path().to_str().unwrap();
    let rpc = connect(home.path(), &binary).await;
    rpc.ensure_global_bot().await.unwrap();
    let create = || {
        rpc.inner().request(
            "project.bot.create",
            json!({"path":path, "startFamiliarize": false}),
        )
    };
    let first = create().await.unwrap();
    assert_eq!(first["ok"], true, "{first}");
    let ws = first["workspaceId"].as_str().unwrap();
    let initial = rpc.access_revision(ws).await;
    if initial.is_err() {
        rpc.shutdown_daemon().await.unwrap();
    }
    assert_eq!(initial.unwrap(), (AskBeforeLocal, 1));
    assert!(rpc.update_access_policy(ws, ReadOnly, 1).await.unwrap().ok);
    let revoked = rpc.access_revision(ws).await.unwrap();
    assert_eq!(revoked.0, ReadOnly);
    assert!(revoked.1 > 1);
    let again = create().await.unwrap();
    assert_eq!(again["workspaceId"], ws);
    assert_eq!(rpc.access_revision(ws).await.unwrap(), revoked);
    rpc.shutdown_daemon().await.unwrap();
    let rpc = connect(home.path(), &binary).await;
    assert_eq!(rpc.access_revision(ws).await.unwrap(), revoked);
    rpc.shutdown_daemon().await.unwrap();
}
