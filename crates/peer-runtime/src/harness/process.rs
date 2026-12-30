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
    Account,
    Native,
    Extra(&'a [(&'a str, &'a str)]),
    Acp(Option<&'a peer_protocol::runtime_manifest::RuntimeAcpPolicy>),
}

#[derive(Clone, Copy, PartialEq)]
enum SpawnPurpose {
    Probe,
    Turn,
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

pub(super) const REQUEST_LIMIT: usize = 1024 * 1024;

/// Only a successfully encoded, size-checked line can enter the write path.
pub(super) struct RequestLine(Vec<u8>);

impl RequestLine {
    pub(super) fn encode(value: &serde_json::Value, max_bytes: usize) -> io::Result<Self> {
        let mut bytes = serde_json::to_vec(value)?;
        if bytes.len() > max_bytes {
            return Err(io::Error::other("oversize runtime request"));
        }
        bytes.push(b'\n');
        Ok(Self(bytes))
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
    diagnostic: tokio::sync::watch::Receiver<Option<&'static str>>,
    drain: tokio::task::JoinHandle<()>,
    #[cfg(unix)]
    _diagnostic_dir: tempfile::TempDir,
    probing_catalog: bool,
    #[cfg(unix)]
    pid: u32,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    marker: tree::Marker,
    observation: Option<(WorkerProcesses, usize)>,
    stopped: bool,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    stop_budget: Duration,
}

#[cfg(unix)]
const GUARD: &str = r#"
IFS= read -r start && [ "$start" = start ] || exit 1
capture_exit=$1
diagnostic=$2
shift 2
if [ "$capture_exit" = login_status ]; then
    ( "$@" </dev/null 2>&1; printf '%03d' "$?" >&2 ) &
elif [ "$capture_exit" = yes ]; then
    ( "$@" </dev/null 2>"$diagnostic"; printf '%03d' "$?" >&2 ) &
else
    "$@" <&2 2>"$diagnostic" &
    engine=$!
    exec 1>/dev/null
    trap '' TERM
    # Keep parent-death cleanup armed while waiting for the real engine.
    # Neither guardian nor watcher may hold the child's stdout open.
    (
        trap '' TERM
        IFS= read -r closed || :
        kill -TERM -- "-$$" 2>/dev/null || kill -TERM "-$$"
        /bin/sleep 0.05
        kill -KILL -- "-$$" 2>/dev/null || kill -KILL "-$$"
    ) <&0 2>/dev/null &
    watcher=$!
    wait "$engine"
    printf '%03d' "$?" >&2
    wait "$watcher"
    exit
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
        Self::start(
            launch,
            args,
            cwd,
            Some(home),
            false,
            SpawnPurpose::Probe,
            CliEnvironment::Native,
        )
        .await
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
            Self::start(
                launch,
                args,
                cwd,
                None,
                false,
                SpawnPurpose::Turn,
                CliEnvironment::Native,
            )
            .await
        } else {
            Self::start(
                launch,
                args,
                cwd,
                home.as_deref(),
                false,
                SpawnPurpose::Turn,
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
            if isolated {
                SpawnPurpose::Probe
            } else {
                SpawnPurpose::Turn
            },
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
            SpawnPurpose::Turn,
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
        purpose: SpawnPurpose,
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
        #[cfg(unix)]
        let diagnostic_dir = tempfile::Builder::new()
            .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .tempdir()?;
        #[cfg(unix)]
        let fifo = diagnostic_dir.path().join("stderr");
        #[cfg(unix)]
        let (reader, keepalive) = {
            nix::unistd::mkfifo(
                &fifo,
                nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
            )?;
            (
                tokio::net::unix::pipe::OpenOptions::new().open_receiver(&fifo)?,
                tokio::net::unix::pipe::OpenOptions::new().open_sender(&fifo)?,
            )
        };
        let managed = if purpose == SpawnPurpose::Turn {
            super::launch_resources::cli_environment(&launch.effective_path)?
        } else {
            vec![]
        };
        let mut cmd = CommandWrap::with_new(program, |c| {
            c.current_dir(cwd)
                .env_clear()
                .env("PATH", &launch.effective_path)
                .env(CONTAINMENT_ID, &marker);
            if let Some(home) = probe_home {
                let codex_home = home.join(".codex");
                let claude_home = home.join(".claude");
                let _ = std::fs::create_dir_all(&codex_home);
                let _ = std::fs::create_dir_all(&claude_home);
                c.env("HOME", home)
                    .env("USERPROFILE", home)
                    .env("CODEX_HOME", &codex_home)
                    .env("CLAUDE_CONFIG_DIR", &claude_home)
                    .env("TMPDIR", cwd)
                    .env("TMP", cwd)
                    .env("TEMP", cwd);
            } else {
                c.envs(std::env::vars_os().filter(|(name, _)| {
                    let Some(name) = name.to_str() else {
                        return false;
                    };
                    if matches!(
                        environment,
                        CliEnvironment::Acp(_) | CliEnvironment::Account
                    ) {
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
                if let Some(pi) = &launch.pi_command {
                    c.env("PI_ACP_PI_COMMAND", pi);
                }
                for (key, value) in super::installer::managed_marker_env(&launch.program) {
                    c.env(key, value);
                }
            }
            // Version/schema captures must never inherit an account override.
            let account_status = capture_exit && matches!(environment, CliEnvironment::Account);
            if (!capture_exit || account_status)
                && let Some((name, path)) = &launch.config_override
            {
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
                    .arg(if account_status && args != ["auth", "status"] {
                        "login_status"
                    } else if capture_exit {
                        "yes"
                    } else {
                        "no"
                    })
                    .arg(&fifo)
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
                c.stderr(Stdio::piped());
            }
            if let CliEnvironment::Extra(items) = environment {
                c.envs(items.iter().copied());
            }
            // The bearer is restricted to this run. Managed CLI children must
            // fail closed when an engine has no mount.
            c.env("PEER_AGENT_HOME", cwd.join(".peer-managed-unavailable"));
            c.envs(managed);
            c.args(args).stdin(Stdio::piped()).stdout(Stdio::piped());
        });
        cmd.wrap(KillOnDrop);
        #[cfg(unix)]
        cmd.wrap(process_wrap::tokio::ProcessGroup::leader());
        #[cfg(windows)]
        cmd.wrap(process_wrap::tokio::JobObject);
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let marker = tree::Marker::before_spawn(&marker).await;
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
        #[cfg(windows)]
        let reader = child
            .stderr()
            .take()
            .ok_or_else(|| io::Error::other("missing stderr"))?;
        let (sender, diagnostic) = tokio::sync::watch::channel(None);
        let drain = tokio::spawn(async move {
            #[cfg(unix)]
            let _alive = keepalive;
            drain_diagnostics(reader, sender).await;
        });
        Ok(Self {
            diagnostic,
            drain,
            #[cfg(unix)]
            _diagnostic_dir: diagnostic_dir,
            observer: PROCESS_STARTED.try_with(|started| started()).ok(),
            observation: child.id().and_then(WorkerProcesses::register),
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
                CliEnvironment::Native | CliEnvironment::Account => Duration::from_millis(400),
                CliEnvironment::Extra(_) => Duration::from_millis(275),
                CliEnvironment::Acp(_) => Duration::from_millis(1_500),
            },
        })
    }

    pub(super) async fn failure_code(&mut self, fallback: &'static str) -> &'static str {
        if self.diagnostic.borrow().is_none() {
            let _ =
                tokio::time::timeout(Duration::from_millis(30), self.diagnostic.changed()).await;
        }
        self.diagnostic.borrow().unwrap_or(fallback)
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
        self.send_bounded(value, REQUEST_LIMIT).await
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
        self.send_prepared(RequestLine::encode(value, max_bytes)?)
            .await
    }

    pub(super) async fn send_prepared(&mut self, line: RequestLine) -> io::Result<()> {
        let RequestLine(bytes) = line;
        let mut pending = PendingCatalogIo(self.probing_catalog);
        let result = async {
            self.input.write_all(&bytes).await?;
            self.input.flush().await
        }
        .await;
        pending.0 = false;
        result
    }
    // On Unix the group guardian outlives the CLI. Its private socket reports
    // the actual child's exit, never stderr or protocol bytes.
    pub(super) async fn exited(&mut self) -> bool {
        #[cfg(unix)]
        {
            let mut status = [0; 3];
            self.input.read_exact(&mut status).await.is_ok()
        }
        #[cfg(windows)]
        {
            self.child.wait().await.is_ok()
        }
    }
    /// Poll only cancel-safe frame reads. A quiet engine may still be thinking,
    /// and a descendant may keep stdout open after the engine has exited.
    pub(super) async fn observed_line(&mut self, limit: usize) -> Result<Vec<u8>, &'static str> {
        loop {
            let result = tokio::time::timeout(Duration::from_secs(15), self.line(limit)).await;
            match result {
                Ok(Ok(bytes)) => return Ok(bytes),
                Ok(Err(e)) if e.kind() == io::ErrorKind::InvalidData => {
                    return Err("runtime_frame_limit");
                }
                _ => {}
            }
            if tokio::time::timeout(Duration::from_millis(50), self.exited()).await == Ok(true) {
                return Err("runtime_process_exited");
            }
            if result.is_ok() {
                return Err("runtime_disconnected");
            }
        }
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
        let (success, output) =
            Self::collect_status(launch, args, dir, budget, limit, output_error, environment)
                .await?;
        if success {
            Ok(output)
        } else {
            Err("runtime_nonzero_exit")
        }
    }

    pub(super) async fn collect_status(
        launch: &ResolvedLaunch,
        args: &[&str],
        dir: &Path,
        budget: Duration,
        limit: usize,
        output_error: &'static str,
        environment: CliEnvironment<'_>,
    ) -> Result<(bool, Vec<u8>), &'static str> {
        let mut cli = Self::start(
            launch,
            args,
            dir,
            (!matches!(environment, CliEnvironment::Account)).then_some(dir),
            true,
            SpawnPurpose::Probe,
            environment,
        )
        .await
        .map_err(|e| {
            if e.kind() == io::ErrorKind::PermissionDenied {
                "runtime_permission_denied"
            } else {
                "runtime_spawn_failed"
            }
        })?;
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
            let code = {
                let mut status = [0; 3];
                cli.input
                    .read_exact(&mut status)
                    .await
                    .map_err(|_| "runtime_spawn_failed")?;
                std::str::from_utf8(&status)
                    .ok()
                    .and_then(|v| v.parse::<u8>().ok())
                    .ok_or("runtime_spawn_failed")?
            };
            #[cfg(windows)]
            let code = cli
                .child
                .wait()
                .await
                .map_err(|_| "runtime_spawn_failed")?
                .code()
                .and_then(|n| u8::try_from(n).ok())
                .ok_or("runtime_nonzero_exit")?;
            super::probe_trace::exit(code);
            match code {
                127 => Err("runtime_interpreter_or_command_missing"),
                126 => Err("runtime_permission_denied"),
                _ => Ok((code == 0, output)),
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
        if let Some((owner, index)) = &self.observation
            && let Ok(mut roots) = owner.0.lock()
            && let Some(root) = roots.get_mut(*index)
        {
            // Windows wait alone proves only the leader exited.
            root.reaped = cfg!(any(target_os = "linux", target_os = "macos"));
        }
        self.stopped = true;
        if let Some(observer) = self.observer.take() {
            observer(true);
        }
        Ok(())
    }
}

// Retain only allow-listed categories, never bytes supplied by the process.
fn diagnostic_category(line: &[u8]) -> Option<&'static str> {
    let line = String::from_utf8_lossy(&line[..line.len().min(1024)]).to_ascii_lowercase();
    if [
        "unknown option",
        "unknown argument",
        "unrecognized option",
        "unexpected argument",
    ]
    .iter()
    .any(|s| line.contains(s))
    {
        Some("runtime_cli_invalid_argument")
    } else if line.contains("not logged in") || line.contains("no_credential") {
        Some("runtime_cli_login_required")
    } else {
        None
    }
}

async fn drain_diagnostics(
    mut reader: impl tokio::io::AsyncRead + Unpin,
    sender: tokio::sync::watch::Sender<Option<&'static str>>,
) {
    let mut bytes = [0u8; 1024];
    let mut used = 0;
    while let Ok(n @ 1..) = reader.read(&mut bytes[used..]).await {
        used += n;
        let end = bytes[..used]
            .iter()
            .position(|b| *b == b'\n')
            .unwrap_or(used);
        let category = diagnostic_category(&bytes[..end]);
        if category.is_some() || end < used || used == bytes.len() {
            sender.send_replace(category);
            break;
        }
    }
    let _ = tokio::io::copy(&mut reader, &mut tokio::io::sink()).await;
}

#[test]
fn stderr_is_classified_without_raw_text() {
    assert_eq!(
        diagnostic_category(b"\x1b[31munknown option --secret=/Users/test/token"),
        Some("runtime_cli_invalid_argument")
    );
    assert_eq!(diagnostic_category(b"/Users/test/token"), None);
}

impl Drop for ManagedCli {
    fn drop(&mut self) {
        self.drain.abort();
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
    let workers = WorkerProcesses::default();
    let mut cli = PROCESS_STARTED
        .scope(
            Box::new(move || {
                let tx = tx.clone();
                Box::new(move |confirmed| {
                    tx.send(confirmed).unwrap();
                })
            }),
            workers.observe(ManagedCli::spawn(&launch, &[], &path, &path)),
        )
        .await
        .unwrap();
    assert!(rx.try_recv().is_err());
    cli.stop().await.unwrap();
    cli.stop().await.unwrap();
    drop(cli);
    assert_eq!(rx.recv().await, Some(true));
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    assert_eq!(workers.receipt().unwrap().len(), 1);
    assert_eq!(rx.recv().await, None);
}

// Installed by the supervisor for one attempt only. An observer owns no OS
// handles and cannot signal a PID. Only ManagedCli::stop can publish proof.
#[derive(Clone, Default)]
pub struct WorkerProcesses(std::sync::Arc<std::sync::Mutex<Vec<ManagedRoot>>>);
// A creation timestamp is only comparable within the same boot session.
fn worker_boot_id() -> Option<String> {
    #[cfg(target_os = "macos")]
    let id = {
        let output = std::process::Command::new("/usr/sbin/sysctl")
            .args(["-n", "kern.bootsessionuuid"])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        String::from_utf8(output.stdout).ok()?
    };
    #[cfg(target_os = "linux")]
    let id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let id = String::new();
    (!id.trim().is_empty()).then(|| id.trim().to_owned())
}
struct ManagedRoot {
    pipe: Option<[u8; 16]>,
    boot: Option<String>,
    pid: u32,
    start: Option<u64>,
    reaped: bool,
}
tokio::task_local! {static WORKER_PROCESSES: WorkerProcesses;}
impl WorkerProcesses {
    pub async fn observe<T>(&self, future: impl Future<Output = T>) -> T {
        WORKER_PROCESSES.scope(self.clone(), future).await
    }
    fn register(pid: u32) -> Option<(Self, usize)> {
        WORKER_PROCESSES
            .try_with(|observer| {
                let mut roots = observer.0.lock().ok()?;
                let index = roots.len();
                let mut pipe = [0; 16];
                roots.push(ManagedRoot {
                    pipe: getrandom::fill(&mut pipe).ok().map(|()| pipe),
                    boot: worker_boot_id(),
                    pid,
                    start: worker_process_identity(pid).map(|i| i.0),
                    reaped: false,
                });
                Some((observer.clone(), index))
            })
            .ok()
            .flatten()
    }
    /// Local ManagedCli pipe observation, valid only inside its launch scope.
    /// A second spawn, even after reap, cannot inherit the first observation.
    /// This says nothing about remote accounts, native turns or acceptance.
    pub fn live_worker_pipe(&self) -> Option<[u8; 16]> {
        if !WORKER_PROCESSES
            .try_with(|active| std::sync::Arc::ptr_eq(&active.0, &self.0))
            .ok()?
        {
            return None;
        }
        let roots = self.0.lock().ok()?;
        let [root] = roots.as_slice() else {
            return None;
        };
        if root.reaped
            || root.boot.as_ref()? != &worker_boot_id()?
            || root.start? != worker_process_identity(root.pid)?.0
        {
            return None;
        }
        root.pipe
    }

    pub fn receipt(&self) -> Option<Vec<(u32, u64)>> {
        let roots = self.0.lock().ok()?;
        if roots.is_empty() {
            return None;
        }
        let boot = worker_boot_id()?;
        roots
            .iter()
            .map(|r| {
                if r.reaped && r.boot.as_ref() == Some(&boot) {
                    Some((r.pid, r.start?))
                } else {
                    None
                }
            })
            .collect()
    }
    pub fn members(&self) -> Option<Vec<(u32, u64)>> {
        let roots = self.0.lock().ok()?;
        let mut members = std::collections::BTreeMap::new();
        let boot = worker_boot_id()?;
        for root in roots.iter().filter(|r| !r.reaped) {
            if root.boot.as_ref() != Some(&boot) {
                return None;
            }
            let start = root.start?;
            if worker_process_identity(root.pid)?.0 != start {
                return None;
            }
            members.insert(root.pid, start);
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            tree::collect_members(root.pid, &mut members)?;
            if worker_process_identity(root.pid)?.0 != start {
                return None;
            }
        }
        Some(members.into_iter().collect())
    }
}

/// OS creation identity and parent PID. No process arguments or environment.
pub fn worker_process_identity(pid: u32) -> Option<(u64, u32)> {
    if pid == 0 {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        let info = libproc::proc_pid::pidinfo::<libproc::bsd_info::BSDInfo>(pid as i32, 1).ok()?;
        (info.pbi_pid == pid && info.pbi_status != libc::SZOMB).then_some((
            info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec,
            info.pbi_ppid,
        ))
    }
    #[cfg(target_os = "linux")]
    {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let mut fields = stat.rsplit_once(") ")?.1.split_ascii_whitespace();
        if matches!(fields.next()?, "Z" | "X") {
            return None;
        }
        let parent = fields.next()?.parse().ok()?;
        Some((fields.nth(17)?.parse().ok()?, parent))
    }
    #[cfg(windows)]
    {
        match peer_store::windows_live_process_start(pid) {
            peer_store::WindowsProcessStart::Present(created) => Some((created, 0)),
            _ => None,
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    None
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
#[tokio::test]
async fn adr160_reaping_requires_the_same_managed_handle() {
    use std::{fs, os::unix::fs::PermissionsExt};
    let home = tempfile::tempdir().unwrap();
    let script = home.path().join("worker");
    fs::write(
        &script,
        "#!/bin/sh\n/bin/sleep 60 &\nprintf '%s\\n' \"$!\"\nwait\n",
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let observation = WorkerProcesses::default();
    let mut cli = observation
        .observe(ManagedCli::spawn(
            &super::cli_resolve::fixture_launch(&script),
            &[],
            home.path(),
            home.path(),
        ))
        .await
        .unwrap();
    let child = String::from_utf8(cli.line(100).await.unwrap())
        .unwrap()
        .trim()
        .parse::<u32>()
        .unwrap();
    assert!(observation.receipt().is_none());
    let pid = cli.pid();
    let start = worker_process_identity(pid).unwrap().0;
    assert!(
        observation
            .members()
            .unwrap()
            .iter()
            .any(|(p, _)| *p == child)
    );
    assert!(observation.live_worker_pipe().is_none());
    let pipe = || observation.observe(async { observation.live_worker_pipe() });
    let active = pipe().await.unwrap();
    assert_eq!(pipe().await, Some(active));
    assert!(
        WorkerProcesses::default()
            .observe(async { observation.live_worker_pipe() })
            .await
            .is_none()
    );
    observation.0.lock().unwrap()[0].boot = Some("another boot".into());
    assert!(pipe().await.is_none());
    assert!(observation.members().is_none());
    observation.0.lock().unwrap()[0].boot = worker_boot_id();
    observation.0.lock().unwrap()[0].start = Some(start + 1);
    assert!(pipe().await.is_none());
    assert!(observation.members().is_none());
    observation.0.lock().unwrap()[0].start = Some(start);
    cli.stop().await.unwrap();
    assert!(pipe().await.is_none());
    assert_eq!(observation.receipt(), Some(vec![(pid, start)]));
    assert!(observation.members().unwrap().is_empty());
    assert!(WorkerProcesses::default().receipt().is_none());
}

#[cfg(all(
    feature = "test-fixtures",
    any(target_os = "macos", target_os = "linux")
))]
impl WorkerProcesses {
    /// Exercise the real guardian, cancellation and reap path without an engine
    /// account, user configuration or a caller-selected executable.
    pub async fn fixture_worker(
        &self,
        root: &Path,
        ready: tokio::sync::oneshot::Sender<()>,
        cancel: tokio_util::sync::CancellationToken,
    ) -> io::Result<()> {
        let launch = ResolvedLaunch {
            program: "/bin/sleep".into(),
            effective_path: "/usr/bin:/bin".into(),
            config_override: None,
            pi_command: None,
        };
        let mut child = self
            .observe(ManagedCli::spawn(&launch, &["30"], root, root))
            .await?;
        let _ = ready.send(());
        cancel.cancelled().await;
        // The fixture exercises the supervisor's 1200 ms stop window, including
        // both process snapshots and a real wait on the guardian. The adapter
        // deadline has its own tests on ManagedCli::stop.
        child.stop_with_budget(Duration::from_millis(1000)).await
    }
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn successful_looking_stdout_cannot_override_nonzero_exit() {
    let dir = tempfile::tempdir().unwrap();
    let launch = super::cli_resolve::fixture_launch(Path::new("/bin/sh"));
    let r = ManagedCli::collect(
        &launch,
        &["-c", "echo completed; exit 7"],
        dir.path(),
        Duration::from_secs(3),
        4096,
        "invalid_output",
        CliEnvironment::Native,
    )
    .await;
    assert_eq!(r.unwrap_err(), "runtime_nonzero_exit");
}
