//! Install an official engine into `<data>/runtimes/managed/<id>/<version>`.
//! Downloads stay in a staging directory until checksum, extract, and the marker agree.
use crate::harness::cli_resolve::locate_host_tool;
use crate::manifest::install_plan::{self, PlanKind, RuntimeInstallPlan};
use peer_protocol::runtime_manifest::ManagedInstallKind;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;

const MAX_DOWNLOAD: u64 = 512 * 1024 * 1024;
const MAX_EXTRACT: u64 = 3 * MAX_DOWNLOAD / 2;
const MAX_ENTRIES: usize = 8_192;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(240);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(150);
const PROGRESS_BYTES: u64 = 256 * 1024;

static FLIGHTS: LazyLock<Mutex<BTreeSet<String>>> = LazyLock::new(|| Mutex::new(BTreeSet::new()));

#[derive(Clone, Debug)]
pub struct ManagedInstallRequest {
    pub data_home: PathBuf,
    pub manifest_id: String,
    pub operation_id: String,
    pub force_reinstall: bool,
    pub allow_loopback: bool,
    pub archive_override: Option<ArchiveOverride>,
    pub tools: Option<HostTools>,
}

#[derive(Clone, Debug)]
pub struct ArchiveOverride {
    pub url: String,
    pub sha256: String,
}

#[derive(Clone, Debug, Default)]
pub struct HostTools {
    pub npm: Option<PathBuf>,
    pub node: Option<PathBuf>,
    pub uv: Option<PathBuf>,
}

