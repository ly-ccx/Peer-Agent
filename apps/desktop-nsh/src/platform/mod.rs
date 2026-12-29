//! Cross-platform native NSH shell entry points (macOS / Windows / Linux),
//! native application menu, global emergency-stop hotkey, `peer://` deep links,
//! dynamic macOS Dock icon, OS notifications, passive permissions probing,
//! and safe external editor / file-manager launcher.

pub mod deeplink;
pub mod dock;
pub mod editors;
pub mod hotkeys;
pub(crate) mod login;
pub mod menu;
pub mod notifications;
pub mod permissions;
pub(crate) mod subscription;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::configure_main_color_space;
#[cfg(target_os = "macos")]
pub(crate) use macos::r45_usage_activity_fixture;
#[cfg(target_os = "macos")]
pub use macos::run;
pub(crate) fn reduce_motion() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::reduce_motion()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::run;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::run;

/// Sets the macOS Dock icon from raw PNG bytes on the macOS main thread.
/// Safe no-op returning `false` on Windows and Linux.
#[cfg(target_os = "macos")]
pub fn set_macos_dock_icon_bytes(png_bytes: &[u8]) -> bool {
    macos::set_macos_dock_icon_bytes(png_bytes)
}

/// Safe no-op on non-macOS targets.
#[cfg(not(target_os = "macos"))]
pub fn set_macos_dock_icon_bytes(_png_bytes: &[u8]) -> bool {
    false
}

pub(crate) fn export_diagnostics(json: &str) -> std::io::Result<std::path::PathBuf> {
    use std::io::Write;
    let path = std::env::temp_dir().join(format!(
        "peer-diagnostics-{}-{}.json",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let mut file = std::fs::File::create_new(&path)?;
    file.write_all(json.as_bytes())?;
    file.sync_all()?;
    Ok(path)
}

/// Only inspect a path supplied in a native paste/drop. Core owns file ingestion.
pub(crate) fn selected_file_metadata(path: &std::path::Path) -> Option<std::fs::Metadata> {
    std::fs::metadata(path).ok()
}

/// Never sample the app window's effectiveAppearance as the system preference.
pub(crate) fn system_dark(_reported: bool) -> bool {
    #[cfg(target_os = "macos")]
    {
        use nsh_platform_macos::objc2_foundation::{NSString, NSUserDefaults};
        NSUserDefaults::standardUserDefaults()
            .stringForKey(&NSString::from_str("AppleInterfaceStyle"))
            .is_some_and(|v| v.to_string().eq_ignore_ascii_case("dark"))
    }
    #[cfg(target_os = "windows")]
    {
        windows_registry::CURRENT_USER
            .open(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
            .and_then(|k| k.get_u32("AppsUseLightTheme"))
            .map(|v| v == 0)
            .unwrap_or(_reported)
    }
    #[cfg(target_os = "linux")]
    {
        _reported
    }
}
