//! Linux readiness checks for a separate read-only mount namespace.
//! A combined workload and descendant-reaping attestation is still required.
//! No command from the caller can enter this probe.
use landlock::{ABI, Access, AccessFs, LandlockStatus, Ruleset, RulesetAttr};
use seccompiler::{BpfProgram, SeccompAction, SeccompFilter};
use std::{
    io::{Seek, Write},
    path::Path,
    process::Stdio,
    time::Duration,
};
use tokio::process::Command;

#[derive(Debug)]
pub struct Probe {
    pub landlock: Option<LandlockStatus>,
    pub read_only_bwrap_with_seccomp: bool,
}

pub async fn probe() -> Probe {
    // A restriction is permanent for the thread that calls restrict_self().
    // This short-lived thread must never return to a Tokio pool.
    let landlock = std::thread::Builder::new()
        .name("peer-read-only-landlock".into())
        .spawn(|| {
            let status = Ruleset::default()
                .handle_access(AccessFs::from_all(ABI::V10))
                .ok()?
                .create()
                .ok()?
                .restrict_self()
                .ok()?;
            Some(status.landlock)
        })
        .ok()
        .and_then(|thread| thread.join().ok())
        .flatten();
    let read_only_bwrap_with_seccomp =
        tokio::time::timeout(Duration::from_secs(2), namespace_probe())
            .await
            .ok()
            .flatten()
            .unwrap_or(false);
    Probe {
        landlock,
        read_only_bwrap_with_seccomp,
    }
}

async fn namespace_probe() -> Option<bool> {
    let launcher = super::super::linux_bwrap::trusted_bwrap()?;
    let stage = Path::new("/usr/bin/true").canonicalize().ok()?;
    if !stage.starts_with("/usr/bin") {
        return None;
    }
    // This allow set is specific to the fixed liveness probe and its loader.
    // Unreviewed ABIs, socket, clone, ptrace, mount, and io_uring fail closed.
    let mut calls = vec![
        libc::SYS_execve,
        libc::SYS_brk,
        libc::SYS_mmap,
        libc::SYS_mprotect,
        libc::SYS_munmap,
        libc::SYS_openat,
        libc::SYS_read,
        libc::SYS_write,
        libc::SYS_pread64,
        libc::SYS_close,
        libc::SYS_set_tid_address,
        libc::SYS_set_robust_list,
        libc::SYS_rseq,
        libc::SYS_prlimit64,
        libc::SYS_exit_group,
        libc::SYS_exit,
        libc::SYS_getrandom,
        libc::SYS_faccessat,
        libc::SYS_fstat,
        libc::SYS_statx,
    ];
    #[cfg(target_arch = "x86_64")]
    calls.extend([libc::SYS_arch_prctl, libc::SYS_access]);
    #[cfg(target_pointer_width = "64")]
    calls.push(libc::SYS_newfstatat);
    let filter = SeccompFilter::new(
        calls.into_iter().map(|n| (n as i64, vec![])).collect(),
        SeccompAction::Errno(1),
        SeccompAction::Allow,
        std::env::consts::ARCH.try_into().ok()?,
    )
    .ok()?;
    let program: BpfProgram = filter.try_into().ok()?;
    let mut fd = tempfile::tempfile().ok()?;
    for op in program {
        fd.write_all(&op.code.to_ne_bytes()).ok()?;
        fd.write_all(&[op.jt, op.jf]).ok()?;
        fd.write_all(&op.k.to_ne_bytes()).ok()?;
    }
    fd.rewind().ok()?;
    let mut command = Command::new(launcher);
    command
        .env_clear()
        .current_dir("/")
        .kill_on_drop(true)
        .stdin(fd)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .args([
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
        ]);
    for dir in ["/lib", "/lib64", "/usr/lib", "/usr/lib64"] {
        if Path::new(dir).is_dir() {
            command.args(["--ro-bind", dir, dir]);
        }
    }
    command
        .arg("--ro-bind")
        .arg(&stage)
        .arg(&stage)
        .args([
            "--dir",
            "/tmp",
            "--dir",
            "/workspace",
            "--chdir",
            "/workspace",
            "--remount-ro",
            "/",
            "--seccomp",
            "0",
            "--",
        ])
        .arg(stage);
    Some(command.status().await.ok()?.success())
}