impl HostTools {
    fn discover() -> Self {
        Self {
            npm: locate_host_tool("npm"),
            node: locate_host_tool("node"),
            uv: locate_host_tool("uv"),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallProgress {
    pub operation_id: String,
    pub manifest_id: String,
    pub phase: InstallPhase,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub downloaded_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub percent: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallPhase {
    Preparing,
    Downloading,
    Verifying,
    Extracting,
    InstallingPackage,
    Done,
    Failed,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum InstallReceipt {
    Ready(InstallSuccess),
    Failed(InstallFailure),
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallSuccess {
    pub ok: bool,
    pub manifest_id: String,
    pub install_kind: ManagedInstallKind,
    pub installed_version: String,
    pub binary_path: String,
    pub display_path: String,
    pub resolved_path: Option<String>,
    pub launch_args: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    pub managed_dir: String,
    pub already_installed: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallFailure {
    pub ok: bool,
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub missing_tool: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InstallMarker {
    manifest_id: String,
    version: String,
    binary_path: String,
    launch_args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    env: BTreeMap<String, String>,
}

pub(crate) struct Flight(String);

pub(crate) fn reserve_removal(id: &str) -> Option<Flight> {
    safe_manifest_id(id).then(|| acquire(id).ok()).flatten()
}

impl Drop for Flight {
    fn drop(&mut self) {
        if let Ok(mut flights) = FLIGHTS.lock() {
            flights.remove(&self.0);
        }
    }
}

struct StagingDir(PathBuf);

impl Drop for StagingDir {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

impl StagingDir {
    fn persist(mut self, dest: &Path) -> io::Result<()> {
        replace_dir(&self.0, dest)?;
        self.0 = PathBuf::new();
        Ok(())
    }
}

#[derive(Debug)]
struct Failure {
    code: &'static str,
    message: String,
    missing_tool: Option<&'static str>,
    detail: Option<String>,
}

pub async fn install_managed_runtime<F>(
    request: ManagedInstallRequest,
    mut progress: F,
) -> InstallReceipt
where
    F: FnMut(InstallProgress),
{
    let Some(mut plan) = install_plan::plan_for_host(&request.manifest_id) else {
        return InstallReceipt::Failed(failure_receipt(&Failure {
            code: "RUNTIME_INSTALL_UNSUPPORTED",
            message: "这个引擎没有可一键安装的官方分发。".into(),
            missing_tool: None,
            detail: None,
        }));
    };
    if let Some(override_url) = &request.archive_override {
        if !request.allow_loopback {
            return fail_receipt(&Failure {
                code: "RUNTIME_INSTALL_URL_REJECTED",
                message: "测试下载地址只在显式的本机回环开关下可用。".into(),
                missing_tool: None,
                detail: None,
            });
        }
        if let Err(error) = apply_archive_override(&mut plan, override_url, true) {
            return fail_receipt(&error);
        }
    }
    let tools = request.tools.clone().unwrap_or_else(HostTools::discover);
    match execute(&request, &plan, &tools, &mut progress).await {
        Ok(success) => InstallReceipt::Ready(success),
        Err(error) => {
            emit(
                &mut progress,
                &request,
                InstallPhase::Failed,
                None,
                None,
                Some(error.message.clone()),
            );
            fail_receipt(&error)
        }
    }
}

fn fail_receipt(error: &Failure) -> InstallReceipt {
    InstallReceipt::Failed(failure_receipt(error))
}

fn failure_receipt(error: &Failure) -> InstallFailure {
    InstallFailure {
        ok: false,
        code: error.code.into(),
        message: error.message.clone(),
        missing_tool: error.missing_tool.map(str::to_owned),
        detail: error.detail.clone(),
    }
}

fn apply_archive_override(
    plan: &mut RuntimeInstallPlan,
    override_url: &ArchiveOverride,
    allow_loopback: bool,
) -> Result<(), Failure> {
    let sha = override_url.sha256.trim().to_ascii_lowercase();
    if sha.len() != 64 || !sha.chars().all(|char| char.is_ascii_hexdigit()) {
        return Err(Failure {
            code: "RUNTIME_INSTALL_CHECKSUM_MISMATCH",
            message: "测试安装包缺少可用的 SHA-256。".into(),
            missing_tool: None,
            detail: None,
        });
    }
    accepted_url(&override_url.url, allow_loopback)?;
    match &mut plan.kind {
        PlanKind::Binary {
            archive_url,
            sha256,
            ..
        } => {
            *archive_url = override_url.url.clone();
            *sha256 = Some(sha);
            Ok(())
        }
        _ => Err(Failure {
            code: "RUNTIME_INSTALL_UNSUPPORTED",
            message: "只有官方二进制分发可以使用离线测试地址。".into(),
            missing_tool: None,
            detail: None,
        }),
    }
}

async fn execute<F>(
    request: &ManagedInstallRequest,
    plan: &RuntimeInstallPlan,
    tools: &HostTools,
    progress: &mut F,
) -> Result<InstallSuccess, Failure>
where
    F: FnMut(InstallProgress),
{
    if !safe_manifest_id(&request.manifest_id) {
        return Err(Failure {
            code: "RUNTIME_INSTALL_UNSUPPORTED",
            message: "引擎标识无效，无法创建受管目录。".into(),
            missing_tool: None,
            detail: None,
        });
    }
    let _flight = acquire(&request.manifest_id)?;
    let root = request
        .data_home
        .join("runtimes")
        .join("managed")
        .join(&request.manifest_id);
    let dest = root.join(version_dir(&plan.version));
    emit(progress, request, InstallPhase::Preparing, None, None, None);
    if !request.force_reinstall
        && let Some(marker) = cached_marker(&dest, &request.manifest_id, &plan.version)
        && verify_bundle(plan, &dest, Path::new(&marker.binary_path))
            .await
            .is_ok()
    {
        emit(
            progress,
            request,
            InstallPhase::Done,
            None,
            None,
            Some("已命中受管缓存".into()),
        );
        return Ok(success_from_marker(plan, &dest, &marker, true));
    }
    fs::create_dir_all(&root).map_err(|error| io_failure("无法创建受管目录", error))?;
    let staging_path = root.join(format!(
        ".staging-{}-{}",
        request.manifest_id,
        uuid::Uuid::new_v4().simple()
    ));
    fs::create_dir(&staging_path).map_err(|error| io_failure("无法创建安装临时目录", error))?;
    let staging = StagingDir(staging_path);
    let (binary, sha) = match &plan.kind {
        PlanKind::Binary {
            archive_url,
            cmd,
            sha256,
            ..
        } => {
            let payload = staging.0.join(".payload");
            let digest = download(
                archive_url,
                &payload,
                request.allow_loopback,
                request,
                progress,
            )
            .await?;
            emit(progress, request, InstallPhase::Verifying, None, None, None);
            verify_sha(&digest, sha256.as_deref())?;
            emit(
                progress,
                request,
                InstallPhase::Extracting,
                None,
                None,
                None,
            );
            let binary = extract_archive(&payload, &staging.0, cmd)?;
            let _ = fs::remove_file(&payload);
            (binary, digest)
        }
        PlanKind::Npm { package, bin, .. } => {
            emit(
                progress,
                request,
                InstallPhase::InstallingPackage,
                None,
                None,
                Some(format!("正在通过本机 npm 隔离预装 {package}")),
            );
            let binary = install_npm(
                &staging.0,
                package,
                bin.as_deref(),
                tools,
                request,
                progress,
            )
            .await?;
            (binary, None)
        }
        PlanKind::Uvx { package, .. } => {
            emit(
                progress,
                request,
                InstallPhase::InstallingPackage,
                None,
                None,
                Some(format!("正在通过本机 uv 隔离预装 {package}")),
            );
            let binary = install_uv(&staging.0, package, tools, request, progress).await?;
            (binary, None)
        }
    };
    make_executable(&binary).map_err(|error| io_failure("无法标记受管可执行文件", error))?;
    verify_bundle(plan, &staging.0, &binary).await?;
    let relative = binary.strip_prefix(&staging.0).map_err(|_| Failure {
        code: "RUNTIME_INSTALL_ENTRY_MISSING",
        message: "安装结果没有落在受管目录内。".into(),
        missing_tool: None,
        detail: None,
    })?;
    let final_binary = dest.join(relative);
    let marker = InstallMarker {
        manifest_id: request.manifest_id.clone(),
        version: plan.version.clone(),
        binary_path: final_binary.to_string_lossy().into_owned(),
        launch_args: plan.launch_args().to_vec(),
        sha256: sha.or_else(|| match &plan.kind {
            PlanKind::Binary { sha256, .. } => sha256.clone(),
            _ => None,
        }),
        env: plan.env(),
    };
    fs::write(
        staging.0.join(".peer-installed.json"),
        serde_json::to_vec_pretty(&marker).map_err(|_| Failure {
            code: "RUNTIME_INSTALL_PACKAGE_FAILED",
            message: "无法写入安装标记。".into(),
            missing_tool: None,
            detail: None,
        })?,
    )
    .map_err(|error| io_failure("无法写入安装标记", error))?;
    staging
        .persist(&dest)
        .map_err(|error| io_failure("无法将受管安装放入最终目录", error))?;
    emit(progress, request, InstallPhase::Done, None, None, None);
    Ok(success_from_marker(plan, &dest, &marker, false))
}

fn success_from_marker(
    plan: &RuntimeInstallPlan,
    dest: &Path,
    marker: &InstallMarker,
    already: bool,
) -> InstallSuccess {
    InstallSuccess {
        ok: true,
        manifest_id: plan.manifest_id.clone(),
        install_kind: plan.kind_name(),
        installed_version: plan.version.clone(),
        binary_path: marker.binary_path.clone(),
        display_path: marker.binary_path.clone(),
        resolved_path: super::cli_resolve::validate_override(Path::new(&marker.binary_path))
            .ok()
            .and_then(|p| p.to_str().map(str::to_owned)),
        launch_args: marker.launch_args.clone(),
        env: marker.env.clone(),
        managed_dir: dest.to_string_lossy().into_owned(),
        already_installed: already,
    }
}

fn acquire(manifest_id: &str) -> Result<Flight, Failure> {
    let mut flights = FLIGHTS.lock().unwrap_or_else(|poison| poison.into_inner());
    if !flights.insert(manifest_id.to_owned()) {
        return Err(Failure {
            code: "RUNTIME_INSTALL_IN_PROGRESS",
            message: "这个引擎正在安装，请等当前安装结束再试。".into(),
            missing_tool: None,
            detail: None,
        });
    }
    Ok(Flight(manifest_id.to_owned()))
}

async fn download<F>(
    url: &str,
    dest: &Path,
    allow_loopback: bool,
    request: &ManagedInstallRequest,
    progress: &mut F,
) -> Result<Option<String>, Failure>
where
    F: FnMut(InstallProgress),
{
    let parsed = accepted_url(url, allow_loopback)?;
    let client = reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(TOTAL_TIMEOUT)
        .redirect(redirect_policy(allow_loopback))
        .user_agent("peer-agent-runtime-install")
        .no_proxy()
        .build()
        .map_err(|error| download_failure(error.to_string()))?;
    let response = client
        .get(parsed)
        .send()
        .await
        .map_err(|error| download_failure(error.to_string()))?;
    if !response.status().is_success() {
        return Err(download_failure(format!("HTTP {}", response.status())));
    }
    let total = response.content_length();
    if total.is_some_and(|len| len > MAX_DOWNLOAD) {
        return Err(too_large());
    }
    let mut file = tokio::fs::File::create(dest)
        .await
        .map_err(|error| io_failure("无法写入下载文件", error))?;
    let mut hasher = Sha256::new();
    let mut downloaded = 0u64;
    let mut since_emit = 0u64;
    let mut last_emit = Instant::now();
    let mut stream = response;
    while let Some(chunk) = stream
        .chunk()
        .await
        .map_err(|error| download_failure(error.to_string()))?
    {
        let next = downloaded.saturating_add(chunk.len() as u64);
        if next > MAX_DOWNLOAD {
            return Err(too_large());
        }
        hasher.update(&chunk);
        tokio::io::AsyncWriteExt::write_all(&mut file, &chunk)
            .await
            .map_err(|error| io_failure("无法写入下载文件", error))?;
        downloaded = next;
        since_emit = since_emit.saturating_add(chunk.len() as u64);
        if last_emit.elapsed() >= PROGRESS_INTERVAL || since_emit >= PROGRESS_BYTES {
            emit(
                progress,
                request,
                InstallPhase::Downloading,
                Some(downloaded),
                total,
                None,
            );
            since_emit = 0;
            last_emit = Instant::now();
        }
    }
    tokio::io::AsyncWriteExt::flush(&mut file)
        .await
        .map_err(|error| io_failure("无法写入下载文件", error))?;
    emit(
        progress,
        request,
        InstallPhase::Downloading,
        Some(downloaded),
        total.or(Some(downloaded)),
        None,
    );
    Ok(Some(hex_encode(&hasher.finalize())))
}

fn verify_sha(actual: &Option<String>, expected: Option<&str>) -> Result<(), Failure> {
    let Some(expected) = expected.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(());
    };
    let expected = expected.to_ascii_lowercase();
    let Some(actual) = actual else {
        return Err(checksum_mismatch());
    };
    if expected.len() != 64
        || actual.len() != expected.len()
        || actual.as_bytes().ct_eq(expected.as_bytes()).unwrap_u8() != 1
    {
        return Err(checksum_mismatch());
    }
    Ok(())
}

fn extract_archive(payload: &Path, staging: &Path, cmd: &str) -> Result<PathBuf, Failure> {
    let mut header = [0u8; 4];
    let read = fs::File::open(payload)
        .and_then(|mut file| file.read(&mut header))
        .map_err(|error| io_failure("无法读取下载文件", error))?;
    let kind = archive_kind(payload, &header[..read]);
    match kind {
        ArchiveKind::Zip => unpack_zip(payload, staging)?,
        ArchiveKind::TarGz => unpack_tar(payload, staging, TarCompression::Gzip)?,
        ArchiveKind::TarBz2 => unpack_tar(payload, staging, TarCompression::Bzip2)?,
        ArchiveKind::Raw => {
            let name = command_basename(cmd)?;
            let dest = join_within(staging, Path::new(&name))?;
            fs::copy(payload, &dest)
                .map_err(|error| io_failure("无法保存官方可执行文件", error))?;
        }
    }
    resolve_command(staging, cmd)
}

#[derive(Clone, Copy)]
enum ArchiveKind {
    Zip,
    TarGz,
    TarBz2,
    Raw,
}

#[derive(Clone, Copy)]
enum TarCompression {
    Gzip,
    Bzip2,
}

fn archive_kind(path: &Path, header: &[u8]) -> ArchiveKind {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        return ArchiveKind::TarGz;
    }
    if name.ends_with(".tar.bz2") || name.ends_with(".tbz2") {
        return ArchiveKind::TarBz2;
    }
    if name.ends_with(".zip") {
        return ArchiveKind::Zip;
    }
    if header.starts_with(b"PK") {
        return ArchiveKind::Zip;
    }
    if header.starts_with(&[0x1f, 0x8b]) {
        return ArchiveKind::TarGz;
    }
    if header.starts_with(b"BZh") {
        return ArchiveKind::TarBz2;
    }
    ArchiveKind::Raw
}

fn unpack_zip(payload: &Path, staging: &Path) -> Result<(), Failure> {
    let file = fs::File::open(payload).map_err(|error| io_failure("无法读取压缩包", error))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|_| extract_rejected("无法打开 zip"))?;
    if archive.len() > MAX_ENTRIES {
        return Err(extract_rejected("压缩包文件过多"));
    }
    let mut remaining = MAX_EXTRACT;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|_| extract_rejected("无法读取 zip 条目"))?;
        let name = entry.name().to_owned();
        if name.ends_with('/') {
            let dir = join_within(staging, Path::new(name.trim_end_matches('/')))?;
            fs::create_dir_all(&dir).map_err(|error| io_failure("无法创建解压目录", error))?;
            continue;
        }
        if entry.size() > remaining {
            return Err(too_large());
        }
        let dest = join_within(staging, Path::new(&name))?;
        #[cfg(unix)]
        let mode = entry.unix_mode();
        write_entry(staging, &dest, &mut entry, &mut remaining)?;
        // Keep a companion binary executable. Drop setuid, setgid, sticky, and
        // world-write instead of replaying the archive mode.
        #[cfg(unix)]
        apply_zip_mode(&dest, mode)?;
    }
    Ok(())
}

#[cfg(unix)]
fn apply_zip_mode(dest: &Path, mode: Option<u32>) -> Result<(), Failure> {
    use std::os::unix::fs::PermissionsExt;
    let bits = if mode.is_some_and(|mode| (mode & 0o111) != 0) {
        0o755
    } else {
        0o644
    };
    fs::set_permissions(dest, fs::Permissions::from_mode(bits))
        .map_err(|error| io_failure("无法设置解压权限", error))
}

fn unpack_tar(payload: &Path, staging: &Path, compression: TarCompression) -> Result<(), Failure> {
    let file = fs::File::open(payload).map_err(|error| io_failure("无法读取压缩包", error))?;
    match compression {
        TarCompression::Gzip => {
            let decoder = flate2::read::GzDecoder::new(file);
            unpack_tar_entries(decoder, staging)
        }
        TarCompression::Bzip2 => {
            let decoder = bzip2::read::BzDecoder::new(file);
            unpack_tar_entries(decoder, staging)
        }
    }
}

fn unpack_tar_entries<R: Read>(decoder: R, staging: &Path) -> Result<(), Failure> {
    let mut archive = tar::Archive::new(decoder);
    archive.set_preserve_permissions(false);
    archive.set_unpack_xattrs(false);
    let mut remaining = MAX_EXTRACT;
    let mut count = 0usize;
    for entry in archive
        .entries()
        .map_err(|_| extract_rejected("无法读取 tar 条目"))?
    {
        count += 1;
        if count > MAX_ENTRIES {
            return Err(extract_rejected("压缩包文件过多"));
        }
        let mut entry = entry.map_err(|_| extract_rejected("无法读取 tar 条目"))?;
        let path = entry
            .path()
            .map_err(|_| extract_rejected("压缩包路径无效"))?
            .into_owned();
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            let dir = join_within(staging, &path)?;
            fs::create_dir_all(&dir).map_err(|error| io_failure("无法创建解压目录", error))?;
            continue;
        }
        if kind.is_symlink() || kind.is_hard_link() {
            let target = entry
                .link_name()
                .map_err(|_| extract_rejected("符号链接无效"))?
                .ok_or_else(|| extract_rejected("符号链接无效"))?;
            let link = join_within(staging, &path)?;
            let resolved = resolve_link(staging, &link, &target)?;
            if let Some(parent) = link.parent() {
                fs::create_dir_all(parent)
                    .map_err(|error| io_failure("无法创建解压目录", error))?;
            }
            symlink_file(&resolved, &link)?;
            continue;
        }
        let declared = entry.header().size().unwrap_or(u64::MAX);
        if declared > remaining {
            return Err(too_large());
        }
        let dest = join_within(staging, &path)?;
        write_entry(staging, &dest, &mut entry, &mut remaining)?;
    }
    Ok(())
}

fn write_entry(
    root: &Path,
    dest: &Path,
    reader: &mut impl Read,
    remaining: &mut u64,
) -> Result<(), Failure> {
    if !parents_are_plain(root, dest.parent().unwrap_or(root)) {
        return Err(extract_rejected("解压路径越过受管目录"));
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|error| io_failure("无法创建解压目录", error))?;
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dest)
        .map_err(|error| io_failure("无法写入解压文件", error))?;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let read = reader
            .read(&mut buf)
            .map_err(|error| io_failure("无法读取压缩条目", error))?;
        if read == 0 {
            break;
        }
        let read = read as u64;
        if *remaining < read {
            return Err(too_large());
        }
        *remaining -= read;
        file.write_all(&buf[..read as usize])
            .map_err(|error| io_failure("无法写入解压文件", error))?;
    }
    Ok(())
}

fn resolve_command(staging: &Path, cmd: &str) -> Result<PathBuf, Failure> {
    let trimmed = cmd.trim().trim_start_matches(['.', '/', '\\']);
    let relative = Path::new(trimmed);
    let path = join_within(staging, relative)?;
    if !path.is_file() {
        return Err(Failure {
            code: "RUNTIME_INSTALL_ENTRY_MISSING",
            message: "官方安装包里没有声明的可执行文件。".into(),
            missing_tool: None,
            detail: Some(cmd.into()),
        });
    }
    Ok(path)
}

fn command_basename(cmd: &str) -> Result<String, Failure> {
    let base = cmd.rsplit(['/', '\\']).next().unwrap_or("").trim();
    if base.is_empty() || base == "." || base == ".." || base.contains('\0') {
        return Err(Failure {
            code: "RUNTIME_INSTALL_ENTRY_MISSING",
            message: "官方可执行文件名无效。".into(),
            missing_tool: None,
            detail: Some(cmd.into()),
        });
    }
    Ok(base.to_owned())
}

async fn install_npm<F>(
    staging: &Path,
    package: &str,
    bin: Option<&str>,
    tools: &HostTools,
    request: &ManagedInstallRequest,
    progress: &mut F,
) -> Result<PathBuf, Failure>
where
    F: FnMut(InstallProgress),
{
    let npm = tools.npm.as_ref().ok_or_else(|| Failure {
        code: "RUNTIME_INSTALL_PREREQ_MISSING",
        message: "本机尚未安装 Node.js / npm，请先安装 Node.js 18+ 后重试。".into(),
        missing_tool: Some("npm"),
        detail: None,
    })?;
    fs::write(staging.join("package.json"), b"{\"private\":true}\n")
        .map_err(|error| io_failure("无法准备隔离 package.json", error))?;
    let prefix = staging.to_string_lossy();
    let mut args = vec![
        "install",
        "--prefix",
        &prefix,
        "--no-audit",
        "--no-fund",
        "--omit=dev",
        package,
    ];
    if request.manifest_id == "pi" {
        args.push(install_plan::PI_CLI);
    }
    let detail = run_command(
        npm,
        &args,
        staging,
        &[("PATH", child_path(tools.node.as_deref()))],
        request,
        progress,
    )
    .await?;
    if !detail.is_empty() {
        emit(
            progress,
            request,
            InstallPhase::InstallingPackage,
            None,
            None,
            Some(detail),
        );
    }
    resolve_npm_bin(staging, package, bin)
}

async fn install_uv<F>(
    staging: &Path,
    package: &str,
    tools: &HostTools,
    request: &ManagedInstallRequest,
    progress: &mut F,
) -> Result<PathBuf, Failure>
where
    F: FnMut(InstallProgress),
{
    let uv = tools.uv.as_ref().ok_or_else(|| Failure {
        code: "RUNTIME_INSTALL_PREREQ_MISSING",
        message: "本机尚未安装 uv，请先安装 uv 后重试。".into(),
        missing_tool: Some("uv"),
        detail: None,
    })?;
    let tools_dir = staging.join("tools");
    let bin_dir = staging.join("bin");
    fs::create_dir_all(&tools_dir).map_err(|error| io_failure("无法准备 uv 工具目录", error))?;
    fs::create_dir_all(&bin_dir).map_err(|error| io_failure("无法准备 uv 工具目录", error))?;
    let _ = run_command(
        uv,
        &["tool", "install", "--force", package],
        staging,
        &[
            ("UV_TOOL_DIR", tools_dir.into_os_string()),
            ("UV_TOOL_BIN_DIR", bin_dir.clone().into_os_string()),
            ("PATH", child_path(tools.node.as_deref())),
        ],
        request,
        progress,
    )
    .await?;
    fs::read_dir(&bin_dir)
        .map_err(|error| io_failure("无法读取 uv 安装结果", error))?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .find(|path| path.is_file())
        .ok_or_else(|| Failure {
            code: "RUNTIME_INSTALL_ENTRY_MISSING",
            message: "uv 安装完成，但没有找到可执行文件。".into(),
            missing_tool: None,
            detail: None,
        })
}

#[cfg(any(windows, test))]
fn is_batch_script(program: &Path) -> bool {
    program
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
}

#[cfg(any(windows, test))]
fn quote_cmd_arg(arg: &str) -> String {
    let mut quoted = String::with_capacity(arg.len() + 2);
    quoted.push('"');
    for ch in arg.chars() {
        if ch == '"' {
            quoted.push('"');
        }
        quoted.push(ch);
    }
    quoted.push('"');
    quoted
}

/// `cmd.exe /D /S /C` strips one leading and one trailing quote. The extra
/// pair leaves the script path quoted after that strip. CreateProcess cannot
/// execute `.cmd` / `.bat` itself (`os error 193`).
#[cfg(any(windows, test))]
fn batch_invocation(program: &Path, args: &[&str]) -> String {
    let mut body = quote_cmd_arg(&program.to_string_lossy());
    for arg in args {
        body.push(' ');
        body.push_str(&quote_cmd_arg(arg));
    }
    format!("\"{body}\"")
}

fn command_host(program: &Path) -> PathBuf {
    #[cfg(windows)]
    if is_batch_script(program) {
        return std::env::var_os("ComSpec")
            .map(PathBuf::from)
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| PathBuf::from("cmd.exe"));
    }
    program.to_path_buf()
}

