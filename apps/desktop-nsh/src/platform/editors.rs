//! Safe cross-platform external editor detection, preference memory, and path reveal
//! (`editor-launch-service.mjs` + `open-path-application-service.mjs` pure-Rust port).
//!
//! Security invariants (ADR 166):
//! - `#![forbid(unsafe_code)]`;
//! - ZERO shell interpolation (`sh -c`, `cmd /C`, `powershell -Command` strictly banned);
//! - Every subprocess uses `std::process::Command::new(program).args(args)` directly;
//! - Rejects empty paths, relative paths, NUL bytes, and ASCII control characters.

#![forbid(unsafe_code)]

use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

const DETECT_CACHE_TTL: Duration = Duration::from_secs(60);

/// Target desktop OS for cross-platform editor probing and command planning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EditorPlatform {
    MacOs,
    Windows,
    Linux,
}

impl EditorPlatform {
    pub const fn current() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::MacOs
        }
        #[cfg(windows)]
        {
            Self::Windows
        }
        #[cfg(all(not(target_os = "macos"), not(windows)))]
        {
            Self::Linux
        }
    }

    pub const fn reveal_label(self, is_zh: bool) -> &'static str {
        match (self, is_zh) {
            (Self::MacOs, true) => "在访达中显示",
            (Self::MacOs, false) => "Reveal in Finder",
            (Self::Windows, true) => "在资源管理器中显示",
            (Self::Windows, false) => "Reveal in File Explorer",
            (Self::Linux, true) => "在文件管理器中显示",
            (Self::Linux, false) => "Show in File Manager",
        }
    }
}

/// Detected local editor entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledEditor {
    pub id: String,
    pub name: String,
    pub executable_or_app: String,
    pub bundle_id: Option<String>,
    pub platform: EditorPlatform,
}

/// Pure, shell-free argv command plan ready for `std::process::Command`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchCommandSpec {
    pub program: String,
    pub args: Vec<String>,
}

/// Validation / execution errors returned by external editor & reveal actions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditorLaunchError {
    EmptyPath,
    IllegalControlChar,
    NotAbsolute,
    EditorNotFound(String),
    SpawnFailed(String),
}

impl std::fmt::Display for EditorLaunchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyPath => write!(f, "target path is empty"),
            Self::IllegalControlChar => write!(f, "target path contains NUL or control characters"),
            Self::NotAbsolute => write!(f, "target path must be absolute"),
            Self::EditorNotFound(id) => write!(f, "editor not installed: {id}"),
            Self::SpawnFailed(msg) => write!(f, "failed launching external process: {msg}"),
        }
    }
}

impl std::error::Error for EditorLaunchError {}

/// Validates `raw_path` for `platform`, rejecting empty strings, NUL bytes,
/// control characters (`<= 0x1F` or `0x7F`), and relative paths.
pub fn validate_target_path(
    raw_path: &str,
    platform: EditorPlatform,
) -> Result<String, EditorLaunchError> {
    if raw_path.trim().is_empty() {
        return Err(EditorLaunchError::EmptyPath);
    }
    if raw_path
        .chars()
        .any(|c| c == '\0' || (c as u32) <= 0x1F || (c as u32) == 0x7F)
    {
        return Err(EditorLaunchError::IllegalControlChar);
    }
    let is_abs = match platform {
        EditorPlatform::Windows => {
            let b = raw_path.as_bytes();
            let drive = b.len() >= 3
                && b[0].is_ascii_alphabetic()
                && b[1] == b':'
                && (b[2] == b'\\' || b[2] == b'/');
            let unc = raw_path.starts_with("\\\\");
            drive || unc
        }
        EditorPlatform::MacOs | EditorPlatform::Linux => raw_path.starts_with('/'),
    };
    if !is_abs {
        return Err(EditorLaunchError::NotAbsolute);
    }
    Ok(raw_path.to_owned())
}

/// Resolves parent directory for file paths (or returns path itself when already a directory).
pub fn resolve_parent_dir(target: &str, is_dir: bool, platform: EditorPlatform) -> String {
    if is_dir {
        return target.to_owned();
    }
    match platform {
        EditorPlatform::Windows => {
            if let Some(idx) = target.rfind(['\\', '/']) {
                if idx <= 2 && target.as_bytes().get(1) == Some(&b':') {
                    return format!("{}\\", &target[..2]);
                }
                return target[..idx].to_owned();
            }
            target.to_owned()
        }
        EditorPlatform::MacOs | EditorPlatform::Linux => Path::new(target)
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "/".to_owned()),
    }
}

