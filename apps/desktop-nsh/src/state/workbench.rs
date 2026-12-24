//! Scope every read to a bot, never to the desktop's process directory.
use super::*;
use crate::rpc::decode_read_dir;

fn changes(raw: &peer_contract::responses::GitStatus) -> Option<GitChangesSnapshot> {
    if !raw.is_git_repo {
        return None;
    }
    let files = raw
        .entries
        .as_deref()?
        .iter()
        .map(|v| {
            let index = v.index.as_deref().unwrap_or(".");
            let work = v.worktree.as_deref().unwrap_or(".");
            GitChangedFile {
                path: v.path.clone(),
                status: if work == "." { index } else { work }.into(),
                staged: !matches!(index, "." | "?"),
                ..Default::default()
            }
        })
        .collect();
    Some(GitChangesSnapshot {
        ok: true,
        files,
        branch: raw.branch.clone().unwrap_or_default(),
        head_sha: raw.head_short.clone().unwrap_or_default(),
        ..Default::default()
    })
}

pub(super) async fn load(rpc: &PeerRpcClient, bridge: &RuntimeBridge, ws: &str, dir: &str) {
    let snap = bridge.snapshot();
    let Some(bot) = snap.bots.iter().find(|b| b.workspace_id == ws) else {
        return;
    };
    let dir_params = peer_contract::params::FsReadDirParams {
        abs_path: None,
        workspace_root: None,
        document_reference: Some(peer_contract::params::DocumentRefInput {
            workspace_link: None,
            workspace_id: Some(ws.to_owned()),
            kind: Some("directory".into()),
            path: Some(dir.to_owned()),
            task: None,
        }),
    };
    let read = rpc.call::<peer_contract::registry::FsReadDir>(&dir_params);
    let (result, git, pages) = tokio::join!(
        read,
        rpc.project_git_status(ws),
        rpc.page_list(Some(&bot.workspace_id))
    );
    let dir_wire = match result {
        Ok(d) if d.ok == Some(true) && d.resolved_from.is_some() => d,
        _ => {
            bridge.update_snapshot(|s| {
                s.command_error = Some(
                    if s.locale.starts_with("zh") {
                        "无法读取项目目录，请检查文件夹和访问权限。"
                    } else {
                        "Cannot read the project folder. Check access and try again."
                    }
                    .into(),
                )
            });
            return;
        }
    };
    let root = dir_wire.resolved_from.clone().unwrap_or_default();
    let mut entries = decode_read_dir(dir_wire, &root).entries;
    let git = git.ok().as_ref().and_then(changes);
    if let Some(g) = &git {
        let statuses = g
            .files
            .iter()
            .map(|f| (f.path.as_str(), &f.status))
            .collect::<HashMap<_, _>>();
        for e in &mut entries {
            e.git_status = statuses.get(e.rel_path.as_str()).copied().cloned();
        }
    }
    bridge.update_snapshot(|s| {
        if !s
            .bots
            .iter()
            .any(|b| b.workspace_id == ws && b.bot_id == bot.bot_id)
        {
            return;
        }
        let wb = s.workbench_workspaces.entry(ws.into()).or_default();
        if dir == "." {
            wb.workspace_root = root;
            wb.dir_entries = entries;
        } else if wb.workspace_root == root
            && let Some(index) = wb
                .dir_entries
                .iter()
                .position(|e| e.is_dir && e.rel_path == dir)
        {
            let depth = wb.dir_entries[index].depth;
            let count = wb.dir_entries[index + 1..]
                .iter()
                .take_while(|e| e.depth > depth)
                .count();
            wb.dir_entries.splice(index + 1..index + 1 + count, entries);
        } else {
            return;
        }
        wb.git_changes = git;
        if let Ok(pages) = pages {
            wb.pages = pages;
        }
        if let Some(projection) = s.projections.get(ws) {
            wb.plan_title = bot.display_name().to_owned();
            wb.plan_items = projection
                .active_items()
                .iter()
                .map(|m| WorkbenchPlanItem {
                    id: m.matter_id.clone(),
                    title: m.title.clone(),
                    done: false,
                    verification_note: None,
                })
                .collect();
        }
    });
}

pub(super) async fn page(rpc: &PeerRpcClient, bridge: &RuntimeBridge, ws: &str, id: &str) {
    let Ok(raw) = rpc.page_get(id, None).await else {
        return;
    };
    let content = raw.content.as_deref();
    bridge.update_snapshot(|s| {
        if let Some(wb) = s.workbench_workspaces.get_mut(ws)
            && let Some(summary) = wb.pages.iter().find(|p| p.id == id)
            && let Some(content) = content
        {
            wb.active_page = Some(WorkbenchPageDetail {
                summary: summary.clone(),
                content: content.into(),
                revisions: vec![],
                comparing_revision: None,
            });
        } else {
            s.command_error = Some(
                if s.locale.starts_with("zh") {
                    "页面暂时无法读取。"
                } else {
                    "Page unavailable."
                }
                .into(),
            )
        }
    });
}

pub(super) async fn refresh_changes(rpc: &PeerRpcClient, bridge: &RuntimeBridge, ws: &str) {
    let next = rpc
        .project_git_status(ws)
        .await
        .ok()
        .as_ref()
        .and_then(changes);
    bridge.update_snapshot(|s| {
        let zh = s.locale.starts_with("zh");
        let msg = if let Some(g) = next
            && let Some(wb) = s.workbench_workspaces.get_mut(ws)
        {
            let count = g.files.len();
            let conflicts = g
                .files
                .iter()
                .filter(|f| f.status.contains('U') || matches!(f.status.as_str(), "AA" | "DD"))
                .count();
            wb.git_changes = Some(g);
            if zh {
                format!("工作区核查 · {count} 个变更，{conflicts} 个冲突标记")
            } else {
                format!("Worktree check · {count} changes, {conflicts} conflict markers")
            }
        } else if zh {
            "无法读取项目变更".into()
        } else {
            "Cannot read project changes".into()
        };
        s.command_error = Some(msg);
    });
}
pub(super) async fn more_events(rpc: &PeerRpcClient, b: &RuntimeBridge, ws: &str, id: &str) {
    let Some((cursor, revision)) = b
        .snapshot()
        .matter_details
        .get(id)
        .filter(|d| d.workspace_id == ws)
        .and_then(|d| Some((d.activity_cursor.clone()?, d.revision)))
    else {
        return;
    };
    match rpc.older_activity(ws, id, &cursor, revision).await {
        Ok((events, next)) => b.update_snapshot(|s| {
            if let Some(d) = s.matter_details.get_mut(id)
                && d.workspace_id == ws
                && d.revision == revision
                && d.activity_cursor.as_ref() == Some(&cursor)
            {
                crate::rpc::matter::merge_matter_events(d, events);
                d.has_more_activities = next.is_some();
                d.activity_cursor = next;
            }
        }),
        _ => b.update_snapshot(|s| {
            s.command_error = Some(
                if s.locale.starts_with("zh") {
                    "无法读取更多记录"
                } else {
                    "Cannot read more records"
                }
                .into(),
            )
        }),
    }
}
