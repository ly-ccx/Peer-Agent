//! Human actions in the persistent workspace, dispatched to the device daemon.
mod browser;
mod group;
mod page;
mod routine;
mod vault;

use crate::{
    Command,
    workspace_rpc::{Flags, Reply, connect, failure, request, workspace},
};
use peer_core_rpc::DaemonClient;
use peer_protocol::CliExit;
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    path::Path,
};

/// Positional arguments are removed before parsing the action-specific flags.
struct Action {
    name: &'static str,
    id: bool,
    values: &'static str,
    switches: &'static str,
    repeated: &'static str,
}
const fn action(name: &'static str, id: bool, values: &'static str) -> Action {
    Action {
        name,
        id,
        values,
        switches: "",
        repeated: "",
    }
}
const SKILL: Action = action(
    "save-from-prompt",
    false,
    "name description prompt prompt-file destination workspace conversation-id group-chat-id message-id operation-id",
);

#[derive(Debug, PartialEq, Eq)]
pub struct WorkspaceCommand {
    family: String,
    name: String,
    id: Option<String>,
    flags: Flags,
}

pub(crate) fn parse(args: &[String]) -> Command {
    let family = args[0].as_str();
    let (actions, rest): (&[Action], _) = match family {
        "browser" => (browser::ACTIONS, &args[1..]),
        "group" => (group::ACTIONS, &args[1..]),
        "page" => (page::ACTIONS, &args[1..]),
        "routine" => (routine::ACTIONS, &args[1..]),
        "vault" => (vault::ACTIONS, &args[1..]),
        _ => (std::slice::from_ref(&SKILL), &args[1..]),
    };
    let names = actions
        .iter()
        .map(|a| a.name)
        .collect::<Vec<_>>()
        .join(" | ");
    let help = || Command::WorkspaceHelp(format!("Usage: peer {family} <{names}> [--json]"));
    if rest.is_empty() || matches!(rest,[flag] if flag=="--help" || flag=="-h") {
        return help();
    }
    let mut index = 1;
    let mut name = rest[0].clone();
    if family == "vault" && name != "summary" && rest.len() > 1 {
        name = format!("{} {}", name, rest[1]);
        index = 2;
    }
    let invalid = || {
        if rest.iter().any(|s| s == "--json") {
            Command::WorkspaceInvalidJson(format!("Usage: peer {family} <{names}> [--json]"))
        } else {
            Command::Usage(format!("Usage: peer {family} <{names}> [--json]"))
        }
    };
    let Some(spec) = actions.iter().find(|a| a.name == name) else {
        return invalid();
    };
    let switches = format!("json {}", spec.switches);
    if matches!(&rest[index..],[flag] if flag=="--help" || flag=="-h") {
        let options = spec
            .values
            .split_whitespace()
            .map(|key| {
                let value = match key {
                    "format" => "markdown|html",
                    "kind" => "all|matter|doc|canvas",
                    "target-kind" => "bot|group",
                    "output-mode" => "chat|page",
                    "on-busy" => "reject|queue",
                    "scope" => "turn|speaker",
                    "destination" => "workspace|global",
                    "mode" => "offline",
                    "misfire" => "skip|coalesce",
                    "text-file" | "content-file" | "prompt-file" | "rule-file" => "PATH|-",
                    "enabled" | "pinned" => "true|false",
                    _ => "value",
                };
                format!("--{key} <{value}>")
            })
            .chain(switches.split_whitespace().map(|key| format!("--{key}")))
            .collect::<Vec<_>>()
            .join(" ");
        return Command::WorkspaceHelp(format!(
            "Usage: peer {family} {name} {}\nOptions: {options}",
            if spec.id { "<target>" } else { "" }
        ));
    }
    let id = if spec.id {
        let Some(id) = rest.get(index).filter(|id| !id.starts_with('-')) else {
            return invalid();
        };
        index += 1;
        Some(id.clone())
    } else {
        None
    };
    let Some(flags) = Flags::parse(&rest[index..], spec.values, &switches, spec.repeated) else {
        return invalid();
    };
    Command::Workspace(WorkspaceCommand {
        family: family.into(),
        name,
        id,
        flags,
    })
}