/// Builds a pure argv-only [`LaunchCommandSpec`] to open `target_path` in `editor`.
/// Strictly zero shell invocation or string interpolation.
pub fn plan_editor_launch(
    editor: &InstalledEditor,
    target_path: &str,
) -> Result<LaunchCommandSpec, EditorLaunchError> {
    let valid = validate_target_path(target_path, editor.platform)?;
    let spec = match editor.platform {
        EditorPlatform::MacOs => {
            let args = if let Some(ref bundle) = editor.bundle_id
                && !bundle.trim().is_empty()
            {
                vec!["-b".to_owned(), bundle.clone(), valid]
            } else {
                vec!["-a".to_owned(), editor.executable_or_app.clone(), valid]
            };
            LaunchCommandSpec {
                program: "/usr/bin/open".to_owned(),
                args,
            }
        }
        EditorPlatform::Windows => {
            if editor.id == "windows-terminal" {
                LaunchCommandSpec {
                    program: editor.executable_or_app.clone(),
                    args: vec!["-d".to_owned(), valid],
                }
            } else {
                LaunchCommandSpec {
                    program: editor.executable_or_app.clone(),
                    args: vec![valid],
                }
            }
        }
        EditorPlatform::Linux => LaunchCommandSpec {
            program: editor.executable_or_app.clone(),
            args: vec![valid],
        },
    };
    Ok(spec)
}

/// Builds a pure argv-only [`LaunchCommandSpec`] to reveal `target_path` in the OS file manager:
/// - macOS: `/usr/bin/open -R <path>`
/// - Windows: `explorer.exe /select,<path>`
/// - Linux: `xdg-open <parent_dir>`
pub fn plan_reveal_in_file_manager(
    target_path: &str,
    is_dir: bool,
    platform: EditorPlatform,
) -> Result<LaunchCommandSpec, EditorLaunchError> {
    let valid = validate_target_path(target_path, platform)?;
    let spec = match platform {
        EditorPlatform::MacOs => LaunchCommandSpec {
            program: "/usr/bin/open".to_owned(),
            args: vec!["-R".to_owned(), valid],
        },
        EditorPlatform::Windows => LaunchCommandSpec {
            program: "explorer.exe".to_owned(),
            args: vec![format!("/select,{valid}")],
        },
        EditorPlatform::Linux => {
            let dir = resolve_parent_dir(&valid, is_dir, platform);
            LaunchCommandSpec {
                program: "xdg-open".to_owned(),
                args: vec![dir],
            }
        }
    };
    Ok(spec)
}

/// Spawns a pre-validated [`LaunchCommandSpec`] directly via `std::process::Command`
/// with detached stdio (zero shell wrapper).
pub fn execute_launch_spec(spec: &LaunchCommandSpec) -> Result<(), EditorLaunchError> {
    Command::new(&spec.program)
        .args(&spec.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|err| EditorLaunchError::SpawnFailed(err.to_string()))
}

