//! User-facing Matter commands and the terminal's read-only RPC client.

use crate::workspace_rpc::{Flags, Reply, connect, failure, request, workspace};
use peer_protocol::CliExit;
use serde_json::{Value, json};
use std::{
    io::{self, IsTerminal, Write},
    path::Path,
};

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

pub const USAGE: &str = "Usage: peer matter list [--cursor CURSOR] [--limit N]
       peer matter show TARGET [--cursor CURSOR] [--limit N]
       peer matter comment TARGET (--text TEXT | --text-file PATH) [--operation-id ID]
       peer matter send TARGET (--text TEXT | --text-file PATH) [--input-id ID | --operation-id ID] [--expected-version N]
       peer matter answer TARGET --decision-id ID --revision N (--option-id ID | --text TEXT | --text-file PATH) [--input-id ID]
       peer matter open TARGET
       peer matter report TARGET
       peer matter diff TARGET
       peer matter events TARGET
All actions accept --workspace ID|PATH and --json. TARGET is an ID or '#N'. Use - for stdin.
Alias: peer bot matter, peer bots matter";

#[derive(Debug, PartialEq, Eq)]
pub struct MatterCommand {
    action: String,
    target: Option<String>,
    flags: Flags,
}

fn target(input: &str) -> Option<String> {
    let digits = input.strip_prefix('#').unwrap_or(input);
    if digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return digits
            .parse::<i64>()
            .ok()
            .filter(|n| *n > 0)
            .map(|n| format!("#{n}"));
    }
    (!input.is_empty() && !input.starts_with(['-', '#']) && input.len() <= 200)
        .then(|| input.to_owned())
}

impl MatterCommand {
    pub(crate) fn parse(args: &[String]) -> Option<Self> {
        let (action, rest) = args.split_first()?;
        let (target, rest) = if action == "list" {
            (None, rest)
        } else {
            let (id, rest) = rest.split_first()?;
            (Some(target(id)?), rest)
        };
        let allowed = match action.as_str() {
            "list" | "show" => "workspace cursor limit",
            "comment" => "workspace operation-id text text-file",
            "send" => "workspace input-id operation-id expected-version text text-file",
            "answer" => "workspace input-id decision-id revision option-id text text-file",
            "open" | "report" | "diff" | "events" => "workspace",
            _ => return None,
        };
        let flags = Flags::parse(rest, allowed, "json", "")?;
        if matches!(action.as_str(), "send" | "answer" | "comment")
            && ["option-id", "text", "text-file"]
                .iter()
                .filter(|key| flags.get(key).is_some())
                .count()
                != 1
        {
            return None;
        }
        if action == "send"
            && (flags
                .get("expected-version")
                .is_some_and(|v| v.parse::<i64>().map_or(true, |n| n <= 0))
                || flags
                    .get("operation-id")
                    .zip(flags.get("input-id"))
                    .is_some_and(|(a, b)| a != b))
        {
            return None;
        }
        if action == "answer"
            && (flags.get("decision-id")?.is_empty()
                || flags.get("revision")?.parse::<u64>().ok()? == 0)
        {
            return None;
        }
        Some(Self {
            action: action.clone(),
            target,
            flags,
        })
    }

