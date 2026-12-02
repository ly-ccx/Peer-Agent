//! User-facing Matter commands and the terminal's read-only RPC client.

use peer_core_rpc::{
    CoreServerConfig, DaemonClient, PROTOCOL_VERSION, RawDaemonConnection, serve_io,
};
use peer_project_agent::ProjectRegistry;
use peer_protocol::CliExit;
use peer_runtime::CancellationToken;
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    path::Path,
    time::Duration,
};

const TIMEOUT: Duration = Duration::from_secs(5);
const GROUPS: [(&str, &str); 4] = [
    ("needsYou", "NEEDS YOU"),
    ("active", "ACTIVE"),
    ("delivered", "DELIVERED"),
    ("cancelled", "CANCELLED"),
];
pub(crate) fn delivery_binding_lines(binding: &Value, zh: bool) -> Vec<String> {
    let Some(requested) = binding["requestedIsolation"].as_str() else {
        return Vec::new();
    };
    let diagnostic = &binding["isolationDiagnostic"];
    let effective = binding["effectiveIsolation"].as_str().unwrap_or(if zh {
        "待核验"
    } else {
        "unverified"
    });
    let mut lines = vec![format!(
        "{} {requested} · {} {effective}",
        if zh {
            "请求隔离"
        } else {
            "Requested isolation"
        },
        if zh {
            "实际隔离"
        } else {
            "Effective isolation"
        }
    )];
    if let Some(repo) = binding["repoRoot"]
        .as_str()
        .or(diagnostic["repoInput"].as_str())
    {
        lines.push(format!(
            "{} {repo}",
            if zh {
                "目标仓库"
            } else {
                "Target repository"
            }
        ));
    }
    if let Some(sha) = binding["baseSha"].as_str() {
        let reference = text(&binding["baseRef"]);
        let sha = sha.chars().take(12).collect::<String>();
        let target = binding["targetBranch"].as_str().unwrap_or(if zh {
            "未绑定命名分支"
        } else {
            "No named branch bound"
        });
        lines.push(format!(
            "{} {reference}@{sha} · {} {target}",
            if zh { "切出基线" } else { "Baseline" },
            if zh { "合回分支" } else { "Target branch" }
        ));
    }
    if let Some(branch) = binding["taskBranch"].as_str() {
        lines.push(format!(
            "{} {branch}",
            if zh { "开发分支" } else { "Task branch" }
        ));
    }
    if binding["mainTreeDirty"] == true
        && (effective == "worktree" || diagnostic["dirtyNotice"] == true)
    {
        lines.push(
            if zh {
                "主目录未提交本地修改未纳入本次隔离树。"
            } else {
                "Uncommitted changes in the main checkout are excluded from this worktree."
            }
            .to_owned(),
        );
    } else if effective == "worktree" && binding["mainTreeDirty"].is_null() {
        lines.push(
            if zh {
                "主目录修改状态待核验。"
            } else {
                "The main checkout’s change status is unverified."
            }
            .to_owned(),
        );
    }
    if let Some(code) = diagnostic["reasonCode"].as_str() {
        let stage = text(&diagnostic["stage"]);
        lines.push(format!(
            "{} {stage} / {code}",
            if zh {
                "隔离诊断"
            } else {
                "Isolation diagnostic"
            }
        ));
        let candidates = diagnostic["candidates"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|candidate| candidate["repoKey"].as_str())
            .collect::<Vec<_>>();
        if !candidates.is_empty() {
            lines.push(format!(
                "{} {}",
                if zh {
                    "可用目标"
                } else {
                    "Available repositories"
                },
                candidates.join(", ")
            ));
        }
        let recovery = match (code, zh) {
            ("needs-target", true) => "请选择目标仓库，再请主 Bot 重试。",
            ("needs-target", false) => "Select a target repository and ask the main Bot to retry.",
            (_, true) => "请主 Bot 在问题解决后重试。",
            (_, false) => "Ask the main Bot to retry after resolving the issue.",
        };
        lines.push(recovery.to_owned());
    }
    if let Some(status) = binding["deliveryHandoff"]["status"].as_str() {
        let reason = text(&binding["deliveryHandoff"]["reason"]);
        lines.push(
            format!(
                "{} {status} {reason}",
                if zh { "合回状态" } else { "Handoff" },
            )
            .trim_end()
            .to_owned(),
        );
    }
    if let Some(status) = binding["worktreeCleanup"]["status"].as_str() {
        lines.push(format!(
            "{} {status}",
            if zh {
                "工作树清理"
            } else {
                "Worktree cleanup"
            },
        ));
    }
    lines
}

