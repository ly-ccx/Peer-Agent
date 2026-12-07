#[cfg(windows)]
mod windows_permissions;

use super::{Channel, RemoteConfig};
use fs2::FileExt;
use peer_client_core::{DeviceGrant, Error, HostGrantStore, HostIdentity, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};
use tempfile::NamedTempFile;
use uuid::Uuid;
use zeroize::Zeroizing;

const STATE_FILE: &str = "remote-access.json";
const IDENTITY_FILE: &str = "remote-access.identity";
const STATE_LIMIT: u64 = 2 * 1024 * 1024;
const DEVICE_LIMIT: usize = 256;

#[cfg(test)]
pub(super) fn private_test_home() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    // Runner temp directories can inherit shared permissions. New fixture
    // files must inherit a private ACL, just as production storage requires.
    #[cfg(windows)]
    windows_permissions::make_test_directory_private(home.path()).unwrap();
    home
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct State {
    #[serde(flatten)]
    pub config: RemoteConfig,
    pub revision: u64,
    pub devices: Vec<Device>,
    pub relay_generation: u64,
    pub routes: Vec<RouteRecord>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Device {
    #[serde(default)]
    pub push_subscription: Option<peer_client_core::PushSubscription>,
    #[serde(default)]
    pub push_registration: Option<Uuid>,
    #[serde(default)]
    pub mutations: std::collections::BTreeMap<Uuid, MutationBinding>,
    #[serde(default)]
    pub approval_nonces: std::collections::BTreeMap<Uuid, u64>,
    pub pairing_id: Uuid,
    pub paired_at_ms: u64,
    pub last_active_at_ms: u64,
    pub channel: Option<Channel>,
    pub grant: DeviceGrant,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct MutationBinding {
    pub workspace: String,
    pub fingerprint: [u8; 32],
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RouteRecord {
    pub id: String,
    pub url: String,
    pub generation: u64,
    pub expires_at_ms: Option<u64>,
    pub pairing_id: Option<Uuid>,
    #[serde(default)]
    pub paired_device_id: Option<String>,
    pub retired: bool,
}

pub(super) struct Store {
    home: PathBuf,
    state: Mutex<State>,
    _process_lock: File,
}

impl Store {
    pub(super) fn open(home: &Path) -> io::Result<(Arc<Self>, String, HostIdentity)> {
        #[cfg(windows)]
        windows_permissions::ensure_private(home)?;
        let process_lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(home.join(".remote-access.lock"))?;
        FileExt::try_lock_exclusive(&process_lock)?;
        let (state, new_state): (State, bool) =
            match private_read(&home.join(STATE_FILE), STATE_LIMIT) {
                Ok(bytes) => (
                    serde_json::from_slice(&bytes).map_err(|_| invalid_state())?,
                    false,
                ),
                Err(error) if error.kind() == io::ErrorKind::NotFound => (State::default(), true),
                Err(error) => return Err(error),
            };
        let identity = load_identity(home, &state)?;
        let host_id = format!("peer-{:x}", Sha256::digest(identity.ed25519_public_key()));
        let store = Arc::new(Self {
            home: home.to_owned(),
            state: Mutex::new(state),
            _process_lock: process_lock,
        });
        if new_state
            || store
                .read()
                .map_err(|_| invalid_state())?
                .routes
                .iter()
                .any(|route| route.pairing_id.is_some() && !route.retired)
        {
            store
                .update(|state| {
                    for route in &mut state.routes {
                        // Unconsumed pairing secrets are process-local.
                        if route.pairing_id.is_some() {
                            route.retired = true;
                        }
                    }
                    Ok(())
                })
                .map_err(|_| invalid_state())?;
        }
        Ok((store, host_id, identity))
    }

    pub(super) fn read(&self) -> Result<MutexGuard<'_, State>> {
        self.state.lock().map_err(|_| Error::Offline)
    }

    /// Apply and publish a private snapshot while the single daemon writer
    /// holds the process lock. Failed publication leaves the in-memory state intact.
    pub(super) fn update<T>(&self, edit: impl FnOnce(&mut State) -> Result<T>) -> Result<T> {
        let mut state = self.read()?;
        let mut next = state.clone();
        let result = edit(&mut next)?;
        let bytes = Zeroizing::new(serde_json::to_vec(&next).map_err(|_| Error::Invalid)?);
        if bytes.len() as u64 > STATE_LIMIT {
            return Err(Error::Conflict);
        }
        private_write(&self.home.join(STATE_FILE), &bytes).map_err(|_| Error::Offline)?;
        *state = next;
        Ok(result)
    }
}

pub(super) struct GrantStore(pub Arc<Store>);

impl HostGrantStore for GrantStore {
    fn get_by_grant(&self, host_id: &str, grant_id: Uuid) -> Result<Option<DeviceGrant>> {
        let state = self.0.read()?;
        Ok(state
            .config
            .enabled
            .then(|| {
                state.devices.iter().find_map(|device| {
                    let grant = &device.grant;
                    (grant.host_id() == host_id && grant.id() == grant_id).then(|| grant.clone())
                })
            })
            .flatten())
    }

    fn get_by_device(&self, host_id: &str, device_id: &str) -> Result<Option<DeviceGrant>> {
        let state = self.0.read()?;
        Ok(state
            .config
            .enabled
            .then(|| {
                state.devices.iter().find_map(|device| {
                    let grant = &device.grant;
                    (grant.host_id() == host_id && grant.device_id() == device_id)
                        .then(|| grant.clone())
                })
            })
            .flatten())
    }

    fn is_active(&self, host_id: &str, grant_id: Uuid) -> Result<bool> {
        let state = self.0.read()?;
        Ok(state.config.enabled
            && state
                .devices
                .iter()
                .any(|device| device.grant.host_id() == host_id && device.grant.id() == grant_id))
    }

    fn insert(&mut self, pairing_id: Uuid, grant: &DeviceGrant, now_ms: u64) -> Result<()> {
        self.0.update(|state| {
            if !state.config.enabled {
                return Err(Error::Revoked);
            }
            if state.devices.len() >= DEVICE_LIMIT
                || state.devices.iter().any(|device| {
                    device.pairing_id == pairing_id || device.grant.device_id() == grant.device_id()
                })
            {
                return Err(Error::Conflict);
            }
            for route in &mut state.routes {
                if route.pairing_id == Some(pairing_id) {
                    route.paired_device_id = Some(grant.device_id().to_owned());
                }
            }
            state.devices.push(Device {
                push_subscription: None,
                push_registration: None,
                approval_nonces: Default::default(),
                mutations: Default::default(),
                pairing_id,
                paired_at_ms: now_ms,
                last_active_at_ms: now_ms,
                channel: None,
                grant: grant.clone(),
            });
            Ok(())
        })
    }

    fn revoke(&mut self, host_id: &str, device_id: &str) -> Result<Option<Uuid>> {
        self.0.update(|state| {
            let index = state.devices.iter().position(|device| {
                device.grant.host_id() == host_id && device.grant.device_id() == device_id
            });
            let device = index.map(|index| state.devices.remove(index));
            let pairing_id = device.as_ref().map(|device| device.pairing_id);
            for route in &mut state.routes {
                if route.id == device_id || pairing_id.is_some() && pairing_id == route.pairing_id {
                    route.retired = true;
                }
            }
            Ok(device.map(|device| device.grant.id()))
        })
    }
}

fn invalid_state() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "remote access storage is invalid",
    )
}

