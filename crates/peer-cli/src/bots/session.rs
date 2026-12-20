//! Native Bot session commands consume the same projections as peer-core-rpc.

use peer_core_rpc::DaemonClient;
use peer_project_agent::{LeaseStatus, NativeProjectHost, coordination_log, get_session_projected};
use peer_protocol::{
    CliExit, CoordinationArtifactRef, CoordinationDecisionAction, CoordinationExchangeItem,
    CoordinationLogPage, CoordinationLogQuery, SubmitCoordinationDecision, data_home,
};
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    path::Path,
};

use crate::{Command, VERSION, finish_stdout, text::escape_json_controls};
use peer_tui::{coordination::CoordinationPage, terminal_text};

const SESSION_USAGE: &str = "Usage: peer bots session <show|decide> <id>\n\nUse peer bots session show --help or peer bots session decide --help for details.";
const SHOW_HELP: &str = "Usage: peer bots session show <id> [--workspace <id>] [--json]\n       [--coordination [--before-cursor <cursor>] [--limit <1-50>] [--follow-up-epoch <n>]]\n\n  --workspace <id>       Require that the session belongs to this workspace.\n  --json                 Print the Core session and optional coordinationLog as JSON.\n  --coordination         Read the latest 20 coordination records by default.\n  --before-cursor        Read older records using the previous page's opaque nextCursor.\n  --limit <1-50>         Maximum number of records on this page.\n  --follow-up-epoch <n>  Read only the specified unsigned follow-up epoch.\n\nPaging and epoch flags require --coordination. If a cursor expires, show the latest page again.";
const DECIDE_HELP: &str = "Usage: peer bots session decide <id> [--workspace <id>] [--json]\n       --request-id <id> --revision <n> (--option <id> | --text <answer> | --cancel)\n\nSubmit a decision for the currently open coordination card. Copy the request ID and\nrevision from peer bots session show. Choose an option, provide free text, or cancel\nthe work. Use --json to print the Core receipt or error code.";

#[derive(Debug, PartialEq, Eq)]
pub struct SessionCommand {
    session: String,
    workspace: Option<String>,
    json: bool,
    action: SessionAction,
}

#[derive(Debug, PartialEq, Eq)]
enum SessionAction {
    Show(Option<PageOptions>),
    Decide {
        request: String,
        revision: u64,
        choice: Choice,
    },
}

#[derive(Debug, Default, PartialEq, Eq)]
struct PageOptions {
    cursor: Option<String>,
    limit: Option<u8>,
    epoch: Option<u64>,
}

#[derive(Debug, PartialEq, Eq)]
enum Choice {
    Option(String),
    Text(String),
    Cancel,
}

pub(crate) fn parse(args: &[String]) -> Command {
    let subcommand = args.first().map(String::as_str);
    let help = match subcommand {
        Some("show") => SHOW_HELP,
        Some("decide") => DECIDE_HELP,
        _ => SESSION_USAGE,
    };
    match parse_options(args) {
        Ok(Some(command)) => Command::BotsSession(command),
        Ok(None) => Command::BotsSessionHelp(help),
        Err(error) => Command::Usage(format!("peer bots session: {error}\n{help}")),
    }
}