pub const USAGE: &str = "Usage: peer bots matter list [--workspace <id>] [--json]\n       peer bots matter show <id|#N> [--workspace <id>] [--json]\n       peer bots matter comment <id|#N> --text <text> [--workspace <id>] [--operation-id <id>] [--json]";

#[derive(Debug, PartialEq, Eq)]
pub struct MatterCommand {
    action: Action,
    workspace: Option<String>,
    json: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    List,
    Show(String),
    Comment {
        target: String,
        text: String,
        operation_id: Option<String>,
    },
}

fn target(input: &str) -> Option<String> {
    let digits = input.strip_prefix('#').unwrap_or(input);
    if digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return digits
            .parse::<i64>()
            .ok()
            .filter(|number| *number > 0)
            .map(|number| format!("#{number}"));
    }
    (!input.is_empty() && !input.starts_with(['-', '#']) && input.len() <= 200)
        .then(|| input.to_owned())
}

impl MatterCommand {
    pub(crate) fn parse(args: &[String]) -> Option<Self> {
        let mut args = args.iter().map(String::as_str);
        let action = args.next()?;
        let target = match action {
            "list" => None,
            "show" | "comment" => Some(target(args.next()?)?),
            _ => return None,
        };
        let (mut workspace, mut text, mut operation_id, mut json) = (None, None, None, false);
        while let Some(flag) = args.next() {
            match flag {
                "--workspace" if workspace.is_none() => workspace = Some(args.next()?.to_owned()),
                "--text" if action == "comment" && text.is_none() => {
                    text = Some(args.next()?.to_owned())
                }
                "--operation-id" if action == "comment" && operation_id.is_none() => {
                    operation_id = Some(args.next()?.to_owned())
                }
                "--json" if !json => json = true,
                _ => return None,
            }
        }
        let action = match target {
            None => Action::List,
            Some(target) if action == "show" => Action::Show(target),
            Some(target) => Action::Comment {
                target,
                text: text?,
                operation_id,
            },
        };
        Some(Self {
            action,
            workspace,
            json,
        })
    }
}

enum Connection {
    Daemon(Box<DaemonClient>),
    Local {
        client: Box<RawDaemonConnection>,
        server: tokio::task::JoinHandle<io::Result<()>>,
    },
}

impl Connection {
    async fn open(home: &Path, write: bool) -> io::Result<Self> {
        match tokio::time::timeout(
            TIMEOUT,
            DaemonClient::connect_data_home(home, "peer-cli", crate::VERSION.trim(), vec![]),
        )
        .await
        {
            Ok(Ok(client)) => return Ok(Self::Daemon(Box::new(client))),
            Ok(Err(error))
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) => {}
            Ok(Err(error)) => return Err(error),
            Err(error) => return Err(io::Error::new(io::ErrorKind::TimedOut, error)),
        }
        let (client, server) = tokio::io::duplex(64 * 1024);
        let (read, write_io) = tokio::io::split(server);
        let server = tokio::spawn(serve_io(
            read,
            write_io,
            CoreServerConfig::new(crate::VERSION.trim(), home.to_path_buf()),
            CancellationToken::new(),
        ));
        let (read, write_io) = tokio::io::split(client);
        let mut session = Self::Local {
            client: Box::new(RawDaemonConnection::from_io(read, write_io)),
            server,
        };
        let initialize = session.request("core.initialize", json!({
            "protocolVersion": PROTOCOL_VERSION, "client": {"name":"peer-cli","version":crate::VERSION.trim()},
        })).await;
        if initialize["rpcCode"].is_number() || initialize["ok"] == false {
            session.close().await;
            return Err(io::Error::other("Core initialization failed"));
        }
        if write
            && session
                .request("project.bot.hostConfigure", json!({"enabled":true}))
                .await["ok"]
                != true
        {
            session.close().await;
            return Err(io::Error::other("Core project host unavailable"));
        }
        Ok(session)
    }

    async fn request(&mut self, method: &str, params: Value) -> Value {
        let response = match self {
            Self::Daemon(client) => client.request_with_timeout(method, params, TIMEOUT).await,
            Self::Local { client, .. } => client.send_raw_request(method, params, TIMEOUT).await,
        };
        match response {
            Ok(Ok(value)) => value,
            Ok(Err(error)) => {
                json!({"ok":false,"version":1,"code":"RPC_ERROR","rpcCode":error.code})
            }
            Err(error) if error.kind() == io::ErrorKind::TimedOut => failure("RPC_TIMEOUT"),
            Err(_) => failure("MATTER_UNAVAILABLE"),
        }
    }

    async fn close(self) {
        match self {
            Self::Daemon(client) => {
                let _ = client.disconnect().await;
            }
            Self::Local { mut client, server } => {
                let _ = client
                    .send_raw_request("core.shutdown", json!({}), TIMEOUT)
                    .await;
                client.finish().await;
                let _ = server.await;
            }
        }
    }
}

