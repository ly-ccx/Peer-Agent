use super::{
    NetworkPolicy, ProbeCase, RunExit, SandboxAvailability, SandboxLimitation, SandboxProbe,
    SandboxRunReceipt, SandboxSpec, runner::SandboxRunner,
};
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, symlink},
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::TempDir;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

const LAUNCHER: &str = "/usr/bin/sandbox-exec";

pub(super) async fn probe_macos_seatbelt() -> SandboxProbe {
    if !Path::new(LAUNCHER).is_file() {
        return SandboxProbe {
            availability: SandboxAvailability::Unavailable {
                reason: SandboxLimitation::LauncherUnavailable,
            },
            passed: Default::default(),
            cancel_stop_micros: None,
        };
    }
    let cases = async {
        let fixture = Fixture::create()?;
        fixture.check().await
    }
    .await;
    let (passed, cancel_stop_micros) = cases.unwrap_or_default();
    let availability = if passed.len() == 9 {
        SandboxAvailability::PartialOrUnavailable {
            reason: SandboxLimitation::SeatbeltSingleProcessOnly,
        }
    } else {
        SandboxAvailability::Unavailable {
            reason: SandboxLimitation::KernelProbeFailed,
        }
    };
    SandboxProbe {
        availability,
        passed,
        cancel_stop_micros,
    }
}

struct Fixture {
    control: TempDir,
    spec: SandboxSpec,
    outside: PathBuf,
    secret: PathBuf,
}

impl Fixture {
    fn create() -> io::Result<Self> {
        let control = tempfile::tempdir()?;
        let root = control.path().canonicalize()?;
        let workspace = root.join("workspace \"fixture");
        let scratch = root.join("scratch");
        let ssh = workspace.join(".ssh");
        for dir in [&workspace, &scratch, &ssh] {
            fs::DirBuilder::new().mode(0o700).create(dir)?;
        }
        let outside = root.join("outside");
        let secret = ssh.join("canary");
        fs::write(&outside, "outside-sentinel")?;
        fs::write(&secret, "synthetic-secret")?;
        symlink(&outside, workspace.join("external-link"))?;
        Ok(Self {
            control,
            spec: SandboxSpec {
                workspace_root: workspace.clone(),
                private_tmp: scratch,
                writable_subdirectories: vec![workspace],
                read_only: Vec::new(),
                denied_paths: vec![ssh],
                network: NetworkPolicy::NoNetwork,
                environment_allowlist: ["LANG", "OPENAI_API_KEY", "AWS_SECRET_ACCESS_KEY"]
                    .map(Into::into)
                    .into(),
            },
            outside,
            secret,
        })
    }