fn parse_options(args: &[String]) -> Result<Option<SessionCommand>, String> {
    let mut args = args.iter().map(String::as_str);
    let show = match args.next() {
        Some("show") => true,
        Some("decide") => false,
        Some("--help" | "-h") | None => return Ok(None),
        Some(other) => return Err(format!("unknown action {}", terminal_text(other))),
    };
    let mut session = None;
    let mut workspace = None;
    let mut json = false;
    let mut coordination = false;
    let mut page = PageOptions::default();
    let mut request = None;
    let mut revision = None;
    let mut choice = None;
    while let Some(arg) = args.next() {
        let (flag, inline) = arg
            .split_once('=')
            .map_or((arg, None), |(k, v)| (k, Some(v)));
        let mut value = || {
            inline
                .or_else(|| args.next().filter(|v| !v.starts_with("--") && *v != "-h"))
                .filter(|v| !v.trim().is_empty())
                .ok_or_else(|| format!("{flag} requires a value"))
        };
        match flag {
            "--help" | "-h" if inline.is_none() => return Ok(None),
            "--json" if inline.is_none() && !json => json = true,
            "--workspace" if workspace.is_none() => workspace = Some(value()?.to_owned()),
            "--coordination" if show && inline.is_none() && !coordination => coordination = true,
            "--before-cursor" if show && page.cursor.is_none() => {
                page.cursor = Some(value()?.to_owned());
            }
            "--limit" if show && page.limit.is_none() => {
                page.limit = Some(
                    value()?
                        .parse::<u8>()
                        .ok()
                        .filter(|n| (1..=50).contains(n))
                        .ok_or("--limit must be an integer from 1 to 50")?,
                );
            }
            "--follow-up-epoch" if show && page.epoch.is_none() => {
                page.epoch = Some(
                    value()?
                        .parse()
                        .map_err(|_| "--follow-up-epoch must be an unsigned 64-bit integer")?,
                );
            }
            "--request-id" if !show && request.is_none() => request = Some(value()?.to_owned()),
            "--revision" if !show && revision.is_none() => {
                revision = Some(
                    value()?
                        .parse()
                        .map_err(|_| "--revision must be an unsigned 64-bit integer")?,
                );
            }
            "--option" | "--text" | "--cancel" if !show => {
                if choice.is_some() {
                    return Err("choose exactly one of --option, --text, or --cancel".into());
                }
                choice = Some(match flag {
                    "--option" => Choice::Option(value()?.to_owned()),
                    "--text" => Choice::Text(value()?.to_owned()),
                    _ if inline.is_none() => Choice::Cancel,
                    _ => return Err("--cancel takes no value".into()),
                });
            }
            _ if arg.starts_with('-') => {
                return Err(format!("invalid or repeated flag {}", terminal_text(flag)));
            }
            _ if session.is_none() && !arg.trim().is_empty() => session = Some(arg.to_owned()),
            _ => return Err("expected exactly one session ID".into()),
        }
    }
    let session = session.ok_or("a session ID is required")?;
    let action = if show {
        if !coordination && page != PageOptions::default() {
            return Err("paging and epoch flags require --coordination".into());
        }
        SessionAction::Show(coordination.then_some(page))
    } else {
        SessionAction::Decide {
            request: request.ok_or("--request-id is required")?,
            revision: revision.ok_or("--revision is required")?,
            choice: choice.ok_or("choose one of --option, --text, or --cancel")?,
        }
    };
    Ok(Some(SessionCommand {
        session,
        workspace,
        json,
        action,
    }))
}

fn session_in_scope(
    home: &Path,
    session: &str,
    workspace: Option<&str>,
) -> Result<Value, &'static str> {
    let projected = get_session_projected(home, session, None).ok_or("NOT_FOUND")?;
    if workspace.is_some_and(|workspace| projected["workspaceId"] != workspace) {
        return Err("out_of_scope");
    }
    Ok(projected)
}

/// Adapt the Core wire payload to the TUI reducer while retaining each item.
pub fn tui_page(page: CoordinationLogPage) -> CoordinationPage<CoordinationExchangeItem> {
    CoordinationPage {
        items: page
            .items
            .into_iter()
            .map(|item| (item.seq.clone(), item))
            .collect(),
        next_cursor: page.next_cursor,
        high_watermark: page.high_watermark,
    }
}

pub(crate) fn read_log(
    home: &Path,
    workspace: &str,
    session: &str,
    cursor: Option<String>,
    limit: Option<u8>,
    epoch: Option<u64>,
) -> Result<CoordinationLogPage, String> {
    coordination_log(
        home,
        &CoordinationLogQuery {
            workspace_id: workspace.to_owned(),
            session_id: Some(session.to_owned()),
            follow_up_epoch: epoch,
            matter_id: None,
            before_cursor: cursor,
            limit,
        },
    )
    .map_err(|error| error.code.to_owned())
}

