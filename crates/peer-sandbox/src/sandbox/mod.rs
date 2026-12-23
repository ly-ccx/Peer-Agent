#[cfg(target_os = "macos")]
use std::collections::BTreeMap;
use std::{collections::BTreeSet, ffi::OsString, net::SocketAddrV4, path::PathBuf, time::Duration};

#[cfg(target_os = "linux")]
mod linux_bwrap;
#[cfg(target_os = "macos")]
mod macos_seatbelt;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod runner;
mod windows;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxAvailability {
    /// Reserved for a platform adapter with evidence for the full Run contract.
    VerifiedFull,
    PartialOrUnavailable {
        reason: SandboxLimitation,
    },
    Unavailable {
        reason: SandboxLimitation,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxLimitation {
    SeatbeltSingleProcessOnly,
    BubblewrapNetworkRelayAndSeccompUnverified,
    WindowsJobOnly,
    LauncherUnavailable,
    KernelProbeFailed,
    UnsupportedPlatform,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetworkPolicy {
    NoNetwork,
    LoopbackProxyOnly { proxy_addr: SocketAddrV4 },
}

/// Scope supplied by a trusted host. Authentication stays with the egress
/// lease so configuration and diagnostics never need to copy a credential.
#[derive(Clone, Debug)]
pub struct SandboxSpec {
    pub workspace_root: PathBuf,
    pub private_tmp: PathBuf,
    pub writable_subdirectories: Vec<PathBuf>,
    pub read_only: Vec<PathBuf>,
    pub denied_paths: Vec<PathBuf>,
    pub network: NetworkPolicy,
    pub environment_allowlist: BTreeSet<OsString>,
}

impl SandboxSpec {
    /// Structural check performed before generating a profile. The host still
    /// owns the Worktree Claim and the adapter must enforce the final access.
    pub fn validate_paths(&self) -> std::io::Result<()> {
        use std::{
            io,
            path::{Component, Path},
        };
        fn canonical(path: &Path) -> io::Result<bool> {
            Ok(path.is_absolute()
                && path.parent().is_some()
                && path.canonicalize()?.as_os_str() == path.as_os_str())
        }
        fn unambiguous_absolute(path: &Path) -> bool {
            path.is_absolute()
                && !path
                    .components()
                    .any(|part| matches!(part, Component::CurDir | Component::ParentDir))
        }

        if !canonical(&self.workspace_root)?
            || !canonical(&self.private_tmp)?
            || !self.workspace_root.is_dir()
            || !self.private_tmp.is_dir()
            || self.workspace_root.starts_with(&self.private_tmp)
            || self.private_tmp.starts_with(&self.workspace_root)
        {
            return Err(io::Error::other(
                "sandbox roots must be canonical, disjoint directories",
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if std::fs::metadata(&self.private_tmp)?.permissions().mode() & 0o077 != 0 {
                return Err(io::Error::other("sandbox temporary root is not private"));
            }
        }
        for root in &self.writable_subdirectories {
            if !canonical(root)? || !root.starts_with(&self.workspace_root) || !root.is_dir() {
                return Err(io::Error::other("sandbox writable root escapes workspace"));
            }
        }
        for root in &self.read_only {
            if !canonical(root)? {
                return Err(io::Error::other("sandbox read root is not canonical"));
            }
        }
        if self
            .denied_paths
            .iter()
            .any(|path| !unambiguous_absolute(path))
            || matches!(self.network, NetworkPolicy::LoopbackProxyOnly { proxy_addr }
              if *proxy_addr.ip() != std::net::Ipv4Addr::LOCALHOST || proxy_addr.port() == 0)
        {
            return Err(io::Error::other(
                "invalid sandbox denied path or proxy endpoint",
            ));
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    fn environment(&self, inherited: BTreeMap<OsString, OsString>) -> BTreeMap<OsString, OsString> {
        // A fixed set of passive values is intentional: interpreter, loader,
        // Git, network, credential and configuration variables must stay out.
        let mut environment: BTreeMap<_, _> = inherited
            .into_iter()
            .filter(|(key, _)| {
                self.environment_allowlist.contains(key)
                    && matches!(key.to_str(), Some("LANG" | "LC_ALL" | "LC_CTYPE" | "TZ"))
            })
            .collect();
        environment.insert("PATH".into(), "/usr/bin:/bin".into());
        environment.insert("HOME".into(), self.private_tmp.clone().into_os_string());
        environment.insert("TMPDIR".into(), self.private_tmp.clone().into_os_string());
        environment
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunExit {
    Exited { success: bool, code: Option<i32> },
    TimedOut,
    Cancelled,
}

#[derive(Debug)]
pub struct SandboxRunReceipt {
    pub pid: Option<u32>,
    pub exit: RunExit,
    pub stopped_confirmed: bool,
    pub elapsed: Duration,
    pub stop_elapsed: Option<Duration>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub output_truncated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeCase {
    WritableRoots,
    OutsideWrite,
    SymlinkWrite,
    SensitiveRead,
    Environment,
    DirectNetwork,
    ForkDenied,
    Timeout,
    Cancel,
}

#[derive(Debug, serde::Serialize)]
pub struct SandboxProbe {
    pub availability: SandboxAvailability,
    pub passed: BTreeSet<ProbeCase>,
    /// Measured only for a confirmed stopped workload in a sealed process.
    pub cancel_stop_micros: Option<u128>,
}

/// The public adapter currently exposes fixed synthetic probes. Giving it a
/// raw command requires the host launch permit and a fully verified adapter.
pub struct OsExecutionSandbox;

impl OsExecutionSandbox {
    pub async fn probe() -> SandboxProbe {
        #[cfg(target_os = "macos")]
        return macos_seatbelt::probe_macos_seatbelt().await;
        #[cfg(target_os = "linux")]
        return linux_bwrap::probe().await;
        #[cfg(target_os = "windows")]
        return SandboxProbe {
            availability: windows::availability(),
            passed: BTreeSet::new(),
            cancel_stop_micros: None,
        };
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        SandboxProbe {
            availability: SandboxAvailability::Unavailable {
                reason: SandboxLimitation::UnsupportedPlatform,
            },
            passed: BTreeSet::new(),
            cancel_stop_micros: None,
        }
    }
}

/// Windows currently discloses the supported containment tier and refuses
/// sandbox launch until a verified AppContainer and network adapter exists.
pub fn windows_availability() -> SandboxAvailability {
    windows::availability()
}
pub mod read_only;
pub mod readonly_kernel;
