//! Route only files resolved by Core for the selected workspace. Never ask for an external grant.
use super::{
    ControlledPreviewState, PeerRpcClient, RuntimeBridge, WorkbenchDocumentState,
    detect_language_from_path,
};
use serde_json::json;
use std::path::Path;
#[derive(PartialEq, Debug, Clone, Copy)]
pub(crate) enum Destination {
    Preview,
    Image,
    Document,
}
const DENIED: &str = "该文件不在当前助手绑定的工作区目录内，无法直接打开。";
const PRIVATE: &str = "该路径属于受保护的敏感文件（如密钥或系统配置），无法直接预览。";
const UNBOUND: &str = "当前助手尚未绑定项目工作区，无法解析相对路径。";
fn reason(v: &serde_json::Value) -> &'static str {
    match v["status"].as_str() {
        Some("sensitive_path") => PRIVATE,
        Some("workspace_unavailable") => UNBOUND,
        Some("not_found") => "未找到文件，请检查链接。",
        Some("ambiguous_path") => "多个任务中都有这个文件，请使用完整路径。",
        Some("permission_denied") => "没有权限读取此文件。",
        _ => DENIED,
    }
}
fn parse(raw: &str, workspace_id: &str) -> Result<(String, Destination), &'static str> {
    if workspace_id.is_empty() {
        return Err(UNBOUND);
    }
    let s = raw
        .split('#')
        .next()
        .unwrap_or_default()
        .trim_end_matches('/');
    let s = s
        .rsplit_once(':')
        .filter(|(file, line)| {
            file.contains('.') && !line.is_empty() && line.bytes().all(|c| c.is_ascii_digit())
        })
        .map_or(s, |(file, _)| file);
    let local = s
        .get(..8)
        .is_some_and(|v| v.eq_ignore_ascii_case("file:///"));
    let encoded = s.to_ascii_lowercase();
    if s.starts_with("//")
        || s.contains(['?', '\\'])
        || s.chars().any(char::is_control)
        || (!local && s.contains(':') && !(cfg!(windows) && Path::new(s).is_absolute()))
        || encoded.contains("%2f")
        || encoded.contains("%5c")
        || encoded.replace("%2e", ".").split('/').any(|c| c == "..")
    {
        return Err(DENIED);
    }
    let decoded = if local {
        reqwest::Url::parse(s)
            .ok()
            .and_then(|u| u.to_file_path().ok())
            .and_then(|p| p.into_os_string().into_string().ok())
            .ok_or(DENIED)?
    } else {
        let mut out = Vec::new();
        let mut bytes = s.bytes();
        while let Some(b) = bytes.next() {
            if b == b'%' {
                let mut hex = || {
                    bytes
                        .next()
                        .and_then(|b| (b as char).to_digit(16))
                        .ok_or(DENIED)
                };
                out.push((16 * hex()? + hex()?) as u8);
            } else {
                out.push(b);
            }
        }
        String::from_utf8(out).map_err(|_| DENIED)?
    };
    if decoded.is_empty()
        || decoded.chars().any(char::is_control)
        || decoded.split(['/', '\\']).any(|s| s == "..")
    {
        return Err(DENIED);
    }
    let path = Path::new(&decoded);
    let kind = match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "html" | "htm" | "svg" => Destination::Preview,
        "png" | "jpg" | "jpeg" | "webp" | "gif" => Destination::Image,
        _ => Destination::Document,
    };
    Ok((decoded, kind))
}
struct Scope {
    ws: String,
    task: Option<serde_json::Value>,
}
impl Scope {
    fn reference(&self, path: &str) -> serde_json::Value {
        json!({"workspaceLink":true,"workspaceId":self.ws,"kind":"file","path":path,"task":self.task})
    }
}
async fn resolve(rpc: &PeerRpcClient, scope: &Scope, path: &str) -> Result<String, &'static str> {
    let ref_input: peer_contract::params::DocumentRefInput =
        serde_json::from_value(scope.reference(path)).map_err(|_| DENIED)?;
    let res = rpc
        .call::<peer_contract::registry::FileResolveDocument>(
            &peer_contract::responses::DocumentRefLookupParams {
                reference: Some(ref_input),
                document_reference: None,
            },
        )
        .await
        .map_err(|_| "无法核对工作区文件。")?;
    if !res.ok {
        let v = serde_json::to_value(&res).unwrap_or_default();
        return Err(reason(&v));
    }
    let target = res.target.ok_or(DENIED)?;
    let root = res
        .root
        .filter(|r| Path::new(r).is_absolute())
        .ok_or(DENIED)?;
    if !Path::new(&target).starts_with(&root) {
        return Err(DENIED);
    }
    Ok(target)
}
async fn image(rpc: &PeerRpcClient, scope: &Scope, path: &str) -> Result<String, &'static str> {
    let ref_input: peer_contract::params::DocumentRefInput =
        serde_json::from_value(scope.reference(path)).map_err(|_| "图片读取失败。")?;
    let res = rpc
        .call::<peer_contract::registry::FileReadImageDataUrl>(
            &peer_contract::responses::DocumentRefLookupParams {
                reference: None,
                document_reference: Some(ref_input),
            },
        )
        .await
        .map_err(|_| "图片读取失败。")?;
    res.data_url
        .filter(|s| s.starts_with("data:image/") && !s.contains(['"', '\'', '<', '>']))
        .ok_or("图片不可读或过大。")
}
async fn embed(rpc: &PeerRpcClient, scope: &Scope, path: &str, mut html: String) -> String {
    let mut pos = 0;
    for _ in 0..24 {
        let Some(i) = html[pos..].find("src=") else {
            break;
        };
        let start = pos + i + 4;
        pos = start;
        let Some(q) = html[start..]
            .chars()
            .next()
            .filter(|c| matches!(c, '\'' | '"'))
        else {
            continue;
        };
        let Some(n) = html[start + 1..].find(q) else {
            break;
        };
        let end = start + 1 + n;
        pos = end + 1;
        let src = &html[start + 1..end];
        if src.starts_with('/') || src.contains(':') {
            continue;
        }
        let Some(parent) = Path::new(path).parent() else {
            break;
        };
        let rel = parent.join(src);
        let Ok((child, Destination::Image)) = parse(&rel.to_string_lossy(), &scope.ws) else {
            continue;
        };
        let Ok(canon) = resolve(rpc, scope, &child).await else {
            continue;
        };
        let Ok(url) = image(rpc, scope, &canon).await else {
            continue;
        };
        if html.len() + url.len() > 512 * 1024 {
            break;
        }
        html.replace_range(start + 1..end, &url);
        pos = start + 2 + url.len();
    }
    html
}
impl RuntimeBridge {
    pub(crate) async fn open_link_file(
        &self,
        ws: String,
        root: String,
        raw: String,
        run: Option<crate::rpc::MatterRunItem>,
        current: impl FnOnce() -> bool,
    ) -> Result<Destination, &'static str> {
        let mut scope = Scope {
            ws: ws.clone(),
            task: None,
        };
        if let Some(r) = &run
            && let (Some(path), Some(plan)) = (&r.worktree_path, &r.plan_id)
            && path != &root
        {
            scope.task = Some(json!({"planId":plan,"sessionId":r.session_id}));
        }
        let (relative, kind) = parse(&raw, &scope.ws)?;
        let fallback = run.as_ref().and_then(|r| {
            if relative.contains('/') {
                return None;
            }
            let mut candidates = r.changed_files.iter().filter(|path| {
                Path::new(path).file_name().and_then(|n| n.to_str()) == Some(relative.as_str())
            });
            let only = candidates.next()?;
            (candidates.next().is_none())
                .then(|| parse(only, &scope.ws).ok().map(|v| v.0))
                .flatten()
        });
        let (rpc, worker) = self.read_client.get().ok_or("尚未连接工作区。")?;
        let rpc = rpc.clone();

