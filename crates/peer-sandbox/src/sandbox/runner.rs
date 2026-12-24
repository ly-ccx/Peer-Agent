use super::{RunExit, SandboxRunReceipt};
use std::{io, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
    time::{Instant, timeout},
};
use tokio_util::sync::CancellationToken;

const OUTPUT_LIMIT: usize = 64 * 1024;
const STOP_BUDGET: Duration = Duration::from_millis(200);

pub(super) struct SandboxRunner;

impl SandboxRunner {
    /// `sealed_process` represents an adapter that prevents dispatch of
    /// additional processes. Reaping one PID alone cannot attest a tree.
    pub(super) async fn run(
        mut command: Command,
        budget: Duration,
        cancel: &CancellationToken,
        sealed_process: bool,
    ) -> io::Result<SandboxRunReceipt> {
        let started = Instant::now();
        if cancel.is_cancelled() {
            return Ok(SandboxRunReceipt {
                pid: None,
                exit: RunExit::Cancelled,
                stopped_confirmed: true,
                elapsed: started.elapsed(),
                stop_elapsed: Some(Duration::ZERO),
                stdout: Vec::new(),
                stderr: Vec::new(),
                output_truncated: false,
            });
        }
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let pid = child.id();
        let mut stdout = tokio::spawn(capture(child.stdout.take().expect("piped stdout")));
        let mut stderr = tokio::spawn(capture(child.stderr.take().expect("piped stderr")));
        let stopped;
        let stop_started;
        let exit = tokio::select! {
            biased;
            waited = child.wait() => {
                let status = waited?;
                stopped = true;
                stop_started = None;
                RunExit::Exited { success: status.success(), code: status.code() }
            }
            () = cancel.cancelled() => {
                stop_started = Some(Instant::now());
                let _ = child.start_kill();
                stopped = matches!(timeout(STOP_BUDGET, child.wait()).await, Ok(Ok(_)));
                RunExit::Cancelled
            }
            () = tokio::time::sleep_until(started + budget) => {
                stop_started = Some(Instant::now());
                let _ = child.start_kill();
                stopped = matches!(timeout(STOP_BUDGET, child.wait()).await, Ok(Ok(_)));
                RunExit::TimedOut
            }
        };
        let outputs = timeout(STOP_BUDGET, async {
            tokio::join!(&mut stdout, &mut stderr)
        })
        .await;
        let (stdout, stderr, output_truncated, drained) = match outputs {
            Ok((Ok(Ok((out, cut_out))), Ok(Ok((err, cut_err))))) => {
                (out, err, cut_out || cut_err, true)
            }
            _ => {
                stdout.abort();
                stderr.abort();
                (Vec::new(), Vec::new(), true, false)
            }
        };
        Ok(SandboxRunReceipt {
            pid,
            exit,
            elapsed: started.elapsed(),
            stop_elapsed: stop_started.map(|started| started.elapsed()),
            stopped_confirmed: sealed_process && stopped && drained,
            stdout,
            stderr,
            output_truncated,
        })
    }

    /// Run a command whose leader was placed in its own process group
    /// (`process_group(0)`), attesting `stopped_confirmed` only once the
    /// leader is reaped, both pipes reached EOF, and the OS reports `No such
    /// process` for the entire process group (zero `unsafe`).
    #[cfg(target_os = "macos")]
    pub(super) async fn run_process_group(
        mut command: Command,
        budget: Duration,
        cancel: &CancellationToken,
    ) -> io::Result<SandboxRunReceipt> {
        let started = Instant::now();
        if cancel.is_cancelled() {
            return Ok(SandboxRunReceipt {
                pid: None,
                exit: RunExit::Cancelled,
                stopped_confirmed: true,
                elapsed: started.elapsed(),
                stop_elapsed: Some(Duration::ZERO),
                stdout: Vec::new(),
                stderr: Vec::new(),
                output_truncated: false,
            });
        }
        command.process_group(0);
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let pid = child.id();
        let mut stdout = tokio::spawn(capture(child.stdout.take().expect("piped stdout")));
        let mut stderr = tokio::spawn(capture(child.stderr.take().expect("piped stderr")));
        let stopped;
        let stop_started;
        let exit = tokio::select! {
            biased;
            waited = child.wait() => {
                let status = waited?;
                stopped = true;
                stop_started = None;
                RunExit::Exited { success: status.success(), code: status.code() }
            }
            () = cancel.cancelled() => {
                stop_started = Some(Instant::now());
                if let Some(pgid) = pid {
                    kill_process_group(pgid).await;
                }
                let _ = child.start_kill();
                stopped = matches!(timeout(STOP_BUDGET, child.wait()).await, Ok(Ok(_)));
                RunExit::Cancelled
            }
            () = tokio::time::sleep_until(started + budget) => {
                stop_started = Some(Instant::now());
                if let Some(pgid) = pid {
                    kill_process_group(pgid).await;
                }
                let _ = child.start_kill();
                stopped = matches!(timeout(STOP_BUDGET, child.wait()).await, Ok(Ok(_)));
                RunExit::TimedOut
            }
        };
        let outputs = timeout(STOP_BUDGET, async {
            tokio::join!(&mut stdout, &mut stderr)
        })
        .await;
        let (stdout, stderr, output_truncated, drained) = match outputs {
            Ok((Ok(Ok((out, cut_out))), Ok(Ok((err, cut_err))))) => {
                (out, err, cut_out || cut_err, true)
            }
            _ => {
                stdout.abort();
                stderr.abort();
                (Vec::new(), Vec::new(), true, false)
            }
        };
        let group_gone = match pid {
            Some(pgid) if stopped && drained => wait_process_group_absent(pgid, STOP_BUDGET).await,
            _ => false,
        };
        Ok(SandboxRunReceipt {
            pid,
            exit,
            elapsed: started.elapsed(),
            stop_elapsed: stop_started.map(|started| started.elapsed()),
            stopped_confirmed: stopped && drained && group_gone,
            stdout,
            stderr,
            output_truncated,
        })
    }
}

#[cfg(target_os = "macos")]
async fn kill_process_group(pgid: u32) {
    let target = format!("-{pgid}");
    let _ = Command::new("/bin/kill")
        .env_clear()
        .env("LC_ALL", "C")
        .args(["-KILL", "--", &target])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
}

#[cfg(target_os = "macos")]
async fn wait_process_group_absent(pgid: u32, budget: Duration) -> bool {
    let deadline = Instant::now() + budget;
    let target = format!("-{pgid}");
    loop {
        let output = Command::new("/bin/kill")
            .env_clear()
            .env("LC_ALL", "C")
            .args(["-0", "--", &target])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .await;
        match output {
            Ok(out) if !out.status.success() => {
                let err = String::from_utf8_lossy(&out.stderr);
                if err.contains("No such process") {
                    return true;
                }
                return false;
            }
            Ok(_) => {
                if Instant::now() >= deadline {
                    kill_process_group(pgid).await;
                    return false;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(_) => return false,
        }
    }
}

async fn capture(mut stream: impl AsyncRead + Unpin) -> io::Result<(Vec<u8>, bool)> {
    let mut out = Vec::new();
    let mut chunk = [0; 8192];
    let mut truncated = false;
    loop {
        let count = stream.read(&mut chunk).await?;
        if count == 0 {
            return Ok((out, truncated));
        }
        let remaining = OUTPUT_LIMIT - out.len();
        out.extend_from_slice(&chunk[..count.min(remaining)]);
        truncated |= count > remaining;
    }
}
