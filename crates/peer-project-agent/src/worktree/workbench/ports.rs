//! One bounded observation across all authorized trees. A PID must retain
//! its start identity and supervised ancestry on both sides of the probe.
use peer_runtime::harness::WorkerProcesses;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};
type Ports = BTreeMap<u32, BTreeSet<u16>>;
type Probe<T> = Result<T, &'static str>;
#[cfg(any(target_os = "linux", test))]
#[path = "linux.rs"]
mod linux;
#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod platform;
#[cfg(any(windows, test))]
#[path = "windows.rs"]
mod windows;
#[cfg(windows)]
use windows as platform;
const LIMIT: usize = 1024 * 1024;
fn io(e: std::io::Error) -> &'static str {
    if e.kind() == std::io::ErrorKind::PermissionDenied {
        "denied"
    } else {
        "unavailable"
    }
}
fn budget(until: Instant) -> Probe<Duration> {
    until
        .checked_duration_since(Instant::now())
        .ok_or("timeout")
}
#[cfg(any(target_os = "macos", windows, test))]
fn command(mut cmd: std::process::Command, until: Instant) -> Probe<String> {
    use std::{io::Read, process::Stdio};
    let directory_scan = cmd.get_args().any(|arg| arg == "+D");
    budget(until)?;
    let mut child = cmd
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(io)?;
    let pipe = |stream: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            stream
                .take((LIMIT + 1) as u64)
                .read_to_end(&mut out)
                .map_err(io)?;
            if out.len() > LIMIT {
                return Err("unavailable");
            }
            String::from_utf8(out).map_err(|_| "unavailable")
        })
    };
    let out = pipe(Box::new(child.stdout.take().unwrap()));
    let err = pipe(Box::new(child.stderr.take().unwrap()));
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if budget(until).is_ok() => std::thread::sleep(Duration::from_millis(3)),
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(if result.is_err() {
                    "unavailable"
                } else {
                    "timeout"
                });
            }
        }
    };
    while !out.is_finished() || !err.is_finished() {
        budget(until)?;
        std::thread::sleep(Duration::from_millis(1));
    }
    let stderr = err.join().map_err(|_| "unavailable")??.to_ascii_lowercase();
    if stderr.contains("denied") || stderr.contains("not permitted") {
        return Err("denied");
    }
    let stdout = out.join().map_err(|_| "unavailable")??;
    if !status.success()
        && !(cfg!(target_os = "macos")
            && status.code() == Some(1)
            && (stdout.is_empty() || directory_scan)
            && stderr.is_empty())
    {
        return Err("unavailable");
    }
    Ok(stdout)
}
pub(crate) fn snapshot(groups: Vec<Option<WorkerProcesses>>) -> Vec<Value> {
    let until = Instant::now() + Duration::from_millis(1500);
    let count = groups.len();
    let (send, recv) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let before: Vec<_> = groups
            .iter()
            .map(|group| group.as_ref()?.members())
            .collect();
        let pids: BTreeSet<u32> = before
            .iter()
            .flatten()
            .flatten()
            .map(|(pid, _)| *pid)
            .collect();
        let ports = if pids.is_empty() {
            Err("unattributed")
        } else if pids.len() > 256 {
            Err("unavailable")
        } else {
            platform::listen(&pids, until - Duration::from_millis(25))
        };
        let values = groups
            .iter()
            .zip(before)
            .map(|(group, ids)| {
                let Some(ids) = ids.filter(|ids| !ids.is_empty()) else {
                    return diagnostic("unattributed");
                };
                let table = match &ports {
                    Ok(t) => t,
                    Err(e) => return diagnostic(e),
                };
                if group.as_ref().and_then(WorkerProcesses::members).as_ref() != Some(&ids) {
                    return diagnostic("unattributed");
                }
                let found: BTreeSet<_> = ids
                    .iter()
                    .flat_map(|(pid, _)| table.get(pid).into_iter().flatten())
                    .collect();
                json!({"ports":found})
            })
            .collect();
        let _ = send.send(values);
    });
    recv.recv_timeout(until.saturating_duration_since(Instant::now()))
        .unwrap_or_else(|_| vec![diagnostic("timeout"); count])
}
fn diagnostic(reason: &str) -> Value {
    json!({"ports":[],"diagnostic":reason})
}
#[cfg(all(test, unix))]
#[test]
fn adr160_probe_bounds() {
    use std::process::Command;
    assert_eq!(snapshot(vec![None])[0], diagnostic("unattributed"));
    assert_eq!(
        command(
            Command::new("/nonexistent-405"),
            Instant::now() + Duration::from_secs(1)
        ),
        Err("unavailable")
    );
    assert_eq!(io(std::io::ErrorKind::PermissionDenied.into()), "denied");
    let mut sleep = Command::new("/bin/sleep");
    sleep.arg("10");
    let start = Instant::now();
    assert_eq!(
        command(sleep, start + Duration::from_millis(80)),
        Err("timeout")
    );
    assert!(start.elapsed() < Duration::from_millis(1500));
}

/// A detached legacy child may have lost its supervisor group. Limit discovery
/// to processes whose working directory is inside the specific checkout.
pub(crate) fn checkout(path: &std::path::Path, mut pids: BTreeSet<u32>) -> Probe<(bool, Vec<u16>)> {
    let until = Instant::now() + Duration::from_secs(4);
    #[cfg(target_os = "macos")]
    if path.is_dir() {
        let mut cmd = std::process::Command::new("/usr/sbin/lsof");
        cmd.args(["-nP", "-a", "-d", "cwd", "-Fp", "+D"]).arg(path);
        for line in command(cmd, until)?.lines() {
            if let Some(id) = line.strip_prefix('p') {
                pids.insert(id.parse().map_err(|_| "unavailable")?);
            }
        }
    }
    #[cfg(target_os = "linux")]
    for entry in std::fs::read_dir("/proc").map_err(io)? {
        budget(until)?;
        let e = entry.map_err(io)?;
        if let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>()
            && std::fs::read_link(e.path().join("cwd")).is_ok_and(|p| p.starts_with(path))
        {
            pids.insert(pid);
        }
    }
    #[cfg(windows)]
    let _ = path;
    if pids.is_empty() {
        return Ok((false, vec![]));
    }
    // A failed socket scan cannot invalidate an already observed process.
    let Ok(sockets) = platform::listen(&pids, until) else {
        return Ok((true, vec![]));
    };
    let ports = sockets.into_values().flatten().collect::<BTreeSet<_>>();
    Ok((true, ports.into_iter().collect()))
}
