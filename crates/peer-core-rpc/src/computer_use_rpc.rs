//! Device-local Computer Use controls. No transport caller can provide a
//! driver, window identity, run owner, grant, helper pin or fencing token.

use crate::RpcError;
use fs2::FileExt;
use peer_computer_use::{
    BrowserRouteGuard, Cancellation, ComputerUsePolicy, DesktopOsDriver, DispatchJournal,
    DriverAuthorizationHost, HostDependencies, PermissionAuthority, PolicyConflict, PolicyDraft,
    Preflight, ReasonCode, SensitiveSurfaceGuard,
};
use peer_runtime::computer_use_provider::{
    ActionInput, ComputerUseTargetScope, ComputerUseToolProvider, DesktopForegroundLeaseAdapter,
    public_observation, public_receipt, reason_code,
};
use peer_store::bot_bus_store::BotBusStore;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

const VERSION: u32 = 1;
const MAX_SAFE_REVISION: u64 = (1 << 53) - 1;
const MAX_POLICY_BYTES: u64 = 8 * 1024 * 1024;
const STOP_HOTKEY: &str = "CommandOrControl+Shift+.";

const METHODS: [&str; 5] = [
    peer_contract::registry::COMPUTER_USE_POLICY_GET,
    peer_contract::registry::COMPUTER_USE_POLICY_UPDATE,
    "computerUse.preflight",
    peer_contract::registry::COMPUTER_USE_EMERGENCY_STOP,
    "computerUse.action.execute",
];

/// Installed only by a trusted, local Desktop bootstrap. The normal Core
/// constructor has no adapter and does not try to discover or launch one.
pub struct ComputerUseRuntimeConfig {
    pub native: Option<Arc<dyn DesktopOsDriver>>,
    pub browser: Option<Arc<dyn BrowserRouteGuard>>,
    pub authority: Arc<dyn PermissionAuthority>,
    pub journal: Arc<dyn DispatchJournal>,
    pub scope: Arc<dyn ComputerUseTargetScope>,
    pub hotkey_registered: bool,
}

struct InstalledRuntime {
    provider: ComputerUseToolProvider,
    _execution_lock: File,
    connection: Mutex<Option<u64>>,
}

pub(crate) struct ComputerUseService {
    policy: PolicyStore,
    runtime: Option<InstalledRuntime>,
    update: Mutex<()>,
    stop_generation: AtomicU64,
}

impl ComputerUseService {
    pub(crate) fn new(home: &Path, config: Option<ComputerUseRuntimeConfig>) -> io::Result<Self> {
        let policy = PolicyStore(home.to_owned());
        let runtime = if let Some(config) = config {
            let execution_lock = policy.lock_execution()?;
            let saved = policy.read()?;
            let store =
                Arc::new(BotBusStore::open(home).map_err(|error| io::Error::other(error.code()))?);
            let host = DriverAuthorizationHost::new(
                HostDependencies {
                    native: config.native,
                    browser: config.browser,
                    authority: config.authority,
                    journal: config.journal,
                    leases: Arc::new(DesktopForegroundLeaseAdapter::new(
                        store,
                        uuid::Uuid::new_v4().to_string(),
                    )),
                },
                saved.policy,
                saved.revision,
                true,
                config.hotkey_registered,
            )
            .map_err(|_| io::Error::other("Computer Use host unavailable"))?;
            Some(InstalledRuntime {
                provider: ComputerUseToolProvider::new(Arc::new(host), config.scope),
                _execution_lock: execution_lock,
                connection: Mutex::new(None),
            })
        } else {
            None
        };
        Ok(Self {
            policy,
            runtime,
            update: Mutex::new(()),
            stop_generation: AtomicU64::new(1),
        })
    }

    pub(crate) fn handles(method: &str) -> bool {
        METHODS.contains(&method)
    }

    pub(crate) fn disconnect(&self, client: u64) {
        let Some(runtime) = &self.runtime else { return };
        let mut connection = runtime.connection.lock().unwrap();
        if *connection == Some(client) {
            runtime.provider.host().emergency_stop_bounded();
            *connection = None;
        }
    }

    pub(crate) fn shutdown(&self) {
        if let Some(runtime) = &self.runtime {
            runtime.provider.host().emergency_stop_bounded();
        }
    }

