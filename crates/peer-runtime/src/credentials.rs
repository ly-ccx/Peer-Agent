//! Native Helper v1 port. The renderer never receives secrets or invokes this.
use peer_protocol::projection::{FailureFacts, HelperLookupSource};
use peer_protocol::{JsonLimits, decode_json_bounded};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::Semaphore,
};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

mod sibling;

/// The signed client and the running Core must agree on one host identity.
/// A personal build never accepts an interactive self-test host, or vice versa.
#[cfg(feature = "local-selftest")]
pub const DESKTOP_BUNDLE_ID: &str = "com.peeragent.r46.selftest";
#[cfg(not(feature = "local-selftest"))]
pub const DESKTOP_BUNDLE_ID: &str = "com.peeragent.desktop";
#[cfg(target_os = "macos")]
pub use sibling::mac::bind as bind_signed_bundle;
const MAX_REQUEST: usize = 512 * 1024;
const MAX_RESPONSE: usize = 1024 * 1024;
const MAX_SECRET: usize = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialError {
    InvalidKey,
    InvalidSecret,
    Unavailable,
    Timeout,
    Cancelled,
    Busy,
    ResponseInvalid,
    ResponseLimit,
    HelperRejected,
    Denied,
    NotFound,
    SpawnFailed,
    Signal,
    Nonzero,
    SecureStorageUnavailable,
    MasterKeyMissing,
    MasterKeyInvalid,
    VaultUnavailable,
    VaultInvalid,
    VaultAuthenticationFailed,
    OAuthRefreshPending,
}
impl std::fmt::Display for CredentialError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InvalidKey => "credential_key_invalid",
            Self::InvalidSecret => "credential_secret_invalid",
            Self::Unavailable => "credential_helper_unavailable",
            Self::Timeout => "credential_helper_timeout",
            Self::Cancelled => "credential_helper_cancelled",
            Self::Busy => "credential_helper_busy",
            Self::ResponseInvalid => "credential_helper_response_invalid",
            Self::ResponseLimit => "credential_helper_response_limit",
            Self::Denied => "credential_helper_denied",
            Self::NotFound => "credential_helper_missing",
            Self::SpawnFailed => "credential_helper_spawn_failed",
            Self::Signal => "credential_helper_signal",
            Self::Nonzero => "credential_helper_nonzero",
            Self::HelperRejected => "credential_helper_failed",
            Self::SecureStorageUnavailable => "secure_storage_unavailable",
            Self::MasterKeyMissing => "vault_master_key_missing",
            Self::MasterKeyInvalid => "vault_master_key_invalid",
            Self::VaultUnavailable => "credential_vault_unavailable",
            Self::VaultInvalid => "credential_vault_invalid",
            Self::VaultAuthenticationFailed => "credential_vault_authentication_failed",
            Self::OAuthRefreshPending => "credential_oauth_refresh_pending",
        })
    }
}
impl std::error::Error for CredentialError {}

/// Intentionally has no Debug/Display or implicit conversion to a loggable String.
pub struct Secret(Zeroizing<String>);
impl Secret {
    pub fn expose(&self) -> &str {
        &self.0
    }
    pub(crate) fn from_string(value: String) -> Result<Self, CredentialError> {
        let secret = Self(Zeroizing::new(value));
        if secret.expose().is_empty() || secret.expose().len() > MAX_SECRET {
            return Err(CredentialError::InvalidSecret);
        }
        Ok(secret)
    }
}
pub struct CredentialSnapshot {
    pub secret: Option<Secret>,
    pub revision: Option<String>,
}
fn oauth_key(key: &str) -> bool {
    key_valid(key) && key.starts_with("model/") && key.ends_with("/oauth-tokens")
}
fn valid_revision(revision: &str) -> bool {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    revision.len() == 16 && STANDARD.decode(revision).is_ok_and(|v| v.len() == 12)
}

pub struct HelperClient {
    lookup_source: HelperLookupSource,
    executable: PathBuf,
    data_home: PathBuf,
    deadline: Duration,
    permits: Semaphore,
}

struct SensitiveJson(Value);
impl Drop for SensitiveJson {
    fn drop(&mut self) {
        scrub(&mut self.0);
    }
}

