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
    LocalHtml(u64),
    Image,
    Document,
    Directory,
}

/// Internal in-app navigation target parsed from Markdown links pointing at
/// Matters, runs, or `<PEER_AGENT_HOME>/.../matters/<id>/...` paths.
#[derive(PartialEq, Eq, Debug, Clone)]
pub(crate) enum InternalLinkTarget {
    MatterById {
        matter_id: String,
        run_id: Option<String>,
    },
    MatterByNumber {
        number: u64,
        run_id: Option<String>,
    },
    RunById {
        run_id: String,
    },
}

fn is_safe_link_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 160
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn looks_sensitive_path(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    lower.contains("..")
        || lower.contains("/.ssh")
        || lower.contains("/etc/")
        || lower.starts_with("/etc")
        || lower.contains(".sqlite")
        || lower.contains("credentials.json")
        || lower.contains("credential-vault")
        || lower.contains("/.env")
        || lower.ends_with(".env")
        || lower.ends_with(".key")
        || lower.ends_with(".pem")
}

fn strip_file_line_and_fragment(raw: &str) -> String {
    let s = raw.trim();
    let without_query = s.split('?').next().unwrap_or(s);
    // Keep leading `#` for `#86` / `#matter-86` links; strip `#L10` anchors elsewhere.
    let without_frag = if without_query.starts_with('#') {
        without_query
    } else {
        without_query.split('#').next().unwrap_or(without_query)
    };
    let without_line = without_frag
        .rsplit_once(':')
        .filter(|(left, line)| {
            left.contains('.') && !line.is_empty() && line.bytes().all(|c| c.is_ascii_digit())
        })
        .map_or(without_frag, |(left, _)| left);
    without_line.trim_end_matches('/').to_owned()
}

fn parse_matter_ref_token(raw: &str) -> Option<InternalLinkTarget> {
    let trimmed = raw.trim().trim_start_matches('/').trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let mut parts = trimmed.split('/').filter(|p| !p.is_empty());
    let first = parts.next()?;
    let mut run_id: Option<String> = None;
    let rest: Vec<&str> = parts.collect();
    if rest.len() >= 2 && rest[0].eq_ignore_ascii_case("runs") && is_safe_link_token(rest[1]) {
        run_id = Some(rest[1].to_owned());
    }
    let num_candidate = first
        .strip_prefix('#')
        .or_else(|| first.strip_prefix("matter-"))
        .unwrap_or(first);
    if !num_candidate.is_empty() && num_candidate.bytes().all(|b| b.is_ascii_digit()) {
        let number = num_candidate.parse::<u64>().ok().filter(|n| *n > 0)?;
        return Some(InternalLinkTarget::MatterByNumber { number, run_id });
    }
    is_safe_link_token(first).then(|| InternalLinkTarget::MatterById {
        matter_id: first.to_owned(),
        run_id,
    })
}

