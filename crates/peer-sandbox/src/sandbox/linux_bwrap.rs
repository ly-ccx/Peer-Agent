use super::{RunExit, SandboxAvailability, SandboxLimitation, SandboxProbe, runner::SandboxRunner};
use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

pub(super) async fn probe() -> SandboxProbe {
    let Some(launcher) = trusted_bwrap() else {
        return unavailable(SandboxLimitation::LauncherUnavailable);
    };
    let Ok(root) = tempfile::tempdir() else {
        return unavailable(SandboxLimitation::KernelProbeFailed);
    };
    let Ok(shell) = Path::new("/bin/sh").canonicalize() else {
        return unavailable(SandboxLimitation::KernelProbeFailed);
    };
    let mut command = Command::new(launcher);
    command.env_clear().args([
        "--unshare-user",
        "--unshare-pid",
        "--unshare-net",
        "--unshare-ipc",
        "--unshare-uts",
        "--disable-userns",
        "--die-with-parent",
        "--new-session",
        "--cap-drop",
        "ALL",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
    ]);
    for directory in ["/lib", "/lib64", "/usr/lib", "/usr/lib64"] {
        if Path::new(directory).is_dir() {
            command.args(["--ro-bind", directory, directory]);
        }
    }
    command
        .arg("--ro-bind")
        .arg(&shell)
        .arg(&shell)
        .arg("--bind")
        .arg(root.path())
        .arg("/workspace")
        .args(["--tmpfs", "/tmp", "--chdir", "/workspace", "--"])
        .arg(shell)
        .args([
            "-c",
            "printf verified > /workspace/probe && printf scratch > /tmp/probe && test ! -e /run",
        ]);
    let receipt = SandboxRunner::run(
        command,
        Duration::from_secs(2),
        &CancellationToken::new(),
        false,
    )
    .await;
    if receipt.is_ok_and(|receipt| matches!(receipt.exit, RunExit::Exited { success: true, .. }))
        && fs::read(root.path().join("probe")).is_ok_and(|bytes| bytes == b"verified")
    {
        SandboxProbe {
            availability: SandboxAvailability::PartialOrUnavailable {
                reason: SandboxLimitation::BubblewrapNetworkRelayAndSeccompUnverified,
            },
            passed: Default::default(),
            cancel_stop_micros: None,
        }
    } else {
        unavailable(SandboxLimitation::KernelProbeFailed)
    }
}

pub(super) fn trusted_bwrap() -> Option<PathBuf> {
    ["/usr/bin/bwrap", "/bin/bwrap"]
        .into_iter()
        .find_map(|path| {
            let canonical = Path::new(path).canonicalize().ok()?;
            let metadata = fs::metadata(&canonical).ok()?;
            (canonical == Path::new("/usr/bin/bwrap") || canonical == Path::new("/bin/bwrap"))
                .then_some(())?;
            (metadata.is_file()
                && metadata.mode() & 0o6022 == 0
                && metadata.mode() & 0o100 != 0
                && canonical.ancestors().all(|ancestor| {
                    fs::metadata(ancestor)
                        .is_ok_and(|metadata| metadata.uid() == 0 && metadata.mode() & 0o022 == 0)
                }))
            .then_some(canonical)
        })
}

fn unavailable(reason: SandboxLimitation) -> SandboxProbe {
    SandboxProbe {
        availability: SandboxAvailability::Unavailable { reason },
        passed: Default::default(),
        cancel_stop_micros: None,
    }
}
