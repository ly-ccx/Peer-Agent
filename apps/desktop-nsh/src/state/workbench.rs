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

pub(super) fn directory_ref(ws: &str, path: &str) -> peer_contract::params::DocumentRefInput {
    peer_contract::params::DocumentRefInput {
        workspace_id: Some(ws.to_owned()),
        path: Some(path.to_owned()),
        kind: Some("directory".into()),
        ..Default::default()
    }
}

pub(super) struct DirectoryListing {
    pub(super) root: String,
    relative: Option<String>,
    entries: Vec<crate::rpc::FsDirEntry>,
}

impl DirectoryListing {
    pub(super) fn show(self, wb: &mut WorkbenchWorkspaceState) {
        wb.workspace_root = self.root;
        wb.linked_directory = self.relative;
        wb.dir_entries = self.entries;
    }
}

pub(super) async fn read_directory(
    rpc: &PeerRpcClient,
    ws: &str,
    dir: &str,
) -> Result<DirectoryListing, String> {
    let params = peer_contract::params::FsReadDirParams {
        abs_path: None,
        workspace_root: None,
        document_reference: Some(directory_ref(ws, dir)),
    };
    let wire = rpc
        .call::<peer_contract::registry::FsReadDir>(&params)
        .await
        .map_err(|_| "error".to_owned())?;
    if wire.ok != Some(true) {
        return Err(wire.status.unwrap_or_else(|| "error".into()));
    }
    let root = wire
        .resolved_from
        .clone()
        .filter(|v| std::path::Path::new(v).is_absolute())
        .ok_or("workspace_unavailable")?;
    let path = wire.resolved_path.as_deref().ok_or("invalid_path")?;
    let rel = std::path::Path::new(path)
        .strip_prefix(&root)
        .map_err(|_| "scope_denied")?;
    if rel
        .components()
        .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return Err("scope_denied".into());
    }
    let relative = (!rel.as_os_str().is_empty()).then(|| rel.to_string_lossy().replace('\\', "/"));
    let entries = decode_read_dir(wire, &root).entries;
    Ok(DirectoryListing {
        root,
        relative,
        entries,
    })
}

// Capture the visible target at the gesture, not when the async worker
// happens to dequeue it. A delayed root refresh must not replace a folder
// the user has just opened. An empty cached path is valid for managed bots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryTarget {
    ws: String,
    generation: u64,
    connection: u64,
    epoch: u64,
    registration: String,
    root: String,
    focused: Option<String>,
}
impl DirectoryTarget {
    pub(super) fn capture(s: &RuntimeSnapshot, ws: &str) -> Option<Self> {
        let bot = s.bots.iter().find(|b| b.workspace_id == ws)?;
        Some(Self {
            ws: ws.to_owned(),
            generation: s.generation,
            connection: s.read_connection_epoch,
            epoch: s.workspace_read_epoch(ws),
            registration: super::reads::registration(bot).to_owned(),
            root: bot.path.clone(),
            focused: s
                .workbench_workspaces
                .get(ws)
                .and_then(|w| w.linked_directory.clone()),
        })
    }
    pub(super) fn current(&self, s: &RuntimeSnapshot) -> bool {
        Self::capture(s, &self.ws).as_ref() == Some(self)
    }
}
impl RuntimeBridge {
    pub(crate) fn request_directory(&self, ws: &str, path: Option<String>) {
        if let Some(target) = DirectoryTarget::capture(&self.snapshot(), ws) {
            let dir = path
                .or_else(|| target.focused.clone())
                .unwrap_or_else(|| ".".into());
            self.send_worker_command(AppCommand::LoadDirectory(target, dir));
        }
    }
}

pub(super) async fn load(
    rpc: &PeerRpcClient,
    bridge: &RuntimeBridge,
    target: &DirectoryTarget,
    dir: &str,
) {
    if !target.current(&bridge.snapshot()) {
        return;
    }
    let ws = target.ws.as_str();
    let read = read_directory(rpc, ws, dir);
    let (result, git, pages) =
        tokio::join!(read, rpc.project_git_status(ws), rpc.page_list(Some(ws)));
    let mut listing = match result {
        Ok(d) => d,
        _ => {
            bridge.update_snapshot(|s| {
                if !target.current(s) {
                    return;
                }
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
    let git = git.ok().as_ref().and_then(changes);
    if let Some(g) = &git {
        let statuses = g
            .files
            .iter()
            .map(|f| (f.path.as_str(), &f.status))
            .collect::<HashMap<_, _>>();
        for e in &mut listing.entries {
            e.git_status = statuses.get(e.rel_path.as_str()).copied().cloned();
        }
    }
    bridge.update_snapshot(|s| {
        if !target.current(s) {
            return;
        }
        let wb = s.workbench_workspaces.entry(ws.into()).or_default();
        if dir == "." || target.focused.as_deref() == Some(dir) {
            listing.show(wb);
        } else if wb.workspace_root == listing.root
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
            wb.dir_entries
                .splice(index + 1..index + 1 + count, listing.entries);
        } else {
            return;
        }
        wb.git_changes = git;
        if let Ok(pages) = pages {
            wb.pages = pages;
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