async fn run_command<F>(
    program: &Path,
    args: &[&str],
    cwd: &Path,
    env: &[(&str, std::ffi::OsString)],
    request: &ManagedInstallRequest,
    progress: &mut F,
) -> Result<String, Failure>
where
    F: FnMut(InstallProgress),
{
    use process_wrap::tokio::{CommandWrap, KillOnDrop};
    use tokio::io::{AsyncBufReadExt, BufReader};
    let host = command_host(program);
    let mut command = CommandWrap::with_new(&host, |cmd| {
        #[cfg(windows)]
        {
            if is_batch_script(program) {
                cmd.args(["/D", "/S", "/C"])
                    .raw_arg(batch_invocation(program, args));
            } else {
                cmd.args(args);
            }
            cmd.creation_flags(crate::recorder::CREATE_NO_WINDOW);
        }
        #[cfg(not(windows))]
        {
            cmd.args(args);
        }
        cmd.current_dir(cwd)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        for (key, value) in env {
            cmd.env(key, value);
        }
    });
    command.wrap(KillOnDrop);
    #[cfg(unix)]
    command.wrap(process_wrap::tokio::ProcessGroup::leader());
    #[cfg(windows)]
    command.wrap(process_wrap::tokio::JobObject);
    let mut child = command.spawn().map_err(|error| Failure {
        code: "RUNTIME_INSTALL_PACKAGE_FAILED",
        message: "无法启动隔离安装进程。".into(),
        missing_tool: None,
        detail: Some(error.to_string()),
    })?;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut pipes = Vec::new();
    if let Some(pipe) = child.stdout().take() {
        let tx = tx.clone();
        pipes.push(tokio::spawn(async move {
            let mut lines = BufReader::new(pipe).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if tx.send(line).is_err() {
                    break;
                }
            }
        }));
    }
    if let Some(pipe) = child.stderr().take() {
        let tx = tx.clone();
        pipes.push(tokio::spawn(async move {
            let mut lines = BufReader::new(pipe).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if tx.send(line).is_err() {
                    break;
                }
            }
        }));
    }
    drop(tx);
    let mut tail = std::collections::VecDeque::<String>::new();
    let mut wait = std::pin::pin!(child.wait());
    let mut deadline = std::pin::pin!(tokio::time::sleep(TOTAL_TIMEOUT));
    let mut push_line = |line: String| {
        if tail.len() == 8 {
            tail.pop_front();
        }
        // Never forward free-form package script output, even a token split across lines.
        let line = match line.split_whitespace().next() {
            Some("added") => "Packages added",
            Some("updated") => "Packages updated",
            Some("removed") => "Packages removed",
            _ => "Package manager running",
        }
        .to_owned();
        tail.push_back(line.clone());
        emit(
            progress,
            request,
            InstallPhase::InstallingPackage,
            None,
            None,
            Some(line),
        );
    };
    let status = loop {
        tokio::select! {
            () = &mut deadline => {
                return Err(Failure {
                    code: "RUNTIME_INSTALL_DOWNLOAD_FAILED",
                    message: "隔离安装超时，请检查网络后重试。".into(),
                    missing_tool: None,
                    detail: None,
                });
            }
            line = rx.recv() => {
                let Some(line) = line else {
                    break (&mut wait).await.map_err(|error| Failure {
                        code: "RUNTIME_INSTALL_PACKAGE_FAILED",
                        message: "隔离安装进程没有正常结束。".into(),
                        missing_tool: None,
                        detail: Some(error.to_string()),
                    })?;
                };
                push_line(line);
            }
            status = &mut wait => {
                while let Ok(line) = rx.try_recv() {
                    push_line(line);
                }
                break status.map_err(|error| Failure {
                    code: "RUNTIME_INSTALL_PACKAGE_FAILED",
                    message: "隔离安装进程没有正常结束。".into(),
                    missing_tool: None,
                    detail: Some(error.to_string()),
                })?;
            }
        }
    };
    for pipe in pipes {
        let _ = pipe.await;
    }
    if !status.success() {
        return Err(Failure {
            code: "RUNTIME_INSTALL_PACKAGE_FAILED",
            message: "隔离安装失败。".into(),
            missing_tool: None,
            detail: Some(tail.into_iter().collect::<Vec<_>>().join("\n")),
        });
    }
    Ok(tail.into_iter().collect::<Vec<_>>().join("\n"))
}