    async fn execute(&self, home: &Path, work: &str, input: &str) -> Reply<Value> {
        let mut client = connect(home).await?;
        let mut payload = json!({"workspaceId":work,"version":1});
        let action = self.action.as_str();
        if let Some(target) = &self.target {
            let id = if target.starts_with('#') && !matches!(action, "show" | "open") {
                let value = request(&mut client,"project.matter.get",json!({"workspaceId":work,"matterId":target,"page":{"activityLimit":1,"runLimit":1}})).await?;
                value["matter"]["matterId"]
                    .as_str()
                    .ok_or_else(|| failure("INVALID_REPLY", "Missing Matter ID."))?
                    .to_owned()
            } else {
                target.clone()
            };
            payload["matterId"] = id.into();
        }
        let mut finished = Vec::new();
        let method = match action {
            "list" | "show" | "open" => {
                let mut page = json!({});
                if let Some(limit) = self.flags.get("limit") {
                    let n = limit
                        .parse::<u64>()
                        .ok()
                        .filter(|n| (1..=100).contains(n))
                        .ok_or_else(|| failure("INVALID_INPUT", "--limit must be 1 to 100."))?;
                    if action == "list" {
                        page["limit"] = n.into();
                        page["deliveredLimit"] = n.into();
                    } else {
                        page["activityLimit"] = n.into();
                    }
                }
                if let Some(cursor) = self.flags.get("cursor") {
                    if action == "list" {
                        let cursors: std::collections::BTreeMap<String, String> =
                            serde_json::from_str(cursor).map_err(|_| {
                                failure("INVALID_CURSOR", "Use nextCursor from list.")
                            })?;
                        if cursors.is_empty()
                            || cursors.keys().any(|k| !GROUPS.iter().any(|(g, _)| g == k))
                        {
                            return Err(failure("INVALID_CURSOR", "Use nextCursor from list."));
                        }
                        for (group, _) in GROUPS {
                            if let Some(c) = cursors.get(group) {
                                page[format!("{group}Cursor")] = c.clone().into();
                            } else {
                                finished.push(group);
                            }
                        }
                    } else {
                        page["activityCursor"] = cursor.into();
                    }
                }
                payload["page"] = page;
                if action == "list" {
                    "project.matter.list"
                } else {
                    "project.matter.get"
                }
            }
            "comment" => {
                payload["operationId"] = input.into();
                payload["body"] = self.flags.body("text")?.into();
                "project.matter.comment"
            }
            "send" => {
                payload["operationId"] = input.into();
                if let Some(v) = self.flags.get("expected-version") {
                    payload["expectedVersion"] = v
                        .parse::<i64>()
                        .map_err(|_| failure("INVALID_INPUT", USAGE))?
                        .into();
                }
                payload["inputId"] = input.into();
                payload["text"] = self.flags.body("text")?.into();
                payload["surface"] = "tui".into();
                "project.bot.submitInput"
            }
            "report" | "diff" => {
                payload["relativePath"] = match action {
                    "report" => "report.md",
                    _ => "diff.json",
                }
                .into();
                "project.matter.read_artifact"
            }
            "events" => "project.matter.events",
            "answer" => {
                let mut answer = json!({"requestId":self.flags.get("decision-id"),"decisionRevision":self.flags.get("revision").and_then(|n|n.parse::<u64>().ok())});
                if let Some(id) = self.flags.get("option-id") {
                    answer["optionId"] = id.into();
                } else {
                    answer["text"] = self.flags.body("text")?.into();
                }
                payload["answer"] = answer;
                payload["inputId"] = input.into();
                "project.matter.answer_decision"
            }
            _ => unreachable!(),
        };
        let mut result = match request(&mut client, method, payload.clone()).await {
            Ok(reply) => reply,
            Err(mut error) => {
                if action == "answer"
                    && matches!(
                        error["code"].as_str(),
                        Some("DECISION_CLOSED" | "OPERATION_CONFLICT" | "REVISION_CONFLICT")
                    )
                    && let Ok(detail) = request(
                        &mut client,
                        "project.matter.get",
                        json!({"workspaceId":work,"matterId":payload["matterId"]}),
                    )
                    .await
                {
                    error["currentDecision"] = detail["matter"]["needsYouDecision"].clone();
                }
                return Err(error);
            }
        };
        if action == "list" {
            for key in finished {
                result[key] = json!([]);
                result[format!("{key}Cursor")] = Value::Null;
            }
            let mut cursors = json!({});
            for (key, _) in GROUPS {
                if let Some(c) = result[format!("{key}Cursor")].as_str() {
                    cursors[key] = c.into();
                }
            }
            result["nextCursor"] = if cursors == json!({}) {
                Value::Null
            } else {
                cursors.to_string().into()
            };
        }
        Ok(result)
    }
}

