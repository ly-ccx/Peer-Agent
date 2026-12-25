//! Read/write TUI theme & locale preferences in `<PEER_AGENT_HOME>/settings.json`.
//!
//! Strictly read-only on open (never writes files when `settings.json` is absent)
//! and preserves all unrelated/Desktop keys during atomic updates.

use peer_protocol::LocalAccessLevel;
use peer_tui::{DARK_PALETTE, LIGHT_PALETTE, ThemeMode, ThemeScheme, TuiLocale, TuiPalette};
use serde_json::{Map, Value};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::terminal) struct TerminalPreferences {
    pub mode: ThemeMode,
    pub scheme: ThemeScheme,
    pub locale: TuiLocale,
    pub local_access_level: LocalAccessLevel,
}

fn parse_selectable_access_level(raw: &str) -> LocalAccessLevel {
    match raw.trim() {
        "session_local" => LocalAccessLevel::SessionLocal,
        "full_local" => LocalAccessLevel::FullLocal,
        _ => LocalAccessLevel::AskBeforeLocal,
    }
}

impl TerminalPreferences {
    pub fn palette(&self) -> &'static TuiPalette {
        match self.scheme {
            ThemeScheme::Dark => &DARK_PALETTE,
            ThemeScheme::Light => &LIGHT_PALETTE,
        }
    }
}

fn settings_path(home: &Path) -> PathBuf {
    home.join("settings.json")
}

pub(in crate::terminal) fn detect_system_scheme() -> ThemeScheme {
    if cfg!(target_os = "macos")
        && let Ok(out) = Command::new("/usr/bin/defaults")
            .args(["read", "-g", "AppleInterfaceStyle"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
    {
        return if out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "Dark" {
            ThemeScheme::Dark
        } else {
            ThemeScheme::Light
        };
    }

    if let Ok(cfg) = std::env::var("COLORFGBG")
        && let Some(bg_str) = cfg.rsplit(';').next()
        && let Ok(bg) = bg_str.trim().parse::<u8>()
    {
        return if bg < 8 {
            ThemeScheme::Dark
        } else {
            ThemeScheme::Light
        };
    }

    ThemeScheme::Dark
}

pub(in crate::terminal) fn resolve_scheme(mode: ThemeMode) -> ThemeScheme {
    match mode {
        ThemeMode::Dark => ThemeScheme::Dark,
        ThemeMode::Light => ThemeScheme::Light,
        ThemeMode::System => detect_system_scheme(),
    }
}

/// Strictly read-only preference load (defaults to `Dark`, `ZhCn`, and `AskBeforeLocal` when absent).
pub(in crate::terminal) fn load_preferences(home: &Path) -> TerminalPreferences {
    let mut mode = ThemeMode::Dark;
    let mut locale = TuiLocale::ZhCn;
    let mut local_access_level = LocalAccessLevel::AskBeforeLocal;

    if let Ok(raw) = fs::read_to_string(settings_path(home))
        && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&raw)
    {
        if let Some(m) = map
            .get("themeMode")
            .and_then(Value::as_str)
            .and_then(ThemeMode::parse)
        {
            mode = m;
        }
        if let Some(l) = map
            .get("language")
            .and_then(Value::as_str)
            .and_then(TuiLocale::parse)
        {
            locale = l;
        }
        if let Some(access) = map.get("localAccessLevel").and_then(Value::as_str) {
            local_access_level = parse_selectable_access_level(access);
        }
    }

    TerminalPreferences {
        mode,
        scheme: resolve_scheme(mode),
        locale,
        local_access_level,
    }
}

fn update_settings_key(home: &Path, key: &str, value: Value) -> io::Result<()> {
    let path = settings_path(home);
    fs::create_dir_all(home)?;
    let lock =
        peer_store::DirectoryLock::acquire_settings(home, std::time::Duration::from_millis(750))
            .map_err(io::Error::other)?;
    let mut map = match fs::read_to_string(&path) {
        Ok(raw) => match serde_json::from_str::<Value>(&raw) {
            Ok(Value::Object(obj)) => obj,
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "settings.json is corrupt; refusing to overwrite",
                ));
            }
        },
        Err(err) if err.kind() == io::ErrorKind::NotFound => Map::new(),
        Err(err) => return Err(err),
    };

    map.insert(key.to_owned(), value);
    let encoded = serde_json::to_string_pretty(&Value::Object(map)).map_err(io::Error::other)?;
    lock.replace_file(&path, format!("{encoded}\n").as_bytes())
        .map_err(io::Error::other)
}

pub(in crate::terminal) fn save_theme_mode(
    home: &Path,
    mode: ThemeMode,
) -> io::Result<ThemeScheme> {
    update_settings_key(home, "themeMode", Value::String(mode.as_str().to_owned()))?;
    Ok(resolve_scheme(mode))
}

pub(in crate::terminal) fn save_locale(home: &Path, locale: TuiLocale) -> io::Result<()> {
    update_settings_key(home, "language", Value::String(locale.as_str().to_owned()))
}