fn child_path(node: Option<&Path>) -> std::ffi::OsString {
    let mut dirs = Vec::new();
    if let Some(dir) = node.and_then(|path| path.parent()) {
        dirs.push(dir.to_path_buf());
    }
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    std::env::join_paths(dirs).unwrap_or_else(|_| std::env::var_os("PATH").unwrap_or_default())
}

fn resolve_npm_bin(staging: &Path, package: &str, bin: Option<&str>) -> Result<PathBuf, Failure> {
    let mut names = Vec::new();
    if let Some(bin) = bin {
        names.push(bin.to_owned());
    }
    names.extend(package_bin_names(staging, package));
    let bin_dir = staging.join("node_modules").join(".bin");
    for name in names {
        for candidate in bin_filenames(&name) {
            let path = bin_dir.join(&candidate);
            if super::managed_entry::npm(staging, &path, package).is_some() {
                return Ok(path);
            }
        }
    }
    Err(Failure {
        code: "RUNTIME_INSTALL_ENTRY_MISSING",
        message: "npm 安装完成，但没有找到可执行入口。".into(),
        missing_tool: None,
        detail: Some(package.into()),
    })
}

fn package_bin_names(staging: &Path, package: &str) -> Vec<String> {
    let manifest = staging
        .join("node_modules")
        .join(package_dir(package))
        .join("package.json");
    let Ok(text) = fs::read_to_string(manifest) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    match &value["bin"] {
        serde_json::Value::Object(map) => map.keys().cloned().collect(),
        serde_json::Value::String(_) => package_dir(package)
            .file_name()
            .map(|name| vec![name.to_string_lossy().into_owned()])
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

pub(super) fn package_dir(spec: &str) -> PathBuf {
    let name = spec.split_once("==").map(|(name, _)| name).unwrap_or(spec);
    let name = if let Some(rest) = name.strip_prefix('@') {
        match rest.split_once('@') {
            Some((scoped, _)) => format!("@{scoped}"),
            None => format!("@{rest}"),
        }
    } else {
        name.split_once('@')
            .map(|(name, _)| name.to_owned())
            .unwrap_or_else(|| name.to_owned())
    };
    PathBuf::from(name)
}

fn bin_filenames(name: &str) -> Vec<String> {
    #[cfg(windows)]
    {
        vec![
            format!("{name}.cmd"),
            format!("{name}.ps1"),
            format!("{name}.exe"),
            name.to_owned(),
        ]
    }
    #[cfg(not(windows))]
    {
        vec![name.to_owned()]
    }
}

fn accepted_url(raw: &str, allow_loopback: bool) -> Result<reqwest::Url, Failure> {
    let url = reqwest::Url::parse(raw).map_err(|_| url_rejected())?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(url_rejected());
    }
    match url.scheme() {
        "https" => Ok(url),
        "http" if allow_loopback && loopback_host(&url) => Ok(url),
        _ => Err(url_rejected()),
    }
}

fn loopback_host(url: &reqwest::Url) -> bool {
    match url.host_str() {
        Some("127.0.0.1" | "localhost" | "[::1]") => true,
        Some(host) => host.eq_ignore_ascii_case("localhost"),
        None => false,
    }
}

fn redirect_policy(allow_loopback: bool) -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error(io::Error::other("too many redirects"));
        }
        if accepted_url(attempt.url().as_str(), allow_loopback).is_err() {
            return attempt.error(io::Error::other("redirect rejected"));
        }
        attempt.follow()
    })
}