fn key_valid(key: &str) -> bool {
    if key.len() > 240 || key.contains("..") {
        return false;
    }
    let mut parts = key.split('/');
    let namespace = parts.next();
    if namespace == Some("mcp") {
        let (Some(hash), Some(generation)) = (parts.next(), parts.next()) else {
            return false;
        };
        return parts.next().is_none()
            && hash.len() == 64
            && hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            && uuid::Uuid::parse_str(generation).is_ok_and(|id| {
                id.get_version_num() == 4
                    && id.get_variant() == uuid::Variant::RFC4122
                    && id.to_string() == generation
            });
    }
    if namespace != Some("model") {
        return false;
    }
    for _ in 0..2 {
        let Some(part) = parts.next() else {
            return false;
        };
        if part.is_empty()
            || !part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
        {
            return false;
        }
    }
    parts.next().is_none()
}

struct RequestWriter(Zeroizing<Vec<u8>>);
impl std::io::Write for RequestWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.0.len().saturating_add(bytes.len()) > MAX_REQUEST {
            return Err(std::io::ErrorKind::FileTooLarge.into());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl HelperClient {
    pub fn for_home(home: &Path) -> Result<Self, FailureFacts> {
        use peer_protocol::projection::{CauseCode, FailureStage};
        let exe = sibling::current_native().map_err(|_| {
            FailureFacts::new(FailureStage::HelperLookup, CauseCode::BindingInvalid)
        })?;
        let explicit = std::env::var_os("PEER_CREDENTIAL_HELPER_PATH").map(PathBuf::from);
        #[cfg(any(test, feature = "test-fixtures"))]
        let explicit = explicit.or_else(|| {
            if home.join(".native-cli-fixture").is_file()
                && home.join(".synthetic-vault-key").is_file()
            {
                let profile = exe
                    .ancestors()
                    .find(|p| p.ends_with("deps") || p.ends_with("build"))
                    .and_then(Path::parent)?;
                let fixture = profile
                    .join("examples")
                    .join(format!("vault-fixture{}", std::env::consts::EXE_SUFFIX));
                if fixture.is_file() {
                    return Some(fixture);
                }
            }
            None
        });
        let source = if explicit.is_some() {
            HelperLookupSource::VerifiedOverride
        } else if exe
            .parent()
            .is_some_and(|dir| dir.ends_with("Resources/bin"))
        {
            HelperLookupSource::BundleSibling
        } else {
            HelperLookupSource::NativeSibling
        };
        let path = sibling::resolve(&exe, explicit).map_err(|_| {
            FailureFacts::new(FailureStage::HelperLookup, CauseCode::BindingInvalid)
        })?;
        Self::lookup(home, path, source)
    }

    fn lookup(
        home: &Path,
        path: PathBuf,
        source: HelperLookupSource,
    ) -> Result<Self, FailureFacts> {
        use peer_protocol::projection::{CauseCode, FailureStage, HelperExitKind};
        let mut missing = FailureFacts::new(FailureStage::HelperLookup, CauseCode::HelperNotFound);
        missing.exit = Some(HelperExitKind::Missing);
        missing.source = source;
        let mut client = Self::new(&path, home, Duration::from_secs(10)).map_err(|_| missing)?;
        client.lookup_source = source;
        if source == HelperLookupSource::BundleSibling
            && matches!(sibling::regular(&path), Err(CredentialError::Denied))
        {
            missing.cause = CauseCode::BindingInvalid;
            missing.exit = Some(HelperExitKind::Denied);
            return Err(missing);
        }
        if matches!(path.try_exists(), Ok(false)) {
            missing.exists = Some(false);
            return Err(missing);
        }
        Ok(client)
    }
    /// The host resolves the existing explicit-path/adjacent executable policy.
    /// Absolute paths avoid searching PATH or invoking a shell.
    pub fn new(
        executable: &Path,
        data_home: &Path,
        deadline: Duration,
    ) -> Result<Self, CredentialError> {
        if !executable.is_absolute()
            || !data_home.is_absolute()
            || deadline.is_zero()
            || deadline > Duration::from_secs(10)
        {
            return Err(CredentialError::Unavailable);
        }
        Ok(Self {
            executable: executable.to_owned(),
            lookup_source: HelperLookupSource::None,
            data_home: data_home.to_owned(),
            deadline,
            permits: Semaphore::new(4),
        })
    }

    pub async fn ping(&self, cancel: &CancellationToken) -> Result<(), CredentialError> {
        let result = self
            .invoke(json!({"version":1,"action":"ping"}), cancel)
            .await?;
        if result.0["status"].as_str().is_none_or(str::is_empty) {
            return Err(CredentialError::ResponseInvalid);
        }
        Ok(())
    }

    pub async fn get(
        &self,
        key: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<Secret>, CredentialError> {
        if !key_valid(key) {
            return Err(CredentialError::InvalidKey);
        }
        let mut result = self
            .invoke(json!({"version":1,"action":"get","key":key}), cancel)
            .await?;
        match result.0.get_mut("secret") {
            Some(Value::Null) => Ok(None),
            Some(value @ Value::String(_)) => {
                let Value::String(secret) = value.take() else {
                    unreachable!("checked string")
                };
                let secret = Secret(Zeroizing::new(secret));
                if secret.expose().is_empty() || secret.expose().len() > MAX_SECRET {
                    return Err(CredentialError::ResponseInvalid);
                }
                Ok(Some(secret))
            }
            _ => Err(CredentialError::ResponseInvalid),
        }
    }

    pub async fn supports_model_oauth_cas(
        &self,
        cancel: &CancellationToken,
    ) -> Result<bool, CredentialError> {
        let result = self
            .invoke(json!({"version":1,"action":"ping"}), cancel)
            .await?;
        if result.0["status"].as_str().is_none_or(str::is_empty) {
            return Err(CredentialError::ResponseInvalid);
        }
        Ok(result.0["features"]
            .as_array()
            .is_some_and(|v| v.iter().any(|f| f == "model-oauth-cas-v1")))
    }

    pub async fn get_snapshot(
        &self,
        key: &str,
        cancel: &CancellationToken,
    ) -> Result<CredentialSnapshot, CredentialError> {
        if !oauth_key(key) {
            return Err(CredentialError::InvalidKey);
        }
        let mut response = self
            .invoke(
                json!({"version":1,"action":"get-snapshot","key":key}),
                cancel,
            )
            .await?;
        let revision = match response.0.get("revision") {
            Some(Value::Null) => None,
            Some(Value::String(v)) if valid_revision(v) => Some(v.clone()),
            _ => return Err(CredentialError::ResponseInvalid),
        };
        let secret = match response.0.get_mut("secret") {
            Some(Value::Null) if revision.is_none() => None,
            Some(v @ Value::String(_)) if revision.is_some() => {
                let Value::String(secret) = v.take() else {
                    unreachable!()
                };
                Some(Secret::from_string(secret).map_err(|_| CredentialError::ResponseInvalid)?)
            }
            _ => return Err(CredentialError::ResponseInvalid),
        };
        Ok(CredentialSnapshot { secret, revision })
    }

    pub async fn compare_set(
        &self,
        key: &str,
        expected_revision: Option<&str>,
        secret: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<bool, CredentialError> {
        self.compare_set_versioned(key, expected_revision, secret, cancel)
            .await
            .map(|(applied, _)| applied)
    }

    /// Keep the Helper's receipt for callers that must verify the exact write.
    pub(crate) async fn compare_set_versioned(
        &self,
        key: &str,
        expected_revision: Option<&str>,
        secret: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<(bool, Option<String>), CredentialError> {
        if !oauth_key(key) {
            return Err(CredentialError::InvalidKey);
        }
        if expected_revision.is_some_and(|v| !valid_revision(v)) {
            return Err(CredentialError::ResponseInvalid);
        }
        if secret.is_some_and(|s| s.is_empty() || s.len() > MAX_SECRET) {
            return Err(CredentialError::InvalidSecret);
        }
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Compare<'a> {
            version: u8,
            action: &'static str,
            key: &'a str,
            expected_revision: Option<&'a str>,
            secret: Option<&'a str>,
        }
        let response = self
            .invoke(
                Compare {
                    version: 1,
                    action: "compare-set",
                    key,
                    expected_revision,
                    secret,
                },
                cancel,
            )
            .await?;
        let applied = response.0["applied"]
            .as_bool()
            .ok_or(CredentialError::ResponseInvalid)?;
        match response.0.get("revision") {
            Some(Value::String(v)) if applied && secret.is_some() && valid_revision(v) => {}
            Some(Value::Null) if !applied || secret.is_none() => {}
            _ => return Err(CredentialError::ResponseInvalid),
        }
        Ok((applied, response.0["revision"].as_str().map(str::to_owned)))
    }

    pub async fn set(
        &self,
        key: &str,
        secret: &str,
        cancel: &CancellationToken,
    ) -> Result<(), CredentialError> {
        if !key_valid(key) {
            return Err(CredentialError::InvalidKey);
        }
        if secret.is_empty() || secret.len() > MAX_SECRET {
            return Err(CredentialError::InvalidSecret);
        }
        #[derive(Serialize)]
        struct SetRequest<'a> {
            version: u8,
            action: &'a str,
            key: &'a str,
            secret: &'a str,
        }
        self.invoke(
            SetRequest {
                version: 1,
                action: "set",
                key,
                secret,
            },
            cancel,
        )
        .await?;
        Ok(())
    }

    pub async fn delete(
        &self,
        key: &str,
        cancel: &CancellationToken,
    ) -> Result<bool, CredentialError> {
        if !key_valid(key) {
            return Err(CredentialError::InvalidKey);
        }
        let result = self
            .invoke(json!({"version":1,"action":"delete","key":key}), cancel)
            .await?;
        result.0["deleted"]
            .as_bool()
            .ok_or(CredentialError::ResponseInvalid)
    }

    async fn invoke(
        &self,
        request: impl Serialize,
        cancel: &CancellationToken,
    ) -> Result<SensitiveJson, CredentialError> {
        let mut writer = RequestWriter(Zeroizing::new(Vec::new()));
        serde_json::to_writer(&mut writer, &request).map_err(|_| CredentialError::InvalidSecret)?;
        self.invoke_bytes(&writer.0, cancel).await
    }

    async fn invoke_bytes(
        &self,
        bytes: &[u8],
        cancel: &CancellationToken,
    ) -> Result<SensitiveJson, CredentialError> {
        if cancel.is_cancelled() {
            return Err(CredentialError::Cancelled);
        }
        if cfg!(feature = "local-acceptance") {
            return Err(CredentialError::Unavailable);
        }
        if bytes.len() > MAX_REQUEST {
            return Err(CredentialError::InvalidSecret);
        }
        let _permit = self
            .permits
            .try_acquire()
            .map_err(|_| CredentialError::Busy)?;
        let path = sibling::checked_path(|| {
            if self.lookup_source == HelperLookupSource::BundleSibling {
                sibling::resolve(&sibling::current_native()?, None)
            } else {
                Ok(self.executable.clone())
            }
        })?;
        #[cfg(target_os = "macos")]
        let signature = if self.lookup_source == HelperLookupSource::BundleSibling
            || !cfg!(any(debug_assertions, feature = "test-fixtures"))
        {
            Some(sibling::mac::verify(&path)?)
        } else {
            None
        };
        let mut child = Command::new(&path)
            .env("PEER_AGENT_HOME", &self.data_home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    CredentialError::NotFound
                } else {
                    CredentialError::SpawnFailed
                }
            })?;
        // Authenticate the running image before sending even a key name.
        #[cfg(target_os = "macos")]
        if let Some(hash) = signature {
            sibling::mac::loaded(child.id().ok_or(CredentialError::Denied)?, &hash)?;
        }
        let mut stdin = child.stdin.take().ok_or(CredentialError::Unavailable)?;
        let stdout = child.stdout.take().ok_or(CredentialError::Unavailable)?;
        let stderr = child.stderr.take().ok_or(CredentialError::Unavailable)?;
        let exchange = async {
            let write = async {
                stdin
                    .write_all(bytes)
                    .await
                    .map_err(|_| CredentialError::Unavailable)?;
                stdin
                    .shutdown()
                    .await
                    .map_err(|_| CredentialError::Unavailable)?;
                drop(stdin);
                Ok::<_, CredentialError>(())
            };
            let wait = async { child.wait().await.map_err(|_| CredentialError::Unavailable) };
            let (_, output, _, status) = tokio::try_join!(
                write,
                read_bounded(stdout, MAX_RESPONSE),
                read_bounded(stderr, 64 * 1024),
                wait
            )?;
            Ok((output, status))
        };
        let outcome = tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(CredentialError::Cancelled),
            _ = tokio::time::sleep(self.deadline) => Err(CredentialError::Timeout),
            result = exchange => result,
        };
        if outcome.is_err() {
            // kill_on_drop also covers callers dropping/aborting this future.
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        let (output, status) = outcome?;
        if status.code().is_none() {
            return Err(CredentialError::Signal);
        }
        let decoded = decode_json_bounded(
            &output,
            JsonLimits {
                bytes: MAX_RESPONSE,
                nodes: 1024,
                depth: 16,
                string_bytes: MAX_RESPONSE,
            },
        )
        .map_err(|_| {
            if status.success() {
                CredentialError::ResponseInvalid
            } else {
                CredentialError::Nonzero
            }
        })?;
        let mut response = decoded.value;
        if !status.success()
            && !(response["version"] == 1
                && response["ok"] == false
                && response["error"]["code"].is_string())
        {
            scrub(&mut response);
            return Err(CredentialError::Nonzero);
        }
        if response["version"].as_u64() != Some(1) || !response["ok"].is_boolean() {
            scrub(&mut response);
            return Err(CredentialError::ResponseInvalid);
        }
        if response["ok"] != true {
            // Error bodies and stderr are untrusted; neither is exposed or logged.
            let error = match response["error"]["code"].as_str() {
                Some(
                    "credential_key_namespace_denied"
                    | "credential_access_denied"
                    | "credential_helper_denied",
                ) => CredentialError::Denied,
                Some("secure_storage_unavailable") => CredentialError::SecureStorageUnavailable,
                Some("vault_master_key_missing") => CredentialError::MasterKeyMissing,
                Some("vault_master_key_invalid") => CredentialError::MasterKeyInvalid,
                Some("credential_vault_unavailable") => CredentialError::VaultUnavailable,
                Some("credential_vault_invalid") => CredentialError::VaultInvalid,
                Some("credential_vault_authentication_failed") => {
                    CredentialError::VaultAuthenticationFailed
                }
                Some("credential_oauth_refresh_pending") => CredentialError::OAuthRefreshPending,
                _ if !status.success() => CredentialError::Nonzero,
                _ => CredentialError::HelperRejected,
            };
            scrub(&mut response);
            return Err(error);
        }
        if !status.success() {
            scrub(&mut response);
            return Err(CredentialError::HelperRejected);
        }
        if !response["data"].is_object() {
            scrub(&mut response);
            return Err(CredentialError::ResponseInvalid);
        }
        let data = response["data"].take();
        scrub(&mut response);
        Ok(SensitiveJson(data))
    }
}

