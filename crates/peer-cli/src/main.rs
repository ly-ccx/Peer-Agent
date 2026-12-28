#![forbid(unsafe_code)]

use peer_cli::{Command, VERSION, command, finish_stdout};
use peer_protocol::CliExit;
use std::{
    io::{self, IsTerminal, Write},
    process::ExitCode,
};
const SHELL_CONTRACT: &str =
    include_str!("../../../packages/protocol/contracts/native-cli/shell-completions.json");

fn write_help_template(out: &mut impl Write, template: &str) -> io::Result<()> {
    write!(
        out,
        "peer {}\n\n{}",
        VERSION.trim(),
        template.replace("\r\n", "\n")
    )
}

fn stamp_help_version(template: &str) -> String {
    if let Some((first, rest)) = template.split_once('\n')
        && first.starts_with("peer ")
    {
        return format!("peer {}\n{rest}", VERSION.trim());
    }
    template.to_owned()
}

fn main() -> ExitCode {
    peer_runtime::harness::freeze_core_executable();
    let argv: Vec<_> = std::env::args().skip(1).collect();
    if let Some(exit) = peer_cli::control::run(&argv) {
        return ExitCode::from(exit as u8);
    }
    let result = run();
    match result {
        Ok(code) => ExitCode::from(code as u8),
        Err(error) => {
            let _ = writeln!(io::stderr(), "peer: {error}");
            ExitCode::from(CliExit::Runtime as u8)
        }
    }
}

