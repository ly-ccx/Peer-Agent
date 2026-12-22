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
const DENIED: &str = "链接超出当前工作区范围，或指向受保护文件。";
fn parse(raw: &str, root: &str) -> Result<(String, Destination), &'static str> {
    if !Path::new(root).is_absolute() {
        return Err("当前对话未绑定工作区。");
    }
    let s = raw.split('#').next().unwrap_or_default();
    let s = s
        .rsplit_once(':')
        .filter(|(file, line)| {
            file.contains('.') && !line.is_empty() && line.bytes().all(|c| c.is_ascii_digit())
        })
        .map_or(s, |(file, _)| file);
    if s.contains('\\')
        || s.starts_with("//")
        || s.contains('?')
        || s.chars().any(char::is_control)
        || s.split('/').any(|x| x == "..")
    {
        return Err(DENIED);
    }
    let path = if s.starts_with("file:///") {
        reqwest::Url::parse(s)
            .ok()
            .and_then(|u| u.to_file_path().ok())
            .ok_or(DENIED)?
    } else {
        if s.contains(':') {
            return Err(DENIED);
        }
        let mut u = reqwest::Url::parse("file:///").map_err(|_| DENIED)?;
        if s.to_ascii_lowercase().contains("%2e") {
            return Err(DENIED);
        }
        u.set_path(s);
        let file = u.to_file_path().map_err(|_| DENIED)?;
        if s.starts_with('/') {
            file
        } else {
            Path::new(root).join(file.strip_prefix("/").map_err(|_| DENIED)?)
        }
    };
    let relative = path
        .strip_prefix(root)
        .map_err(|_| DENIED)?
        .to_str()
        .ok_or(DENIED)?;
    if relative.is_empty()
        || relative.contains(['\\', ':'])
        || relative.chars().any(char::is_control)
        || relative.split('/').any(|part| {
            let lower = part.to_ascii_lowercase();
            let s = lower.as_str();
            matches!(
                s,
                ".." | ".ssh"
                    | ".aws"
                    | ".git"
                    | ".peer-agent"
                    | ".cursor"
                    | ".claude"
                    | ".codex"
                    | ".netrc"
                    | ".npmrc"
                    | "id_rsa"
                    | "id_ed25519"
                    | "credentials.json"
                    | "auth.json"
                    | ".gnupg"
                    | ".kube"
            ) || s.starts_with(".env")
                || s.ends_with(".pem")
                || s.ends_with(".key")
                || s.ends_with(".p12")
        })
    {
        return Err(DENIED);
    }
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
    Ok((relative.to_owned(), kind))
}
struct Scope {
    ws: String,
    root: String,
    task: Option<serde_json::Value>,
}
impl Scope {
    fn reference(&self, path: &str) -> serde_json::Value {
        json!({"workspaceId":self.ws,"kind":"file","path":path,"task":self.task})
    }
}
async fn resolve(rpc: &PeerRpcClient, scope: &Scope, path: &str) -> Result<String, &'static str> {
    let v = rpc
        .inner()
        .request(
            "file.resolve_document",
            json!({"reference":scope.reference(path)}),
        )
        .await
        .map_err(|_| "无法核对工作区文件。")?;
    if v["ok"] != true {
        return Err(if v["status"] == "not_found" {
            "未找到文件，请检查链接。"
        } else {
            DENIED
        });
    }
    let target = v["target"].as_str().ok_or(DENIED)?;
    let root = &scope.root;
    if v["root"] != *root || !Path::new(target).starts_with(root) {
        return Err(DENIED);
    }
    parse(target, root)?;
    Ok(target.into())
}
async fn image(rpc: &PeerRpcClient, scope: &Scope, path: &str) -> Result<String, &'static str> {
    let v = rpc
        .inner()
        .request(
            "file.read_image_data_url",
            json!({"documentReference":scope.reference(path)}),
        )
        .await
        .map_err(|_| "图片读取失败。")?;
    v["dataUrl"]
        .as_str()
        .filter(|s| s.starts_with("data:image/") && !s.contains(['"', '\'', '<', '>']))
        .map(str::to_owned)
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
        let Ok((child, Destination::Image)) = parse(&rel.to_string_lossy(), &scope.root) else {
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
            root: root.clone(),
            task: None,
        };
        if let Some(r) = &run
            && let (Some(path), Some(plan)) = (&r.worktree_path, &r.plan_id)
            && path != &root
            && parse(&raw, path).is_ok()
        {
            scope.root = path.clone();
            scope.task = Some(json!({"planId":plan,"sessionId":r.session_id}));
        }
        let (relative, kind) = parse(&raw, &scope.root)?;
        let fallback = run.as_ref().and_then(|r| {
            if relative.contains('/') {
                return None;
            }
            let mut candidates = r.changed_files.iter().filter(|path| {
                Path::new(path).file_name().and_then(|n| n.to_str()) == Some(relative.as_str())
            });
            let only = candidates.next()?;
            (candidates.next().is_none())
                .then(|| parse(only, &scope.root).ok().map(|v| v.0))
                .flatten()
        });
        let (rpc, worker) = self.read_client.get().ok_or("尚未连接工作区。")?;
        let rpc = rpc.clone();

        let (path, content) = worker
            .spawn(async move {
                let path=match resolve(&rpc,&scope,&relative).await{
                    Err("未找到文件，请检查链接。") if fallback.is_some()=> resolve(&rpc,&scope,fallback.as_deref().ok_or(DENIED)?).await?,
                    other=>other?
                };
                let mut content = if kind == Destination::Image {
                    let data = image(&rpc, &scope, &path).await?;
                    format!(r#"<img style="max-width:100%" src="{data}">"#)
                } else {
                    let v = rpc
                        .inner().request("file.read",json!({"senderId":"nsh-workbench","documentReference":scope.reference(&path)}))
                        .await
                        .map_err(|_| "未能读取文件，请检查路径及权限。")?;
                    if v["ok"]!=true{return Err(DENIED)}
                    if v["truncated"] == true {
                        return Err("文件过大，无法完整预览。");
                    }
                    v["content"].as_str().ok_or("文件格式不支持。")?.to_owned()
                };
                if kind == Destination::Preview {
                    content = embed(&rpc, &scope, &relative, content).await;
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
            .any(|bot| bot.workspace_id == ws && bot.path == root)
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
        "with spaces/foo.rs"
    );
    assert_eq!(
        parse("/repo/with%20spaces/foo.rs#L639", "/repo").unwrap().0,
        "with spaces/foo.rs"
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
        "/etc/passwd",
        "../../secret",
        "/repo/.ssh/id_rsa",
        "/repo/credentials.json",
        "file:///repo/%2e%2e/etc/passwd",
        "../secret",
        "file:///other/secret",
        "javascript:alert(1)",
        "data:abc",
        "%2E%2e/foo",
        ".env",
        "//server/a",
    ] {
        assert_eq!(parse(s, "/repo"), Err(DENIED));
    }
}