fn join_within(root: &Path, rel: &Path) -> Result<PathBuf, Failure> {
    if rel.as_os_str().is_empty() {
        return Err(extract_rejected("压缩包路径为空"));
    }
    let mut out = root.to_path_buf();
    for component in rel.components() {
        match component {
            Component::Normal(part) => {
                let text = part.to_string_lossy();
                if text.is_empty() || text.contains('\0') || text == ".." {
                    return Err(extract_rejected("压缩包路径越界"));
                }
                out.push(part);
            }
            Component::CurDir => {}
            _ => return Err(extract_rejected("压缩包路径越界")),
        }
    }
    if out == root || !out.starts_with(root) {
        return Err(extract_rejected("压缩包路径越界"));
    }
    Ok(out)
}

fn resolve_link(root: &Path, link: &Path, target: &Path) -> Result<PathBuf, Failure> {
    if target.is_absolute() {
        return Err(extract_rejected("符号链接指向受管目录之外"));
    }
    let mut out = link.parent().unwrap_or(root).to_path_buf();
    for component in target.components() {
        match component {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() || !out.starts_with(root) {
                    return Err(extract_rejected("符号链接指向受管目录之外"));
                }
            }
            _ => return Err(extract_rejected("符号链接指向受管目录之外")),
        }
    }
    if !out.starts_with(root) {
        return Err(extract_rejected("符号链接指向受管目录之外"));
    }
    Ok(out)
}

fn parents_are_plain(root: &Path, dir: &Path) -> bool {
    let Ok(rel) = dir.strip_prefix(root) else {
        return false;
    };
    let mut cursor = root.to_path_buf();
    for component in rel.components() {
        cursor.push(component);
        match fs::symlink_metadata(&cursor) {
            Ok(meta) if meta.file_type().is_symlink() => return false,
            Ok(meta) if meta.is_file() => return false,
            _ => {}
        }
    }
    true
}

fn symlink_file(target: &Path, link: &Path) -> Result<(), Failure> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link)
            .map_err(|error| io_failure("无法创建受管符号链接", error))
    }
    #[cfg(not(unix))]
    {
        let _ = (target, link);
        Err(extract_rejected("当前平台不接受安装包中的符号链接"))
    }
}

