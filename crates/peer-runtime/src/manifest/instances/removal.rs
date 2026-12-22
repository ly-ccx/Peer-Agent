//! Remove only an installer-owned engine tree, after the CAS has committed.
//! Hold the installer flight across validation and commit. Never derive the
//! deletion target from a CLI-supplied executable or configuration directory.
use super::*;
use crate::harness::installer::{Flight, reserve_removal};

const INVALID: InstanceStoreError = InstanceStoreError::new("RUNTIME_MANAGED_INSTALL_INVALID");

pub(super) struct Removal {
    _flight: Flight,
    home: PathBuf,
    id: String,
    root: PathBuf,
}

fn checked_root(home: &Path, id: &str) -> Result<PathBuf, InstanceStoreError> {
    let mut path = home.canonicalize().map_err(|_| INVALID)?;
    for component in ["runtimes", "managed", id] {
        path.push(component);
        if !path.symlink_metadata().is_ok_and(|m| m.is_dir())
            || path.canonicalize().map_err(|_| INVALID)? != path
        {
            return Err(INVALID);
        }
    }
    Ok(path)
}

pub(super) fn prepare(
    home: &Path,
    settings: &RuntimeInstanceSettings,
    snapshot: &RuntimeInstanceStoreSnapshot,
) -> Result<Option<Removal>, InstanceStoreError> {
    let Some(binary) = settings.binary_path.as_deref().map(Path::new) else {
        return Ok(None);
    };
    let id = &settings.manifest_id;
    let prefix = home.join("runtimes/managed").join(id);
    let Ok(relative) = binary.strip_prefix(&prefix) else {
        return Ok(None);
    };
    let flight =
        reserve_removal(id).ok_or(InstanceStoreError::new("RUNTIME_INSTANCE_STORE_BUSY"))?;
    if !prefix.try_exists().map_err(|_| INVALID)? {
        return Ok(None);
    }
    let root = checked_root(home, id)?;
    if snapshot.instances.iter().any(|row| {
        row.settings.binary_path.as_deref().is_some_and(|p| {
            Path::new(p).starts_with(&prefix)
                || Path::new(p)
                    .canonicalize()
                    .is_ok_and(|v| v.starts_with(&root))
        })
    }) {
        return Ok(None);
    }
    if snapshot
        .instances
        .iter()
        .map(|r| &r.settings)
        .chain([settings])
        .filter_map(|s| s.config_dir.as_deref())
        .any(|p| {
            Path::new(p).starts_with(&prefix)
                || Path::new(p)
                    .canonicalize()
                    .is_ok_and(|v| v.starts_with(&root))
        })
    {
        return Err(INVALID);
    }
    let Some(Component::Normal(version)) = relative.components().next() else {
        return Err(INVALID);
    };
    let dir = root.join(version);
    let marker = dir.join(".peer-installed.json");
    if dir.canonicalize().map_err(|_| INVALID)? != dir
        || !marker
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() < 65536)
        || !binary
            .canonicalize()
            .map_err(|_| INVALID)?
            .starts_with(&dir)
    {
        return Err(INVALID);
    }
    let data: serde_json::Value =
        serde_json::from_slice(&fs::read(marker).map_err(|_| INVALID)?).map_err(|_| INVALID)?;
    if data["manifestId"] != *id || data["binaryPath"].as_str() != settings.binary_path.as_deref() {
        return Err(INVALID);
    }
    Ok(Some(Removal {
        _flight: flight,
        home: home.to_path_buf(),
        id: id.clone(),
        root,
    }))
}

impl Removal {
    pub(super) fn finish(self) -> Result<(), InstanceStoreError> {
        if checked_root(&self.home, &self.id)? != self.root {
            return Err(INVALID);
        }
        fs::remove_dir_all(self.root)
            .map_err(|_| InstanceStoreError::new("RUNTIME_MANAGED_CLEANUP_FAILED"))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    #[test]
    fn deletion_survives_reload_and_only_removes_managed_programs() {
        for managed in [true, false] {
            let home = tempfile::tempdir().unwrap();
            let dir = home.path().join(if managed {
                "runtimes/managed/opencode/v1"
            } else {
                "bin"
            });
            fs::create_dir_all(&dir).unwrap();
            let binary = dir.join("opencode");
            fs::write(&binary, "#!/bin/sh\n").unwrap();
            fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
            let login = home.path().join("login");
            fs::write(&login, b"untouched").unwrap();
            fs::write(
                dir.join(".peer-installed.json"),
                serde_json::json!({"manifestId":"opencode","binaryPath":binary}).to_string(),
            )
            .unwrap();
            let mut instance = preset(ManifestCatalog::get("opencode").unwrap()).settings;
            instance.binary_path = Some(binary.to_str().unwrap().to_string());
            let store = RuntimeInstanceStore::new(home.path());
            let saved = store
                .upsert(RuntimeInstanceUpsertInput {
                    expected_revision: None,
                    instance: instance.clone(),
                })
                .unwrap();
            store
                .delete(RuntimeInstanceMutationInput {
                    expected_revision: Some(saved.revision),
                    instance_id: instance.instance_id.clone(),
                })
                .unwrap();
            let after = RuntimeInstanceStore::new(home.path()).list().unwrap();
            assert_eq!(after.dismissed_manifests, ["opencode"]);
            assert!(
                !crate::harness::discovered_instances(&after)
                    .iter()
                    .any(|r| r.settings.manifest_id == "opencode")
            );
            assert!(!home.path().join("runtimes/managed/opencode").exists());
            assert_eq!(binary.exists(), !managed);
            assert_eq!(fs::read(&login).unwrap(), b"untouched");
            if !managed {
                store
                    .upsert(RuntimeInstanceUpsertInput {
                        expected_revision: Some(after.revision),
                        instance,
                    })
                    .unwrap();
                assert!(store.list().unwrap().dismissed_manifests.is_empty());
            }
        }
    }
}