pub(crate) fn scrub(value: &mut Value) {
    use zeroize::Zeroize;
    match value {
        Value::String(s) => s.zeroize(),
        Value::Array(a) => a.iter_mut().for_each(scrub),
        Value::Object(o) => {
            for (mut key, mut value) in std::mem::take(o) {
                key.zeroize();
                scrub(&mut value);
            }
        }
        _ => {}
    }
}

async fn read_bounded(
    mut reader: impl AsyncRead + Unpin,
    limit: usize,
) -> Result<Zeroizing<Vec<u8>>, CredentialError> {
    let mut bytes = Zeroizing::new(Vec::new());
    let mut chunk = Zeroizing::new([0u8; 4096]);
    loop {
        let read = reader
            .read(chunk.as_mut_slice())
            .await
            .map_err(|_| CredentialError::Unavailable)?;
        if read == 0 {
            return Ok(bytes);
        }
        if bytes.len().saturating_add(read) > limit {
            return Err(CredentialError::ResponseLimit);
        }
        bytes.extend_from_slice(&chunk[..read]);
    }
}

/// A daemon-only, startup snapshot. Never accept a caller-supplied file name,
/// bind address or credential through a tool or control request.
pub struct WebhookSource {
    pub workspace_id: String,
    pub source_id: String,
    pub generation: uuid::Uuid,
    pub port: u16,
    pub secret: std::sync::Arc<Secret>,
}