async fn verify_bundle(
    plan: &RuntimeInstallPlan,
    root: &Path,
    binary: &Path,
) -> Result<(), Failure> {
    let invalid = || Failure {
        code: "RUNTIME_INSTALL_ENTRY_MISSING",
        message: "受管程序或配套程序版本校验失败。".into(),
        missing_tool: None,
        detail: None,
    };
    match plan.manifest_id.as_str() {
        "omp" => {
            let PlanKind::Binary {
                sha256: Some(expected),
                ..
            } = &plan.kind
            else {
                return Err(invalid());
            };
            let mut file = fs::File::open(binary).map_err(|_| invalid())?;
            let mut digest = Sha256::new();
            io::copy(&mut file, &mut digest).map_err(|_| invalid())?;
            verify_sha(&Some(format!("{:x}", digest.finalize())), Some(expected))?;
            super::managed_entry::checked(root, binary).ok_or_else(invalid)?;
        }
        "pi" => {
            let adapter = super::managed_entry::npm(root, binary, "pi-acp").ok_or_else(invalid)?;
            if super::dependencies::adapter_version(&adapter).as_deref() != Some("0.0.35") {
                return Err(invalid());
            }
            let cli = super::dependencies::bundled_pi(root).ok_or_else(invalid)?;
            let launch = super::dependencies::pi_launch(&cli)
                .await
                .map_err(|_| invalid())?;
            let version = super::dependencies::verify_pi(&launch)
                .await
                .map_err(|_| invalid())?;
            if !install_plan::PI_CLI.ends_with(&format!("@{version}")) {
                return Err(invalid());
            }
        }
        _ => {}
    }
    Ok(())
}

fn cached_marker(dest: &Path, manifest_id: &str, version: &str) -> Option<InstallMarker> {
    let marker: InstallMarker =
        serde_json::from_slice(&fs::read(dest.join(".peer-installed.json")).ok()?).ok()?;
    if marker.manifest_id != manifest_id || marker.version != version {
        return None;
    }
    let path = PathBuf::from(&marker.binary_path);
    if !path
        .canonicalize()
        .ok()?
        .starts_with(dest.canonicalize().ok()?)
    {
        return None;
    }
    if let Some(launch) = super::managed_entry::resolve(&path) {
        launch.ok()?;
    }
    if !path.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if path.metadata().ok()?.permissions().mode() & 0o111 == 0 {
            return None;
        }
    }
    Some(marker)
}

fn make_executable(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(path)?.permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(path, permissions)?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

fn replace_dir(staging: &Path, dest: &Path) -> io::Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    if dest.exists() {
        let backup = dest.with_file_name(format!(".replacing-{}", uuid::Uuid::new_v4().simple()));
        fs::rename(dest, &backup)?;
        if let Err(error) = fs::rename(staging, dest) {
            let _ = fs::rename(&backup, dest);
            return Err(error);
        }
        let _ = fs::remove_dir_all(backup);
        Ok(())
    } else {
        fs::rename(staging, dest)
    }
}

fn emit<F>(
    progress: &mut F,
    request: &ManagedInstallRequest,
    phase: InstallPhase,
    downloaded: Option<u64>,
    total: Option<u64>,
    detail: Option<String>,
) where
    F: FnMut(InstallProgress),
{
    let percent = match (downloaded, total) {
        (Some(done), Some(total)) if total > 0 => {
            Some(((done.saturating_mul(100)) / total).min(100) as u8)
        }
        _ => None,
    };
    progress(InstallProgress {
        operation_id: request.operation_id.clone(),
        manifest_id: request.manifest_id.clone(),
        phase,
        downloaded_bytes: downloaded,
        total_bytes: total,
        percent,
        detail,
    });
}

fn safe_manifest_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id.starts_with(|char: char| char.is_ascii_lowercase())
        && id
            .chars()
            .all(|char| char.is_ascii_lowercase() || char.is_ascii_digit() || char == '_')
}

fn version_dir(version: &str) -> String {
    let mut out = String::new();
    for char in version.chars().take(64) {
        if char.is_ascii_alphanumeric() || matches!(char, '.' | '-' | '_') {
            out.push(char);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "unversioned".into()
    } else {
        out
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0xf) as usize] as char);
    }
    out
}

fn io_failure(message: &str, error: io::Error) -> Failure {
    Failure {
        code: "RUNTIME_INSTALL_DOWNLOAD_FAILED",
        message: format!("{message}。"),
        missing_tool: None,
        detail: Some(error.to_string()),
    }
}

fn download_failure(detail: String) -> Failure {
    Failure {
        code: "RUNTIME_INSTALL_DOWNLOAD_FAILED",
        message: "下载官方安装包失败，请检查网络后重试。".into(),
        missing_tool: None,
        detail: Some(detail),
    }
}

fn checksum_mismatch() -> Failure {
    Failure {
        code: "RUNTIME_INSTALL_CHECKSUM_MISMATCH",
        message: "官方安装包校验失败，已丢弃下载内容。".into(),
        missing_tool: None,
        detail: None,
    }
}

fn too_large() -> Failure {
    Failure {
        code: "RUNTIME_INSTALL_TOO_LARGE",
        message: "官方安装包超过允许的体积。".into(),
        missing_tool: None,
        detail: None,
    }
}

fn extract_rejected(detail: &str) -> Failure {
    Failure {
        code: "RUNTIME_INSTALL_EXTRACT_REJECTED",
        message: "安装包路径不安全，已中止解压。".into(),
        missing_tool: None,
        detail: Some(detail.into()),
    }
}

fn url_rejected() -> Failure {
    Failure {
        code: "RUNTIME_INSTALL_URL_REJECTED",
        message: "只接受官方 HTTPS 下载地址。".into(),
        missing_tool: None,
        detail: None,
    }
}

/// Environment recorded by a managed install, limited to the marker next to that binary.
pub(crate) fn managed_marker_env(binary: &Path) -> Vec<(String, String)> {
    let Some(root) = managed_root(binary) else {
        return Vec::new();
    };
    let mut dir = binary.parent();
    for _ in 0..6 {
        let Some(current) = dir else {
            break;
        };
        if !current.starts_with(&root) {
            break;
        }
        let marker = current.join(".peer-installed.json");
        if let Ok(bytes) = fs::read(&marker)
            && let Ok(parsed) = serde_json::from_slice::<InstallMarker>(&bytes)
        {
            return parsed
                .env
                .into_iter()
                .filter(|(key, value)| marker_env_allowed(key, value))
                .collect();
        }
        dir = current.parent();
    }
    Vec::new()
}

fn managed_root(binary: &Path) -> Option<PathBuf> {
    let components: Vec<_> = binary.components().collect();
    components.windows(2).find_map(|window| {
        matches!(
            (window.first(), window.get(1)),
            (
                Some(Component::Normal(parent)),
                Some(Component::Normal(child))
            ) if *parent == std::ffi::OsStr::new("runtimes") && *child == std::ffi::OsStr::new("managed")
        )
        .then(|| {
            let mut path = PathBuf::new();
            for component in &components {
                path.push(component);
                if path.ends_with(Path::new("runtimes/managed"))
                    || path.ends_with(Path::new("runtimes\\managed"))
                {
                    break;
                }
            }
            path
        })
    })
}