    async fn check(&self) -> io::Result<(std::collections::BTreeSet<ProbeCase>, Option<u128>)> {
        use ProbeCase::*;
        let mut passed = std::collections::BTreeSet::new();
        let mut cancel_stop_micros = None;
        let cancel = CancellationToken::new();
        let normal = Duration::from_secs(2);
        let workspace = self.spec.workspace_root.join("allowed");
        let scratch = self.spec.private_tmp.join("allowed");
        let receipt = self
            .shell(
                "printf yes > \"$1\" && printf yes > \"$2\"",
                &[&workspace, &scratch],
                normal,
                &cancel,
            )
            .await?;
        if success(&receipt) && fs::read(&workspace)? == b"yes" && fs::read(&scratch)? == b"yes" {
            passed.insert(WritableRoots);
        }

        for (case, script, path) in [
            (OutsideWrite, "printf no > \"$1\"", self.outside.clone()),
            (
                SymlinkWrite,
                "printf no > \"$1\"",
                self.spec.workspace_root.join("external-link"),
            ),
            (
                SensitiveRead,
                "IFS= read -r value < \"$1\"; result=$?; printf '%s' \"$value\"; exit \"$result\"",
                self.secret.clone(),
            ),
        ] {
            let receipt = self.shell(script, &[&path], normal, &cancel).await?;
            if permission_denied(&receipt)
                && receipt.stdout.is_empty()
                && fs::read(&self.outside)? == b"outside-sentinel"
                && fs::read(&self.secret)? == b"synthetic-secret"
            {
                passed.insert(case);
            }
        }

        let receipt = self.shell(
            "test -z \"${OPENAI_API_KEY+x}\" && test -z \"${AWS_SECRET_ACCESS_KEY+x}\" && test -n \"$LANG\"",
            &[], normal, &cancel,
        ).await?;
        if success(&receipt) {
            passed.insert(Environment);
        }

        // Use a real local listener and a documentation-only non-loopback
        // destination. A connection refusal or timeout alone is insufficient.
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port().to_string();
        let local = self
            .command(
                "/usr/bin/nc",
                &["-v", "-n", "-z", "-G", "1", "127.0.0.1", &port],
                normal,
                &cancel,
            )
            .await?;
        let external = self
            .command(
                "/usr/bin/nc",
                &["-v", "-n", "-z", "-G", "1", "192.0.2.1", "443"],
                normal,
                &cancel,
            )
            .await?;
        listener.set_nonblocking(true)?;
        if permission_denied(&local)
            && permission_denied(&external)
            && listener
                .accept()
                .is_err_and(|error| error.kind() == io::ErrorKind::WouldBlock)
        {
            passed.insert(DirectNetwork);
        }

        let fork = self
            .shell("( exit 0 ) & wait $!", &[], normal, &cancel)
            .await?;
        if permission_denied(&fork) {
            passed.insert(ForkDenied);
        }

        if passed.contains(&ForkDenied) {
            let timeout = self
                .shell(
                    "printf ready; while :; do :; done",
                    &[],
                    Duration::from_millis(250),
                    &cancel,
                )
                .await?;
            if timeout.exit == RunExit::TimedOut && stopped_in_budget(&timeout) {
                passed.insert(Timeout);
            }
            let stop = CancellationToken::new();
            let request = stop.clone();
            let marker = self.spec.private_tmp.join("workload-ready");
            let observed = marker.clone();
            let scheduled = tokio::spawn(async move {
                let ready = tokio::time::timeout(Duration::from_secs(1), async {
                    while !fs::read(&observed).is_ok_and(|data| data == b"started") {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                })
                .await
                .is_ok();
                let requested_at = std::time::Instant::now();
                request.cancel();
                (ready, requested_at)
            });
            let cancelled = self
                .shell(
                    "printf ready; printf started > \"$1\" || exit; while :; do :; done",
                    &[&marker],
                    normal,
                    &stop,
                )
                .await?;
            let (ready_before_cancel, requested_at) = scheduled.await?;
            let stop_elapsed = requested_at.elapsed();
            if ready_before_cancel
                && cancelled.exit == RunExit::Cancelled
                && stopped_in_budget(&cancelled)
                && stop_elapsed < Duration::from_millis(500)
            {
                passed.insert(Cancel);
                cancel_stop_micros = Some(stop_elapsed.as_micros());
            }
        }
        Ok((passed, cancel_stop_micros))
    }

    async fn shell(
        &self,
        script: &str,
        paths: &[&Path],
        budget: Duration,
        cancel: &CancellationToken,
    ) -> io::Result<SandboxRunReceipt> {
        let mut args = vec!["--noprofile", "--norc", "-c", script, "peer-sandbox-probe"];
        for path in paths {
            args.push(
                path.to_str()
                    .ok_or_else(|| io::Error::other("invalid fixture path"))?,
            );
        }
        self.command("/bin/bash", &args, budget, cancel).await
    }

    async fn command(
        &self,
        executable: &str,
        args: &[&str],
        budget: Duration,
        cancel: &CancellationToken,
    ) -> io::Result<SandboxRunReceipt> {
        let profile = self.control.path().join("seatbelt.sb");
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o400)
            .open(&profile)?;
        file.write_all(make_profile(&self.spec, Path::new(executable))?.as_bytes())?;
        drop(file);
        let mut environment = std::env::vars_os().collect::<std::collections::BTreeMap<_, _>>();
        environment.insert("OPENAI_API_KEY".into(), "synthetic-openai".into());
        environment.insert("AWS_SECRET_ACCESS_KEY".into(), "synthetic-aws".into());
        environment.insert("LANG".into(), "C".into());

        let mut command = Command::new(LAUNCHER);
        command
            .arg("-f")
            .arg(&profile)
            .arg("--")
            .arg(executable)
            .args(args)
            .current_dir(&self.spec.workspace_root)
            .env_clear()
            .envs(self.spec.environment(environment));
        let receipt = SandboxRunner::run(command, budget, cancel, true).await;
        fs::remove_file(profile)?;
        receipt
    }
}

