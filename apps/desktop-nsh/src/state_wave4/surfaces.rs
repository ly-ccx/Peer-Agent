//! Refresh local desktop views from the authority that accepted the operation.
#![forbid(unsafe_code)]
use super::*;
use crate::state::RightPanelRoute;
pub(super) async fn reload(rpc: &PeerRpcClient, b: &RuntimeBridge, id: &str) -> bool {
    let Ok(list) = rpc.roster_with_paths(&b.snapshot().bots, Some(id)).await else {
        return false;
    };
    if !list.iter().any(|bot| bot.workspace_id == id) {
        return false;
    }
    let image = if list
        .iter()
        .any(|bot| bot.workspace_id == id && bot.has_custom_image_avatar())
    {
        rpc.read_avatar(id).await.ok().and_then(|a| a.data_url)
    } else {
        None
    };
    b.update_snapshot(|s| {
        s.bots = list;
        s.custom_avatars.remove(id);
        if let Some(img) = image {
            s.custom_avatars.insert(id.into(), img);
        }
    });
    true
}
pub(super) async fn skills(rpc: &PeerRpcClient, b: &RuntimeBridge) {
    let mut paths = Vec::new();
    for bot in b.snapshot().bots.into_iter().filter(|x| !x.is_global()) {
        if let Ok(path) = rpc.project_folder(&bot.workspace_id).await {
            paths.push(path);
        }
    }
    match rpc.domain_skills(&paths).await {
        Ok(v) => {
            b.update_snapshot(|s| s.capabilities.installed_skills = decode_installed_skills(&v))
        }
        _ => b.update_snapshot(|s| {
            s.command_error = Some("暂时无法读取已安装技能，请稍后重试。".into())
        }),
    }
}
pub(crate) async fn refresh_automations(rpc: &PeerRpcClient, b: &RuntimeBridge) {
    let (items, proposals) = tokio::join!(rpc.routines_list(), rpc.proposal_metadata());
    let Ok(v) = items else {
        b.update_snapshot(|s| s.command_error = Some("无法读取自动化列表".into()));
        return;
    };
    let mut routines = decode_routines_list(&v);
    let snap = b.snapshot();
    for item in &mut routines {
        item.workspace_name = snap
            .bots
            .iter()
            .find(|bot| bot.workspace_id == item.workspace_id)
            .map(|bot| bot.display_name().to_owned())
            .or_else(|| {
                snap.groups
                    .iter()
                    .find(|g| g.meta.id == item.workspace_id)
                    .map(|g| g.meta.title.clone())
            })
            .unwrap_or_else(|| "目标不可用".into());
    }
    b.update_snapshot(|s| {
        s.automations.routines = routines.clone();
        if let Ok(rows) = proposals {
            s.automations.proposals = crate::rpc::automations::active_proposals(&rows);
        }
        if let Some(paused) = v.globally_paused {
            s.automations.scheduler_paused = paused;
        }
    });
    let mut runs = Vec::new();
    for item in routines.iter().take(20) {
        let Ok(v) = rpc.runs(&item.id).await else {
            b.update_snapshot(|s| s.command_error = Some("运行记录刷新失败，请重试。".into()));
            return;
        };
        let Some(rows) = v.items.as_deref() else {
            b.update_snapshot(|s| s.command_error = Some("运行记录暂不可用，请重试。".into()));
            return;
        };
        {
            for run in rows {
                let status = run.status.as_str();
                runs.push(AutomationRunRecord {
                    run_id: run.id.clone(),
                    routine_id: item.id.clone(),
                    routine_title: item.title.clone(),
                    status: status.into(),
                    started_at: run.scheduled_for.clone(),
                    duration_label: match status {
                        "queued" => "已排队",
                        "preparing" => "准备中",
                        "running" => "进行中",
                        "succeeded" => "已完成",
                        "failed" => "未完成",
                        "skipped" => "已跳过",
                        "cancelled" => "已取消",
                        "waiting_permission" => "等待授权",
                        "waiting_user" => "等待回复",
                        "blocked" => "受阻",
                        "timed_out" => "已超时",
                        _ => "等待处理",
                    }
                    .into(),
                    summary: run.summary.clone().unwrap_or_default(),
                })
            }
        }
    }
    runs.sort_by(|a, b| b.started_at.cmp(&a.started_at));
    for run in &mut runs {
        run.started_at = crate::local_time::date_time(&run.started_at)
    }
    b.update_snapshot(|s| s.automations.runs = runs);
}
async fn market(rpc: PeerRpcClient, b: Arc<RuntimeBridge>, qoder: bool) {
    let result = if qoder {
        rpc.skills_qoder_query("", 1).await
    } else {
        rpc.skills_skillhub_query("", 1).await
    };
    let rows = result.as_ref().ok().map(|v| v.items.as_slice());
    let items = rows
        .into_iter()
        .flatten()
        .filter_map(|r| {
            let slug = if qoder {
                r.skill_id.clone()?
            } else {
                json!([
                    r.namespace.as_deref()?,
                    r.slug.as_deref()?,
                    r.version.as_deref()?
                ])
                .to_string()
            };
            let desc = r.description.as_deref().unwrap_or_default();
            Some(MarketplaceSkillItem {
                slug,
                name: r.name.clone().unwrap_or_default(),
                summary: desc.into(),
                detail_markdown: desc.into(),
                author: if qoder {
                    r.author.as_deref()
                } else {
                    r.owner_name.as_deref()
                }
                .unwrap_or_default()
                .into(),
                market_source: if qoder { "Qoder" } else { "SkillHub" }.into(),
                downloads_label: format!(
                    "{} 次安装",
                    if qoder { r.install_count } else { r.downloads }.unwrap_or_default()
                ),
                ..Default::default()
            })
        })
        .collect::<Vec<_>>();
    b.update_snapshot(|s| {
        s.capabilities.last_feedback = if rows.is_none() {
            Some("暂时无法连接技能市场，切换标签可重试。".into())
        } else if items.is_empty() {
            Some("暂时没有可展示的技能。".into())
        } else {
            None
        };
        if qoder {
            s.capabilities.qoder_items = items
        } else {
            s.capabilities.skillhub_items = items
        }
    })
}
pub(super) async fn reload_roster(rpc: &PeerRpcClient, b: &Arc<RuntimeBridge>, id: &str) -> bool {
    reload(rpc, b, id).await
}