pub fn run(command: SessionCommand, out: &mut impl Write) -> io::Result<CliExit> {
    let home = data_home().ok_or_else(|| io::Error::other("data home unavailable"))?;
    let result = match session_in_scope(&home, &command.session, command.workspace.as_deref()) {
        Ok(value) => value,
        Err(code) => return print_error(out, command.json, code),
    };
    let workspace = result["workspaceId"]
        .as_str()
        .ok_or_else(|| io::Error::other("missing session workspace"))?;
    match command.action {
        SessionAction::Show(page) => {
            let log = match &page {
                Some(options) => match coordination_log(
                    &home,
                    &CoordinationLogQuery {
                        workspace_id: workspace.to_owned(),
                        session_id: result["sessionId"].as_str().map(str::to_owned),
                        follow_up_epoch: options.epoch,
                        matter_id: None,
                        before_cursor: options.cursor.clone(),
                        limit: options.limit,
                    },
                ) {
                    Ok(page) => Some(page),
                    Err(error) => return print_error(out, command.json, error.code),
                },
                None => None,
            };
            if command.json {
                let mut response = json!({"ok":true,"session":result});
                if let Some(page) = log {
                    response["coordinationLog"] = json!(page);
                }
                print_json(out, &response)?;
            } else {
                finish_stdout(print_session(out, &result, log.as_ref(), page.as_ref()))?;
            }
            Ok(CliExit::Ok)
        }
        SessionAction::Decide {
            request,
            revision,
            choice,
        } => {
            let card = &result["coordinationDecision"];
            if card["requestId"] != request || card["revision"] != revision {
                return print_error(out, command.json, "coordination_request_stale");
            }
            let (action_kind, chosen_option_id, free_text) = match choice {
                Choice::Option(id) => (CoordinationDecisionAction::Answer, Some(id), None),
                Choice::Text(text) => (CoordinationDecisionAction::Answer, None, Some(text)),
                Choice::Cancel => (CoordinationDecisionAction::Cancel, None, None),
            };
            let input = SubmitCoordinationDecision {
                workspace_id: workspace.to_owned(),
                request_id: request,
                expected_revision: revision,
                action_kind,
                chosen_option_id,
                free_text,
                actor_ref: "user:local".into(),
                input_id: uuid::Uuid::new_v4().to_string(),
            };
            let response = crate::cancellation::run(|_| submit(&home, input))??;
            if response["ok"] != true {
                return print_error(
                    out,
                    command.json,
                    response["code"]
                        .as_str()
                        .unwrap_or("coordination_decision_failed"),
                );
            }
            if command.json {
                print_json(out, &response)?;
            } else {
                finish_stdout(writeln!(
                    out,
                    "Decision recorded ({})",
                    text(&response["receipt"], "receiptId")
                ))?;
            }
            Ok(CliExit::Ok)
        }
    }
}

const DECIDE_METHOD: &str = "project.session.submit_coordination_decision";

async fn submit(home: &Path, input: SubmitCoordinationDecision) -> io::Result<Value> {
    // Once a mutation has been sent, an ambiguous RPC failure must never be
    // replayed through a different host.
    if !super::env_truthy("PEER_STANDALONE")
        && peer_core_rpc::read_daemon_descriptor(home)?.is_some()
    {
        match tokio::time::timeout(
            super::DAEMON_QUERY_TIMEOUT,
            DaemonClient::connect_data_home(home, "peer-cli", VERSION.trim(), vec![]),
        )
        .await
        {
            Ok(Ok(mut client)) => {
                let result = client.request(DECIDE_METHOD, json!(input)).await;
                let _ = client.disconnect().await;
                let response = result?.map_err(|error| io::Error::other(error.message))?;
                // A daemon with its Bot host disabled rejects before acquiring
                // a lease or submitting a receipt.
                if response["code"] != "HOST_OFFLINE" {
                    return Ok(response);
                }
            }
            Ok(Err(error))
                if matches!(
                    error.kind(),
                    io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
                ) => {}
            Ok(Err(error)) => return Err(error),
            Err(error) => return Err(io::Error::new(io::ErrorKind::TimedOut, error)),
        }
    }
    // Compose only the target workspace in standalone mode. The same Core
    // Supervisor persists the receipt for the next owner to reconcile.
    let host = NativeProjectHost::new(home, VERSION.trim(), None).map_err(io::Error::other)?;
    let response = match host.ensure_lease(&input.workspace_id) {
        Ok(LeaseStatus::Acquired { .. }) => {
            match host.supervisor().submit_coordination_decision(input) {
                Ok(receipt) => json!({"ok": true, "receipt": receipt}),
                Err(error) => json!({"ok": false, "code": error.code}),
            }
        }
        Ok(LeaseStatus::HeldByOther(_)) => json!({"ok": false, "code": "LEASE_HELD_BY_OTHER"}),
        Err(error) => json!({"ok": false, "code": error.code}),
    };
    host.close();
    Ok(response)
}

fn print_json(out: &mut impl Write, value: &Value) -> io::Result<()> {
    finish_stdout(writeln!(
        out,
        "{}",
        escape_json_controls(&value.to_string())
    ))
}

fn print_error(out: &mut impl Write, as_json: bool, code: &str) -> io::Result<CliExit> {
    if as_json {
        print_json(out, &json!({"ok":false,"code":code}))?;
    } else {
        writeln!(io::stderr(), "peer bots session: {}", terminal_text(code))?;
        if code == "coordination_cursor_invalid" {
            writeln!(
                io::stderr(),
                "The cursor is invalid or expired. Run peer bots session show <id> --coordination without --before-cursor to reload."
            )?;
        }
    }
    Ok(CliExit::Runtime)
}

fn text(value: &Value, field: &str) -> String {
    terminal_text(value[field].as_str().unwrap_or(""))
}

