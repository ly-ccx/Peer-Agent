//! Control exits never pass through the legacy CliExit interpretation.
mod input;
mod parse;
pub(crate) mod session;
use crate::{
    VERSION,
    workspace_rpc::{Reply, request, workspace},
};
use peer_core_rpc::DaemonClient;
use peer_protocol::orchestration::*;
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    time::Duration,
};

fn usage(domain: &str) -> String {
    let mut lines = String::from("Usage:\n");
    let mut seen_subcommands = std::collections::BTreeSet::new();
    for d in CONTROL.iter().filter(|d| d.path[0] == domain) {
        if d.path.len() >= 2 {
            seen_subcommands.insert(d.path[1].to_owned());
        }
        let mut args = d
            .positionals
            .iter()
            .map(|p| format!("<{}>", p.name))
            .collect::<Vec<_>>();
        for a in &d.flags {
            let flag = match a.kind {
                "boolean" => a.name.clone(),
                _ if a.name == "--input" => "--input -".into(),
                _ => format!("{} <{}>", a.name, a.kind),
            };
            args.push(if a.required {
                flag
            } else {
                format!("[{flag}]")
            });
        }
        lines += &format!("  peer {} {}\n", d.path.join(" "), args.join(" "));
    }
    if domain == "matter" {
        for raw in crate::bots::matter::USAGE.lines() {
            let trimmed = raw.strip_prefix("Usage: ").unwrap_or(raw).trim_start();
            if let Some(rest) = trimmed.strip_prefix("peer matter ") {
                let sub = rest.split_whitespace().next().unwrap_or("");
                if seen_subcommands.contains(sub) {
                    continue;
                }
                lines += &format!("  peer matter {rest}\n");
            } else if !trimmed.is_empty() {
                lines += &format!("{trimmed}\n");
            }
        }
    }
    lines
}
pub fn run(argv: &[String]) -> Option<ControlExit> {
    // Claude invokes this helper inside the managed environment. It only
    // talks to the private authenticated hook socket and never opens a daemon.
    if matches!(argv, [core, hook] if core == "core" && hook == "--claude-pre-tool-use") {
        return None;
    }
    if session::managed() && !matches!(argv,[v] if matches!(v.as_str(),"version"|"--version"|"-v"))
    {
        let mut op = None;
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| failure("INTERNAL"))
            .and_then(|rt| rt.block_on(input::invoke(argv, &mut op)));
        let (reply, exit) = envelope(result, op.as_deref());
        if exit != ControlExit::Success {
            let _ = writeln!(io::stderr().lock(), "{reply}");
        }
        return Some(if writeln!(io::stdout().lock(), "{reply}").is_ok() {
            exit
        } else {
            ControlExit::Failure
        });
    }
    let args = if argv.first().is_some_and(|s| s == "--json") {
        &argv[1..]
    } else {
        argv
    };
    let alias = matches!(args,[a,m,..] if matches!(a.as_str(),"bot"|"bots")&&m=="matter");
    let args = if alias { &args[1..] } else { args };
    let domain = args.first()?.as_str();
    if !CONTROL.iter().any(|d| d.path[0] == domain) {
        return None;
    }
    if domain == "matter"
        && (matches!(
            args.get(1)?.as_str(),
            "comment" | "send" | "open" | "report" | "diff" | "events"
        ) || alias
            && matches!(
                args[1].as_str(),
                "list" | "show" | "answer" | "--help" | "-h"
            ))
    {
        return None;
    }
    if args.iter().any(|a| matches!(a.as_str(), "-h" | "--help"))
        && !argv.iter().any(|a| a == "--json")
    {
        let _ = writeln!(io::stdout().lock(), "{}", usage(domain));
        return Some(ControlExit::Success);
    }
    let descriptor = CONTROL.iter().find(|d| {
        args.starts_with(&d.path.iter().map(|s| s.to_string()).collect::<Vec<_>>())
            && (d.path != ["matter", "answer"]
                || args.iter().any(|a| a == "--decision-id")
                    == (d.rpc == Some("project.matter.answer_decision")))
    });
    let op = descriptor.filter(|d| d.mutating).map(|d| {
        argv.windows(2)
            .find(|w| {
                w[0] == "--idempotency-key"
                    || (d.rpc == Some("project.matter.answer_decision") && w[0] == "--input-id")
            })
            .filter(|w| valid_operation(&w[1]))
            .map(|w| w[1].clone())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string())
    });
    let result = (|| {
        let d = descriptor.ok_or_else(parse::invalid)?;
        if argv.iter().filter(|s| s.as_str() == "--json").count() > 1 {
            return Err(parse::invalid());
        }
        let (ws, params) = parse::params(d, &args[d.path.len()..], op.as_deref())?;
        if !d.requires_daemon {
            return Ok(agent_context(VERSION));
        }
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| failure("INTERNAL"))?
            .block_on(execute(d, ws, params, op.as_deref()))
    })();
    // Offline migration is a local preflight, outside the daemon control code list.
    let offline = result
        .as_ref()
        .err()
        .filter(|v| v["code"] == "offline_cutover_required")
        .cloned();
    let (mut reply, exit) = envelope(result, op.as_deref());
    if let Some(error) = offline {
        reply["code"] = error["code"].clone();
        reply["details"]["causeCode"] = error["code"].clone();
        reply["message"] = error["message"].clone();
    }
    if writeln!(io::stdout().lock(), "{reply}").is_err() {
        return Some(ControlExit::Failure);
    }
    Some(exit)
}

