//! Passive read-only OS permission probing and macOS Full Disk Access drag-target
//! resolution (ADR 166 §4.1 #17, §5.3).
//!
//! Strictly passive at startup: uses read-only `fs::read_dir` on TCC-protected
//! directories so macOS NEVER pops up unsolicited Accessibility, Screen Recording,
//! or Full Disk Access prompts on launch. Opening System Settings happens ONLY when
//! the user explicitly clicks the action button in the Frost v2 FDA guide.

#![forbid(unsafe_code)]

use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

/// macOS System Settings deep link for Full Disk Access (user-triggered only).
pub const MACOS_FDA_SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles";

/// macOS System Settings deep link for Screen Recording (user-triggered only).
pub const MACOS_SCREEN_RECORDING_SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";

/// macOS System Settings deep link for Notifications (user-triggered only).
pub const MACOS_NOTIFICATIONS_SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.Notifications-Settings.extension";

/// Probe status of an individual OS capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PermissionState {
    Granted,
    Blocked,
    #[default]
    Unknown,
    Unsupported,
}

impl PermissionState {
    pub const fn label(self, zh: bool) -> &'static str {
        match (self, zh) {
            (Self::Granted, true) => "已授权",
            (Self::Granted, false) => "Granted",
            (Self::Blocked, true) => "待授权",
            (Self::Blocked, false) => "Action needed",
            (Self::Unknown, true) => "未判定",
            (Self::Unknown, false) => "Unverified",
            (Self::Unsupported, true) => "无需配置",
            (Self::Unsupported, false) => "Not required",
        }
    }
}

/// Resolved `.app` bundle / executable target that users drag into macOS Full Disk Access.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FdaDragTarget {
    pub ok: bool,
    pub app_path: String,
    pub display_name: String,
    pub is_packaged_app: bool,
}

/// One passive permission probe item rendered in Settings & FDA guide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OsPermissionItem {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub state: PermissionState,
    pub probed_path: Option<String>,
    pub settings_url: Option<String>,
}

/// Passive OS permission snapshot captured with zero system prompts.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OsPermissionSnapshot {
    pub platform: String,
    pub fda_state: PermissionState,
    pub screen_recording_state: PermissionState,
    pub notifications_state: PermissionState,
    pub items: Vec<OsPermissionItem>,
    pub drag_target: FdaDragTarget,
    /// Hard safety invariant: passive startup probe NEVER fires OS permission dialogs.
    pub prompted_os_dialog: bool,
}

impl OsPermissionSnapshot {
    pub fn fda_needs_attention(&self) -> bool {
        matches!(self.fda_state, PermissionState::Blocked)
    }
}

/// Standard macOS TCC-protected directories checked passively via `fs::read_dir`.
/// Mirrors `apps/desktop/electron/main/startup-os-permissions.mjs`.
pub fn list_fda_probe_paths(home_dir: &Path) -> Vec<PathBuf> {
    vec![
        home_dir
            .join("Library")
            .join("Application Support")
            .join("com.apple.TCC"),
        home_dir.join("Library").join("Safari"),
        home_dir.join("Library").join("Mail"),
        home_dir.join("Library").join("Cookies"),
        home_dir.join("Library").join("Accounts"),
        home_dir
            .join("Library")
            .join("Application Support")
            .join("CallHistoryDB"),
    ]
}

/// Result of passively probing a single protected directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirProbeOutcome {
    Readable,
    Missing,
    Blocked,
}

/// Performs a passive read-only `read_dir` probe without creating files or prompting TCC.
pub fn probe_protected_directory(path: &Path) -> DirProbeOutcome {
    match fs::read_dir(path) {
        Ok(_) => DirProbeOutcome::Readable,
        Err(err) if err.kind() == ErrorKind::NotFound => DirProbeOutcome::Missing,
        Err(_) => DirProbeOutcome::Blocked,
    }
}

/// Resolves the `.app` bundle path (or binary path in dev runs) to drag into macOS FDA.
pub fn resolve_fda_drag_target(platform: &str, current_exe: Option<&Path>) -> FdaDragTarget {
    if platform != "macos" && platform != "darwin" {
        return FdaDragTarget::default();
    }
    let Some(exe) = current_exe else {
        return FdaDragTarget::default();
    };
    let raw = exe.to_string_lossy();
    let marker = "/Contents/MacOS/";
    let bundle_path = if let Some(idx) = raw.rfind(marker) {
        PathBuf::from(&raw[..idx])
    } else {
        exe.parent().unwrap_or(exe).to_path_buf()
    };

    let file_name = bundle_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("Peer Agent");
    let display_name = file_name
        .strip_suffix(".app")
        .filter(|s| !s.is_empty())
        .unwrap_or("Peer Agent")
        .to_owned();
    let is_packaged_app = bundle_path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("app"));

    FdaDragTarget {
        ok: true,
        app_path: bundle_path.to_string_lossy().into_owned(),
        display_name,
        is_packaged_app,
    }
}