/// Parses internal Matter / Run deep links and `<PEER_AGENT_HOME>/.../matters/<id>/...`
/// paths so clicking them in chat, sub-worker transcripts, or Matter specs routes in-app
/// instead of triggering a false out-of-workspace file denial.
pub(crate) fn parse_internal_link(raw: &str) -> Option<InternalLinkTarget> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 8192
        || trimmed.chars().any(char::is_control)
        || looks_sensitive_path(trimmed)
    {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();

    // 1. Direct `#86` or `#matter-86` anchors
    if let Some(rest) = trimmed.strip_prefix('#') {
        let digits = rest
            .strip_prefix("matter-")
            .or_else(|| rest.strip_prefix("MATTER-"))
            .unwrap_or(rest);
        if !digits.is_empty()
            && digits.bytes().all(|b| b.is_ascii_digit())
            && let Ok(number) = digits.parse::<u64>()
            && number > 0
        {
            return Some(InternalLinkTarget::MatterByNumber {
                number,
                run_id: None,
            });
        }
        return None;
    }

    // 2. Explicit internal schemes: `matter:`, `matter://`, `peer://matter/`, `item:`, `run:`, `run://`, `session:`, `peer://run/`
    for prefix in ["matter://", "matter:", "peer://matter/", "item:"] {
        if lower.starts_with(prefix) {
            let tail = &trimmed[prefix.len()..];
            let clean = strip_file_line_and_fragment(tail);
            return parse_matter_ref_token(&clean);
        }
    }
    for prefix in ["run://", "run:", "session://", "session:", "peer://run/"] {
        if lower.starts_with(prefix) {
            let tail = &trimmed[prefix.len()..];
            let clean = strip_file_line_and_fragment(tail);
            let token = clean
                .trim_start_matches('/')
                .split('/')
                .next()
                .unwrap_or("");
            if is_safe_link_token(token) {
                return Some(InternalLinkTarget::RunById {
                    run_id: token.to_owned(),
                });
            }
            return None;
        }
    }

    // 3. Paths pointing into Peer Agent's managed matters directory (with or without `file://`,
    //    line numbers `#L10` / `:10`, or `~/` home shorthand):
    //    - `~/.peer-agent/.../matters/<matter_id>`
    //    - `/Users/.../.peer-agent/project-runtime/matters/<matter_id>/spec.md`
    //    - `file:///.../project-runtime/<ws>/matters/<matter_id>/runs/<run_id>/report.md#L12`
    let cleaned = strip_file_line_and_fragment(trimmed);
    let path_str = if cleaned
        .get(..8)
        .is_some_and(|p| p.eq_ignore_ascii_case("file:///"))
    {
        reqwest::Url::parse(&cleaned)
            .ok()
            .and_then(|u| u.to_file_path().ok())
            .and_then(|p| p.into_os_string().into_string().ok())?
    } else {
        cleaned
    };
    if looks_sensitive_path(&path_str) {
        return None;
    }
    let norm = path_str.replace('\\', "/");
    let norm_lower = norm.to_ascii_lowercase();
    let is_peer_matter_root = norm_lower.contains("/.peer-agent/")
        || norm_lower.contains("/project-runtime/matters/")
        || (norm_lower.contains("/project-runtime/") && norm_lower.contains("/matters/"));
    if !is_peer_matter_root {
        return None;
    }
    let segments: Vec<&str> = norm.split('/').filter(|s| !s.is_empty()).collect();
    let matters_idx = segments
        .iter()
        .position(|s| s.eq_ignore_ascii_case("matters"))?;
    let matter_seg = *segments.get(matters_idx + 1)?;
    if !is_safe_link_token(matter_seg) {
        return None;
    }
    let run_id = segments
        .get(matters_idx + 2)
        .filter(|s| s.eq_ignore_ascii_case("runs"))
        .and_then(|_| segments.get(matters_idx + 3))
        .copied()
        .filter(|tok| is_safe_link_token(tok))
        .map(str::to_owned);
    Some(InternalLinkTarget::MatterById {
        matter_id: matter_seg.to_owned(),
        run_id,
    })
}
const DENIED: &str = "该文件不在当前助手绑定的工作区目录内，无法直接打开。";
const PRIVATE: &str = "该路径属于受保护的敏感文件（如密钥或系统配置），无法直接预览。";
const UNBOUND: &str = "当前助手尚未绑定项目工作区，无法解析相对路径。";
fn reason(v: &serde_json::Value) -> &'static str {
    match v["status"].as_str() {
        Some("sensitive_path") => PRIVATE,
        Some("workspace_unavailable") => UNBOUND,
        Some("not_found") => "未找到文件，请检查链接。",
        Some("not_dir" | "not_file") => "该位置不是可浏览的项目目录。",
        Some("ambiguous_path") => "多个任务中都有这个文件，请使用完整路径。",
        Some("permission_denied") => "没有权限读取此文件。",
        Some("scope_denied" | "outside_workspace") => DENIED,
        Some("invalid_path") => "链接中的路径无效，请检查后重试。",
        _ => "暂时无法读取这个位置，请稍后重试。",
    }
}
pub(crate) fn local_html(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("html") || e.eq_ignore_ascii_case("htm"))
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
enum Target {
    File(String),
    NotFile,
    Missing,
}

enum Loaded {
    File(String, String, bool),
    Directory(super::workbench::DirectoryListing),
}

async fn resolve(rpc: &PeerRpcClient, scope: &Scope, path: &str) -> Result<Target, &'static str> {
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
        return match res.status.as_deref() {
            Some("not_file") => Ok(Target::NotFile),
            Some("not_found") => Ok(Target::Missing),
            _ => Err(reason(&serde_json::to_value(&res).unwrap_or_default())),
        };
    }
    let target = res.target.ok_or(DENIED)?;
    let root = res
        .root
        .filter(|r| Path::new(r).is_absolute())
        .ok_or(DENIED)?;
    if !Path::new(&target).starts_with(&root) {
        return Err(DENIED);
    }
    Ok(Target::File(target))
}