fn failure(code: &str) -> Value {
    json!({"ok":false,"version":1,"code":code})
}

fn select_workspace(home: &Path) -> Option<String> {
    let cwd = std::env::current_dir().ok()?;
    ProjectRegistry::new(home)
        .find_by_path(&cwd.to_string_lossy())
        .ok()?
        .map(|entry| entry.workspace_id)
}

async fn execute(home: &Path, work: &str, action: Action) -> Value {
    let Ok(mut client) = Connection::open(home, matches!(action, Action::Comment { .. })).await
    else {
        return failure("MATTER_UNAVAILABLE");
    };
    let (method, params) = match action {
        Action::List => (
            "project.matter.list",
            json!({"version":1,"workspaceId":work}),
        ),
        Action::Show(target) => (
            "project.matter.get",
            json!({"version":1,"workspaceId":work,"matterId":target}),
        ),
        Action::Comment {
            target,
            text,
            operation_id,
        } => {
            let id = if target.starts_with('#') {
                let found = client.request("project.matter.get", json!({
                    "version":1,"workspaceId":work,"matterId":target,"page":{"activityLimit":1,"runLimit":1},
                })).await;
                let Some(id) = found["matter"]["matterId"].as_str() else {
                    client.close().await;
                    return found;
                };
                id.to_owned()
            } else {
                target
            };
            let operation_id = operation_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            (
                "project.matter.comment",
                json!({"version":1,"workspaceId":work,"matterId":id,"operationId":operation_id,"body":text}),
            )
        }
    };
    let result = client.request(method, params).await;
    client.close().await;
    result
}

pub async fn read(home: &Path, workspace: &str, id: Option<&str>) -> Value {
    let Some(id) = id else {
        return execute(home, workspace, Action::List).await;
    };
    let Ok(mut connection) = Connection::open(home, false).await else {
        return failure("MATTER_UNAVAILABLE");
    };
    let mut result = connection
        .request(
            "project.matter.get",
            json!({
                "version":1,"workspaceId":workspace,"matterId":id,"page":{"activityLimit":10},
            }),
        )
        .await;
    if let Some(after_seq) = result["lastActivitySeq"]
        .as_u64()
        .and_then(|seq| seq.checked_sub(10))
        && after_seq > 0
    {
        result = connection
            .request(
                "project.matter.get",
                json!({
                    "version":1,"workspaceId":workspace,"matterId":id,
                    "page":{"afterSeq":after_seq,"activityLimit":10},
                }),
            )
            .await;
    }
    connection.close().await;
    result
}

pub fn invalid_json(mut out: impl Write) -> io::Result<CliExit> {
    crate::finish_stdout(writeln!(out, "{}", failure("INVALID_INPUT")))?;
    Ok(CliExit::Usage)
}

pub fn run(command: MatterCommand, mut out: impl Write) -> io::Result<CliExit> {
    let MatterCommand {
        action,
        workspace,
        json,
    } = command;
    let result =
        match peer_protocol::data_home() {
            Some(home) => match workspace.or_else(|| select_workspace(&home)) {
                Some(workspace) => crate::cancellation::run(|_| async move {
                    execute(&home, &workspace, action).await
                })?,
                None => failure("WORKSPACE_REQUIRED"),
            },
            None => failure("DATA_HOME_UNAVAILABLE"),
        };
    let ok = result["ok"] == true;
    if json {
        let encoded = serde_json::to_string(&result).map_err(io::Error::other)?;
        crate::finish_stdout(writeln!(
            out,
            "{}",
            crate::text::escape_json_controls(&encoded)
        ))?;
    } else if !ok {
        writeln!(io::stderr(), "peer bots matter: {}", text(&result["code"]))?;
    } else {
        let lines = if result["matter"].is_object() {
            detail_lines(&result)
        } else if result["active"].is_array() {
            list_lines(&result, None)
        } else {
            vec![format!(
                "ok · #{} · seq {} · rev {}",
                result["number"], result["seq"], result["revision"]
            )]
        };
        crate::finish_stdout(writeln!(out, "{}", lines.join("\n")))?;
    }
    Ok(if ok { CliExit::Ok } else { CliExit::Runtime })
}

fn text(value: &Value) -> String {
    peer_tui::terminal_text(value.as_str().unwrap_or("—"))
}

