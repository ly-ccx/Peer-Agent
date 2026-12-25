use crate::{ProjectError, atomic_write_guarded, sha256_hex};
use peer_store::DirectoryLock;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{fs, io, path::Path, time::Duration};

pub(crate) const SETTINGS: &str = "settings.json";
const MAX_SETTINGS_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GlobalBotPreferences {
    pub visible: bool,
    pub pinned: bool,
    pub revision: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GlobalBotPreferencesPatch {
    #[serde(default, deserialize_with = "patch_bool")]
    pub visible: Option<bool>,
    #[serde(default, deserialize_with = "patch_bool")]
    pub pinned: Option<bool>,
    pub expected_revision: String,
}

fn patch_bool<'de, D: serde::Deserializer<'de>>(value: D) -> Result<Option<bool>, D::Error> {
    bool::deserialize(value).map(Some)
}

fn invalid_settings() -> ProjectError {
    ProjectError::code("INVALID_SETTINGS")
}

pub(crate) fn settings(path: &Path) -> Result<(Map<String, Value>, String), ProjectError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && meta.len() <= MAX_SETTINGS_BYTES => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok((Map::new(), "missing".into()));
        }
        _ => return Err(invalid_settings()),
    }
    let bytes = fs::read(path).map_err(|_| invalid_settings())?;
    let object = serde_json::from_slice(&bytes).map_err(|_| invalid_settings())?;
    Ok((object, sha256_hex(&bytes)))
}

fn snapshot(object: &Map<String, Value>) -> Result<GlobalBotPreferences, ProjectError> {
    let prefs = object
        .get("globalBot")
        .map(|prefs| prefs.as_object().ok_or_else(invalid_settings))
        .transpose()?;
    let enabled = |key| {
        prefs
            .and_then(|prefs| prefs.get(key))
            .map_or(Ok(true), |value| {
                value.as_bool().ok_or_else(invalid_settings)
            })
    };
    let visible = enabled("visible")?;
    let pinned = enabled("pinned")?;
    let revision = crate::sha256_json(&serde_json::json!([visible, pinned]));
    Ok(GlobalBotPreferences {
        visible,
        pinned,
        revision,
    })
}

pub fn global_bot_preferences(home: &Path) -> Result<GlobalBotPreferences, ProjectError> {
    let (object, _) = settings(&home.join(SETTINGS))?;
    snapshot(&object)
}

pub fn update_global_bot_preferences(
    home: &Path,
    patch: GlobalBotPreferencesPatch,
) -> Result<GlobalBotPreferences, ProjectError> {
    if patch.visible.is_none() && patch.pinned.is_none() || patch.expected_revision.is_empty() {
        return Err(ProjectError::code("INVALID_INPUT"));
    }
    fs::create_dir_all(home).map_err(|error| ProjectError::new("IO_ERROR", error.to_string()))?;
    let path = home.join(SETTINGS);
    // Electron settings, Rust memory policy, and Native theme/locale all hold
    // this same lock through read, transform, and atomic publication.
    let lock = DirectoryLock::acquire_settings(home, Duration::from_millis(750))?;
    let (mut object, file_revision) = settings(&path)?;
    let current = snapshot(&object)?;
    if patch.expected_revision != current.revision {
        return Err(ProjectError::code("SETTINGS_CONFLICT"));
    }
    let prefs = object
        .entry("globalBot")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(invalid_settings)?;
    for (key, value) in [("visible", patch.visible), ("pinned", patch.pinned)] {
        if let Some(value) = value {
            prefs.insert(key.to_owned(), value.into());
        }
    }
    publish_settings(&path, &lock, &object, &file_revision, "SETTINGS_CONFLICT")?;
    snapshot(&object)
}

pub(crate) fn publish_settings(
    path: &Path,
    lock: &DirectoryLock,
    object: &Map<String, Value>,
    file_revision: &str,
    conflict: &'static str,
) -> Result<(), ProjectError> {
    let mut bytes = serde_json::to_vec_pretty(object).map_err(|_| invalid_settings())?;
    bytes.push(b'\n');
    if bytes.len() as u64 > MAX_SETTINGS_BYTES {
        return Err(invalid_settings());
    }
    atomic_write_guarded(path, &bytes, || {
        lock.check_owned()?;
        if settings(path)?.1 != file_revision {
            return Err(ProjectError::code(conflict));
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferences_default_compare_and_swap_and_preserve_unknown_settings() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let file = home.join(SETTINGS);
        let default = global_bot_preferences(home).unwrap();
        assert!(default.visible && default.pinned);
        assert!(!file.exists());
        fs::write(
            &file,
            r#"{"memory":{"enabled":false},"themeMode":"dark","globalBot":{"future":42}}"#,
        )
        .unwrap();
        let current = global_bot_preferences(home).unwrap();
        let patch = |revision: String| GlobalBotPreferencesPatch {
            visible: Some(false),
            pinned: None,
            expected_revision: revision,
        };
        let result = update_global_bot_preferences(home, patch(current.revision.clone())).unwrap();
        assert!(!result.visible && result.pinned);
        assert_eq!(result, global_bot_preferences(home).unwrap());
        assert_eq!(
            update_global_bot_preferences(home, patch(current.revision))
                .unwrap_err()
                .code,
            "SETTINGS_CONFLICT"
        );
        let (stored, _) = settings(&file).unwrap();
        assert_eq!(stored["globalBot"]["future"], 42);
        assert_eq!(stored["memory"]["enabled"], false);
        assert_eq!(stored["themeMode"], "dark");
        fs::write(&file, "{broken").unwrap();
        assert_eq!(
            update_global_bot_preferences(home, patch(result.revision))
                .unwrap_err()
                .code,
            "INVALID_SETTINGS"
        );
        assert_eq!(fs::read_to_string(file).unwrap(), "{broken");
    }
}