/// Passively probes OS permissions without triggering any system modal or TCC alert.
pub fn probe_os_permissions(
    platform: &str,
    home_dir: Option<&Path>,
    current_exe: Option<&Path>,
    notifications_state: PermissionState,
    zh: bool,
) -> OsPermissionSnapshot {
    let is_macos = platform == "macos" || platform == "darwin";
    if !is_macos {
        let items = vec![
            OsPermissionItem {
                id: "full-disk-access".to_owned(),
                title: if zh {
                    "完全磁盘访问".to_owned()
                } else {
                    "Full Disk Access".to_owned()
                },
                detail: if zh {
                    "当前平台无需单独配置 macOS 完全磁盘访问权限。".to_owned()
                } else {
                    "Full Disk Access configuration is only required on macOS.".to_owned()
                },
                state: PermissionState::Unsupported,
                probed_path: None,
                settings_url: None,
            },
            OsPermissionItem {
                id: "notifications".to_owned(),
                title: if zh {
                    "系统通知".to_owned()
                } else {
                    "System Notifications".to_owned()
                },
                detail: if zh {
                    "任务完成、需要你拍板与更新就绪时发送原生桌面提醒。".to_owned()
                } else {
                    "Delivers native alerts for completions, needs-you items, and updates."
                        .to_owned()
                },
                state: notifications_state,
                probed_path: None,
                settings_url: None,
            },
        ];
        return OsPermissionSnapshot {
            platform: platform.to_owned(),
            fda_state: PermissionState::Unsupported,
            screen_recording_state: PermissionState::Unsupported,
            notifications_state,
            items,
            drag_target: FdaDragTarget::default(),
            prompted_os_dialog: false,
        };
    }

    let mut any_readable = None::<PathBuf>;
    let mut any_blocked = None::<PathBuf>;

    if let Some(home) = home_dir {
        for candidate in list_fda_probe_paths(home) {
            match probe_protected_directory(&candidate) {
                DirProbeOutcome::Missing => {}
                DirProbeOutcome::Readable => {
                    if any_readable.is_none() {
                        any_readable = Some(candidate);
                    }
                }
                DirProbeOutcome::Blocked => {
                    if any_blocked.is_none() {
                        any_blocked = Some(candidate);
                    }
                }
            }
        }
    }

    let (fda_state, fda_path, fda_detail) = if let Some(path) = any_blocked {
        let display = path.to_string_lossy().into_owned();
        let detail = if zh {
            format!(
                "受保护目录（{display}）当前不可读取。请打开「系统设置 > 隐私与安全性 > 完全磁盘访问权限」，将 Peer Agent 拖入列表并勾选开启，然后重启应用。"
            )
        } else {
            format!(
                "Protected directory ({display}) is not readable yet. Open System Settings > Privacy & Security > Full Disk Access, drag Peer Agent into the list, enable it, and relaunch."
            )
        };
        (PermissionState::Blocked, Some(display), detail)
    } else if let Some(path) = any_readable {
        let display = path.to_string_lossy().into_owned();
        let detail = if zh {
            format!("已能只读访问系统受保护目录（{display}），Agent 工作区读写就绪。")
        } else {
            format!("Protected directories are readable ({display}); workspace access is ready.")
        };
        (PermissionState::Granted, Some(display), detail)
    } else {
        let detail = if zh {
            "未检测到常见受保护样本目录，启动阶段保持静默；若后续访问受限，可随时打开系统设置完成拖入授权。".to_owned()
        } else {
            "No common protected probe directories were present; startup stayed silent. Open System Settings later if needed.".to_owned()
        };
        (PermissionState::Unknown, None, detail)
    };

    // Public preflight only. Never request access during a status refresh.
    #[cfg(target_os = "macos")]
    let screen_recording_state = if objc2_core_graphics::CGPreflightScreenCaptureAccess() {
        PermissionState::Granted
    } else {
        PermissionState::Blocked
    };
    #[cfg(not(target_os = "macos"))]
    let screen_recording_state = PermissionState::Unknown;

    let items = vec![
        OsPermissionItem {
            id: "full-disk-access".to_owned(),
            title: if zh {
                "完全磁盘访问".to_owned()
            } else {
                "Full Disk Access".to_owned()
            },
            detail: fda_detail,
            state: fda_state,
            probed_path: fda_path,
            settings_url: Some(MACOS_FDA_SETTINGS_URL.to_owned()),
        },
        OsPermissionItem {
            id: "screen-recording".to_owned(),
            title: if zh {
                "屏幕录制（按需）".to_owned()
            } else {
                "Screen Recording (on demand)".to_owned()
            },
            detail: if zh {
                "仅在开启 Computer Use 桌面操控时按需使用，启动时不主动弹窗打扰。".to_owned()
            } else {
                "Used only when Computer Use is enabled; never requested at startup.".to_owned()
            },
            state: screen_recording_state,
            probed_path: None,
            settings_url: Some(MACOS_SCREEN_RECORDING_SETTINGS_URL.to_owned()),
        },
        OsPermissionItem {
            id: "notifications".to_owned(),
            title: if zh {
                "系统通知".to_owned()
            } else {
                "Notifications".to_owned()
            },
            detail: if zh {
                "任务完成、需要你拍板、审批请求与更新就绪时发送原生桌面提醒。".to_owned()
            } else {
                "Delivers native desktop alerts for task completions, approvals, and updates."
                    .to_owned()
            },
            state: notifications_state,
            probed_path: None,
            settings_url: Some(MACOS_NOTIFICATIONS_SETTINGS_URL.to_owned()),
        },
    ];

    OsPermissionSnapshot {
        platform: platform.to_owned(),
        fda_state,
        screen_recording_state,
        notifications_state,
        items,
        drag_target: resolve_fda_drag_target(platform, current_exe),
        prompted_os_dialog: false,
    }
}

