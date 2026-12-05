//! Duplex CLI stream with a separate lifetime channel. On Unix the guardian
//! observes EOF even if Core is killed while the engine is between messages.
use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop};
use std::{io, path::Path, pin::Pin, process::Stdio, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::ChildStdout;

pub(super) struct ManagedCli {
    child: Box<dyn ChildWrapper>,
    input: Pin<Box<dyn AsyncWrite + Send>>,
    output: BufReader<ChildStdout>,
    partial: Vec<u8>,
    #[cfg(unix)]
    pid: u32,
    stopped: bool,
}

#[cfg(unix)]
const GUARD: &str = r#"
IFS= read -r start && [ "$start" = start ] || exit 1
"$@" <&2 2>/dev/null &
exec 1>/dev/null 2>/dev/null
trap '' TERM
IFS= read -r closed || :
kill -TERM -- "-$$" 2>/dev/null || kill -TERM "-$$"
/bin/sleep 0.05
kill -KILL -- "-$$" 2>/dev/null || kill -KILL "-$$"
"#;

impl ManagedCli {
    pub(super) async fn spawn(
        exe: &Path,
        args: &[&str],
        cwd: &Path,
        home: &Path,
    ) -> io::Result<Self> {
        #[cfg(unix)]
        let (socket, peer) = std::os::unix::net::UnixStream::pair()?;
        #[cfg(unix)]
        let launch = Path::new("/bin/sh");
        #[cfg(windows)]
        let launch = exe;
        let mut cmd = CommandWrap::with_new(launch, |c| {
            c.current_dir(cwd).env_clear();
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
                c.env("PATH", "/usr/bin:/bin")
                    .arg("-c")
                    .arg(GUARD)
                    .arg("peer-runtime-guardian")
                    .arg(exe)
                    .stderr(Stdio::from(OwnedFd::from(peer)));
            }
            #[cfg(windows)]
            {
                if let Some(root) = std::env::var_os("SystemRoot") {
                    c.env("SystemRoot", &root)
                        .env("PATH", Path::new(&root).join("System32"));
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
            input: Box::pin(input),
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
    pub(super) async fn wait_silent(&mut self) -> io::Result<()> {
        let mut output = Vec::new();
        (&mut self.output)
            .take(1025)
            .read_to_end(&mut output)
            .await?;
        if output.len() > 1024 {
            return Err(io::Error::other("unexpected schema generator output"));
        }
        Ok(())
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