fn load_identity(home: &Path, state: &State) -> io::Result<HostIdentity> {
    let path = home.join(IDENTITY_FILE);
    let bytes = match private_read(&path, 64) {
        Ok(bytes) => bytes,
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                && state.devices.is_empty()
                && state.routes.is_empty()
                && !state.config.enabled =>
        {
            let mut bytes = Zeroizing::new(vec![0; 64]);
            getrandom::fill(&mut bytes)
                .map_err(|_| io::Error::other("host entropy unavailable"))?;
            private_write(&path, &bytes)?;
            bytes
        }
        Err(error) => return Err(error),
    };
    if bytes.len() != 64 {
        return Err(invalid_state());
    }
    let signing = Zeroizing::new(<[u8; 32]>::try_from(&bytes[..32]).map_err(|_| invalid_state())?);
    let noise = Zeroizing::new(<[u8; 32]>::try_from(&bytes[32..]).map_err(|_| invalid_state())?);
    Ok(HostIdentity::from_keys(*signing, *noise))
}

pub(super) fn private_read(path: &Path, limit: u64) -> io::Result<Zeroizing<Vec<u8>>> {
    let file = peer_store::memory_migration_io::open_memory_source(path)?;
    #[cfg(windows)]
    windows_permissions::ensure_private(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if file.metadata()?.permissions().mode() & 0o777 != 0o600 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "remote access file must have mode 0600",
            ));
        }
    }
    let mut bytes = Zeroizing::new(Vec::new());
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(invalid_state());
    }
    Ok(bytes)
}

pub(super) fn private_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let directory = path.parent().ok_or_else(invalid_state)?;
    let mut draft = NamedTempFile::new_in(directory)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        draft
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    draft.write_all(bytes)?;
    draft.as_file().sync_all()?;
    draft.persist(path).map_err(|error| error.error)?;
    Ok(())
}