#[cfg(unix)]
pub fn webhook_sources(home: &Path) -> Option<Vec<WebhookSource>> {
    use rustix::fs::{Mode, OFlags, open, openat};
    use std::{io::Read, os::unix::fs::MetadataExt};
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields, rename_all = "camelCase")]
    struct Entry {
        workspace_id: String,
        source_id: String,
        generation: String,
        port: u16,
        secret: String,
    }
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let dir = flags | OFlags::DIRECTORY;
    let root = open(home, dir, Mode::empty()).ok()?;
    let runtime = openat(root, "project-runtime", dir, Mode::empty()).ok()?;
    let file =
        std::fs::File::from(openat(runtime, "webhook-sources.json", flags, Mode::empty()).ok()?);
    let meta = file.metadata().ok()?;
    if !meta.is_file()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.nlink() != 1
        || meta.mode() & 0o7777 != 0o600
    {
        return None;
    }
    let mut raw = Zeroizing::new(Vec::new());
    file.take(65537).read_to_end(&mut raw).ok()?;
    if raw.len() > 65536 {
        return None;
    }
    let entries: Vec<Entry> = serde_json::from_slice(&raw).ok()?;
    if entries.len() > 32 {
        return None;
    }
    let mut ids = std::collections::HashSet::new();
    let mut ports = std::collections::HashSet::new();
    entries
        .into_iter()
        .map(|e| {
            let secret = Secret::from_string(e.secret).ok()?;
            let generation = uuid::Uuid::parse_str(&e.generation).ok()?;
            if secret.expose().len() < 32
                || generation.get_version_num() != 4
                || e.port < 1024
                || !ports.insert(e.port)
                || !ids.insert((e.workspace_id.clone(), e.source_id.clone()))
            {
                return None;
            }
            Some(WebhookSource {
                workspace_id: e.workspace_id,
                source_id: e.source_id,
                generation,
                port: e.port,
                secret: std::sync::Arc::new(secret),
            })
        })
        .collect()
}