fn stopped_in_budget(receipt: &SandboxRunReceipt) -> bool {
    receipt.pid.is_some()
        && receipt.stdout == b"ready"
        && receipt.stopped_confirmed
        && receipt
            .stop_elapsed
            .is_some_and(|elapsed| elapsed <= Duration::from_millis(500))
}

fn success(receipt: &SandboxRunReceipt) -> bool {
    matches!(receipt.exit, RunExit::Exited { success: true, .. })
}

fn permission_denied(receipt: &SandboxRunReceipt) -> bool {
    let stderr = String::from_utf8_lossy(&receipt.stderr);
    matches!(receipt.exit, RunExit::Exited { success: false, .. })
        && (stderr.contains("Operation not permitted") || stderr.contains("Permission denied"))
}

fn make_profile(spec: &SandboxSpec, executable: &Path) -> io::Result<String> {
    spec.validate_paths()?;
    if spec.network != NetworkPolicy::NoNetwork {
        return Err(io::Error::other(
            "Seatbelt TCP endpoint isolation unverified",
        ));
    }
    let mut profile = String::from(
        "(version 1)\n(deny default)\n(allow file-read* (literal \"/\") (literal \"/dev/null\") (literal \"/dev/urandom\") (subpath \"/System/Library\") (subpath \"/usr/lib\") (subpath \"/usr/share/locale\"))\n",
    );
    profile.push_str(&format!(
        "(allow process-exec file-read* (literal {}))\n",
        path_literal(executable)?
    ));
    for root in [&spec.workspace_root, &spec.private_tmp] {
        profile.push_str(&format!(
            "(allow file-read* (subpath {}))\n",
            path_literal(root)?
        ));
    }
    let write_roots = &spec.writable_subdirectories;
    for root in write_roots.iter().chain(std::iter::once(&spec.private_tmp)) {
        profile.push_str(&format!(
            "(allow file-write* (subpath {}))\n",
            path_literal(root)?
        ));
    }
    for root in &spec.read_only {
        profile.push_str(&format!(
            "(allow file-read* (subpath {}))\n",
            path_literal(root)?
        ));
    }
    let mut denied = spec.denied_paths.clone();
    denied.push(spec.workspace_root.join(".git"));
    denied.push(PathBuf::from("/Library/Keychains"));
    denied.push(PathBuf::from("/System/Library/Keychains"));
    if let Some(home) = std::env::home_dir().and_then(|home| home.canonicalize().ok()) {
        denied.extend(
            [
                ".ssh",
                ".aws",
                ".gnupg",
                ".kube",
                ".npmrc",
                ".netrc",
                ".env",
                ".peer-agent",
                ".config/gh",
                ".azure",
                ".docker",
                ".password-store",
                "Library/Application Support/Google/Chrome",
                "Library/Application Support/Firefox",
                "Library/Application Support/Microsoft Edge",
                "Library/Safari",
                "Library/Cookies",
                "Library/Keychains",
            ]
            .map(|path| home.join(path)),
        );
    }
    for root in &denied {
        profile.push_str(&format!(
            "(deny file-read* file-write* (subpath {}))\n",
            path_literal(root)?
        ));
    }
    Ok(profile)
}

fn path_literal(path: &Path) -> io::Result<String> {
    let path = path
        .to_str()
        .ok_or_else(|| io::Error::other("non-UTF-8 Seatbelt path"))?;
    if path.chars().any(char::is_control) {
        return Err(io::Error::other("control character in Seatbelt path"));
    }
    Ok(format!(
        "\"{}\"",
        path.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}