async fn execute(
    d: &Descriptor,
    ws: Option<String>,
    mut p: Value,
    op: Option<&str>,
) -> Reply<Value> {
    let home = peer_protocol::data_home().ok_or_else(|| failure("DAEMON_REQUIRED"))?;
    if d.path[0] == "matter" {
        crate::doctor::require_current(&home)?;
    }
    let mut client = tokio::time::timeout(
        Duration::from_secs(10),
        DaemonClient::connect_data_home(&home, "peer-control-cli", VERSION.trim(), vec![]),
    )
    .await
    .map_err(|_| failure("RPC_TIMEOUT"))?
    .map_err(|err| {
        failure(match err.kind() {
            io::ErrorKind::NotFound => "DAEMON_REQUIRED",
            io::ErrorKind::PermissionDenied => "PERMISSION_DENIED",
            io::ErrorKind::TimedOut => "RPC_TIMEOUT",
            _ => "DAEMON_UNAVAILABLE",
        })
    })?;
    let method = d.rpc.unwrap();
    if p["scope"] != "all" || ws.is_some() {
        let resolved = workspace(&home, ws.as_deref())?;
        if let Some(id) = ws
            .as_deref()
            .filter(|s| **s == resolved && peer_project_agent::is_valid_workspace_id(s))
            && let Ok(path) = std::path::Path::new(id).canonicalize()
            && let Some(path) = path.to_str()
            && match workspace(&home, Some(path)) {
                Ok(other) => other != resolved,
                Err(err) => err["code"] == "WORKSPACE_AMBIGUOUS",
            }
        {
            return Err(failure("AMBIGUOUS_SELECTOR"));
        }
        p["workspaceId"] = resolved.into();
    }
    if p["matterId"].as_str().is_some_and(|id| id.starts_with('#'))
        && method != "project.matter.get"
        && d.availability == Availability::Available
    {
        let detail=request(&mut client,"project.matter.get",json!({"version":1,"workspaceId":p["workspaceId"],"matterId":p["matterId"],"page":{"activityLimit":1,"runLimit":1}})).await?;
        p["matterId"] = detail["matter"]["matterId"]
            .as_str()
            .ok_or_else(|| failure("INTERNAL"))?
            .into();
    }
    let mut finished = vec![];
    if method == "project.matter.list" {
        let mut page = json!({"limit":p["limit"],"deliveredLimit":p["limit"]});
        if let Some(c) = p["cursor"].as_str() {
            let mut cursors: std::collections::BTreeMap<String, String> =
                serde_json::from_str(c).map_err(|_| parse::invalid())?;
            if cursors.is_empty() {
                return Err(parse::invalid());
            }
            for key in GROUPS {
                if let Some(cursor) = cursors.remove(key) {
                    page[format!("{key}Cursor")] = cursor.into()
                } else {
                    finished.push(key)
                }
            }
            if !cursors.is_empty() {
                return Err(parse::invalid());
            }
        }
        p = json!({"version":1,"workspaceId":p["workspaceId"],"page":page});
    }
    if method == "project.matter.get" {
        p = json!({"version":1,"workspaceId":p["workspaceId"],"matterId":p["matterId"],"page":{"activityLimit":p["limit"],"activityCursor":p["cursor"]}});
    }
    let mut data = request(&mut client, method, p.clone())
        .await
        .map_err(|mut e| {
            if let Some(id) = p["matterId"].as_str() {
                e["handle"] = format!("matter:{id}").into();
            }
            e
        })?;
    if method == "project.matter.list" {
        let mut next = json!({});
        for key in GROUPS {
            let cursor = format!("{key}Cursor");
            if finished.contains(&key) {
                data[key] = json!([]);
                data[&cursor] = Value::Null;
            }
            if data[&cursor].is_string() {
                next[key] = data[&cursor].clone();
            }
        }
        data["nextCursor"] = if next == json!({}) {
            Value::Null
        } else {
            next.to_string().into()
        };
    }
    if method == "project.matter.get" {
        data["nextCursor"] = data["activityPage"]["nextCursor"].clone();
    }
    if let Some(operation) = op {
        data["operationId"] = operation.into();
    }
    Ok(data)
}
const GROUPS: [&str; 4] = ["needsYou", "active", "delivered", "cancelled"];

#[cfg(test)]
mod usage_tests {
    use super::usage;

    #[test]
    fn matter_usage_prints_single_header_without_duplicates() {
        let out = usage("matter");
        assert_eq!(
            out.matches("Usage:").count(),
            1,
            "expected single Usage: header, got:\n{out}"
        );
        for sub in [
            "list", "show", "comment", "send", "answer", "open", "report", "diff", "events",
        ] {
            assert!(
                out.contains(&format!("peer matter {sub} ")),
                "missing subcommand `{sub}` in:\n{out}"
            );
        }
        assert_eq!(
            out.matches("  peer matter list ").count(),
            1,
            "duplicate list entry in:\n{out}"
        );
        assert_eq!(
            out.matches("  peer matter show ").count(),
            1,
            "duplicate show entry in:\n{out}"
        );
    }
}