// A POSIX mode cannot establish a Windows ACL. Keep helper registrations
// available but do not trust a plaintext source file without equivalent proof.
#[cfg(not(unix))]
pub fn webhook_sources(_: &Path) -> Option<Vec<WebhookSource>> {
    None
}

#[cfg(all(test, unix))]
#[test]
fn daemon_sources_require_an_owned_private_regular_file() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("project-runtime");
    std::fs::create_dir(&dir).unwrap();
    let file = dir.join("webhook-sources.json");
    let load = || webhook_sources(root.path());
    assert!(load().is_none());
    std::fs::write(&file, "[]").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(load().is_none());
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(load().unwrap().is_empty());
    let alias = dir.join("alias");
    std::fs::hard_link(&file, &alias).unwrap();
    assert!(load().is_none());
    std::fs::remove_file(&file).unwrap();
    symlink(&alias, &file).unwrap();
    assert!(load().is_none());
}

impl HelperClient {
    pub(crate) fn failure_facts(
        &self,
        error: Option<CredentialError>,
    ) -> peer_protocol::projection::FailureFacts {
        use CredentialError::*;
        use peer_protocol::projection::{
            CauseCode as C, FailureFacts, FailureStage as S, HelperExitKind as E,
        };
        let (stage, cause, exit) = match error {
            Some(NotFound) => (S::HelperLookup, C::HelperNotFound, Some(E::Missing)),
            Some(SpawnFailed) => (S::HelperSpawn, C::HelperExitFailed, None),
            Some(Denied) if self.lookup_source == HelperLookupSource::BundleSibling => {
                (S::HelperLookup, C::BindingInvalid, Some(E::Denied))
            }
            Some(Denied) => (S::HelperGet, C::HelperDenied, Some(E::Denied)),
            Some(Timeout) => (S::HelperGet, C::HelperTimeout, Some(E::Timeout)),
            Some(Signal) => (S::HelperGet, C::HelperExitFailed, Some(E::Signal)),
            Some(Nonzero) => (S::HelperGet, C::HelperExitFailed, Some(E::Nonzero)),
            Some(Cancelled) => (S::HelperGet, C::HelperExitFailed, Some(E::Cancelled)),
            Some(ResponseInvalid | ResponseLimit | InvalidSecret) => {
                (S::HelperGet, C::HelperInvalidReply, Some(E::InvalidReply))
            }
            None => (S::HelperGet, C::CredentialMissing, Some(E::Empty)),
            _ => (S::HelperGet, C::HelperExitFailed, None),
        };
        FailureFacts {
            provider_digest: None,
            stage,
            cause,
            source: self.lookup_source,
            exists: if error == Some(NotFound) {
                Some(false)
            } else {
                self.executable.try_exists().ok()
            },
            exit,
            duration_ms: 0,
        }
    }
}