    pub(crate) fn handle(
        &self,
        method: &str,
        params: Value,
        client: u64,
        disconnected: &peer_runtime::CancellationToken,
    ) -> Result<Value, RpcError> {
        match method {
            peer_contract::registry::COMPUTER_USE_POLICY_GET => {
                version(decode::<Versioned>(params)?.version)?;
                Ok(self
                    .policy
                    .read()
                    .map_or_else(|_| storage_error(), |saved| self.snapshot(saved)))
            }
            peer_contract::registry::COMPUTER_USE_POLICY_UPDATE => {
                let request: UpdatePolicy = decode(params)?;
                version(request.version)?;
                Ok(self
                    .update_policy(request)
                    .unwrap_or_else(|_| storage_error()))
            }
            "computerUse.preflight" => {
                version(decode::<Versioned>(params)?.version)?;
                let Some(runtime) = &self.runtime else {
                    return Ok(refused(ReasonCode::HelperDetached));
                };
                if !runtime.attach(client, disconnected) {
                    return Ok(refused(ReasonCode::UntrustedHost));
                }
                let deadline = Instant::now() + Duration::from_secs(2);
                Ok(match runtime.provider.host().user_recheck(deadline) {
                    Ok(facts) => json!({"ok":true,"preflight":facts}),
                    Err(reason) => refused(reason),
                })
            }
            peer_contract::registry::COMPUTER_USE_EMERGENCY_STOP => {
                let start = Instant::now();
                version(decode::<Versioned>(params)?.version)?;
                let (generation, quiesced) = if let Some(runtime) = &self.runtime {
                    let stop = runtime.provider.host().emergency_stop_bounded();
                    (stop.epoch, stop.quiesced)
                } else {
                    (
                        self.stop_generation.fetch_add(1, Ordering::SeqCst) + 1,
                        true,
                    )
                };
                let elapsed = start.elapsed();
                Ok(json!({
                    "ok":true, "stopGeneration":generation, "quiesced":quiesced,
                    "elapsedMs":elapsed.as_secs_f64() * 1000.0,
                    "budgetMet":quiesced && elapsed < Duration::from_millis(100)
                }))
            }
            "computerUse.action.execute" => {
                let request: ExecuteAction = decode(params)?;
                version(request.version)?;
                let saved = match self.policy.read() {
                    Ok(saved) => saved,
                    Err(_) => return Ok(storage_error()),
                };
                if !saved.policy.enabled {
                    return Ok(refused(ReasonCode::Disabled));
                }
                let Some(runtime) = &self.runtime else {
                    return Ok(refused(ReasonCode::UntrustedHost));
                };
                if !runtime.attach(client, disconnected) {
                    return Ok(refused(ReasonCode::UntrustedHost));
                }
                Ok(
                    match runtime.provider.execute(
                        &format!("desktop:{client}"),
                        request.call_id,
                        request.input,
                        Cancellation::default(),
                    ) {
                        Ok(execution) => {
                            let result = execution.result;
                            let receipt = &result.receipt;
                            json!({
                                "ok":true, "receipt":public_receipt(receipt),
                                "observation": result.observation.as_ref().map(public_observation)
                            })
                        }
                        Err(reason) => refused(reason),
                    },
                )
            }
            _ => Err(RpcError::method_not_found(method)),
        }
    }

    fn snapshot(&self, saved: PolicyRecord) -> Value {
        let (helper, preflight) =
            self.runtime
                .as_ref()
                .map_or((false, Preflight::default()), |runtime| {
                    let host = runtime.provider.host();
                    (host.helper_ready(), host.preflight())
                });
        json!({
            "ok":true, "revision":saved.revision, "policy":saved.policy,
            "emergencyStopHotkey":STOP_HOTKEY,
            "hardBlacklist":{
                "bundlePrefixes":SensitiveSurfaceGuard::BLOCKED_BUNDLES,
                "protectedSurfaces":["system_authentication","system_privacy","terminal_secret_or_unknown_echo","unclassified","secure_text_field","password"]
            },
            "helper":{"ready":helper,"preflight":preflight}
        })
    }

    fn update_policy(&self, request: UpdatePolicy) -> io::Result<Value> {
        let _update = self
            .update
            .lock()
            .map_err(|_| io::Error::other("Policy writer unavailable"))?;
        let _policy_lock = self.policy.lock_policy()?;
        let _execution_lock = if self.runtime.is_none() {
            Some(self.policy.lock_execution()?)
        } else {
            None
        };
        let mut saved = self.policy.read()?;
        if saved.revision != request.expected_revision {
            return Ok(
                json!({"ok":false,"code":"COMPUTER_USE_POLICY_CONFLICT","revision":saved.revision}),
            );
        }
        if !request.policy.valid() || saved.revision == MAX_SAFE_REVISION {
            return Ok(
                json!({"ok":false,"code":"COMPUTER_USE_INVALID_POLICY","revision":saved.revision}),
            );
        }
        let draft = PolicyDraft {
            expected_revision: request.expected_revision,
            policy: request.policy,
        };
        let revision = saved.revision + 1;
        saved.audit.push(PolicyAudit {
            revision,
            at_ms: chrono::Utc::now().timestamp_millis(),
            enabled_changed: saved.policy.enabled != draft.policy.enabled,
            allowlist_changed: saved.policy.allowed_apps != draft.policy.allowed_apps
                || saved.policy.bot_apps != draft.policy.bot_apps,
        });
        saved.revision = revision;
        saved.policy.clone_from(&draft.policy);
        if let Some(runtime) = &self.runtime {
            runtime
                .provider
                .host()
                .commit_policy(&draft, |_| {
                    self.policy
                        .write(&saved)
                        .map_err(|_| PolicyConflict::StorageUnavailable)
                })
                .map_err(|_| io::Error::other("Policy commit rejected"))?;
        } else {
            self.policy.write(&saved)?;
        }
        Ok(self.snapshot(saved))
    }
}