pub(in crate::terminal) fn save_local_access_level(
    home: &Path,
    level: LocalAccessLevel,
) -> io::Result<()> {
    let selectable = match level {
        LocalAccessLevel::RestrictedLocal => LocalAccessLevel::AskBeforeLocal,
        other => other,
    };
    update_settings_key(
        home,
        "localAccessLevel",
        Value::String(selectable.as_str().to_owned()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn theme_locale_memory_and_global_bot_preferences_share_the_settings_lock() {
        use peer_project_agent::{
            GlobalBotPreferencesPatch, NativeProjectHost, global_bot_preferences,
            memory::policy::{PolicyPatch, PolicyRevisions},
            update_global_bot_preferences,
        };
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("data");
        let folder = dir.path().join("project");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir(&folder).unwrap();
        let host = NativeProjectHost::new(&home, "test", None).unwrap();
        let (entry, _) = host.bind_workspace(&folder, None).unwrap();
        fs::write(home.join("settings.json"), r#"{"future":{"value":3}}"#).unwrap();
        let before = host.memory_policy(&entry.workspace_id);
        let barrier = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            let reader = scope.spawn(|| {
                barrier.wait();
                for _ in 0..200 {
                    let raw = fs::read(settings_path(&home)).unwrap();
                    let settings: Value = serde_json::from_slice(&raw).unwrap();
                    assert_eq!(settings["future"]["value"], 3);
                }
            });
            let theme = scope.spawn(|| {
                barrier.wait();
                for _ in 0..10 {
                    save_theme_mode(&home, ThemeMode::Light).unwrap();
                    save_locale(&home, TuiLocale::EnUs).unwrap();
                }
            });
            let prefs = scope.spawn(|| {
                barrier.wait();
                for _ in 0..30 {
                    let prefs = global_bot_preferences(&home).unwrap();
                    match update_global_bot_preferences(
                        &home,
                        GlobalBotPreferencesPatch {
                            visible: Some(false),
                            pinned: Some(false),
                            expected_revision: prefs.revision,
                        },
                    ) {
                        Ok(_) => return,
                        Err(error)
                            if error.code == "SETTINGS_CONFLICT"
                                || error.code == "STORE_LOCK_BUSY" =>
                        {
                            continue;
                        }
                        Err(error) => panic!("{error}"),
                    }
                }
                panic!("preference CAS did not settle");
            });
            let memory = scope.spawn(|| {
                barrier.wait();
                let mut revision = before.settings_revision;
                for _ in 0..30 {
                    let result = host.apply_memory_policy(
                        &entry.workspace_id,
                        &PolicyPatch {
                            global_enabled: Some(false),
                            ..Default::default()
                        },
                        &PolicyRevisions {
                            settings_revision: Some(revision),
                            profile_revision: None,
                        },
                    );
                    if result.ok {
                        return;
                    }
                    assert_eq!(
                        result.settings_commit,
                        peer_project_agent::memory::policy::CommitStatus::Conflict
                    );
                    revision = result.settings_revision;
                }
                panic!("memory CAS did not settle");
            });
            reader.join().unwrap();
            theme.join().unwrap();
            prefs.join().unwrap();
            memory.join().unwrap();
        });
        let settings: Value =
            serde_json::from_slice(&fs::read(home.join("settings.json")).unwrap()).unwrap();
        assert_eq!(settings["themeMode"], "light");
        assert_eq!(settings["language"], "en-US");
        assert_eq!(settings["memory"]["enabled"], false);
        assert_eq!(
            settings["globalBot"],
            json!({"visible":false,"pinned":false})
        );
        assert_eq!(settings["future"]["value"], 3);
    }

    #[test]
    fn settings_roundtrip_preserves_unrelated_keys_and_refuses_corrupt_file() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();

        // Missing file -> read-only defaults, creates nothing
        let prefs = load_preferences(home);
        assert_eq!(prefs.mode, ThemeMode::Dark);
        assert_eq!(prefs.locale, TuiLocale::ZhCn);
        assert_eq!(prefs.local_access_level, LocalAccessLevel::AskBeforeLocal);
        assert!(!home.join("settings.json").exists());

        // Seed unrelated Desktop keys
        fs::write(
            home.join("settings.json"),
            serde_json::to_string_pretty(&json!({
                "desktopDensity": "compact",
                "themeMode": "dark"
            }))
            .unwrap(),
        )
        .unwrap();

        let scheme = save_theme_mode(home, ThemeMode::Light).unwrap();
        assert_eq!(scheme, ThemeScheme::Light);
        save_locale(home, TuiLocale::EnUs).unwrap();
        save_local_access_level(home, LocalAccessLevel::FullLocal).unwrap();

        let updated: Value =
            serde_json::from_str(&fs::read_to_string(home.join("settings.json")).unwrap()).unwrap();
        assert_eq!(updated["desktopDensity"], "compact");
        assert_eq!(updated["themeMode"], "light");
        assert_eq!(updated["language"], "en-US");
        assert_eq!(updated["localAccessLevel"], "full_local");

        let reloaded = load_preferences(home);
        assert_eq!(reloaded.mode, ThemeMode::Light);
        assert_eq!(reloaded.scheme, ThemeScheme::Light);
        assert_eq!(reloaded.locale, TuiLocale::EnUs);
        assert_eq!(reloaded.local_access_level, LocalAccessLevel::FullLocal);

        save_local_access_level(home, LocalAccessLevel::SessionLocal).unwrap();
        assert_eq!(
            load_preferences(home).local_access_level,
            LocalAccessLevel::SessionLocal
        );

        // Corrupt JSON is never clobbered
        fs::write(home.join("settings.json"), b"{corrupt").unwrap();
        assert!(save_theme_mode(home, ThemeMode::Dark).is_err());
        assert!(save_local_access_level(home, LocalAccessLevel::FullLocal).is_err());
        assert_eq!(fs::read(home.join("settings.json")).unwrap(), b"{corrupt");
    }
}