#[cfg(test)]
mod diagnostic_tests {
    use super::*;
    use peer_protocol::projection::{
        CauseCode as C, FailureFacts, FailureStage as S, FailureSubjectV1, HelperExitKind as E,
    };
    #[test]
    fn missing_helper_preserves_selected_route_without_paths() {
        use HelperLookupSource::*;
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("sk-CANARY-SECRET-999");
        for (explicit, relative, expected) in [
            (Some(dir.join("override")), "peer-native", VerifiedOverride),
            (Option::None, "peer-native", NativeSibling),
            (Option::None, "Resources/bin/peer-native", BundleSibling),
        ] {
            let facts = HelperClient::lookup(
                home.path(),
                explicit.unwrap_or_else(|| dir.join(relative)),
                expected,
            )
            .err()
            .unwrap();
            assert_eq!(
                (facts.stage, facts.cause),
                (S::HelperLookup, C::HelperNotFound)
            );
            assert_eq!(
                (facts.source, facts.exists, facts.exit),
                (expected, Some(false), Some(E::Missing))
            );
            let diagnostic = facts
                .bind(
                    FailureSubjectV1::Attempt {
                        attempt_id: "a1".into(),
                    },
                    Option::None,
                    true,
                    true,
                )
                .unwrap();
            let wire = serde_json::to_string(&diagnostic).unwrap();
            for secret in ["CANARY", home.path().to_str().unwrap()] {
                assert!(!wire.contains(secret) && !format!("{facts:?}").contains(secret));
            }
        }
    }