        let (path, content) = worker
            .spawn(async move {
                let path = match resolve(&rpc, &scope, &relative).await {
                    Err("未找到文件，请检查链接。") if fallback.is_some() => {
                        resolve(&rpc, &scope, fallback.as_deref().ok_or(DENIED)?).await?
                    }
                    other => other?,
                };
                let mut content = if kind == Destination::Image {
                    let data = image(&rpc, &scope, &path).await?;
                    format!(r#"<img style="max-width:100%" src="{data}">"#)
                } else {
                    let res = rpc
                        .call::<peer_contract::registry::FileRead>(
                            &peer_contract::params::FileReadParams::Document(
                                peer_contract::params::DocumentLookup {
                                    sender_id: "nsh-workbench".into(),
                                    document_reference: peer_contract::params::FileReference {
                                        workspace_link: Some(true),
                                        workspace_id: scope.ws.clone(),
                                        kind: "file".into(),
                                        path: path.clone(),
                                    },
                                    preview_token: None,
                                },
                            ),
                        )
                        .await
                        .map_err(|_| "未能读取文件，请检查路径及权限。")?;
                    if res.ok != Some(true) {
                        let v = serde_json::to_value(&res).unwrap_or_default();
                        return Err(reason(&v));
                    }
                    if res.truncated == Some(true) {
                        return Err("文件过大，无法完整预览。");
                    }
                    res.content.ok_or("文件格式不支持。")?
                };
                if kind == Destination::Preview {
                    content = embed(&rpc, &scope, &path, content).await;
                }
                if kind != Destination::Document
                    && crate::ui::canvas::validate_offline_html_budget(&content).is_err()
                {
                    return Err("文件超过离线预览大小限制。");
                }
                Ok((path, content))
            })
            .await
            .map_err(|_| "文件读取中断。")??;
        if !current() {
            return Err("已切换工作区。");
        }
        let snap = self.snapshot();
        if !snap
            .bots
            .iter()
            .any(|bot| bot.workspace_id == ws && (root.is_empty() || bot.path == root))
        {
            return Err(DENIED);
        }
        if snap
            .workbench_workspaces
            .get(&ws)
            .is_some_and(|w| w.edit_draft.as_ref().is_some_and(|d| d.active))
        {
            return Err("请先保存或关闭当前编辑草稿。");
        }
        self.update_snapshot(|s| {
            let w = s.workbench_workspaces.entry(ws).or_default();
            let display_name = path.rsplit('/').next().unwrap_or_default().to_owned();
            if kind == Destination::Document {
                let language = detect_language_from_path(&path).to_owned();
                w.active_document = Some(WorkbenchDocumentState {
                    path,
                    display_name,
                    is_markdown: language == "markdown",
                    language,
                    content,
                    is_external_readonly: true,
                    ..Default::default()
                });
            } else {
                w.controlled_preview = Some(ControlledPreviewState {
                    title: display_name,
                    html_content: content,
                    summary_fallback: "无法加载预览，可用外部编辑器打开。".into(),
                    mounted: true,
                });
                w.preview_path = Some(path);
            }
        });
        Ok(kind)
    }
}
#[test]
fn file_destinations() {
    assert_eq!(
        parse("file:///repo/with%20spaces/foo.rs:42", "/repo")
            .unwrap()
            .0,
        "/repo/with spaces/foo.rs"
    );
    assert_eq!(
        parse("/repo/with%20spaces/foo.rs#L639", "/repo").unwrap().0,
        "/repo/with spaces/foo.rs"
    );
    for (s, k) in [
        ("leg-check/comparison.html", Destination::Preview),
        ("./report.md", Destination::Document),
        ("src/main.rs#L10-L20", Destination::Document),
        (
            "/repo/crates/worktree_fences.rs#L639",
            Destination::Document,
        ),
        ("./src/foo.rs:42", Destination::Document),
        (
            "file:///repo/with%20spaces/main.rs#L10-L20",
            Destination::Document,
        ),
        ("file:///repo/a.svg", Destination::Preview),
    ] {
        assert_eq!(parse(s, "/repo").unwrap().1, k);
    }
    for s in [
        "../../secret",
        "file:///repo/%2e%2e/etc/passwd",
        "../secret",
        "javascript:alert(1)",
        "data:abc",
        "%2E%2e/foo",
        "//server/a",
    ] {
        assert_eq!(parse(s, "/repo"), Err(DENIED));
    }
}