fn print_session(
    out: &mut impl Write,
    session: &Value,
    log: Option<&CoordinationLogPage>,
    paging: Option<&PageOptions>,
) -> io::Result<()> {
    writeln!(
        out,
        "{} ({})",
        text(session, "title"),
        text(session, "sessionId")
    )?;
    writeln!(out, "Workspace: {}", text(session, "workspaceId"))?;
    writeln!(out, "Status: {}", text(session, "status"))?;
    if let Some(decision) = session.get("coordinationDecision") {
        writeln!(out)?;
        for line in decision_lines(decision, false) {
            writeln!(out, "{line}")?;
        }
        if let (Some(request), Some(revision)) = (
            decision["requestId"].as_str(),
            decision["revision"].as_u64(),
        ) {
            let answer = if decision["options"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|option| option["id"].is_string())
            {
                "--option <id>"
            } else {
                "--text '<answer>'"
            };
            writeln!(
                out,
                "  Use: peer bots session decide {} --request-id {} --revision {revision} {answer}",
                shell_word(session["sessionId"].as_str().unwrap_or("")),
                shell_word(request)
            )?;
        }
    }
    if let Some(page) = log {
        writeln!(out, "\n协同记录 / Coordination Log")?;
        if page.items.is_empty() {
            writeln!(out, "No coordination records.")?;
        }
        for item in &page.items {
            for line in item_lines(item, false) {
                writeln!(out, "{line}")?;
            }
        }
        if let Some(cursor) = &page.next_cursor {
            let page_size = paging
                .and_then(|options| options.limit)
                .map(|n| format!(" --limit {n}"))
                .unwrap_or_default();
            let epoch = paging
                .and_then(|options| options.epoch)
                .map(|n| format!(" --follow-up-epoch {n}"))
                .unwrap_or_default();
            writeln!(
                out,
                "\nOlder records: peer bots session show {} --coordination --before-cursor {}{page_size}{epoch}",
                shell_word(session["sessionId"].as_str().unwrap_or("")),
                shell_word(cursor)
            )?;
        }
    }
    Ok(())
}

fn shell_word(word: &str) -> String {
    format!("'{}'", terminal_text(word).replace('\'', "'\\''"))
}

pub(crate) fn item_lines(item: &CoordinationExchangeItem, zh: bool) -> Vec<String> {
    let field = |name, translated| if zh { translated } else { name };
    let token = |wire: Value| wire.as_str().unwrap_or_default().to_owned();
    let mut lines = vec![format!(
        "#{}  {}  {} · {}",
        item.seq,
        item.occurred_at,
        token(json!(item.actor_role)),
        token(json!(item.kind))
    )];
    lines.push(item.summary.clone());
    if let Some(detail) = &item.detail {
        lines.push(detail.clone());
    }
    for option in &item.options {
        let recommended = if option.recommended == Some(true) {
            field(" (recommended)", "（推荐）")
        } else {
            ""
        };
        lines.push(format!(
            "  {} ({}){recommended} — {}",
            option.label, option.id, option.summary
        ));
    }
    for reference in &item.artifact_refs {
        let address = match reference {
            CoordinationArtifactRef::WorkspacePath { path } => path,
            CoordinationArtifactRef::Evidence { r#ref } => r#ref,
        };
        lines.push(format!("  {}: {address}", field("Artifact", "产物")));
    }
    if let Some(disposition) = &item.disposition {
        lines.push(format!(
            "  {}: {disposition}",
            field("Disposition", "记录状态")
        ));
    }
    lines
        .iter_mut()
        .for_each(|line| *line = terminal_text(line));
    lines
}

pub(crate) fn decision_lines(decision: &Value, zh: bool) -> Vec<String> {
    let field = |name, translated| if zh { translated } else { name };
    let revision = decision["revision"]
        .as_u64()
        .map(|n| n.to_string())
        .unwrap_or_default();
    let mut lines = vec![
        format!(
            "{}: {}",
            field("Coordination decision required", "需要你的协同决定"),
            text(decision, "question")
        ),
        format!(
            "  {}: {} · {} {revision}",
            field("Request", "请求"),
            text(decision, "requestId"),
            field("revision", "修订")
        ),
    ];
    for (key, label) in [
        ("context", field("Context", "上下文")),
        ("parentRationale", field("Parent rationale", "主 Bot 理由")),
    ] {
        if decision[key].is_string() {
            lines.push(format!("  {label}: {}", text(decision, key)));
        }
    }
    for option in decision["options"].as_array().into_iter().flatten() {
        let id = option["id"]
            .as_str()
            .unwrap_or_else(|| option["actionKind"].as_str().unwrap_or_default());
        let suffix = if option["recommended"] == true {
            field(" (recommended)", "（推荐）")
        } else {
            ""
        };
        let summary = option["summary"]
            .as_str()
            .map(|value| format!(" — {}", terminal_text(value)))
            .unwrap_or_default();
        lines.push(format!(
            "  {} ({}){suffix}{summary}",
            text(option, "label"),
            terminal_text(id)
        ));
    }
    lines
}