fn run() -> io::Result<CliExit> {
    let argv: Vec<_> = std::env::args().skip(1).collect();
    let mut out = io::stdout().lock();
    match command(&argv) {
        Command::Acp => {
            drop(out);
            return peer_cli::acp::run();
        }
        Command::CoreMemoryWriterFloor => {
            finish_stdout(writeln!(
                out,
                "{}",
                peer_project_agent::memory::migration::MEMORY_WRITER_FLOOR
            ))?;
        }
        Command::ClaudePreToolUse => {
            let result = peer_runtime::harness::run_claude_hook(io::stdin().lock());
            finish_stdout(writeln!(out, "{result}"))?;
        }
        #[cfg(feature = "local-acceptance")]
        Command::CoreAcceptance => {
            drop(out);
            return peer_cli::core_rpc::run_daemon(None, false);
        }
        #[cfg(feature = "local-acceptance")]
        Command::CoreStdio | Command::CoreDaemon { .. } => {
            return Err(io::Error::other("isolated launch required"));
        }
        #[cfg(not(feature = "local-acceptance"))]
        Command::CoreStdio => {
            drop(out);
            return peer_cli::core_rpc::run();
        }
        #[cfg(not(feature = "local-acceptance"))]
        Command::CoreDaemon { socket, quiet } => {
            drop(out);
            return peer_cli::core_rpc::run_daemon(socket, quiet);
        }
        Command::CoreStatus { json } => {
            drop(out);
            return peer_cli::core_rpc::run_status(json);
        }
        Command::CoreStop => {
            drop(out);
            return peer_cli::core_rpc::run_stop();
        }
        Command::Daemon(options) => {
            drop(out);
            return peer_cli::daemon_pair::run(options);
        }
        Command::DaemonHelp => finish_stdout(write!(out, "{}", peer_cli::daemon_pair::USAGE))?,
        Command::Version => finish_stdout(writeln!(out, "peer {}", VERSION.trim()))?,
        Command::Help => {
            finish_stdout(write_help_template(&mut out, include_str!("root-help.txt")))?;
        }

        Command::Update { check_only } => {
            drop(out);
            return peer_cli::update::run(check_only);
        }
        Command::UpdateHelp => {
            finish_stdout(writeln!(out, "{}", peer_cli::update::help_text()))?;
        }
        Command::Completions(shell) => {
            let data: serde_json::Value =
                serde_json::from_str(SHELL_CONTRACT).expect("verified shell contract");
            finish_stdout(write!(out, "{}", data["scripts"][&shell].as_str().unwrap()))?;
        }
        Command::CompletionsHelp => {
            finish_stdout(write_help_template(
                &mut out,
                include_str!("completions-help.txt"),
            ))?;
        }
        Command::ShellHelp(topic) => {
            let data: serde_json::Value = serde_json::from_str(include_str!(
                "../../../packages/protocol/contracts/native-cli/session-shell.json"
            ))
            .expect("verified shell contract");
            let help = stamp_help_version(data["help"][topic].as_str().unwrap());
            finish_stdout(writeln!(out, "{help}"))?;
        }
        Command::Export(options) => {
            drop(out);
            return peer_cli::export::run(&options);
        }
        Command::Result { reference, json } => {
            return peer_cli::interactive_result::run(&mut out, &reference, json);
        }
        Command::ResultCleanupReceipt => {
            return peer_cli::interactive_result::cleanup_receipt(&mut out, io::stdin().lock());
        }
        Command::ResultHelp => finish_stdout(peer_cli::interactive_result::help(&mut out))?,
        Command::Usage(message) => {
            writeln!(io::stderr(), "{message}")?;
            return Ok(CliExit::Usage);
        }
        Command::MigrateV10(args) => return peer_cli::doctor::migrate(&args, &mut out),
        Command::Doctor => {
            drop(out);
            return peer_cli::doctor::run();
        }
        Command::BotsSession(command) => {
            return peer_cli::bots::session::run(command, &mut out);
        }
        Command::BotsSessionHelp(help) => finish_stdout(writeln!(out, "{help}"))?,
        Command::Workspace(command) => return peer_cli::workspace::run(command, &mut out),
        Command::WorkspaceInvalidJson(help) => {
            finish_stdout(writeln!(
                out,
                "{}",
                serde_json::json!({"ok":false,"code":"INVALID_INPUT","message":help})
            ))?;
            return Ok(CliExit::Usage);
        }
        Command::WorkspaceHelp(help) => finish_stdout(writeln!(out, "{help}"))?,
        Command::BotsMatter(command) => return peer_cli::bots::matter::run(command, &mut out),
        Command::BotsMatterInvalidJson => return peer_cli::bots::matter::invalid_json(&mut out),
        Command::BotsMatterHelp => {
            finish_stdout(writeln!(out, "{}", peer_cli::bots::matter::USAGE))?
        }
        Command::BotsMemoryPolicy(command) => {
            return peer_cli::bots::memory_policy(command);
        }
        Command::BotsJson { standalone } => {
            drop(out);
            return peer_cli::bots::list_json(standalone);
        }
        Command::SessionsResume(id) => {
            drop(out);
            return peer_cli::sessions::resume(&id);
        }
        Command::SessionsDelete { id, yes } => {
            drop(out);
            return peer_cli::sessions::delete(&id, yes);
        }
        Command::SessionsList => {
            drop(out);
            return peer_cli::sessions::list();
        }
        Command::Unavailable(name) => {
            writeln!(
                io::stderr(),
                "peer: unknown command {name:?}. Run 'peer --help' for usage."
            )?;
            return Ok(CliExit::Runtime);
        }
        Command::Exec { plan, max_turns } => {
            drop(out);
            return peer_cli::native_exec::run(&plan, max_turns, false);
        }
        Command::OrdinaryExec(options) => {
            drop(out);
            return peer_cli::ordinary_exec::run(&options);
        }
        Command::ExecHelp => {
            finish_stdout(writeln!(out, "{}", peer_cli::ordinary_exec::HELP))?;
        }
        Command::Recover(plan) => {
            drop(out);
            return peer_cli::native_exec::run(&plan, 0, true);
        }
        Command::RecoverSession(session) => {
            drop(out);
            return peer_cli::ordinary_recovery::run(&session);
        }
        Command::McpAuth { server, refresh } => {
            drop(out);
            return peer_cli::mcp::run(&server, refresh);
        }
        Command::ModelAuth { action, channel } => {
            drop(out);
            return peer_cli::model_auth::run(&action, &channel);
        }
        Command::Models => {
            drop(out);
            return peer_cli::models::run();
        }
        Command::Interactive(mode) => {
            drop(out);
            if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
                writeln!(
                    io::stderr(),
                    "peer: refusing to start the interactive TUI without a TTY. Use `peer exec`."
                )?;
                return Ok(CliExit::Usage);
            }
            return peer_cli::terminal::run_mode(mode);
        }
    }
    Ok(CliExit::Ok)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_template_preserves_blank_lines_and_final_lf_across_checkouts() {
        let expected = format!("peer {}\n\nUsage:\n\n  peer\n", VERSION.trim());
        for template in ["Usage:\n\n  peer\n", "Usage:\r\n\r\n  peer\r\n"] {
            let mut out = Vec::new();
            write_help_template(&mut out, template).unwrap();
            assert_eq!(out, expected.as_bytes());
        }
    }
}