#[test]
fn workspace_aliases_and_sensitive_denials_are_decided_by_core() {
    for raw in [
        "file:///private/tmp/Repo/a%20b.html#L72",
        "/private/tmp/Repo/a%20b.html/",
    ] {
        assert_eq!(
            parse(raw, "/tmp/repo").unwrap(),
            ("/private/tmp/Repo/a b.html".into(), Destination::Preview)
        );
    }
    assert_eq!(
        parse("leg-check/comparison.html", "/tmp/project")
            .unwrap()
            .0,
        "leg-check/comparison.html"
    );
    assert_eq!(parse("../../etc/passwd", "/tmp/repo"), Err(DENIED));
    assert_eq!(parse("report", ""), Err(UNBOUND));
    for (status, msg) in [
        ("sensitive_path", PRIVATE),
        ("scope_denied", DENIED),
        ("workspace_unavailable", UNBOUND),
    ] {
        assert_eq!(reason(&json!({"status":status})), msg);
    }
}

#[cfg(all(test, unix))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r30_project_bot_main_chat_opens_real_core_documents_without_cached_roster_path() {
    use peer_core_rpc::{CoreServerConfig, LocalCoreClientConfig, TransportMode, serve_io};
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap().join(".peer-agent");
    let root = home.parent().unwrap().join("Project Bot");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let (client, server) = tokio::io::duplex(65536);
    let (sr, sw) = tokio::io::split(server);
    let task = tokio::spawn(serve_io(
        sr,
        sw,
        CoreServerConfig::new("0.2.0-test", home.clone()),
        Default::default(),
    ));
    let (cr, cw) = tokio::io::split(client);
    let rpc = PeerRpcClient::connect_io(
        cr,
        cw,
        LocalCoreClientConfig::new(&home)
            .with_transport(TransportMode::Stdio)
            .with_heartbeat_interval(None),
    )
    .await
    .unwrap();
    let created = rpc
        .call::<peer_contract::registry::ProjectBotCreate>(&peer_contract::wire::CreateBot {
            kind: "folder".into(),
            display_name: "Link".into(),
            folder_path: Some(root.to_string_lossy().into_owned()),
            start_familiarize: None,
        })
        .await
        .unwrap();
    let ws = if !created.workspace_id.is_empty() {
        created.workspace_id
    } else {
        created
            .profile
            .and_then(|p| p.workspace_id)
            .unwrap_or_default()
    };
    let bridge = RuntimeBridge::new_isolated();
    bridge.attach_reader(&rpc);
    bridge.update_snapshot(|s| {
        s.bots.push(crate::rpc::BotListItem {
            workspace_id: ws.clone(),
            ..Default::default()
        });
        s.conversations.insert(ws.clone(), Default::default());
    });
    let open = |raw: String| bridge.open_link_file(ws.clone(), String::new(), raw, None, || true);
    let file = root.join("state_wave4.rs");
    std::fs::write(&file, "fn main() {}").unwrap();
    assert_eq!(
        open(format!(
            "{}#L2",
            reqwest::Url::from_file_path(&file).unwrap()
        ))
        .await,
        Ok(Destination::Document)
    );
    assert!(
        bridge.snapshot().workbench_workspaces[&ws]
            .active_document
            .as_ref()
            .unwrap()
            .is_external_readonly
    );
    for dir in [
        root.clone(),
        home.join("project-runtime").join(&ws).join("artifacts"),
    ] {
        let report = dir.join("leg-check/comparison.html");
        std::fs::create_dir_all(report.parent().unwrap()).unwrap();
        std::fs::write(&report, "<p>preview</p>").unwrap();
        assert_eq!(
            open("leg-check/comparison.html".into()).await,
            Ok(Destination::Preview)
        );
        assert_eq!(
            bridge.snapshot().workbench_workspaces[&ws]
                .preview_path
                .as_deref(),
            report.to_str()
        );
        std::fs::remove_file(report).unwrap();
    }
    for raw in ["~/.ssh/id_rsa", "~/.peer-agent/matters.sqlite", ".env"] {
        assert_eq!(open(raw.into()).await, Err(PRIVATE));
    }
    assert_eq!(open("../../etc/passwd".into()).await, Err(DENIED));
    task.abort();
}
