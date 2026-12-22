//! Scope every read to a bot, never to the desktop's process directory.
use super::*;
use crate::rpc::decode_read_dir;
use serde_json::{Value, json};

fn changes(raw: &Value) -> Option<GitChangesSnapshot> {
    if raw["isGitRepo"] != true {
        return None;
    }
    let files = raw["entries"]
        .as_array()?
        .iter()
        .filter_map(|v| {
            let index = v["index"].as_str().unwrap_or(".");
            let work = v["worktree"].as_str().unwrap_or(".");
            Some(GitChangedFile {
                path: v["path"].as_str()?.into(),
                status: if work == "." { index } else { work }.into(),
                staged: !matches!(index, "." | "?"),
                ..Default::default()
            })
        })
        .collect();
    Some(GitChangesSnapshot {
        ok: true,
        files,
        branch: raw["branch"].as_str().unwrap_or_default().into(),
        head_sha: raw["headShort"].as_str().unwrap_or_default().into(),
        ..Default::default()
    })
}

pub(super) async fn load(rpc: &PeerRpcClient, bridge: &RuntimeBridge, ws: &str, dir: &str) {
    let snap = bridge.snapshot();
    let Some(bot) = snap.bots.iter().find(|b| b.workspace_id == ws) else {
        return;
    };
    let read = rpc.inner().request(
        "fs.read_dir",
        json!({"documentReference":{"workspaceId":ws,"kind":"directory","path":dir}}),
    );
    let (result, git, pages) = tokio::join!(
        read,
        rpc.project_git_status(ws),
        rpc.page_list(Some(&bot.workspace_id))
    );
    let raw = result.unwrap_or_default();
    let Some(root) = raw["resolvedFrom"].as_str().filter(|_| raw["ok"] == true) else {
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
    };
    let mut entries = decode_read_dir(&raw, root).entries;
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
            wb.workspace_root = root.into();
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
    let page = raw.get("page").unwrap_or(&raw);
    let content = page
        .get("content")
        .or_else(|| page.get("body"))
        .and_then(Value::as_str);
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
    let Some(cursor) = b
        .snapshot()
        .matter_details
        .get(id)
        .and_then(|d| d.next_activity_seq)
    else {
        return;
    };
    match rpc
        .matter_get(&MatterGetRequest {
            workspace_id: ws.into(),
            matter_id: id.into(),
            after_seq: Some(cursor),
            activity_limit: 50,
            run_limit: 20,
        })
        .await
    {
        Ok(Some(page)) => b.update_snapshot(|s| {
            if let Some(d) = s.matter_details.get_mut(id)
                && d.workspace_id == ws
                && d.next_activity_seq == Some(cursor)
            {
                let n = d.activities.len();
                crate::rpc::matter::merge_matter_events(d, page.activities);
                d.next_activity_seq = page.next_activity_seq.filter(|v| *v > cursor);
                d.has_more_activities = d.next_activity_seq.is_some();
                if n == d.activities.len() {
                    s.command_error = Some(
                        if s.locale.starts_with("zh") {
                            "没有更多记录"
                        } else {
                            "No more records"
                        }
                        .into(),
                    );
                }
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