impl InstalledRuntime {
    fn attach(&self, id: u64, disconnected: &peer_runtime::CancellationToken) -> bool {
        let mut owner = self.connection.lock().unwrap();
        if disconnected.is_cancelled() {
            return false;
        }
        *owner.get_or_insert(id) == id
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PolicyRecord {
    revision: u64,
    policy: ComputerUsePolicy,
    audit: Vec<PolicyAudit>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PolicyAudit {
    revision: u64,
    at_ms: i64,
    enabled_changed: bool,
    allowlist_changed: bool,
}

struct PolicyStore(PathBuf);

impl PolicyStore {
    fn lock_policy(&self) -> io::Result<File> {
        let file = self.open_lock("computer-use-policy.lock")?;
        FileExt::lock_exclusive(&file)?;
        Ok(file)
    }

    fn lock_execution(&self) -> io::Result<File> {
        let file = self.open_lock("computer-use-host.lock")?;
        FileExt::try_lock_exclusive(&file)?;
        Ok(file)
    }

    fn open_lock(&self, name: &str) -> io::Result<File> {
        fs::create_dir_all(&self.0)?;
        let path = self.0.join(name);
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&path)?;
        if !fs::symlink_metadata(path)?.is_file() {
            return Err(io::Error::other("Invalid policy lock"));
        }
        Ok(file)
    }

    fn read(&self) -> io::Result<PolicyRecord> {
        let path = self.0.join("computer-use-policy.json");
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(PolicyRecord::default());
            }
            Ok(meta) if meta.is_file() => {}
            Ok(_) => return Err(io::Error::other("Invalid policy file")),
            Err(error) => return Err(error),
        }
        let mut bytes = Vec::new();
        File::open(path)?
            .take(MAX_POLICY_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_POLICY_BYTES {
            return Err(io::Error::other("Policy size limit exceeded"));
        }
        let saved: PolicyRecord = serde_json::from_slice(&bytes)?;
        if saved.revision > MAX_SAFE_REVISION || !saved.policy.valid() {
            return Err(io::Error::other("Invalid policy contents"));
        }
        Ok(saved)
    }

    fn write(&self, policy: &PolicyRecord) -> io::Result<()> {
        let data = serde_json::to_vec(policy)?;
        if data.len() as u64 > MAX_POLICY_BYTES {
            return Err(io::Error::other("Policy size limit exceeded"));
        }
        let mut file = tempfile::NamedTempFile::new_in(&self.0)?;
        file.write_all(&data)?;
        file.as_file().sync_all()?;
        file.persist(self.0.join("computer-use-policy.json"))?;
        // The replacement is already visible and authoritative after rename.
        // A best-effort directory sync cannot roll that transaction back.
        #[cfg(unix)]
        if let Ok(dir) = File::open(&self.0) {
            let _ = dir.sync_all();
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Versioned {
    version: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpdatePolicy {
    version: u32,
    expected_revision: u64,
    policy: ComputerUsePolicy,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ExecuteAction {
    version: u32,
    call_id: String,
    input: ActionInput,
}

fn decode<T: DeserializeOwned>(params: Value) -> Result<T, RpcError> {
    serde_json::from_value(params)
        .map_err(|_| RpcError::invalid_params("Invalid Computer Use parameters"))
}

fn version(version: u32) -> Result<(), RpcError> {
    if version != VERSION {
        return Err(RpcError::invalid_params(
            "Unsupported Computer Use RPC version",
        ));
    }
    Ok(())
}

fn refused(reason: ReasonCode) -> Value {
    json!({"ok":false,"code":reason_code(reason),"outcome":"refused",
           "reasonCode":reason,"dispatchOutcome":"not_dispatched"})
}

fn storage_error() -> Value {
    json!({"ok":false,"code":"COMPUTER_USE_POLICY_UNAVAILABLE"})
}