// The file locator has already checked the link. Only an explicit click may
// proceed to a separate project-directory lookup. Never list HTML resources.
async fn directory(rpc: &PeerRpcClient, scope: &Scope, path: &str) -> Result<Loaded, &'static str> {
    if scope.task.is_some() {
        return Err("请从任务工作区中查看该目录。");
    }
    let root = rpc
        .call::<peer_contract::registry::FileResolveDocument>(
            &peer_contract::responses::DocumentRefLookupParams {
                reference: Some(super::workbench::directory_ref(&scope.ws, ".")),
                document_reference: None,
            },
        )
        .await
        .map_err(|_| UNBOUND)?;
    if !root.ok || root.target != root.root {
        return Err(UNBOUND);
    }
    let root = root
        .root
        .filter(|v| Path::new(v).is_absolute())
        .ok_or(UNBOUND)?;
    let requested = Path::new(&root).join(path);
    if !requested.starts_with(&root) {
        return Err(DENIED);
    }
    let listing =
        super::workbench::read_directory(rpc, &scope.ws, requested.to_str().ok_or(DENIED)?)
            .await
            .map_err(|status| reason(&json!({"status":status})))?;
    if listing.root != root {
        return Err(DENIED);
    }
    Ok(Loaded::Directory(listing))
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
        let Ok(Target::File(canon)) = resolve(rpc, scope, &child).await else {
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
    /// ADR 176 §5: O(1) direct `project.matter.get("#<number>")` resolution
    /// across ALL statuses (active, waiting, delivered, cancelled, 100+ archived)
    /// without scanning `project.matter.list`.
    pub(crate) async fn resolve_matter_id_by_number(
        &self,
        ws: String,
        number: u64,
    ) -> Option<String> {
        let (rpc, worker) = self.read_client.get()?;
        let matter_ref = format!("#{number}");
        let mut ticket = None;
        self.update_snapshot(|s| {
            // Link number resolution does not write matter_detail_errors on failure; keep
            // `user_initiated = false` so a failed lookup never swallows an in-flight UserOpen
            // and never requires rolling back monotonic request sequence numbers (F4).
            ticket = crate::state::reads::begin_matter_detail_read(s, &ws, &matter_ref, false);
        });
        let ticket = ticket?;
        let rpc = rpc.clone();
        let ws_req = ws.clone();
        let detail = worker
            .spawn(async move {
                rpc.matter_get(&crate::rpc::MatterGetRequest {
                    workspace_id: ws_req,
                    matter_id: format!("#{number}"),
                    after_seq: None,
                    activity_limit: 50,
                    run_limit: 100,
                })
                .await
                .ok()
                .flatten()
            })
            .await
            .ok()
            .flatten()?;
        if detail.workspace_id != ws || u64::from(detail.number) != number {
            return None;
        }
        let canonical_id = detail.matter_id.clone();
        let mut accepted = false;
        self.update_snapshot(|s| {
            accepted = crate::state::reads::accept_matter_detail(s, &ticket, detail);
        });
        accepted.then_some(canonical_id)
    }

    pub(crate) async fn open_link_file(
        &self,
        ws: String,
        root: String,
        raw: String,
        run: Option<crate::rpc::MatterRunItem>,
        current: impl FnOnce() -> bool,
    ) -> Result<Destination, &'static str> {
        let owner = super::workbench::DirectoryTarget::capture(&self.snapshot(), &ws)
            .ok_or("已切换工作区。")?;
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

        let loaded = worker
            .spawn(async move {
                let mut request = relative.as_str();
                let mut target = resolve(&rpc, &scope, request).await?;
                if matches!(target, Target::Missing)
                    && let Some(other) = fallback.as_deref()
                {
                    request = other;
                    target = resolve(&rpc, &scope, request).await?;
                }
                let path = match target {
                    Target::File(path) => path,
                    Target::Missing => return Err("未找到文件，请检查链接。"),
                    Target::NotFile => return directory(&rpc, &scope, request).await,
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
                // Never fetch siblings on behalf of a document that can run scripts.
                // Check the clicked name AND the actual target (including symlinks).
                let html =
                    kind == Destination::Preview && local_html(&relative) && local_html(&path);
                if kind == Destination::Preview && !html {
                    content = embed(&rpc, &scope, &path, content).await;
                }
                if kind != Destination::Document
                    && crate::ui::canvas::validate_offline_html_budget(&content).is_err()
                {
                    return Err("文件超过离线预览大小限制。");
                }
                Ok(Loaded::File(path, content, html))
            })
            .await
            .map_err(|_| "文件读取中断。")??;
        if !current() {
            return Err("已切换工作区。");
        }
        let mut applied = Err("已切换工作区。");
        self.update_snapshot(|s| {
            if !owner.current(s)
                || (!root.is_empty()
                    && !s
                        .bots
                        .iter()
                        .any(|b| b.workspace_id == ws && b.path == root))
            {
                return;
            }
            let w = s.workbench_workspaces.entry(ws).or_default();
            if w.edit_draft.as_ref().is_some_and(|d| d.active) {
                applied = Err("请先保存或关闭当前编辑草稿。");
                return;
            }
            let (path, content, html) = match loaded {
                Loaded::Directory(listing) => {
                    listing.show(w);
                    applied = Ok(Destination::Directory);
                    return;
                }
                Loaded::File(path, content, html) => (path, content, html),
            };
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
                // Correlate one successful read with one live click. A snapshot on
                // its own (including a restored or detached window) stays static.
                static NEXT_OPEN: std::sync::atomic::AtomicU64 =
                    std::sync::atomic::AtomicU64::new(1);
                let html_open =
                    html.then(|| NEXT_OPEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
                w.controlled_preview = Some(ControlledPreviewState {
                    html_open,
                    title: display_name,
                    html_content: content,
                    summary_fallback: "无法加载预览，可用外部编辑器打开。".into(),
                    mounted: true,
                });
                w.preview_path = Some(path);
                if let Some(id) = html_open {
                    applied = Ok(Destination::LocalHtml(id));
                    return;
                }
            }
            applied = Ok(kind);
        });
        applied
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
    let folder = root.join("ajian-motion");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("README"), "notes").unwrap();
    let folder_url = reqwest::Url::from_directory_path(&folder)
        .unwrap()
        .to_string();
    assert_eq!(open(folder_url.clone()).await, Ok(Destination::Directory));
    let snap = bridge.snapshot();
    let wb = &snap.workbench_workspaces[&ws];
    assert_eq!(wb.workspace_root, root.to_str().unwrap());
    assert_eq!(wb.linked_directory.as_deref(), Some("ajian-motion"));
    assert!(wb.active_document.is_none() && wb.preview_path.is_none());
    assert!(
        wb.dir_entries
            .iter()
            .any(|entry| entry.rel_path == "ajian-motion/README")
    );
    assert_eq!(
        open("ajian-motion/README".into()).await,
        Ok(Destination::Document)
    );
    let nested = folder.join("空 目录.html");
    std::fs::create_dir(&nested).unwrap();
    let encoded = reqwest::Url::from_directory_path(&nested)
        .unwrap()
        .to_string();
    assert_eq!(
        bridge
            .open_link_file(ws.clone(), String::new(), encoded.clone(), None, || false)
            .await,
        Err("已切换工作区。")
    );
    assert_eq!(
        bridge.snapshot().workbench_workspaces[&ws].linked_directory,
        wb.linked_directory
    );
    assert_eq!(open(encoded).await, Ok(Destination::Directory));
    let newer = bridge.snapshot();
    let linked = &newer.workbench_workspaces[&ws];
    assert!(linked.dir_entries.is_empty());
    assert_eq!(
        linked.linked_directory.as_deref(),
        Some("ajian-motion/空 目录.html")
    );
    assert_eq!(linked.active_document.as_ref().unwrap().content, "notes");
    // A delayed refresh from a previous folder must not redirect the current one.
    let target = super::workbench::DirectoryTarget::capture(&newer, &ws).unwrap();
    let old = super::workbench::DirectoryTarget::capture(&snap, &ws).unwrap();
    super::workbench::load(&rpc, &bridge, &old, ".").await;
    assert_eq!(
        bridge.snapshot().workbench_workspaces[&ws].linked_directory,
        linked.linked_directory
    );
    super::workbench::load(&rpc, &bridge, &target, ".").await;
    let current = bridge.snapshot();
    assert_eq!(current.workbench_workspaces[&ws].linked_directory, None);
    assert!(
        current.workbench_workspaces[&ws]
            .dir_entries
            .iter()
            .any(|e| e.rel_path == "ajian-motion" && e.is_dir)
    );
    let outside = root.with_file_name("Project Bot Two");
    std::fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, root.join("alias")).unwrap();
    assert_eq!(open("alias".into()).await, Err(DENIED));
    assert_eq!(open(outside.to_string_lossy().into()).await, Err(DENIED));
    assert_eq!(
        current.workbench_workspaces,
        bridge.snapshot().workbench_workspaces
    );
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
        let source = r#"<img src="local.png"><button onclick="change()">test</button>"#;
        std::fs::write(&report, source).unwrap();
        let Ok(Destination::LocalHtml(first)) = open("leg-check/comparison.html".into()).await
        else {
            panic!("a complete HTML file should be eligible for this click");
        };
        assert!(
            bridge
                .open_link_file(
                    ws.clone(),
                    String::new(),
                    "leg-check/comparison.html".into(),
                    None,
                    || false
                )
                .await
                .is_err()
        );
        let snap = bridge.snapshot();
        let preview = snap.workbench_workspaces[&ws]
            .controlled_preview
            .as_ref()
            .unwrap();
        assert_eq!(preview.html_open, Some(first));
        assert_eq!(preview.html_content, source);
        let Ok(Destination::LocalHtml(second)) = open("leg-check/comparison.html".into()).await
        else {
            panic!("a new click should re-read the file");
        };
        assert_ne!(first, second);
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