impl WorkspaceCommand {
    fn flag(&self, key: &str) -> Option<&str> {
        self.flags.get(key)
    }
    fn need(&self, key: &str) -> Reply<&str> {
        self.flag(key)
            .ok_or_else(|| failure("INVALID_INPUT", &format!("Missing --{key}.")))
    }
    fn operation(&self) -> String {
        self.flag("operation-id")
            .map(str::to_owned)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string())
    }
    fn number(&self, key: &str) -> Reply<u64> {
        self.need(key)?.parse().map_err(|_| {
            failure(
                "INVALID_INPUT",
                &format!("Expected unsigned integer for --{key}."),
            )
        })
    }
    fn boolean(&self, key: &str) -> Reply<bool> {
        self.need(key)?.parse().map_err(|_| {
            failure(
                "INVALID_INPUT",
                &format!("Expected true or false for --{key}."),
            )
        })
    }
    fn page(&self) -> Reply<Value> {
        let mut p = json!({});
        if let Some(c) = self.flag("cursor") {
            p["cursor"] = c.into();
        }
        if self.flag("limit").is_some() {
            let n = self.number("limit")?;
            if n == 0 {
                return Err(failure("INVALID_INPUT", "Limit must be positive."));
            }
            p["limit"] = n.into();
        }
        Ok(p)
    }
    fn copy(&self, p: &mut Value, fields: &[(&str, &str)]) {
        for (flag, key) in fields {
            if let Some(value) = self.flag(flag) {
                p[*key] = value.into();
            }
        }
    }

    async fn execute(&self, home: &Path, client: &mut DaemonClient, input: &str) -> Reply<Value> {
        match self.family.as_str() {
            "browser" => self.browser(home, client).await,
            "group" => self.group(client, input).await,
            "page" => self.pages(client, home).await,
            "vault" => self.vault(client).await,
            "routine" => self.routine(client).await,
            _ => {
                let source = match (self.flag("conversation-id"), self.flag("group-chat-id")) {
                    (Some(c), None) => {
                        json!({"conversationId":c,"messageId":self.need("message-id")?})
                    }
                    (None, Some(g)) => {
                        json!({"groupChatId":g,"messageId":self.need("message-id")?})
                    }
                    _ => return Err(failure("INVALID_INPUT", "Choose one message source.")),
                };
                let dest = match self.need("destination")? {
                    "global" if self.flag("workspace").is_none() => json!({"scope":"global"}),
                    "workspace" => {
                        json!({"scope":"workspace","workspaceId":workspace(home,self.flag("workspace"))?})
                    }
                    _ => {
                        return Err(failure(
                            "INVALID_INPUT",
                            "Expected workspace or global destination.",
                        ));
                    }
                };
                request(client,"classic.skills.saveFromPrompt",json!({"operationId":self.operation(),"destination":dest,"source":source,"name":self.need("name")?,"description":self.need("description")?,"prompt":self.flags.body("prompt")?})).await
            }
        }
    }
}

pub fn run(cmd: WorkspaceCommand, mut out: impl Write) -> io::Result<CliExit> {
    let input = cmd
        .flag("input-id")
        .map(str::to_owned)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let result = crate::cancellation::run(|_| async {
        if cmd.family == "page"
            && cmd.name == "create"
            && !matches!(cmd.flag("format"), Some("markdown" | "html"))
        {
            return Err(failure(
                "UNSUPPORTED_PAGE_FORMAT",
                "Page format must be markdown or html.",
            ));
        }
        if cmd.name == "cutover-legacy"
            && (cmd.flag("mode") != Some("offline") || cmd.flag("confirmed").is_none())
        {
            return Err(failure(
                "CONFIRMATION_REQUIRED",
                "Confirm the old Desktop writer has stopped, then pass --mode offline --confirmed.",
            ));
        }
        let home = peer_protocol::data_home()
            .ok_or_else(|| failure("DATA_HOME_UNAVAILABLE", "Missing data home."))?;
        let mut client = connect(&home).await?;
        cmd.execute(&home, &mut client, &input).await
    })?;
    let ok = result.is_ok();
    let mut value = result.unwrap_or_else(|error| error);
    if cmd.name == "send" {
        value["inputId"] = input.into();
    }
    let encoded = if cmd.flag("json").is_some() {
        value.to_string()
    } else {
        serde_json::to_string_pretty(&value)?
    };
    crate::finish_stdout(writeln!(
        out,
        "{}",
        encoded
            .lines()
            .map(crate::text::escape_json_controls)
            .collect::<Vec<_>>()
            .join("\n")
    ))?;
    Ok(if ok { CliExit::Ok } else { CliExit::Runtime })
}

#[cfg(test)]
#[test]
fn workspace_parser_and_catalog_match_in_both_directions() {
    use std::collections::{BTreeMap, BTreeSet};
    let context = peer_protocol::orchestration::agent_context(crate::VERSION);
    let families = [
        ("browser", browser::ACTIONS),
        ("group", group::ACTIONS),
        ("page", page::ACTIONS),
        ("routine", routine::ACTIONS),
        ("vault", vault::ACTIONS),
        ("skills", std::slice::from_ref(&SKILL)),
    ];
    for (domain, actions) in families {
        let parser = actions
            .iter()
            .map(|a| {
                let flags = a
                    .values
                    .split_whitespace()
                    .chain(a.switches.split_whitespace())
                    .chain(["json"])
                    .map(|f| format!("--{f}"))
                    .collect::<BTreeSet<_>>();
                (a.name.to_owned(), (a.id, flags))
            })
            .collect::<BTreeMap<_, _>>();
        let declared = context["commands"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["path"][0] == domain)
            .map(|c| {
                let action = c["path"].as_array().unwrap()[1..]
                    .iter()
                    .map(|s| s.as_str().unwrap())
                    .collect::<Vec<_>>()
                    .join(" ");
                let flags = c["flags"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|a| a["name"].as_str().unwrap().to_owned())
                    .collect();
                (
                    action,
                    (!c["positionals"].as_array().unwrap().is_empty(), flags),
                )
            })
            .collect::<BTreeMap<_, _>>();
        assert_eq!(parser, declared, "{domain}");
    }
}
