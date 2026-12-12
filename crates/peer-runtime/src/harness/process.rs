//! Duplex CLI stream with a separate lifetime channel. On Unix the guardian
//! observes EOF even if Core is killed while the engine is between messages.
use super::cli_resolve::ResolvedLaunch;
use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop};
use std::{cell::Cell, future::Future, io, path::Path, process::Stdio, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::ChildStdout;

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[path = "process_tree.rs"]
mod tree;

pub(super) const PROBE_CLEANUP_BUDGET: Duration = Duration::from_millis(750);

tokio::task_local! {
    static PROBE_CATALOG_TIMEOUT: Cell<bool>;
}

pub(super) async fn observe_catalog_timeout<T>(probe: impl Future<Output = T>) -> (T, bool) {
    PROBE_CATALOG_TIMEOUT
        .scope(Cell::new(false), async {
            (probe.await, PROBE_CATALOG_TIMEOUT.with(Cell::get))
        })
        .await
}

// The Codex probe's catalog deadline drops a pending wire operation and then
// cleans up the process. Preserve that observation without changing live I/O.
struct PendingCatalogIo(bool);

impl Drop for PendingCatalogIo {
    fn drop(&mut self) {
        if self.0 {
            let _ = PROBE_CATALOG_TIMEOUT.try_with(|timed_out| timed_out.set(true));
        }
    }
}

const CONTAINMENT_ID: &str = "PEER_RUNTIME_CONTAINMENT_ID";

#[derive(Clone, Copy)]
pub(super) enum CliEnvironment<'a> {
    Native,
    Extra(&'a [(&'a str, &'a str)]),
    Acp(Option<&'a peer_protocol::runtime_manifest::RuntimeAcpPolicy>),
}

fn managed_environment() -> Vec<(String, String)> {
    let mut env = super::launch_resources::gateway_environment();
    if let Some(token) = super::launch_resources::control_bearer() {
        env.push((super::launch_resources::CONTROL_TOKEN_ENV.into(), token));
    }
    env
}

// Bind the observer to this launch future, never to a numeric PID. A dropped
// guard or a failed tree stop is deliberately not proof of a process exit.
type ExitObserver = Box<dyn FnOnce(bool) + Send + Sync>;
tokio::task_local! {
    static PROCESS_STARTED: Box<dyn Fn() -> ExitObserver + Send + Sync>;
}
impl super::ExternalLaunchResources {
    pub fn run_observed<T>(
        self,
        started: impl Fn() -> ExitObserver + Send + Sync + 'static,
        future: impl std::future::Future<Output = T>,
    ) -> impl std::future::Future<Output = T> {
        PROCESS_STARTED.scope(Box::new(started), self.run(future))
    }
}

pub(super) struct ManagedCli {
    observer: Option<ExitObserver>,
    child: Box<dyn ChildWrapper>,
    #[cfg(unix)]
    input: tokio::net::UnixStream,
    #[cfg(windows)]
    input: tokio::process::ChildStdin,
    output: BufReader<ChildStdout>,
    partial: Vec<u8>,
    probing_catalog: bool,
    #[cfg(unix)]
    pid: u32,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    marker: String,
    stopped: bool,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    stop_budget: Duration,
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
        Self::start(launch, args, cwd, Some(home), false, CliEnvironment::Native).await
    }

    pub(super) async fn spawn_production(
        launch: &ResolvedLaunch,
        args: &[&str],
        cwd: &Path,
    ) -> io::Result<Self> {
        let extra = managed_environment();
        let home = super::launch_resources::gateway_config_dir();
        let env = extra
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect::<Vec<_>>();
        if env.is_empty() {
            Self::start(launch, args, cwd, None, false, CliEnvironment::Native).await
        } else {
            Self::start(
                launch,
                args,
                cwd,
                home.as_deref(),
                false,
                CliEnvironment::Extra(&env),
            )
            .await
        }
    }

    /// Isolate unbound and gateway probes. BYOS uses the same HOME as an ACP turn.
    pub(super) async fn spawn_acp(
        launch: &ResolvedLaunch,
        args: &[&str],
        cwd: &Path,
        isolated: bool,
        policy: Option<&peer_protocol::runtime_manifest::RuntimeAcpPolicy>,
    ) -> io::Result<Self> {
        Self::start(
            launch,
            args,
            cwd,
            isolated.then_some(cwd),
            false,
            CliEnvironment::Acp(policy),
        )
        .await
    }

    pub(super) async fn spawn_with_environment(
        launch: &ResolvedLaunch,
        args: &[&str],
        cwd: &Path,
        home: Option<&Path>,
        environment: &[(&str, &str)],
    ) -> io::Result<Self> {
        let gateway = managed_environment();
        let environment = environment
            .iter()
            .copied()
            .chain(gateway.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .collect::<Vec<_>>();
        Self::start(
            launch,
            args,
            cwd,
            home,
            false,
            CliEnvironment::Extra(&environment),
        )
        .await
    }

    async fn start(
        launch: &ResolvedLaunch,
        args: &[&str],
        cwd: &Path,
        probe_home: Option<&Path>,
        #[cfg_attr(windows, allow(unused_variables))] capture_exit: bool,
        environment: CliEnvironment<'_>,
    ) -> io::Result<Self> {
        #[cfg(unix)]
        let (socket, peer) = std::os::unix::net::UnixStream::pair()?;
        #[cfg(unix)]
        let program = Path::new("/bin/sh");
        #[cfg(windows)]
        let program = &launch.program;
        let acp_config = match (environment, probe_home) {
            (CliEnvironment::Acp(Some(policy)), None) => {
                super::launch_resources::open_code_configuration(
                    policy
                        .environment
                        .get("OPENCODE_CONFIG_CONTENT")
                        .map_or("{}", String::as_str),
                )
                .transpose()
                .map_err(io::Error::other)?
            }
            _ => None,
        };
        let acp_home = acp_config
            .as_ref()
            .and_then(|_| super::launch_resources::gateway_config_dir());
        let marker = uuid::Uuid::new_v4().to_string();
        let mut cmd = CommandWrap::with_new(program, |c| {
            c.current_dir(cwd)
                .env_clear()
                .env("PATH", &launch.effective_path)
                .env(CONTAINMENT_ID, &marker);
            if let Some(home) = probe_home {
                c.env("HOME", home)
                    .env("USERPROFILE", home)
                    .env("CODEX_HOME", home.join(".codex"))
                    .env("CLAUDE_CONFIG_DIR", home.join(".claude"))
                    .env("TMPDIR", cwd)
                    .env("TMP", cwd)
                    .env("TEMP", cwd);
            } else {
                c.envs(std::env::vars_os().filter(|(name, _)| {
                    let Some(name) = name.to_str() else {
                        return false;
                    };
                    if matches!(environment, CliEnvironment::Acp(_)) {
                        return matches!(
                            name,
                            "HOME"
                                | "USERPROFILE"
                                | "USER"
                                | "LOGNAME"
                                | "TMPDIR"
                                | "TMP"
                                | "TEMP"
                                | "LANG"
                        );
                    }
                    name.starts_with("LC_")
                        || matches!(
                            name,
                            "HOME"
                                | "CODEX_HOME"
                                | "USER"
                                | "LOGNAME"
                                | "TMPDIR"
                                | "LANG"
                                | "TERM"
                                | "HTTP_PROXY"
                                | "HTTPS_PROXY"
                                | "NO_PROXY"
                                | "ALL_PROXY"
                                | "http_proxy"
                                | "https_proxy"
                                | "no_proxy"
                                | "all_proxy"
                        )
                        || cfg!(windows) && matches!(name, "USERPROFILE" | "TMP" | "TEMP")
                }));
            }
            if matches!(environment, CliEnvironment::Acp(_))
                && let Some(home) = probe_home
            {
                for (name, dir) in [
                    ("XDG_CONFIG_HOME", "config"),
                    ("XDG_DATA_HOME", "data"),
                    ("XDG_STATE_HOME", "state"),
                    ("XDG_CACHE_HOME", "cache"),
                ] {
                    c.env(name, home.join(dir));
                }
                c.env_remove("CODEX_HOME").env_remove("CLAUDE_CONFIG_DIR");
            }
            if let CliEnvironment::Acp(Some(policy)) = environment {
                c.envs(&policy.environment);
            }
            if matches!(environment, CliEnvironment::Acp(_)) {
                for (key, value) in super::installer::managed_marker_env(&launch.program) {
                    c.env(key, value);
                }
            }
            // Version/schema captures must never inherit an account override.
            if !capture_exit && let Some((name, path)) = &launch.config_override {
                c.env(name, path);
            }
            if probe_home.is_some()
                && matches!(environment, CliEnvironment::Extra(_))
                && let Some(home) = super::launch_resources::gateway_config_dir()
            {
                c.env("CODEX_HOME", home);
            }
            if let Some(config) = acp_config.as_ref() {
                c.env("OPENCODE_CONFIG_CONTENT", config);
            }
            if let Some(home) = acp_home.as_deref() {
                c.env("HOME", home)
                    .env("USERPROFILE", home)
                    .env("OPENCODE_CONFIG_DIR", home)
                    .env("OPENCODE_DISABLE_PROJECT_CONFIG", "true")
                    .envs(super::launch_resources::gateway_environment());
                for (name, dir) in [
                    ("XDG_CONFIG_HOME", "config"),
                    ("XDG_DATA_HOME", "data"),
                    ("XDG_STATE_HOME", "state"),
                    ("XDG_CACHE_HOME", "cache"),
                ] {
                    c.env(name, home.join(dir));
                }
            }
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
            if let CliEnvironment::Extra(items) = environment {
                c.envs(items.iter().copied());
            }
            // The bearer is restricted to this run. Managed CLI children must
            // fail closed when an engine has no mount.
            c.env("PEER_AGENT_HOME", cwd.join(".peer-managed-unavailable"));
            if let Some((endpoint, token)) = super::launch_resources::control_endpoint()
                .zip(super::launch_resources::control_bearer())
            {
                c.env("PEER_CONTROL_MCP_ENDPOINT", endpoint)
                    .env(super::launch_resources::CONTROL_TOKEN_ENV, token);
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
            observer: PROCESS_STARTED.try_with(|started| started()).ok(),
            child,
            input,
            output,
            partial: Vec::new(),
            probing_catalog: false,
            #[cfg(unix)]
            pid,
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            marker,
            stopped: false,
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            stop_budget: match environment {
                // Keep the native stop deadline below the 500 ms regression
                // gate while allowing two process snapshots under contention.
                CliEnvironment::Native => Duration::from_millis(400),
                CliEnvironment::Extra(_) => Duration::from_millis(275),
                CliEnvironment::Acp(_) => Duration::from_millis(700),
            },
        })
    }

    pub(super) fn pid(&self) -> u32 {
        #[cfg(unix)]
        {
            self.pid
        }
        #[cfg(windows)]
        {
            self.child.id().unwrap_or_default()
        }
    }

    #[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
    pub(super) fn group(&self) -> u32 {
        self.pid
    }

    pub(super) async fn send(&mut self, value: &serde_json::Value) -> io::Result<()> {
        self.send_bounded(value, 1024 * 1024).await
    }

    pub(super) async fn send_with_limit(
        &mut self,
        value: &serde_json::Value,
        max_bytes: usize,
        timeout: Duration,
    ) -> io::Result<()> {
        tokio::time::timeout(timeout, self.send_bounded(value, max_bytes))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "runtime request timed out"))?
    }

    async fn send_bounded(
        &mut self,
        value: &serde_json::Value,
        max_bytes: usize,
    ) -> io::Result<()> {
        if value["method"] == "model/list" {
            self.probing_catalog = PROBE_CATALOG_TIMEOUT.try_with(|_| ()).is_ok();
        }
        let mut bytes = serde_json::to_vec(value)?;
        if bytes.len() > max_bytes {
            return Err(io::Error::other("oversize runtime request"));
        }
        bytes.push(b'\n');
        let mut pending = PendingCatalogIo(self.probing_catalog);
        let result = async {
            self.input.write_all(&bytes).await?;
            self.input.flush().await
        }
        .await;
        pending.0 = false;
        result
    }
    pub(super) async fn line(&mut self, limit: usize) -> io::Result<Vec<u8>> {
        if self.partial.len() > limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "oversize runtime frame",
            ));
        }
        let mut pending = PendingCatalogIo(self.probing_catalog);
        let read = (&mut self.output)
            .take((limit - self.partial.len()) as u64 + 1)
            .read_until(b'\n', &mut self.partial)
            .await;
        pending.0 = false;
        read?;
        if self.partial.len() > limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "oversize runtime frame",
            ));
        }
        if self.partial.pop() != Some(b'\n') {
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
        environment: CliEnvironment<'_>,
    ) -> Result<Vec<u8>, &'static str> {
        let mut cli = Self::start(launch, args, dir, Some(dir), true, environment)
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
        cli.stop_with_budget(PROBE_CLEANUP_BUDGET)
            .await
            .map_err(|_| "runtime_stop_unconfirmed")?;
        outcome.map_err(|_| "runtime_probe_timeout")?
    }

    pub(super) async fn stop(&mut self) -> io::Result<()> {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let budget = self.stop_budget;
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let budget = Duration::from_millis(375);
        self.stop_with_budget(budget).await
    }

    pub(super) async fn stop_with_budget(&mut self, budget: Duration) -> io::Result<()> {
        if self.stopped {
            return Ok(());
        }
        let deadline = tokio::time::Instant::now() + budget;
        // Capture descendants still attached to the leader before the
        // guardian exits and the kernel reparents them.
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let mut tree = tree::Tree::new(self.pid, &self.marker, deadline).await;
        let _ = self.input.shutdown().await;
        #[cfg(unix)]
        drop(self.child.stdin().take());
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            let result = tree.stop(deadline).await;
            let graceful = deadline.min(tokio::time::Instant::now() + Duration::from_millis(65));
            if !tokio::time::timeout_at(graceful, self.child.wait())
                .await
                .is_ok_and(|r| r.is_ok())
            {
                crate::recorder::kill_process_tree(self.pid);
                let _ = self.child.start_kill();
                tokio::time::timeout_at(deadline, self.child.wait())
                    .await
                    .map_err(|_| io::Error::other("runtime leader not stopped"))??;
            }
            result?;
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            if tokio::time::timeout(Duration::from_millis(75), self.child.wait())
                .await
                .is_err()
            {
                let _ = self.child.start_kill();
            }
            tokio::time::timeout_at(deadline, async {
                self.child.wait().await?;
                #[cfg(unix)]
                while !crate::recorder::group_absent(self.pid) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                Ok::<_, io::Error>(())
            })
            .await
            .map_err(|_| io::Error::other("runtime tree not stopped"))??;
        }
        self.stopped = true;
        if let Some(observer) = self.observer.take() {
            observer(true);
        }
        Ok(())
    }
}

impl Drop for ManagedCli {
    fn drop(&mut self) {
        if let Some(observer) = self.observer.take() {
            observer(false);
        }
        if !self.stopped {
            #[cfg(unix)]
            drop(self.child.stdin().take());
            #[cfg(not(unix))]
            let _ = self.child.start_kill();
        }
    }
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn adr160_managed_launch_only_reports_confirmed_exit_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap();
    let launch = super::cli_resolve::fixture_launch(Path::new("/bin/cat"));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut cli = PROCESS_STARTED
        .scope(
            Box::new(move || {
                let tx = tx.clone();
                Box::new(move |confirmed| {
                    tx.send(confirmed).unwrap();
                })
            }),
            ManagedCli::spawn(&launch, &[], &path, &path),
        )
        .await
        .unwrap();
    assert!(rx.try_recv().is_err());
    cli.stop().await.unwrap();
    cli.stop().await.unwrap();
    drop(cli);
    assert_eq!(rx.recv().await, Some(true));
    assert_eq!(rx.recv().await, None);
}