pub async fn read(home: &Path, workspace: &str, id: Option<&str>) -> Value {
    MatterCommand {
        action: if id.is_some() { "show" } else { "list" }.into(),
        target: id.map(str::to_owned),
        flags: Flags::default(),
    }
    .execute(home, workspace, "")
    .await
    .unwrap_or_else(|e| e)
}

pub fn invalid_json(mut out: impl Write) -> io::Result<CliExit> {
    crate::finish_stdout(writeln!(out, "{}", failure("INVALID_INPUT", USAGE)))?;
    Ok(CliExit::Usage)
}

pub fn run(command: MatterCommand, mut out: impl Write) -> io::Result<CliExit> {
    let input = command
        .flags
        .get("input-id")
        .or(command.flags.get("operation-id"))
        .map(str::to_owned)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let mut reply = crate::cancellation::run(|_| async {
        let home = peer_protocol::data_home()
            .ok_or_else(|| failure("DATA_HOME_UNAVAILABLE", "Missing data home."))?;
        crate::doctor::require_current(&home)?;
        let ws = workspace(&home, command.flags.get("workspace"))?;
        if command.action == "open" && !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
            let quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
            return Err(failure(
                "TTY_REQUIRED",
                &format!(
                    "peer matter show {} --workspace {}",
                    quote(command.target.as_deref().unwrap_or_default()),
                    quote(&ws)
                ),
            ));
        }
        let mut value = command.execute(&home, &ws, &input).await?;
        if command.action == "open" {
            value["workspaceId"] = ws.into();
        }
        Ok(value)
    })?
    .unwrap_or_else(|e| e);
    if command.action == "open" && reply["ok"] == true {
        return crate::terminal::open_matter(
            reply["matter"]["workspaceId"]
                .as_str()
                .or(reply["workspaceId"].as_str())
                .ok_or_else(|| io::Error::other("Missing workspace identity"))?,
            reply["matter"]["matterId"]
                .as_str()
                .ok_or_else(|| io::Error::other("Missing Matter identity"))?,
        );
    }
    if matches!(command.action.as_str(), "answer" | "send") {
        if command.action == "send" {
            reply["operationId"] = input.clone().into();
        }
        reply["inputId"] = input.into();
    } else if command.action == "comment" {
        reply["operationId"] = input.into();
    }
    let json = command.flags.get("json").is_some();
    let lines = if !json && reply["ok"] == true && command.action == "show" {
        Some(detail_lines(&reply))
    } else if !json && command.action == "list" && reply["ok"] == true {
        Some(list_lines(&reply, None))
    } else {
        None
    };
    let output = lines
        .map(|l| l.join("\n"))
        .unwrap_or_else(|| crate::text::escape_json_controls(&reply.to_string()));
    crate::finish_stdout(writeln!(out, "{output}"))?;
    Ok(if reply["ok"] == true {
        CliExit::Ok
    } else {
        CliExit::Runtime
    })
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
            let state = item["lifecycleState"]
                .as_str()
                .unwrap_or_else(|| item["status"].as_str().unwrap_or("—"));
            lines.push(format!(
                "{prefix}#{} [{}] {}{waiting}",
                item["number"],
                state,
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
    let state = item["lifecycleState"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| text(&item["status"]));
    let mut lines = vec![
        format!(
            "#{} [{}{}] {}",
            item["number"],
            state,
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
        let command = MatterCommand::parse(&args).unwrap();
        assert_eq!(command.flags.get("operation-id"), Some("retry"));
        assert_eq!(command.flags.get("json"), Some("true"));
        assert!(
            MatterCommand::parse(&["list".into(), "--text".into(), "comment".into()]).is_none()
        );
    }
}