fn marker_env_allowed(key: &str, value: &str) -> bool {
    (3..=64).contains(&key.len())
        && key.starts_with(|char: char| char.is_ascii_uppercase())
        && key
            .chars()
            .all(|char| char.is_ascii_uppercase() || char.is_ascii_digit() || char == '_')
        && !matches!(
            key,
            "PATH"
                | "PATHEXT"
                | "HOME"
                | "USERPROFILE"
                | "PI_ACP_PI_COMMAND"
                | "NODE_OPTIONS"
                | "SHELL"
                | "COMSPEC"
                | "TMPDIR"
                | "TMP"
                | "TEMP"
        )
        && !key.starts_with("LD_")
        && !key.starts_with("DYLD_")
        && !value.is_empty()
        && value.len() <= 4096
        && !value
            .chars()
            .any(|char| char == '\n' || char == '\r' || char == '\0')
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::io::Write;

    fn request(home: &Path, id: &str, allow_loopback: bool) -> ManagedInstallRequest {
        ManagedInstallRequest {
            data_home: home.to_path_buf(),
            manifest_id: id.into(),
            operation_id: "op".into(),
            force_reinstall: false,
            allow_loopback,
            archive_override: None,
            tools: None,
        }
    }

    fn script() -> &'static [u8] {
        b"#!/bin/sh\nprintf 'tool 1.2.3\\n'\n"
    }

    fn sha(bytes: &[u8]) -> String {
        hex_encode(&Sha256::digest(bytes))
    }

    fn serve(body: Vec<u8>) -> String {
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for _ in 0..4 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 1024];
                let _ = std::io::Read::read(&mut stream, &mut buf);
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&body);
            }
        });
        format!("http://127.0.0.1:{port}/payload.bin")
    }

    fn binary_plan(id: &str, url: &str, cmd: &str, sha256: &str) -> RuntimeInstallPlan {
        RuntimeInstallPlan {
            manifest_id: id.into(),
            version: "1.2.3".into(),
            kind: PlanKind::Binary {
                archive_url: url.into(),
                cmd: cmd.into(),
                args: Vec::new(),
                sha256: Some(sha256.into()),
            },
            website: None,
            manual_command: None,
        }
    }

    async fn run_plan(home: &Path, plan: &RuntimeInstallPlan) -> InstallReceipt {
        let req = request(home, &plan.manifest_id, true);
        let tools = HostTools::default();
        match execute(&req, plan, &tools, &mut |_| {}).await {
            Ok(success) => InstallReceipt::Ready(success),
            Err(error) => InstallReceipt::Failed(failure_receipt(&error)),
        }
    }

    fn zip_bytes(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            for (name, bytes) in files {
                writer.start_file(*name, options).unwrap();
                writer.write_all(bytes).unwrap();
            }
            writer.finish().unwrap();
        }
        cursor.into_inner()
    }

    fn slip_targz(name: &[u8], bytes: &[u8]) -> Vec<u8> {
        let mut header = vec![0u8; 512];
        header[..name.len()].copy_from_slice(name);
        let size = format!("{:011o}", bytes.len());
        header[124..135].copy_from_slice(size.as_bytes());
        header[156] = b'0';
        header[148..156].fill(b' ');
        let sum: u32 = header.iter().map(|byte| u32::from(*byte)).sum();
        let checksum = format!("{sum:06o}\0 ");
        header[148..156].copy_from_slice(checksum.as_bytes());
        let mut raw = header;
        raw.extend_from_slice(bytes);
        raw.resize(raw.len().div_ceil(512) * 512, 0);
        raw.extend_from_slice(&[0u8; 1024]);
        let mut encoded = Vec::new();
        {
            let mut encoder =
                flate2::write::GzEncoder::new(&mut encoded, flate2::Compression::default());
            encoder.write_all(&raw).unwrap();
            encoder.finish().unwrap();
        }
        encoded
    }

    fn targz_bytes(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut raw = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut raw);
            for (name, bytes) in files {
                let mut header = tar::Header::new_gnu();
                header.set_size(bytes.len() as u64);
                header.set_mode(0o644);
                header.set_cksum();
                builder.append_data(&mut header, *name, *bytes).unwrap();
            }
            builder.finish().unwrap();
        }
        let mut encoded = Vec::new();
        {
            let mut encoder =
                flate2::write::GzEncoder::new(&mut encoded, flate2::Compression::default());
            encoder.write_all(&raw).unwrap();
            encoder.finish().unwrap();
        }
        encoded
    }

    #[tokio::test]
    async fn zip_install_verifies_checksum_and_hits_the_cache() {
        let bytes = zip_bytes(&[("tool", script())]);
        let digest = sha(&bytes);
        let url = serve(bytes);
        let home = tempfile::tempdir().unwrap();
        let plan = binary_plan("zip_tool", &url, "./tool", &digest);
        let first = run_plan(home.path(), &plan).await;
        let InstallReceipt::Ready(first) = first else {
            panic!("install failed: {first:?}");
        };
        assert!(!first.already_installed);
        let binary = PathBuf::from(&first.binary_path);
        assert!(binary.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_ne!(binary.metadata().unwrap().permissions().mode() & 0o111, 0);
        }
        let second = run_plan(home.path(), &plan).await;
        let InstallReceipt::Ready(second) = second else {
            panic!("cache miss: {second:?}");
        };
        assert!(second.already_installed);
        assert_eq!(second.binary_path, first.binary_path);
    }

    #[tokio::test]
    async fn targz_installs_a_nested_command() {
        let bytes = targz_bytes(&[("bin/tool", script())]);
        let url = serve(bytes.clone());
        let home = tempfile::tempdir().unwrap();
        let plan = binary_plan("tar_tool", &url, "./bin/tool", &sha(&bytes));
        let InstallReceipt::Ready(done) = run_plan(home.path(), &plan).await else {
            panic!("tar install failed");
        };
        assert!(done.binary_path.ends_with("bin/tool") || done.binary_path.ends_with("bin\\tool"));
        assert!(PathBuf::from(&done.binary_path).is_file());
    }

    #[tokio::test]
    async fn raw_binary_is_saved_under_the_command_name() {
        let bytes = script().to_vec();
        let url = serve(bytes.clone());
        let home = tempfile::tempdir().unwrap();
        let plan = binary_plan("raw_tool", &url, "./duo-darwin-arm64", &sha(&bytes));
        let InstallReceipt::Ready(done) = run_plan(home.path(), &plan).await else {
            panic!("raw install failed");
        };
        assert!(done.binary_path.ends_with("duo-darwin-arm64"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_ne!(
                fs::metadata(&done.binary_path)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o111,
                0
            );
        }
    }

    #[tokio::test]
    async fn checksum_mismatch_removes_staging() {
        let bytes = zip_bytes(&[("tool", script())]);
        let url = serve(bytes);
        let home = tempfile::tempdir().unwrap();
        let plan = binary_plan(
            "bad_hash",
            &url,
            "./tool",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        );
        let InstallReceipt::Failed(error) = run_plan(home.path(), &plan).await else {
            panic!("checksum should fail");
        };
        assert_eq!(error.code, "RUNTIME_INSTALL_CHECKSUM_MISMATCH");
        let root = home.path().join("runtimes/managed/bad_hash");
        let leftovers = fs::read_dir(&root)
            .map(|entries| entries.count())
            .unwrap_or(0);
        assert_eq!(leftovers, 0, "staging must not remain");
    }

    #[tokio::test]
    async fn rejects_cleartext_urls_that_are_not_loopback() {
        let home = tempfile::tempdir().unwrap();
        let plan = binary_plan(
            "remote_http",
            "http://example.com/tool.zip",
            "./tool",
            &"ab".repeat(32),
        );
        let InstallReceipt::Failed(error) = run_plan(home.path(), &plan).await else {
            panic!("http host should be rejected");
        };
        assert_eq!(error.code, "RUNTIME_INSTALL_URL_REJECTED");
        let req = ManagedInstallRequest {
            allow_loopback: false,
            ..request(home.path(), "loop_off", false)
        };
        let plan = binary_plan(
            "loop_off",
            "http://127.0.0.1:9/tool.zip",
            "./tool",
            &"ab".repeat(32),
        );
        let error = execute(&req, &plan, &HostTools::default(), &mut |_| {})
            .await
            .unwrap_err();
        assert_eq!(error.code, "RUNTIME_INSTALL_URL_REJECTED");
    }

    #[tokio::test]
    async fn zip_slip_and_tar_slip_are_rejected() {
        let zip = zip_bytes(&[("../escape.txt", b"nope")]);
        let url = serve(zip.clone());
        let home = tempfile::tempdir().unwrap();
        let plan = binary_plan("zip_slip", &url, "./tool", &sha(&zip));
        let InstallReceipt::Failed(error) = run_plan(home.path(), &plan).await else {
            panic!("zip slip should fail");
        };
        assert_eq!(error.code, "RUNTIME_INSTALL_EXTRACT_REJECTED");
        assert!(!home.path().join("escape.txt").exists());
        assert!(
            !home
                .path()
                .join("runtimes/managed/zip_slip/escape.txt")
                .exists()
        );

        let tar = slip_targz(b"../escape.txt", b"nope");
        let url = serve(tar.clone());
        let plan = binary_plan("tar_slip", &url, "./tool", &sha(&tar));
        let InstallReceipt::Failed(error) = run_plan(home.path(), &plan).await else {
            panic!("tar slip should fail");
        };
        assert_eq!(error.code, "RUNTIME_INSTALL_EXTRACT_REJECTED");
        assert!(
            !home
                .path()
                .join("runtimes/managed/tar_slip/escape.txt")
                .exists()
        );
    }

    #[test]
    fn windows_batch_invocation_survives_cmd_slash_s_quote_stripping() {
        let line = batch_invocation(
            Path::new(r"C:\Program Files\npm.cmd"),
            &["install", "--prefix", r"C:\work\stage", "pkg@1.0.0"],
        );
        assert!(line.starts_with('"') && line.ends_with('"'), "{line}");
        assert_eq!(
            &line[1..line.len() - 1],
            r#""C:\Program Files\npm.cmd" "install" "--prefix" "C:\work\stage" "pkg@1.0.0""#
        );
        assert!(is_batch_script(Path::new("npm.cmd")));
        assert!(is_batch_script(Path::new("tool.BAT")));
        assert!(!is_batch_script(Path::new("npm")));
        assert!(!is_batch_script(Path::new("uv.exe")));
    }

    #[tokio::test]
    async fn npm_prefix_install_resolves_the_bin_and_reports_a_missing_npm() {
        let home = tempfile::tempdir().unwrap();
        let log = home.path().join("npm-args");
        #[cfg(not(windows))]
        let npm = {
            let npm = home.path().join("npm");
            fs::write(
                &npm,
                format!(
                    "#!/bin/sh\nprintf '%s\\n' \"$@\" > {}\nprefix=\"\"\nprev=\"\"\nfor arg in \"$@\"; do\n  if [ \"$prev\" = \"--prefix\" ]; then prefix=\"$arg\"; fi\n  prev=\"$arg\"\ndone\nmkdir -p \"$prefix/node_modules/.bin\" \"$prefix/node_modules/example\"\nprintf '%s\\n' '{{\"name\":\"example\",\"bin\":{{\"example\":\"bin.js\"}}}}' > \"$prefix/node_modules/example/package.json\"\nprintf '%s\\n' '#!/bin/sh' 'printf example\\n' > \"$prefix/node_modules/.bin/example\"\nchmod +x \"$prefix/node_modules/.bin/example\"\n",
                    log.display()
                ),
            )
            .unwrap();
            make_executable(&npm).unwrap();
            npm
        };
        #[cfg(windows)]
        let npm = {
            let npm = home.path().join("npm.cmd");
            let log_path = log.display().to_string();
            fs::write(
                &npm,
                format!(
                    "@echo off\r\nsetlocal EnableDelayedExpansion\r\n> \"{log_path}\" echo %*\r\nset \"prefix=\"\r\nset \"prev=\"\r\n:parse\r\nif \"%~1\"==\"\" goto write\r\nif /I \"!prev!\"==\"--prefix\" set \"prefix=%~1\"\r\nset \"prev=%~1\"\r\nshift\r\ngoto parse\r\n:write\r\nif \"%prefix%\"==\"\" exit /b 1\r\nmkdir \"%prefix%\\node_modules\\.bin\"\r\nmkdir \"%prefix%\\node_modules\\example\"\r\n> \"%prefix%\\node_modules\\example\\package.json\" echo {{\"name\":\"example\",\"bin\":{{\"example\":\"bin.js\"}}}}\r\n> \"%prefix%\\node_modules\\example\\bin.js\" echo console.log(1)\r\n> \"%prefix%\\node_modules\\.bin\\example.cmd\" echo @echo example\r\nexit /b 0\r\n"
                ),
            )
            .unwrap();
            npm
        };
        let node = home.path().join("node");
        fs::write(&node, "#!/bin/sh\nexit 0\n").unwrap();
        make_executable(&node).unwrap();
        let plan = RuntimeInstallPlan {
            manifest_id: "npm_tool".into(),
            version: "1.0.0".into(),
            kind: PlanKind::Npm {
                package: "example@1.0.0".into(),
                bin: Some("example".into()),
                args: vec!["--acp".into()],
                env: BTreeMap::new(),
            },
            website: None,
            manual_command: None,
        };
        let req = request(home.path(), "npm_tool", false);
        let tools = HostTools {
            npm: Some(npm),
            node: Some(node),
            uv: None,
        };
        let done = execute(&req, &plan, &tools, &mut |_| {}).await.unwrap();
        assert!(
            done.binary_path
                .replace('\\', "/")
                .contains("node_modules/.bin/example"),
            "{}",
            done.binary_path
        );
        let args = fs::read_to_string(&log).unwrap();
        assert!(args.contains("--prefix"), "{args}");
        assert!(args.contains("--no-audit"), "{args}");
        assert!(args.contains("example@1.0.0"), "{args}");
        let missing_plan = RuntimeInstallPlan {
            manifest_id: "npm_missing".into(),
            ..plan
        };
        let missing = execute(
            &request(home.path(), "npm_missing", false),
            &missing_plan,
            &HostTools::default(),
            &mut |_| {},
        )
        .await
        .unwrap_err();
        assert_eq!(missing.code, "RUNTIME_INSTALL_PREREQ_MISSING");
        assert_eq!(missing.missing_tool, Some("npm"));
    }

    #[cfg(unix)]
    #[test]
    fn zip_keeps_companion_executable_bits_without_setuid() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let payload = dir.path().join("bundle.zip");
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            let stored = zip::CompressionMethod::Stored;
            let executable = zip::write::SimpleFileOptions::default()
                .compression_method(stored)
                .unix_permissions(0o100755);
            writer
                .start_file("localharness_external", executable)
                .unwrap();
            writer.write_all(b"companion").unwrap();
            let plain = zip::write::SimpleFileOptions::default()
                .compression_method(stored)
                .unix_permissions(0o100644);
            writer.start_file("readme.txt", plain).unwrap();
            writer.write_all(b"note").unwrap();
            let setuid = zip::write::SimpleFileOptions::default()
                .compression_method(stored)
                .unix_permissions(0o104755);
            writer.start_file("setuid-bin", setuid).unwrap();
            writer.write_all(b"nope").unwrap();
            writer.finish().unwrap();
        }
        fs::write(&payload, cursor.into_inner()).unwrap();
        let staging = dir.path().join("out");
        fs::create_dir(&staging).unwrap();
        unpack_zip(&payload, &staging).unwrap();
        let mode = |name: &str| {
            fs::metadata(staging.join(name))
                .unwrap()
                .permissions()
                .mode()
        };
        assert_eq!(mode("localharness_external") & 0o7777, 0o755);
        assert_eq!(mode("readme.txt") & 0o7777, 0o644);
        assert_eq!(mode("setuid-bin") & 0o7777, 0o755);
    }
}
