//! Read-only installation facts. No Helper execution, Vault or network access.
use peer_protocol::CliExit;
use std::{
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
};
#[cfg(unix)]
fn accessible(path: &Path, access: rustix::fs::Access) -> bool {
    rustix::fs::access(path, access).is_ok()
}
fn executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        path.is_file() && accessible(path, rustix::fs::Access::EXEC_OK)
    }
    #[cfg(windows)]
    {
        path.is_file()
    }
}
fn writable_directory(path: &Path) -> bool {
    let mut parent = path;
    loop {
        match std::fs::metadata(parent) {
            Ok(meta) => {
                if !meta.is_dir() {
                    return false;
                }
                #[cfg(unix)]
                {
                    return accessible(
                        parent,
                        rustix::fs::Access::WRITE_OK | rustix::fs::Access::EXEC_OK,
                    );
                }
                #[cfg(windows)]
                {
                    return tempfile::NamedTempFile::new_in(parent).is_ok();
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let Some(next) = parent.parent() else {
                    return false;
                };
                parent = next;
            }
            Err(_) => return false,
        }
    }
}
fn display(path: &Path) -> String {
    let text = path.to_string_lossy();
    if text
        .chars()
        .any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
    {
        text.chars().flat_map(char::escape_default).collect()
    } else {
        text.into_owned()
    }
}
pub fn run() -> io::Result<CliExit> {
    let peer = std::env::current_exe()?;
    let helper_name = if cfg!(windows) {
        "peer-credential-helper.exe"
    } else {
        "peer-credential-helper"
    };
    let helper = peer.parent().unwrap_or(Path::new(".")).join(helper_name);
    let data = peer_protocol::data_home().map(|p| {
        if p.is_absolute() {
            p
        } else {
            std::env::current_dir()
                .unwrap_or(PathBuf::from("."))
                .join(p)
        }
    });
    let file_detail = |path: &Path| {
        if executable(path) {
            display(path)
        } else {
            format!("missing {}", display(path))
        }
    };
    let checks = [
        ("peer", executable(&peer), file_detail(&peer)),
        (
            "credential helper",
            executable(&helper),
            file_detail(&helper),
        ),
        (
            "data root",
            data.as_ref().is_some_and(|p| writable_directory(p)),
            data.as_ref()
                .map(|p| display(p))
                .unwrap_or_else(|| "not configured (HOME unavailable)".into()),
        ),
        (
            "version",
            !crate::VERSION.trim().is_empty(),
            crate::VERSION.trim().to_owned(),
        ),
    ];
    let mut out = io::stdout().lock();
    for (name, ok, detail) in &checks {
        writeln!(
            out,
            "{name}: {} {detail}",
            if *ok { "ok" } else { "failed" }
        )?;
    }
    writeln!(
        out,
        "terminal: {}",
        if io::stdin().is_terminal() {
            "tty"
        } else {
            "not a tty"
        }
    )?;
    writeln!(
        out,
        "color: {}",
        if std::env::var_os("NO_COLOR").is_none()
            && std::env::var("FORCE_COLOR").ok().as_deref() != Some("0")
        {
            "yes"
        } else {
            "no"
        }
    )?;
    let failed = checks
        .iter()
        .filter(|(_, ok, _)| !*ok)
        .map(|(name, _, _)| *name)
        .collect::<Vec<_>>();
    if !failed.is_empty() {
        writeln!(io::stderr(), "peer doctor: {} failed.", failed.join(", "))?;
        return Ok(CliExit::Runtime);
    }
    Ok(CliExit::Ok)
}

const OFFLINE: &str = "Stop Peer Agent.app, old peer-native daemons and CLI processes. Disable scheduled launches and keep old launchers disabled through peer doctor migrate-v10 --confirm-offline-isolation.";
const LIMIT: &str = "The CLI cannot prove OS isolation of legacy writers outside version.guard.";

pub(crate) fn require_current(home: &std::path::Path) -> crate::workspace_rpc::Reply<()> {
    if peer_store::matter::v10::cutover::OfflineIsolation::requires_cutover(home) {
        return Err(crate::workspace_rpc::failure(
            "offline_cutover_required",
            OFFLINE,
        ));
    }
    Ok(())
}

pub fn migrate(args: &[String], out: &mut impl Write) -> io::Result<CliExit> {
    use serde_json::json;
    let json = args.iter().any(|a| a == "--json");
    let reimport = args.iter().any(|a| a == "--reimport-from-v9-backup");
    let confirmed = args.iter().any(|a| a == "--confirm-offline-isolation");
    let (exit, result) = if !confirmed
        || args.len() != 1 + usize::from(json) + usize::from(reimport)
        || crate::control::session::managed()
    {
        (
            CliExit::Usage,
            json!({"ok":false,"code":"offline_isolation_required","message":OFFLINE}),
        )
    } else {
        match crate::cancellation::run(|_| install(confirmed, reimport))? {
            Ok(report) => (CliExit::Ok, report),
            Err(code) => (
                CliExit::Runtime,
                json!({"ok":false,"code":code,"message":OFFLINE}),
            ),
        }
    };
    if json {
        writeln!(out, "{result}")?;
    } else {
        writeln!(out, "{result:#}")?;
    }
    Ok(exit)
}

async fn install(confirmed: bool, reimport: bool) -> Result<serde_json::Value, &'static str> {
    use peer_core_rpc::{DaemonClient, read_daemon_descriptor};
    use peer_store::matter::v10::cutover::OfflineIsolation;
    let home = peer_protocol::data_home().ok_or("DATA_HOME_UNAVAILABLE")?;
    if let Some(d) = read_daemon_descriptor(&home).map_err(|_| "daemon_descriptor_invalid")?
        && DaemonClient::probe_descriptor(&d).await
    {
        return Err("daemon_active");
    }
    let guard = OfflineIsolation::acquire(&home, confirmed, confirmed, confirmed)
        .map_err(|_| "offline_isolation_blocked")?;
    let inspect = || guard.inspect().map_err(|_| "cutover_validation_failed");
    let (status, report) = if reimport {
        peer_project_agent::vnext::offline::reimport(&guard).map_err(|e| e.code)?;
        ("reimported", inspect()?.ok_or("cutover_validation_failed")?)
    } else {
        match inspect()? {
            Some(report) => ("already_v10", report),
            None => {
                peer_project_agent::vnext::offline::migrate(&guard).map_err(|e| e.code)?;
                ("installed", inspect()?.ok_or("cutover_validation_failed")?)
            }
        }
    };
    Ok(
        serde_json::json!({"ok":true,"status":status,"summary":report,"isolationAttestation":"operator_declared_plus_locks","checks":["daemon_probe_or_absent","daemon_lifetime","version.guard","kernel_integrity"],"limitation":LIMIT}),
    )
}