#[test]
fn r45f_internal_link_parses_all_seven_forms_and_rejects_sensitive_paths() {
    let mid = "31a7a66a-b1e3-4a7d-b992-220bb3812f62";
    let rid = "3e19ed47-e000-4ac4-bf71-4a6e73324087";

    // 1. `matter:<uuid>` (exact owner 15:38 DaPi message href)
    assert_eq!(
        parse_internal_link(&format!("matter:{mid}")),
        Some(InternalLinkTarget::MatterById {
            matter_id: mid.into(),
            run_id: None
        })
    );
    // 2. `matter://<seq>` and `peer://matter/<seq>`
    assert_eq!(
        parse_internal_link("matter://86"),
        Some(InternalLinkTarget::MatterByNumber {
            number: 86,
            run_id: None
        })
    );
    assert_eq!(
        parse_internal_link("peer://matter/86"),
        Some(InternalLinkTarget::MatterByNumber {
            number: 86,
            run_id: None
        })
    );
    // 3. `#86`, `#matter-86`, `item:86`
    assert_eq!(
        parse_internal_link("#86"),
        Some(InternalLinkTarget::MatterByNumber {
            number: 86,
            run_id: None
        })
    );
    assert_eq!(
        parse_internal_link("#matter-86"),
        Some(InternalLinkTarget::MatterByNumber {
            number: 86,
            run_id: None
        })
    );
    assert_eq!(
        parse_internal_link("item:86"),
        Some(InternalLinkTarget::MatterByNumber {
            number: 86,
            run_id: None
        })
    );
    // 4. `run:<id>` and `session:<id>`
    assert_eq!(
        parse_internal_link(&format!("run:{rid}")),
        Some(InternalLinkTarget::RunById { run_id: rid.into() })
    );
    assert_eq!(
        parse_internal_link(&format!("session:{rid}")),
        Some(InternalLinkTarget::RunById { run_id: rid.into() })
    );
    // 5. `<PEER_AGENT_HOME>/.../matters/<id>/spec.md#L10`
    assert_eq!(
        parse_internal_link(&format!(
            "/Users/alice/.peer-agent/project-runtime/matters/{mid}/spec.md#L10"
        )),
        Some(InternalLinkTarget::MatterById {
            matter_id: mid.into(),
            run_id: None
        })
    );
    // 6. `file:///.../matters/<id>/runs/<run_id>/report.md:42`
    assert_eq!(
        parse_internal_link(&format!(
            "file:///Users/alice/.peer-agent/project-runtime/ws-1/matters/{mid}/runs/{rid}/report.md:42"
        )),
        Some(InternalLinkTarget::MatterById {
            matter_id: mid.into(),
            run_id: Some(rid.into())
        })
    );
    // 7. `~/.peer-agent/.../matters/<id>/artifacts/out.md`
    assert_eq!(
        parse_internal_link(&format!(
            "~/.peer-agent/project-runtime/matters/{mid}/artifacts/out.md"
        )),
        Some(InternalLinkTarget::MatterById {
            matter_id: mid.into(),
            run_id: None
        })
    );
    // Security guard: sensitive or traversal paths MUST NEVER route as internal links.
    for bad in [
        "/etc/passwd",
        "~/.ssh/id_rsa",
        "/Users/alice/.peer-agent/project-runtime/matters.sqlite",
        "/Users/alice/.peer-agent/project-runtime/matters/../../.ssh/id_rsa",
        "/Users/alice/.peer-agent/project-runtime/matters/abc/.env",
        "src/ui/shell.rs",
    ] {
        assert_eq!(
            parse_internal_link(bad),
            None,
            "path must not match internal matter router: {bad}"
        );
    }
}