/// Probes installed editors for a given OS using an injectable existence predicate
/// (allows deterministic unit testing across all three OSes).
pub fn detect_editors_with<F>(
    platform: EditorPlatform,
    home: Option<&str>,
    local_app_data: Option<&str>,
    program_files: Option<&str>,
    path_env: Option<&str>,
    exists: F,
) -> Vec<InstalledEditor>
where
    F: Fn(&str) -> bool,
{
    let mut found = Vec::new();
    match platform {
        EditorPlatform::MacOs => {
            let candidates: &[(&str, &str, &str, Option<&str>)] = &[
                (
                    "vscode",
                    "Visual Studio Code",
                    "Visual Studio Code.app",
                    Some("com.microsoft.VSCode"),
                ),
                (
                    "cursor",
                    "Cursor",
                    "Cursor.app",
                    Some("com.todesktop.230313mzl4w4u92"),
                ),
                ("zed", "Zed", "Zed.app", Some("dev.zed.Zed")),
                ("xcode", "Xcode", "Xcode.app", Some("com.apple.dt.Xcode")),
                (
                    "sublime-text",
                    "Sublime Text",
                    "Sublime Text.app",
                    Some("com.sublimetext.4"),
                ),
                (
                    "terminal",
                    "Terminal",
                    "Utilities/Terminal.app",
                    Some("com.apple.Terminal"),
                ),
            ];
            let mut bases = vec![
                "/Applications".to_owned(),
                "/System/Applications".to_owned(),
            ];
            if let Some(h) = home.filter(|s| !s.trim().is_empty()) {
                bases.push(format!("{}/Applications", h.trim_end_matches('/')));
            }
            for &(id, name, app_rel, bundle) in candidates {
                for base in &bases {
                    let full = format!("{base}/{app_rel}");
                    if exists(&full) {
                        found.push(InstalledEditor {
                            id: id.to_owned(),
                            name: name.to_owned(),
                            executable_or_app: full,
                            bundle_id: bundle.map(str::to_owned),
                            platform,
                        });
                        break;
                    }
                }
            }
        }
        EditorPlatform::Windows => {
            let candidates: &[(&str, &str, &[&str])] = &[
                (
                    "vscode",
                    "Visual Studio Code",
                    &[
                        r"Programs\Microsoft VS Code\Code.exe",
                        r"Microsoft VS Code\Code.exe",
                    ],
                ),
                (
                    "cursor",
                    "Cursor",
                    &[r"Programs\cursor\Cursor.exe", r"cursor\Cursor.exe"],
                ),
                (
                    "windows-terminal",
                    "Windows Terminal",
                    &[r"Microsoft\WindowsApps\wt.exe"],
                ),
                (
                    "sublime-text",
                    "Sublime Text",
                    &[r"Sublime Text\sublime_text.exe"],
                ),
                (
                    "notepad-plus-plus",
                    "Notepad++",
                    &[r"Notepad++\notepad++.exe"],
                ),
            ];
            let mut bases: Vec<&str> = Vec::new();
            if let Some(v) = local_app_data.filter(|s| !s.trim().is_empty()) {
                bases.push(v);
            }
            if let Some(v) = program_files.filter(|s| !s.trim().is_empty()) {
                bases.push(v);
            }
            for &(id, name, rels) in candidates {
                let mut hit: Option<String> = None;
                'outer: for base in &bases {
                    let trimmed = base.trim_end_matches(['\\', '/']);
                    for rel in rels {
                        let full = format!("{trimmed}\\{rel}");
                        if exists(&full) {
                            hit = Some(full);
                            break 'outer;
                        }
                    }
                }
                if let Some(exe) = hit {
                    found.push(InstalledEditor {
                        id: id.to_owned(),
                        name: name.to_owned(),
                        executable_or_app: exe,
                        bundle_id: None,
                        platform,
                    });
                }
            }
        }
        EditorPlatform::Linux => {
            let candidates: &[(&str, &str, &str)] = &[
                ("vscode", "Visual Studio Code", "code"),
                ("cursor", "Cursor", "cursor"),
                ("zed", "Zed", "zed"),
                ("sublime-text", "Sublime Text", "subl"),
            ];
            let dirs: Vec<&str> = path_env
                .unwrap_or("/usr/local/bin:/usr/bin")
                .split(':')
                .filter(|d| !d.trim().is_empty())
                .collect();
            for &(id, name, bin) in candidates {
                for dir in &dirs {
                    let full = format!("{}/{bin}", dir.trim_end_matches('/'));
                    if exists(&full) {
                        found.push(InstalledEditor {
                            id: id.to_owned(),
                            name: name.to_owned(),
                            executable_or_app: full,
                            bundle_id: None,
                            platform,
                        });
                        break;
                    }
                }
            }
        }
    }
    found
}

/// Process-local editor detection cache + user preferred editor store.
struct EditorServiceCache {
    detected: Option<(Instant, Vec<InstalledEditor>)>,
    preferred_editor_id: Option<String>,
}

static EDITOR_CACHE: OnceLock<Mutex<EditorServiceCache>> = OnceLock::new();

fn cache_cell() -> &'static Mutex<EditorServiceCache> {
    EDITOR_CACHE.get_or_init(|| {
        Mutex::new(EditorServiceCache {
            detected: None,
            preferred_editor_id: None,
        })
    })
}

/// Returns cached local installed editors (refreshing every 60s).
pub fn detect_installed_editors() -> Vec<InstalledEditor> {
    if let Ok(guard) = cache_cell().lock()
        && let Some((at, ref list)) = guard.detected
        && at.elapsed() < DETECT_CACHE_TTL
    {
        return list.clone();
    }

    let platform = EditorPlatform::current();
    let home = std::env::var("HOME").ok();
    let local_app_data = std::env::var("LOCALAPPDATA").ok();
    let program_files = std::env::var("ProgramFiles").ok();
    let path_env = std::env::var("PATH").ok();

    let found = detect_editors_with(
        platform,
        home.as_deref(),
        local_app_data.as_deref(),
        program_files.as_deref(),
        path_env.as_deref(),
        |p| PathBuf::from(p).exists(),
    );

    if let Ok(mut guard) = cache_cell().lock() {
        guard.detected = Some((Instant::now(), found.clone()));
    }
    found
}

