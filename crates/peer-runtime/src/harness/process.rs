//! Duplex CLI stream with a separate lifetime channel. On Unix the guardian
//! observes EOF even if Core is killed while the engine is between messages.
use super::cli_resolve::ResolvedLaunch;
use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop};
use std::{io, path::Path, process::Stdio, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::ChildStdout;

pub(super) struct ManagedCli {
    child: Box<dyn ChildWrapper>,
    #[cfg(unix)]
    input: tokio::net::UnixStream,
    #[cfg(windows)]
    input: tokio::process::ChildStdin,
    output: BufReader<ChildStdout>,
    partial: Vec<u8>,
    #[cfg(unix)]
    pid: u32,
    stopped: bool,
}

#[cfg(unix)]
const GUARD: &str = r#"
IFS= read -r start && [ "$start" = start ] || exit 1
capture_exit=$1
shift
if [ "$capture_exit" = yes ]; then
    ( "$@" </dev/null 2>/dev/null; printf '%03d' "$?" >&2 ) &
else
    "$@" <&2 2>/dev/null &
fi
exec 1>/dev/null 2>/dev/null
trap '' TERM
IFS= read -r closed || :
kill -TERM -- "-$$" 2>/dev/null || kill -TERM "-$$"
/bin/sleep 0.05
kill -KILL -- "-$$" 2>/dev/null || kill -KILL "-$$"
"#;

impl ManagedCli {
    pub(super) async fn spawn(
        launch: &ResolvedLaunch,
        args: &[&str],
        cwd: &Path,
        home: &Path,
    ) -> io::Result<Self> {
        Self::start(launch, args, cwd, home, false).await
    }

    async fn start(
        launch: &ResolvedLaunch,
        args: &[&str],
        cwd: &Path,
        home: &Path,
        #[cfg_attr(windows, allow(unused_variables))] capture_exit: bool,
    ) -> io::Result<Self> {
        #[cfg(unix)]
        let (socket, peer) = std::os::unix::net::UnixStream::pair()?;
        #[cfg(unix)]
        let program = Path::new("/bin/sh");
        #[cfg(windows)]
        let program = &launch.program;
        let mut cmd = CommandWrap::with_new(program, |c| {
            c.current_dir(cwd)
                .env_clear()
                .env("PATH", &launch.effective_path);
            // Configuration and authentication are selected explicitly by the
            // caller. A probe supplies a disposable home.
            c.env("HOME", home)
                .env("USERPROFILE", home)
                .env("CODEX_HOME", home.join(".codex"))
                .env("CLAUDE_CONFIG_DIR", home.join(".claude"))
                .env("TMPDIR", cwd)
                .env("TMP", cwd)
                .env("TEMP", cwd);
            #[cfg(unix)]
            {
                use std::os::fd::OwnedFd;
                c.arg("-c")
                    .arg(GUARD)
                    .arg("peer-runtime-guardian")
                    .arg(if capture_exit { "yes" } else { "no" })
                    .arg(&launch.program)
                    .stderr(Stdio::from(OwnedFd::from(peer)));
            }
            #[cfg(windows)]
            {
                if let Some(root) = std::env::var_os("SystemRoot") {
                    c.env("SystemRoot", root);
                }
                if let Some(script) = &launch.script {
                    c.arg(script);
                }
                c.stderr(Stdio::null());
            }
            c.args(args).stdin(Stdio::piped()).stdout(Stdio::piped());
        });
        cmd.wrap(KillOnDrop);
        #[cfg(unix)]
        cmd.wrap(process_wrap::tokio::ProcessGroup::leader());
        #[cfg(windows)]
        cmd.wrap(process_wrap::tokio::JobObject);
        let mut child = cmd.spawn()?;
        let output = BufReader::new(
            child
                .stdout()
                .take()
                .ok_or_else(|| io::Error::other("missing stdout"))?,
        );
        #[cfg(unix)]
        let (pid, input) = {
            let pid = child
                .id()
                .ok_or_else(|| io::Error::other("missing process identity"))?;
            crate::recorder::verify_spawned_process_group(pid, "unowned_group")
                .map_err(|_| io::Error::other("invalid process group"))?;
            socket.set_nonblocking(true)?;
            let input = tokio::net::UnixStream::from_std(socket)?;
            child
                .stdin()
                .as_mut()
                .ok_or_else(|| io::Error::other("missing lifetime pipe"))?
                .write_all(b"start\n")
                .await?;
            (pid, input)
        };
        #[cfg(windows)]
        let input = child
            .stdin()
            .take()
            .ok_or_else(|| io::Error::other("missing stdin"))?;
        Ok(Self {
            child,
            input,
            output,
            partial: Vec::new(),
            #[cfg(unix)]
            pid,
            stopped: false,
        })
    }

    #[cfg(unix)]
    pub(super) fn group(&self) -> u32 {
        self.pid
    }

    pub(super) async fn send(&mut self, value: &serde_json::Value) -> io::Result<()> {
        let mut bytes = serde_json::to_vec(value)?;
        if bytes.len() > 1024 * 1024 {
            return Err(io::Error::other("oversize runtime request"));
        }
        bytes.push(b'\n');
        self.input.write_all(&bytes).await?;
        self.input.flush().await
    }
    pub(super) async fn line(&mut self, limit: usize) -> io::Result<Vec<u8>> {
        if self.partial.len() > limit {
            return Err(io::Error::other("oversize runtime frame"));
        }
        (&mut self.output)
            .take((limit - self.partial.len()) as u64 + 1)
            .read_until(b'\n', &mut self.partial)
            .await?;
        if self.partial.len() > limit || self.partial.pop() != Some(b'\n') {
            return Err(io::Error::other("incomplete runtime frame"));
        }
        Ok(std::mem::take(&mut self.partial))
    }
    /// A finite probe must exit successfully as well as produce usable output.
    /// The Unix guardian sends the child's status on the private socket, away
    /// from stdout and the suppressed stderr.
    pub(super) async fn collect(
        launch: &ResolvedLaunch,
        args: &[&str],
        dir: &Path,
        budget: Duration,
        limit: usize,
        output_error: &'static str,
    ) -> Result<Vec<u8>, &'static str> {
        let mut cli = Self::start(launch, args, dir, dir, true)
            .await
            .map_err(|_| "runtime_spawn_failed")?;
        let outcome = tokio::time::timeout(budget, async {
            let mut output = Vec::new();
            (&mut cli.output)
                .take(limit as u64 + 1)
                .read_to_end(&mut output)
                .await
                .map_err(|_| output_error)?;
            if output.len() > limit {
                return Err(output_error);
            }
            #[cfg(unix)]
            let success = {
                let mut status = [0; 3];
                cli.input
                    .read_exact(&mut status)
                    .await
                    .map_err(|_| "runtime_spawn_failed")?;
                &status == b"000"
            };
            #[cfg(windows)]
            let success = cli
                .child
                .wait()
                .await
                .map_err(|_| "runtime_spawn_failed")?
                .success();
            if success {
                Ok(output)
            } else {
                Err("runtime_spawn_failed")
            }
        })
        .await;
        cli.stop().await.map_err(|_| "runtime_stop_unconfirmed")?;
        outcome.map_err(|_| "runtime_probe_timeout")?
    }

    pub(super) async fn stop(&mut self) -> io::Result<()> {
        let _ = self.input.shutdown().await;
        #[cfg(unix)]
        drop(self.child.stdin().take());
        if tokio::time::timeout(Duration::from_millis(75), self.child.wait())
            .await
            .is_err()
        {
            let _ = self.child.start_kill();
        }
        tokio::time::timeout(Duration::from_millis(300), async {
            self.child.wait().await?;
            #[cfg(unix)]
            while !crate::recorder::group_absent(self.pid) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            Ok::<_, io::Error>(())
        })
        .await
        .map_err(|_| io::Error::other("runtime tree not stopped"))??;
        self.stopped = true;
        Ok(())
    }
}

impl Drop for ManagedCli {
    fn drop(&mut self) {
        if !self.stopped {
            let _ = self.child.start_kill();
        }
    }
}