#[cfg(test)]
#[tokio::test]
async fn first_read_positive_permission_denied_and_unattached_matter_link_guards() {
    assert_eq!(
        reason(&json!({"status": "permission_denied"})),
        "没有权限读取此文件。"
    );
    assert_eq!(reason(&json!({"status": "sensitive_path"})), PRIVATE);
    assert_eq!(reason(&json!({"status": "workspace_unavailable"})), UNBOUND);

    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.ready = true;
        s.connected = false;
        s.generation = 1;
        s.matter_detail_errors
            .insert("keep-err".into(), "保留原错".into());
    });
    assert!(
        bridge
            .resolve_matter_id_by_number("ws-missing".into(), 1)
            .await
            .is_none()
    );
    assert_eq!(
        bridge
            .snapshot()
            .matter_detail_errors
            .get("keep-err")
            .map(String::as_str),
        Some("保留原错")
    );
}

#[test]
fn r1_workspace_link_matter_ticket_rejects_stale_generation_and_newer_failure() {
    use crate::state::reads::{
        accept_matter_detail, begin_matter_detail_read, fail_matter_detail, matter_detail_key,
    };

    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.ready = true;
        s.connected = true;
        s.generation = 1;
        s.bots.push(crate::rpc::BotListItem {
            workspace_id: "ws-link".into(),
            bot_id: "bot-link".into(),
            ..Default::default()
        });
    });

    // 1. Stale generation `#7` link resolution must not write matter_details after reconnect.
    let mut link_ticket_gen1 = None;
    bridge.update_snapshot(|s| {
        link_ticket_gen1 = begin_matter_detail_read(s, "ws-link", "#7", true);
    });
    let link_ticket_gen1 = link_ticket_gen1.unwrap();
    bridge.update_snapshot(|s| {
        s.generation = 2;
    });
    let detail = crate::rpc::MatterDetailSnapshot {
        workspace_id: "ws-link".into(),
        matter_id: "matter-7".into(),
        number: 7,
        revision: 1,
        title: "链接目标 #7".into(),
        ..Default::default()
    };
    let mut accepted = false;
    bridge.update_snapshot(|s| {
        accepted = accept_matter_detail(s, &link_ticket_gen1, detail.clone());
    });
    assert!(!accepted);
    assert!(!bridge.snapshot().matter_details.contains_key("matter-7"));

    // 2. Same-generation `#7` link resolution arriving after a newer UserOpen failure must not
    // overwrite matter_details or clear the newer failure.
    let mut link_ticket = None;
    let mut newer_user_open = None;
    bridge.update_snapshot(|s| {
        link_ticket = begin_matter_detail_read(s, "ws-link", "#7", true);
    });
    bridge.update_snapshot(|s| {
        newer_user_open = begin_matter_detail_read(s, "ws-link", "matter-7", true);
    });
    let link_ticket = link_ticket.unwrap();
    let newer_user_open = newer_user_open.unwrap();
    bridge.update_snapshot(|s| {
        assert!(fail_matter_detail(s, &newer_user_open, "新打开失败".into()));
    });
    let mut stale_link_accepted = false;
    bridge.update_snapshot(|s| {
        stale_link_accepted = accept_matter_detail(s, &link_ticket, detail);
    });
    assert!(
        !stale_link_accepted,
        "stale workspace_link resolution must not clear newer UserOpen failure"
    );
    assert_eq!(
        bridge
            .snapshot()
            .matter_detail_errors
            .get(&matter_detail_key("ws-link", "matter-7"))
            .map(String::as_str),
        Some("新打开失败")
    );
}

