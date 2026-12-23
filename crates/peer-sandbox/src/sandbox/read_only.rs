//! Single, non-forking pipeline stage. No ambient paths, argv or environment
//! come from the model. The host sends only already admitted pipeline bytes.
#[derive(Clone, Copy, Debug)]
pub enum Stage {
    Lines,
    Bytes,
    Words,
    Head(u16),
    Tail(u16),
    Sort { reverse: bool, numeric: bool },
}

#[cfg(target_os = "macos")]
mod seatbelt {
    use super::Stage;
    use std::{io, process::Stdio, time::Duration};
    use tokio::{
        io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
        process::{Child, Command},
        time::{Instant, timeout, timeout_at},
    };
    use tokio_util::sync::CancellationToken;
    const PROFILE: &str = r#"(version 1)
(deny default)
(allow file-read-data (literal "/"))
(deny process-fork)
(deny network*)
(allow process-exec file-read* (literal (param "TOOL")))
(allow file-read* (subpath "/usr/lib") (subpath "/System/Library") (subpath "/usr/share/locale"))
(deny file-read* (subpath "/System/Library/Keychains") (subpath "/Library/Keychains"))
(allow file-read-metadata (literal "/") (literal "/dev"))
(allow file-read* (literal "/dev/null") (literal "/dev/urandom"))
(allow file-write-data (literal "/dev/null"))
(allow sysctl-read (sysctl-name "hw.memsize") (sysctl-name "hw.pagesize") (sysctl-name "hw.pagesize_compat"))
"#;
    fn command(tool: &str) -> Command {
        let mut c = Command::new("/usr/bin/sandbox-exec");
        c.env_clear()
            .current_dir("/")
            .env("LC_ALL", "C")
            .kill_on_drop(true)
            .process_group(0)
            .args(["-D", &format!("TOOL={tool}"), "-p", PROFILE, tool])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        c
    }
    pub struct Prepared {
        command: Command,
    }
    pub struct Running {
        child: Child,
    }
    pub struct Receipt {
        pub stdout: Vec<u8>,
        pub exit: Option<i32>,
        pub truncated: bool,
    }
    impl Stage {
        pub fn prepare(self) -> Option<Prepared> {
            if !std::path::Path::new("/usr/bin/sandbox-exec").is_file() {
                return None;
            }
            let (tool, flag) = match self {
                Self::Lines => ("wc", "-l".into()),
                Self::Bytes => ("wc", "-c".into()),
                Self::Words => ("wc", "-w".into()),
                Self::Head(n) if (1..=2048).contains(&n) => ("head", format!("-n{n}")),
                Self::Tail(n) if (1..=2048).contains(&n) => ("tail", format!("-n{n}")),
                Self::Sort { reverse, numeric } => (
                    "sort",
                    match (reverse, numeric) {
                        (true, true) => "-rn",
                        (true, false) => "-r",
                        (false, true) => "-n",
                        _ => "",
                    }
                    .into(),
                ),
                _ => return None,
            };
            let mut c = command(&format!("/usr/bin/{tool}"));
            if !flag.is_empty() {
                c.arg(flag);
            }
            c.stdin(Stdio::piped());
            Some(Prepared { command: c })
        }
    }
    impl Prepared {
        pub fn start(mut self) -> io::Result<Running> {
            Ok(Running {
                child: self.command.spawn()?,
            })
        }
    }
    async fn drain(
        mut stream: impl AsyncRead + Unpin,
        limit: usize,
    ) -> io::Result<(Vec<u8>, bool)> {
        let mut out = Vec::new();
        let mut buf = [0; 8192];
        let mut truncated = false;
        loop {
            let n = stream.read(&mut buf).await?;
            if n == 0 {
                return Ok((out, truncated));
            }
            let keep = n.min(limit - out.len());
            truncated |= keep < n;
            out.extend_from_slice(&buf[..keep]);
        }
    }
    impl Running {
        pub fn pid(&self) -> Option<u32> {
            self.child.id()
        }
        pub async fn stop_and_attest(&mut self) -> io::Result<()> {
            let _ = self.child.start_kill();
            timeout(Duration::from_millis(450), self.child.wait())
                .await
                .map_err(io::Error::other)??;
            Ok(())
        }
        pub async fn finish(
            mut self,
            input: &[u8],
            deadline: Instant,
            cancel: &CancellationToken,
        ) -> io::Result<Receipt> {
            let io = async {
                if input.len() > 2_000_000 {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                let mut stdin = self.child.stdin.take().ok_or(io::ErrorKind::BrokenPipe)?;
                let stdout = self.child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
                let stderr = self.child.stderr.take().ok_or(io::ErrorKind::BrokenPipe)?;
                let send = async move {
                    match stdin.write_all(input).await {
                        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
                        r => r,
                    }
                };
                let ((), (stdout, truncated), _, status) = tokio::try_join!(
                    send,
                    drain(stdout, 2_000_000),
                    drain(stderr, 0),
                    self.child.wait()
                )?;
                Ok(Receipt {
                    stdout,
                    truncated,
                    exit: status.code(),
                })
            };
            let result = tokio::select! {
                _=cancel.cancelled()=>Err(io::ErrorKind::Interrupted.into()),
                r=timeout_at(deadline,io)=>r.unwrap_or_else(|_|Err(io::ErrorKind::TimedOut.into())),
            };
            if result.is_err() {
                self.stop_and_attest().await?
            }
            result
        }
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        #[tokio::test]
        async fn no_write_no_network_no_secrets() {
            let dir = tempfile::tempdir().unwrap();
            let src = dir.path().join("src");
            let dst = dir.path().join("dst");
            std::fs::write(&src, b"guard").unwrap();
            let src = src.to_str().unwrap();
            let dst = dst.to_str().unwrap();
            for (program, args) in [
                ("/usr/bin/touch", vec![dst]),
                ("/bin/bash", vec!["-c", "echo nope > \"$1\"", "sh", dst]),
                (
                    "/usr/bin/python3",
                    vec!["-c", "import sys;open(sys.argv[1],'wb')", dst],
                ),
                ("/bin/rm", vec![src]),
                ("/bin/chmod", vec!["777", src]),
                ("/bin/ln", vec![src, dst]),
                ("/bin/cat", vec![src]),
                ("/usr/bin/nc", vec!["-z", "-w", "1", "127.0.0.1", "9"]),
                ("/usr/bin/nc", vec!["-z", "-w", "1", "192.0.2.1", "9"]),
            ] {
                let out = command(program).args(args).output().await.unwrap();
                assert!(!out.status.success(), "{program}");
                assert!(out.stdout.is_empty());
                assert!(!std::path::Path::new(dst).exists());
                assert_eq!(std::fs::read(src).unwrap(), b"guard");
            }
            let out = command("/usr/bin/env").output().await.unwrap();
            assert!(out.status.success());
            assert_eq!(out.stdout, b"LC_ALL=C\n");
        }
        #[tokio::test]
        async fn timeout_and_dual_stream_flood_are_bounded() {
            let token = CancellationToken::new();
            let mut c = command("/bin/sleep");
            let child = c.stdin(Stdio::piped()).arg("20").spawn().unwrap();
            let result = Running { child }
                .finish(b"", Instant::now() + Duration::from_millis(70), &token)
                .await;
            assert!(matches!(result,Err(e) if e.kind()==io::ErrorKind::TimedOut));
            let mut c = command("/bin/bash");
            let child=c.stdin(Stdio::piped()).args(["-c","i=0; while [ $i -lt 2600 ]; do printf '%01024d' 1; printf '%01024d' 2 >&2; i=$((i+1)); done"]).spawn().unwrap();
            let receipt = Running { child }
                .finish(b"", Instant::now() + Duration::from_secs(5), &token)
                .await
                .unwrap();
            assert_eq!(receipt.exit, Some(0));
            assert_eq!(receipt.stdout.len(), 2_000_000);
            assert!(receipt.truncated);
        }
        #[tokio::test]
        async fn real_filter_and_bounded_stop() {
            let token = CancellationToken::new();
            for stage in [
                Stage::Lines,
                Stage::Bytes,
                Stage::Head(1),
                Stage::Tail(2),
                Stage::Sort {
                    reverse: true,
                    numeric: true,
                },
            ] {
                let r = stage
                    .prepare()
                    .unwrap()
                    .start()
                    .unwrap()
                    .finish(b"3\n2\n", Instant::now() + Duration::from_secs(2), &token)
                    .await
                    .unwrap();
                assert_eq!(r.exit, Some(0), "{stage:?}");
                assert!(!r.stdout.is_empty() && !r.truncated)
            }
            let mut c = command("/bin/sleep");
            let mut r = Running {
                child: c.arg("10").spawn().unwrap(),
            };
            r.stop_and_attest().await.unwrap();
            assert!(r.pid().is_none());
        }
    }
}
#[cfg(target_os = "macos")]
pub use seatbelt::{Prepared, Receipt, Running};

/// A successful layer probe is diagnostic only. Never use it as a full
/// sandbox grant, or as permission to fall back to an unconfined process.
#[cfg(target_os = "linux")]
#[path = "linux_read_only.rs"]
pub mod linux;

#[cfg(target_os = "windows")]
pub fn availability() -> super::SandboxAvailability {
    super::windows::availability()
}