/// Remembers the user's preferred external editor ID for `OpenTargetSplitButton`.
pub fn set_preferred_editor_id(editor_id: impl Into<String>) {
    if let Ok(mut guard) = cache_cell().lock() {
        guard.preferred_editor_id = Some(editor_id.into());
    }
}

/// Reads the user's preferred external editor ID, falling back to the first detected editor.
pub fn resolve_preferred_editor(editors: &[InstalledEditor]) -> Option<InstalledEditor> {
    let saved = cache_cell()
        .lock()
        .ok()
        .and_then(|g| g.preferred_editor_id.clone());
    if let Some(ref id) = saved
        && let Some(found) = editors.iter().find(|e| e.id == *id)
    {
        return Some(found.clone());
    }
    editors.first().cloned()
}

/// Launches `target_path` in the requested (or preferred) installed editor cleanly.
pub fn launch_in_editor(
    editor_id: Option<&str>,
    target_path: &str,
) -> Result<String, EditorLaunchError> {
    let editors = detect_installed_editors();
    let chosen = match editor_id {
        Some(id) => editors
            .iter()
            .find(|e| e.id == id)
            .cloned()
            .ok_or_else(|| EditorLaunchError::EditorNotFound(id.to_owned()))?,
        None => resolve_preferred_editor(&editors)
            .ok_or_else(|| EditorLaunchError::EditorNotFound("default".to_owned()))?,
    };
    let spec = plan_editor_launch(&chosen, target_path)?;
    execute_launch_spec(&spec)?;
    set_preferred_editor_id(&chosen.id);
    Ok(chosen.id)
}

/// Reveals `target_path` in Finder / Explorer / Linux file manager with zero shell execution.
pub fn reveal_in_file_manager(target_path: &str) -> Result<(), EditorLaunchError> {
    let is_dir = Path::new(target_path).is_dir();
    let spec = plan_reveal_in_file_manager(target_path, is_dir, EditorPlatform::current())?;
    execute_launch_spec(&spec)
}