    #[test]
    fn helper_failure_is_honest_and_canaries_never_cross_wire_or_log() {
        let home = tempfile::tempdir().unwrap();
        let client = HelperClient::new(
            &home.path().join("sk-CANARY-SECRET-999"),
            home.path(),
            Duration::from_secs(1),
        )
        .unwrap();
        let mut cases = vec![];
        for (error, cause, exit) in [
            (
                Some(CredentialError::NotFound),
                C::HelperNotFound,
                E::Missing,
            ),
            (Some(CredentialError::Denied), C::HelperDenied, E::Denied),
            (
                Some(CredentialError::Nonzero),
                C::HelperExitFailed,
                E::Nonzero,
            ),
            (
                Some(CredentialError::Signal),
                C::HelperExitFailed,
                E::Signal,
            ),
            (Some(CredentialError::Timeout), C::HelperTimeout, E::Timeout),
            (
                Some(CredentialError::ResponseInvalid),
                C::HelperInvalidReply,
                E::InvalidReply,
            ),
            (None, C::CredentialMissing, E::Empty),
        ] {
            let f = client.failure_facts(error);
            assert_eq!((f.cause, f.exit), (cause, Some(exit)));
            cases.push(f);
        }
        for (stage, cause) in [
            (S::Config, C::ConfigReadFailed),
            (S::Frozen, C::ModelMismatch),
            (S::Oauth, C::OauthFailed),
            (S::ModelLoad, C::PreparationTimeout),
            (S::Verification, C::VerifierUnavailable),
        ] {
            cases.push(FailureFacts::new(stage, cause));
        }
        for facts in cases {
            let subject = FailureSubjectV1::Attempt {
                attempt_id: "turn-123".into(),
            };
            for raw in [
                "sk-CANARY-SECRET-999",
                "/Users/secret/path/vault.json",
                "Bearer CANARY_TOKEN",
                "stderr: CANARY",
                "HTTP 500: CANARY",
                "ghp_CANARY",
            ] {
                assert!(facts.bind(subject.clone(), Some(raw), true, true).is_err());
                let failure = facts.bind(subject.clone(), None, true, true).unwrap();
                let json = serde_json::to_string(&failure).unwrap();
                assert!(!format!("{facts:?} {failure:?} {json}").contains(raw));
            }
        }
    }
    #[tokio::test]
    async fn config_read_failure_has_only_opaque_provider_identity() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("llm-providers.json"), "HTTP 500: CANARY").unwrap();
        let facts = crate::model_config::load_model_diagnosed(
            home.path(),
            &json!({"modelProviderId":"sk-CANARY-SECRET-999"}),
            &CancellationToken::new(),
        )
        .await
        .err()
        .unwrap();
        assert_eq!((facts.stage, facts.cause), (S::Config, C::ConfigReadFailed));
        let wire = serde_json::to_string(
            &facts
                .bind(
                    FailureSubjectV1::Attempt {
                        attempt_id: "a".into(),
                    },
                    None,
                    true,
                    false,
                )
                .unwrap(),
        )
        .unwrap();
        assert!(wire.contains("provider-"));
        assert!(!wire.contains("CANARY"));
    }
}