#[cfg(test)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r2_gap_f4_f10_real_reader_number_lookup_reaches_target_and_failure_never_swallows_user_open()
 {
    use crate::state::reads::{begin_matter_detail_read, fail_matter_detail, matter_detail_key};
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap().join(".peer-agent");
    let root = home.parent().unwrap().join("r2-link-project");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let (rpc, stop) = crate::state::test_daemon::start(&home).await;
    let created_bot = rpc
        .inner()
        .request(
            "project.bot.create",
            json!({"path": root, "startFamiliarize": false}),
        )
        .await
        .unwrap();
    let ws = created_bot["workspaceId"]
        .as_str()
        .or_else(|| created_bot["profile"]["workspaceId"].as_str())
        .unwrap()
        .to_owned();
    let configured = rpc.inner().request("project.bot.hostConfigure", json!({"enabled":true})).await.unwrap();
    assert_eq!(configured["ok"], true, "{configured}");
    let created_matter = rpc
        .inner()
        .request(
            "project.matter.create",
            json!({
                "workspaceId": ws,
                "operationId": "r2-link-create-1",
                "brief": {
                    "title": "Real Reader Link Target",
                    "goal": "Verify resolve_matter_id_by_number reaches Core RPC target",
                    "doneMeans": "Canonical ID returned and cached"
                }
            }),
        )
        .await
        .unwrap();
    let canonical_id = created_matter["matterId"].as_str().unwrap_or_else(||panic!("create {created_matter}")).to_owned();

    let bridge = RuntimeBridge::new_isolated();
    bridge.attach_reader(&rpc);
    let boot = rpc.bootstrap().await.unwrap();
    super::apply_bootstrap(&bridge, boot);

    // 1. F10: Real attached reader reaches Core RPC target and caches matter_details via reads fence.
    let resolved = bridge.resolve_matter_id_by_number(ws.clone(), 1).await;
    assert_eq!(
        resolved.as_deref(),
        Some(canonical_id.as_str()),
        "F10: resolve_matter_id_by_number with real attached reader must resolve #1 to canonical ID"
    );
    let snap = bridge.snapshot();
    assert!(
        snap.matter_details.contains_key(&canonical_id),
        "F10: resolved matter detail must be accepted into snapshot.matter_details"
    );
    assert!(
        snap.matter_detail_reads
            .contains_key(&matter_detail_key(&ws, "#1")),
        "F10: resolve_matter_id_by_number must traverse begin_matter_detail_read fence"
    );

    // 2. F4: Failed number lookup must NOT swallow an in-flight UserOpen or decrement sequence numbers.
    let mut in_flight_user_open = None;
    bridge.update_snapshot(|s| {
        in_flight_user_open = begin_matter_detail_read(s, &ws, "#999", true);
    });
    let in_flight_user_open = in_flight_user_open.unwrap();
    let key_999 = matter_detail_key(&ws, "#999");
    let seq_before = bridge.snapshot().matter_detail_reads[&key_999].latest_seq;

    let missed = bridge.resolve_matter_id_by_number(ws.clone(), 999).await;
    assert!(missed.is_none());
    let seq_after = bridge.snapshot().matter_detail_reads[&key_999].latest_seq;
    assert!(
        seq_after >= seq_before,
        "F4: failed number resolution must never roll back monotonic latest_seq ({seq_after} < {seq_before})"
    );

    let mut user_open_recorded = false;
    bridge.update_snapshot(|s| {
        user_open_recorded =
            fail_matter_detail(s, &in_flight_user_open, "in-flight user open error".into());
    });
    assert!(
        user_open_recorded,
        "F4: failed resolve_matter_id_by_number must not advance user_seq and swallow in-flight UserOpen"
    );
    assert_eq!(
        bridge
            .snapshot()
            .matter_detail_errors
            .get(&key_999)
            .map(String::as_str),
        Some("in-flight user open error")
    );

    rpc.shutdown(false).await.unwrap();
    stop.await;
}