/// Probes the current machine passively (zero OS modal prompts).
pub fn probe_current_os_permissions(
    notifications_state: PermissionState,
    zh: bool,
) -> OsPermissionSnapshot {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let exe = std::env::current_exe().ok();
    probe_os_permissions(
        std::env::consts::OS,
        home.as_deref(),
        exe.as_deref(),
        notifications_state,
        zh,
    )
}

use super::editors::{EditorPlatform, LaunchCommandSpec, plan_reveal_in_file_manager};
#[derive(Clone, Debug)]
pub(crate) enum GuideRequest {
    Probe(PermissionState, bool),
    Open(LaunchCommandSpec),
}
pub(crate) fn settings_request(platform: &str) -> Result<GuideRequest, ()> {
    if !matches!(platform, "macos" | "darwin") {
        return Err(());
    }
    Ok(GuideRequest::Open(LaunchCommandSpec {
        program: "/usr/bin/open".into(),
        args: vec![MACOS_FDA_SETTINGS_URL.into()],
    }))
}
pub(crate) fn reveal_request(s: &OsPermissionSnapshot) -> Result<GuideRequest, ()> {
    let platform = match s.platform.as_str() {
        "macos" | "darwin" => EditorPlatform::MacOs,
        "windows" => EditorPlatform::Windows,
        "linux" => EditorPlatform::Linux,
        _ => return Err(()),
    };
    let exe;
    let path = if !s.drag_target.ok || s.drag_target.app_path.is_empty() {
        exe = std::env::current_exe().map_err(|_| ())?;
        exe.to_str().ok_or(())?
    } else {
        &s.drag_target.app_path
    };
    plan_reveal_in_file_manager(path, false, platform)
        .map(GuideRequest::Open)
        .map_err(|_| ())
}
pub(crate) fn run_guide_request(
    request: GuideRequest,
) -> Result<Option<OsPermissionSnapshot>, String> {
    use std::process::{Command, Stdio};
    match request {
        GuideRequest::Probe(notifications, zh) => {
            Ok(Some(probe_current_os_permissions(notifications, zh)))
        }
        GuideRequest::Open(spec) => {
            let mut child = Command::new(spec.program)
                .args(spec.args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| e.to_string())?;
            let start = std::time::Instant::now();
            loop {
                if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                    return if status.success() {
                        Ok(None)
                    } else {
                        Err(status.to_string())
                    };
                }
                if start.elapsed() > std::time::Duration::from_secs(8) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("超时 / Timed out".into());
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_drag_target_extracts_macos_app_bundle() {
        let target = resolve_fda_drag_target(
            "macos",
            Some(Path::new(
                "/Applications/Peer Agent.app/Contents/MacOS/peer-desktop-nsh",
            )),
        );
        assert!(target.ok);
        assert!(target.is_packaged_app);
        assert_eq!(target.app_path, "/Applications/Peer Agent.app");
        assert_eq!(target.display_name, "Peer Agent");
    }

    #[test]
    fn passive_probe_never_triggers_os_dialog() {
        let tmp = std::env::temp_dir().join(format!("peer-fda-probe-{}", std::process::id()));
        let safari = tmp.join("Library").join("Safari");
        let _ = fs::create_dir_all(&safari);
        let snap = probe_os_permissions(
            "macos",
            Some(&tmp),
            Some(Path::new(
                "/Applications/Peer Agent.app/Contents/MacOS/peer-desktop-nsh",
            )),
            PermissionState::Granted,
            true,
        );
        assert!(!snap.prompted_os_dialog);
        assert_eq!(snap.fda_state, PermissionState::Granted);
        assert_eq!(snap.drag_target.display_name, "Peer Agent");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn non_macos_reports_unsupported_without_blocking() {
        let snap = probe_os_permissions("linux", None, None, PermissionState::Granted, false);
        assert!(!snap.prompted_os_dialog);
        assert!(!snap.fda_needs_attention());
        assert_eq!(snap.fda_state, PermissionState::Unsupported);
    }
}