pub fn list_items(value: &Value) -> impl Iterator<Item = &Value> {
    GROUPS
        .into_iter()
        .flat_map(move |(key, _)| value[key].as_array().into_iter().flatten())
}

pub fn list_lines(value: &Value, selected: Option<usize>) -> Vec<String> {
    let mut index = 0;
    let mut lines = Vec::new();
    for (key, label) in GROUPS {
        let Some(items) = value[key].as_array() else {
            continue;
        };
        if items.is_empty() {
            continue;
        }
        lines.push(label.to_owned());
        for item in items {
            let prefix = if selected == Some(index) {
                "› "
            } else {
                "  "
            };
            let waiting = item["waitReason"]
                .as_str()
                .or(item["cancelReason"].as_str())
                .map(|reason| format!(" · {}", peer_tui::terminal_text(reason)))
                .unwrap_or_default();
            lines.push(format!(
                "{prefix}#{} [{}] {}{waiting}",
                item["number"],
                text(&item["status"]),
                text(&item["title"])
            ));
            index += 1;
        }
    }
    if lines.is_empty() {
        lines.push(if value["ok"] == true {
            "No Matters".to_owned()
        } else {
            text(&value["code"])
        });
    }
    lines
}

pub fn detail_lines(value: &Value) -> Vec<String> {
    if value["ok"] != true {
        return vec![text(&value["code"])];
    }
    let item = &value["matter"];
    let overlay = if item["needsYou"] == true {
        " · NEEDS YOU"
    } else {
        ""
    };
    let mut lines = vec![
        format!(
            "#{} [{}{}] {}",
            item["number"],
            text(&item["status"]),
            overlay,
            text(&item["title"])
        ),
        text(&item["goal"]),
    ];
    if let Some(reason) = item["waiting"]["reason"]
        .as_str()
        .or(item["cancelReason"].as_str())
    {
        lines.push(peer_tui::terminal_text(reason));
    }
    if item["needsYouDecision"].is_object() {
        lines.push(format!("? {}", text(&item["needsYouDecision"]["question"])));
    }
    lines.push("Done means".to_owned());
    if let Some(items) = item["doneMeans"].as_array() {
        lines.extend(items.iter().map(|item| {
            format!(
                "  [{}] {}",
                item["status"].as_str().unwrap_or("open"),
                text(&item["text"])
            )
        }));
    } else {
        lines.push(format!("  {}", text(&item["doneMeans"])));
    }
    if let Some(runs) = value["runs"].as_array().filter(|runs| !runs.is_empty()) {
        lines.push("Runs".to_owned());
        for run in runs {
            let git = &run["git"];
            lines.push(format!(
                "  {} · epoch {} [{}]",
                text(&run["sessionId"]),
                run["followUpEpoch"],
                text(&run["state"])
            ));
            let binding = delivery_binding_lines(&run["deliveryBinding"], false);
            if !binding.is_empty() {
                lines.extend(binding.into_iter().map(|line| format!("  {line}")));
                continue;
            }
            lines.push(format!(
                "  Git {} · {}@{} → {} ({})",
                text(&git["repo"]),
                text(&git["baseBranch"]),
                text(&git["baseSha"]).chars().take(8).collect::<String>(),
                text(&git["taskBranch"]),
                text(&git["isolation"])
            ));
        }
    }
    if let Some(events) = value["activities"]
        .as_array()
        .filter(|events| !events.is_empty())
    {
        lines.push("Activity".to_owned());
        lines.extend(events.iter().map(|item| {
            format!(
                "  #{} {} · {} {}",
                item["seq"],
                text(&item["actorKind"]),
                text(&item["kind"]),
                text(&item["body"])
            )
        }));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_target_and_action_specific_flags() {
        assert_eq!(target("#0027").as_deref(), Some("#27"));
        assert_eq!(target("27").as_deref(), Some("#27"));
        assert_eq!(target("uuid-here").as_deref(), Some("uuid-here"));
        for invalid in ["#abc", "0", "", "-27", "9223372036854775808"] {
            assert!(target(invalid).is_none());
        }
        let args = [
            "comment",
            "#27",
            "--text",
            "Try again",
            "--operation-id",
            "retry",
            "--json",
        ]
        .map(str::to_owned);
        assert!(matches!(
            MatterCommand::parse(&args),
            Some(MatterCommand {
                action: Action::Comment {
                    operation_id: Some(_),
                    ..
                },
                json: true,
                ..
            })
        ));
        assert!(
            MatterCommand::parse(&["list".into(), "--text".into(), "comment".into()]).is_none()
        );
    }
}