pub(super) async fn handle(rpc: &PeerRpcClient, b: &Arc<RuntimeBridge>, cmd: &AppCommand) -> bool {
    let result: Result<(), &str> = match cmd {
        AppCommand::RefreshAutomations => {
            refresh_automations(rpc, b).await;
            return true;
        }
        AppCommand::RefreshCapabilities => {
            tokio::join!(skills(rpc, b), refresh_servers(rpc, b));
            return true;
        }
        AppCommand::LoadMarket(qoder) => {
            b.update_snapshot(|s| s.capabilities.last_feedback = Some("正在读取技能市场…".into()));
            tokio::spawn(market(rpc.clone(), b.clone(), *qoder));
            return true;
        }
        AppCommand::CreateOnboardingBot {
            display_name,
            folder_path,
            avatar,
        } => {
            let created = if let Some(path) = folder_path {
                rpc.create_folder_bot(display_name, path).await
            } else {
                rpc.create_managed_bot(display_name).await
            };
            if let Ok(created) = created
                && created.ok
                && !created.workspace_id.is_empty()
            {
                let id = created.workspace_id;
                let mut parts = json!(avatar);
                if let Some(obj) = parts.as_object_mut() {
                    obj.retain(|k, v| {
                        !v.is_null()
                            && matches!(
                                k.as_str(),
                                "shape" | "color" | "head" | "neck" | "backdrop"
                            )
                    });
                }
                let existing = b.snapshot().bots.iter().any(|bot| bot.workspace_id == id);
                let saved = existing
                    || rpc
                        .update_bot_profile(json!({"workspaceId":id,"avatarParts":parts}))
                        .await
                        .is_ok_and(|v| v.ok);
                if reload(rpc, b, &id).await {
                    b.send_ui_command(AppCommand::SetOnboardingModalOpen(false));
                    b.send_ui_command(AppCommand::SelectWorkspace(id.clone()));
                    b.send_ui_command(AppCommand::SetRightPanelRoute(RightPanelRoute::Workbench(
                        crate::ui::workbench::WorkbenchTabId::Files,
                    )));
                    b.send_worker_command(AppCommand::RequestProjection(id.clone()));
                    b.send_worker_command(AppCommand::RequestConversation {
                        workspace_id: id,
                        before: None,
                    });
                    saved
                        .then_some(())
                        .ok_or("机器人已创建，头像未保存，请在机器人设置中重试。")
                } else {
                    Err("已创建机器人，名册尚未刷新，请勿重复创建。")
                }
            } else {
                Err("无法创建机器人，请检查名称和项目文件夹是否有效。")
            }
        }
        AppCommand::RebindFolder(id, path) => {
            if rpc.rebind_folder(id, path).await.is_ok_and(|v| v.ok) && reload(rpc, b, id).await {
                b.update_snapshot(|s| {
                    s.workbench_workspaces.remove(id);
                });
                b.send_worker_command(AppCommand::LoadDirectory(id.clone(), ".".into()));
                Ok(())
            } else {
                Err("目录未更改，请检查文件夹是否存在、已绑定或仍有任务运行。")
            }
        }
        AppCommand::DeleteAutomation(id, rev) => {
            let done = rpc
                .routine_delete(id, *rev, &next_operation_id("delete"))
                .await
                .is_ok_and(|v| v.ok && v.routine.is_some_and(|r| r.archived));
            refresh_automations(rpc, b).await;
            done.then_some(()).ok_or("删除未确认，请核对最新任务状态。")
        }
        AppCommand::UninstallSkill(id, path) => {
            let done = rpc
                .uninstall_skill(id, path.as_deref())
                .await
                .is_ok_and(|v| v.ok == Some(true));
            skills(rpc, b).await;
            done.then_some(())
                .ok_or("卸载未确认，请检查技能是否由项目管理。")
        }
        AppCommand::UninstallServer(id) => {
            let done = rpc
                .uninstall_server(id)
                .await
                .is_ok_and(|v| v.servers.is_some_and(|a| a.iter().all(|r| r.id != *id)));
            refresh_servers(rpc, b).await;
            done.then_some(()).ok_or("服务卸载未确认，请刷新后重试。")
        }
        AppCommand::UploadSkill(bytes, target) => {
            let path = match target {
                Some(id) => match rpc.project_folder(id).await {
                    Ok(path) => Some(path),
                    Err(_) => {
                        b.update_snapshot(|s| {
                            s.command_error = Some("无法读取项目目录，请重新选择。".into())
                        });
                        return true;
                    }
                },
                None => None,
            };
            let done = rpc
                .upload_skill(bytes.clone(), path.clone())
                .await
                .is_ok_and(|v| v.skill_id.is_some());
            skills(rpc, b).await;
            done.then_some(())
                .ok_or("导入失败，请检查技能包和目标目录。")
        }
        AppCommand::ForgetMemory(ws, id) => {
            let done = rpc
                .call::<peer_contract::registry::ProjectMemoryForget>(
                    &peer_contract::responses::MemoryForgetParams {
                        workspace_id: ws.clone(),
                        id: id.clone(),
                        reason: None,
                        explicit_governance: None,
                    },
                )
                .await
                .is_ok_and(|v| v.ok == Some(true));
            refresh_memory(rpc, b, ws.clone()).await;
            done.then_some(()).ok_or("未能移除记忆，请刷新后重试。")
        }
        _ => return false,
    };
    b.update_snapshot(|s| {
        s.command_error = result.err().map(str::to_owned);
        s.settings_saved = result.is_ok().then(std::time::Instant::now)
    });
    true
}