/// Deterministic fallback editor list for offline verification fixtures / Headless tests.
pub fn fallback_demo_editors(platform: EditorPlatform) -> Vec<InstalledEditor> {
    match platform {
        EditorPlatform::MacOs => vec![
            InstalledEditor {
                id: "cursor".to_owned(),
                name: "Cursor".to_owned(),
                executable_or_app: "/Applications/Cursor.app".to_owned(),
                bundle_id: Some("com.todesktop.230313mzl4w4u92".to_owned()),
                platform,
            },
            InstalledEditor {
                id: "vscode".to_owned(),
                name: "Visual Studio Code".to_owned(),
                executable_or_app: "/Applications/Visual Studio Code.app".to_owned(),
                bundle_id: Some("com.microsoft.VSCode".to_owned()),
                platform,
            },
            InstalledEditor {
                id: "zed".to_owned(),
                name: "Zed".to_owned(),
                executable_or_app: "/Applications/Zed.app".to_owned(),
                bundle_id: Some("dev.zed.Zed".to_owned()),
                platform,
            },
        ],
        EditorPlatform::Windows => vec![
            InstalledEditor {
                id: "vscode".to_owned(),
                name: "Visual Studio Code".to_owned(),
                executable_or_app: r"C:\Program Files\Microsoft VS Code\Code.exe".to_owned(),
                bundle_id: None,
                platform,
            },
            InstalledEditor {
                id: "cursor".to_owned(),
                name: "Cursor".to_owned(),
                executable_or_app: r"C:\Users\dev\AppData\Local\Programs\cursor\Cursor.exe"
                    .to_owned(),
                bundle_id: None,
                platform,
            },
        ],
        EditorPlatform::Linux => vec![
            InstalledEditor {
                id: "vscode".to_owned(),
                name: "Visual Studio Code".to_owned(),
                executable_or_app: "/usr/bin/code".to_owned(),
                bundle_id: None,
                platform,
            },
            InstalledEditor {
                id: "zed".to_owned(),
                name: "Zed".to_owned(),
                executable_or_app: "/usr/local/bin/zed".to_owned(),
                bundle_id: None,
                platform,
            },
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_plans_never_use_shell_and_preserve_injection_metacharacters_as_literal_argv() {
        let hostile_posix = "/tmp/my \"quoted\"; $(rm -rf /); `id` & space/file.rs";
        let mac_editor = InstalledEditor {
            id: "vscode".to_owned(),
            name: "Visual Studio Code".to_owned(),
            executable_or_app: "/Applications/Visual Studio Code.app".to_owned(),
            bundle_id: Some("com.microsoft.VSCode".to_owned()),
            platform: EditorPlatform::MacOs,
        };
        let mac_plan = plan_editor_launch(&mac_editor, hostile_posix).expect("mac plan");
        assert_eq!(mac_plan.program, "/usr/bin/open");
        assert_eq!(
            mac_plan.args,
            vec!["-b", "com.microsoft.VSCode", hostile_posix]
        );
        assert!(!mac_plan.program.contains("sh"));

        let mac_reveal =
            plan_reveal_in_file_manager(hostile_posix, false, EditorPlatform::MacOs).expect("rev");
        assert_eq!(mac_reveal.program, "/usr/bin/open");
        assert_eq!(mac_reveal.args, vec!["-R", hostile_posix]);

        let hostile_win = r#"C:\Users\dev\my "dir" & $(whoami); test\file.rs"#;
        let win_editor = InstalledEditor {
            id: "cursor".to_owned(),
            name: "Cursor".to_owned(),
            executable_or_app: r"C:\Programs\cursor\Cursor.exe".to_owned(),
            bundle_id: None,
            platform: EditorPlatform::Windows,
        };
        let win_plan = plan_editor_launch(&win_editor, hostile_win).expect("win plan");
        assert_eq!(win_plan.program, r"C:\Programs\cursor\Cursor.exe");
        assert_eq!(win_plan.args, vec![hostile_win]);
        assert!(!win_plan.program.to_ascii_lowercase().contains("cmd"));

        let win_reveal =
            plan_reveal_in_file_manager(hostile_win, false, EditorPlatform::Windows).expect("rev");
        assert_eq!(win_reveal.program, "explorer.exe");
        assert_eq!(win_reveal.args, vec![format!("/select,{hostile_win}")]);

        let linux_reveal =
            plan_reveal_in_file_manager(hostile_posix, false, EditorPlatform::Linux).expect("rev");
        assert_eq!(linux_reveal.program, "xdg-open");
        assert_eq!(
            linux_reveal.args,
            vec!["/tmp/my \"quoted\"; $(rm -rf /); `id` & space"]
        );
    }

    #[test]
    fn validator_rejects_empty_nul_control_chars_and_relative_paths() {
        assert_eq!(
            validate_target_path("", EditorPlatform::MacOs),
            Err(EditorLaunchError::EmptyPath)
        );
        assert_eq!(
            validate_target_path("   ", EditorPlatform::MacOs),
            Err(EditorLaunchError::EmptyPath)
        );
        assert_eq!(
            validate_target_path("/tmp/a\0b", EditorPlatform::MacOs),
            Err(EditorLaunchError::IllegalControlChar)
        );
        assert_eq!(
            validate_target_path("/tmp/a\nb", EditorPlatform::Linux),
            Err(EditorLaunchError::IllegalControlChar)
        );
        assert_eq!(
            validate_target_path("relative/path.rs", EditorPlatform::MacOs),
            Err(EditorLaunchError::NotAbsolute)
        );
        assert_eq!(
            validate_target_path("relative\\path.rs", EditorPlatform::Windows),
            Err(EditorLaunchError::NotAbsolute)
        );
    }

    #[test]
    fn cross_platform_editor_detection_probes_macos_windows_and_linux() {
        let mac = detect_editors_with(
            EditorPlatform::MacOs,
            Some("/Users/dev"),
            None,
            None,
            None,
            |p| p == "/Applications/Cursor.app" || p == "/Users/dev/Applications/Zed.app",
        );
        assert_eq!(mac.len(), 2);
        assert_eq!(mac[0].id, "cursor");
        assert_eq!(mac[1].id, "zed");

        let win = detect_editors_with(
            EditorPlatform::Windows,
            None,
            Some(r"C:\Users\dev\AppData\Local"),
            Some(r"C:\Program Files"),
            None,
            |p| p.ends_with(r"Microsoft VS Code\Code.exe") || p.ends_with(r"WindowsApps\wt.exe"),
        );
        assert_eq!(win.len(), 2);
        assert_eq!(win[0].id, "vscode");
        assert_eq!(win[1].id, "windows-terminal");

        let linux = detect_editors_with(
            EditorPlatform::Linux,
            None,
            None,
            None,
            Some("/usr/local/bin:/usr/bin"),
            |p| p == "/usr/bin/code" || p == "/usr/local/bin/zed",
        );
        assert_eq!(linux.len(), 2);
        assert_eq!(linux[0].id, "vscode");
        assert_eq!(linux[1].id, "zed");
    }
}
