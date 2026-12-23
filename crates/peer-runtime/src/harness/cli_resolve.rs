//! Resolve manifest-declared executables and the PATH their wrappers inherit.
use peer_protocol::runtime_manifest::RuntimeDiscoverySpec;
use std::{
    collections::HashSet,
    env,
    ffi::OsString,
    path::{Path, PathBuf},
};

#[cfg(unix)]
use std::{ffi::OsStr, fs};

#[derive(Clone, Copy)]
pub(super) enum EngineCli {
    Codex,
    Claude,
}

impl EngineCli {
    pub(super) fn discovery(self) -> &'static RuntimeDiscoverySpec {
        let id = match self {
            Self::Codex => "codex",
            Self::Claude => "claude_code",
        };
        &crate::manifest::ManifestCatalog::get(id)
            .expect("embedded CLI manifest")
            .discovery
    }
}

/// Absolute paths only. A Windows npm shim is resolved to its known JS entry;
/// the batch file never runs or supplies arguments.
#[derive(Debug)]
pub(super) struct ResolvedLaunch {
    pub(super) program: PathBuf,
    pub(super) effective_path: OsString,
    pub(super) pi_command: Option<PathBuf>,
    pub(super) config_override: Option<(String, PathBuf)>,
    #[cfg(windows)]
    pub(super) script: Option<PathBuf>,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct ResolveContext {
    inherited_path: OsString,
    home: Option<PathBuf>,
    #[cfg(unix)]
    shell: Option<PathBuf>,
    #[cfg(windows)]
    app_data: Option<PathBuf>,
    #[cfg(windows)]
    local_app_data: Option<PathBuf>,
    #[cfg(windows)]
    program_files: Option<PathBuf>,
    #[cfg(windows)]
    program_files_x86: Option<PathBuf>,
    #[cfg(windows)]
    system_root: Option<PathBuf>,
}

impl ResolveContext {
    fn from_host() -> Self {
        Self {
            inherited_path: env::var_os("PATH").unwrap_or_default(),
            #[cfg(unix)]
            home: absolute_env("HOME").or_else(|| env::home_dir().filter(|dir| dir.is_absolute())),
            #[cfg(unix)]
            shell: absolute_env("SHELL"),
            #[cfg(windows)]
            home: absolute_env("USERPROFILE"),
            #[cfg(windows)]
            app_data: absolute_env("APPDATA"),
            #[cfg(windows)]
            local_app_data: absolute_env("LOCALAPPDATA"),
            #[cfg(windows)]
            program_files: absolute_env("ProgramFiles"),
            #[cfg(windows)]
            program_files_x86: absolute_env("ProgramFiles(x86)"),
            #[cfg(windows)]
            system_root: absolute_env("SystemRoot"),
        }
    }

    fn fast_path(&self, discovery: &RuntimeDiscoverySpec) -> SearchPath {
        let mut path = SearchPath::default();
        path.extend(env::split_paths(&self.inherited_path));
        #[cfg(unix)]
        {
            path.extend(discovery.static_dirs_unix.iter().filter_map(|dir| {
                if let Some(relative) = dir.strip_prefix("~/") {
                    self.home.as_ref().map(|home| home.join(relative))
                } else {
                    Some(PathBuf::from(dir))
                }
            }));
            path.extend(self.nvm_alias_bin());
        }
        #[cfg(windows)]
        path.extend(discovery.static_dirs_win.iter().filter_map(|dir| {
            let Some(dir_without_percent) = dir.strip_prefix('%') else {
                return Some(PathBuf::from(dir));
            };
            let (variable, relative) = dir_without_percent.split_once('%')?;
            let root = match variable {
                "USERPROFILE" => &self.home,
                "APPDATA" => &self.app_data,
                "LOCALAPPDATA" => &self.local_app_data,
                "ProgramFiles" => &self.program_files,
                "ProgramFiles(x86)" => &self.program_files_x86,
                "SystemRoot" => &self.system_root,
                _ => return None,
            };
            Some(
                root.as_ref()?
                    .join(relative.trim_start_matches(['\\', '/'])),
            )
        }));
        path
    }

    #[cfg(unix)]
    fn nvm_root(&self) -> Option<PathBuf> {
        Some(self.home.as_ref()?.join(".nvm"))
    }

    #[cfg(unix)]
    fn nvm_alias_bin(&self) -> Option<PathBuf> {
        use std::io::Read;
        let root = self.nvm_root()?;
        let mut alias = String::from("default");
        for _ in 0..8 {
            let file = root.join("alias").join(&alias);
            if !file.metadata().ok()?.is_file() {
                return None;
            }
            alias.clear();
            fs::File::open(file)
                .ok()?
                .take(129)
                .read_to_string(&mut alias)
                .ok()?;
            let target = alias.trim();
            if let Some(version) = node_version(target)
                && version.len() == 3
                && let Some(bin) = nvm_bin(&root, target.trim_start_matches('v'))
            {
                return Some(bin);
            }
            if let Some(prefix) = node_version(target) {
                return nvm_bins(&root)
                    .into_iter()
                    .find(|(version, _)| version.starts_with(&prefix))
                    .map(|(_, bin)| bin);
            }
            // Alias names may refer to nvm's own lts/<codename> files.
            let name = target.strip_prefix("lts/").unwrap_or(target);
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'*')
            {
                return None;
            }
            alias = target.to_owned();
        }
        None
    }

    #[cfg(unix)]
    fn add_nvm_fallback(
        &self,
        discovery: &RuntimeDiscoverySpec,
        path: &mut SearchPath,
        needs_cli: bool,
    ) {
        let Some(root) = self.nvm_root() else { return };
        let bins = nvm_bins(&root);
        let bin = if needs_cli {
            bins.iter().find(|(_, bin)| {
                discovery
                    .binary_names
                    .iter()
                    .any(|name| executable(&bin.join(name)).is_some())
            })
        } else {
            None
        };
        path.extend(bin.or(bins.first()).map(|(_, bin)| bin.clone()));
    }
}

fn absolute_env(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
}

#[derive(Default)]
struct SearchPath {
    dirs: Vec<PathBuf>,
    seen: HashSet<OsString>,
}

impl SearchPath {
    fn extend(&mut self, dirs: impl IntoIterator<Item = PathBuf>) {
        for dir in dirs {
            if !dir.is_absolute() || env::join_paths([&dir]).is_err() {
                continue;
            }
            #[cfg(unix)]
            let key = dir.components().collect::<PathBuf>().into_os_string();
            #[cfg(windows)]
            let key = OsString::from(
                dir.components()
                    .collect::<PathBuf>()
                    .to_string_lossy()
                    .to_lowercase(),
            );
            if self.seen.insert(key) {
                self.dirs.push(dir);
            }
        }
    }

    fn joined(&self) -> OsString {
        env::join_paths(&self.dirs).expect("validated PATH components")
    }

    #[cfg(unix)]
    fn has_node(&self) -> bool {
        self.dirs
            .iter()
            .any(|dir| executable(&dir.join("node")).is_some())
    }

    #[cfg(unix)]
    fn locate(&self, discovery: &RuntimeDiscoverySpec) -> Result<PathBuf, &'static str> {
        let mut inaccessible = false;
        for path in self.dirs.iter().flat_map(|dir| {
            discovery
                .binary_names
                .iter()
                .map(move |name| dir.join(name))
        }) {
            match checked_executable(&path) {
                Ok(path) => return Ok(path),
                Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                    inaccessible = true;
                }
                Err(_) => {}
            }
        }
        Err(if inaccessible {
            "runtime_permission_denied"
        } else {
            "runtime_not_installed"
        })
    }

    fn resolved(mut self, program: PathBuf) -> ResolvedLaunch {
        self.extend(program.parent().map(Path::to_owned));
        ResolvedLaunch {
            program,
            effective_path: self.joined(),
            config_override: None,
            pi_command: None,
            #[cfg(windows)]
            script: None,
        }
    }

    #[cfg(windows)]
    fn resolve(self, discovery: &RuntimeDiscoverySpec) -> Result<ResolvedLaunch, &'static str> {
        self.windows_launch(discovery).map_err(|kind| match kind {
            std::io::ErrorKind::NotFound => "runtime_not_installed",
            _ => "runtime_spawn_failed",
        })
    }

    #[cfg(windows)]
    fn windows_launch(
        mut self,
        discovery: &RuntimeDiscoverySpec,
    ) -> Result<ResolvedLaunch, std::io::ErrorKind> {
        use std::io::ErrorKind;
        let mut failure = ErrorKind::NotFound;
        for (dir, name) in self
            .dirs
            .iter()
            .flat_map(|dir| discovery.binary_names.iter().map(move |name| (dir, name)))
        {
            let exe = format!("{name}.exe");
            match checked_executable(&dir.join(exe)) {
                Ok(program) => return Ok(self.resolved(program)),
                Err(error) if error.kind() == ErrorKind::PermissionDenied => failure = error.kind(),
                Err(_) => {}
            }
            let Some(entry) = &discovery.windows_npm_entry else {
                continue;
            };
            if !dir.join(format!("{name}.cmd")).is_file() {
                continue;
            }
            let Some(script) = dir
                .join(entry)
                .canonicalize()
                .ok()
                .filter(|entry| entry.is_file())
            else {
                continue;
            };
            let node = std::iter::once(dir)
                .chain(&self.dirs)
                .find_map(|bin| executable(&bin.join("node.exe")));
            if let Some(program) = node {
                self.extend(script.parent().map(Path::to_owned));
                let mut launch = self.resolved(program);
                launch.script = Some(script);
                return Ok(launch);
            }
            failure = ErrorKind::Other;
        }
        Err(failure)
    }
}

fn executable(path: &Path) -> Option<PathBuf> {
    checked_executable(path).ok()
}

fn checked_executable(path: &Path) -> std::io::Result<PathBuf> {
    use std::io::{Error, ErrorKind};
    let canonical = path.canonicalize()?;
    let metadata = canonical.metadata()?;
    if !metadata.is_file() {
        return Err(Error::from(ErrorKind::NotFound));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return Err(Error::from(ErrorKind::PermissionDenied));
        }
    }
    // Command's Windows batch handling is never allowed, including an exe
    // symlink whose target is a cmd or bat file.
    #[cfg(windows)]
    if !canonical
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        return Err(Error::from(ErrorKind::NotFound));
    }
    Ok(canonical)
}

#[cfg(unix)]
fn node_version(name: &str) -> Option<Vec<u64>> {
    let version: Vec<_> = name
        .strip_prefix('v')
        .unwrap_or(name)
        .split('.')
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    (version.len() <= 3).then_some(version)
}

#[cfg(unix)]
fn nvm_bin(root: &Path, version: &str) -> Option<PathBuf> {
    let bin = root
        .join("versions/node")
        .join(format!("v{version}"))
        .join("bin");
    executable(&bin.join("node")).map(|_| bin)
}

#[cfg(unix)]
fn nvm_bins(root: &Path) -> Vec<(Vec<u64>, PathBuf)> {
    let Ok(entries) = fs::read_dir(root.join("versions/node")) else {
        return Vec::new();
    };
    let mut bins: Vec<_> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let name = name.to_str()?.strip_prefix('v')?;
            let version = node_version(name).filter(|v| v.len() == 3)?;
            Some((version, nvm_bin(root, name)?))
        })
        .collect();
    bins.sort_unstable_by(|(a, ad), (b, bd)| b.cmp(a).then_with(|| ad.cmp(bd)));
    bins
}

#[cfg(unix)]
fn uses_node(program: &Path) -> bool {
    use rustix::fs::{Mode, OFlags, open};
    use std::io::Read;
    let Ok(fd) = open(
        program,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    ) else {
        return false;
    };
    let mut header = Vec::new();
    let mut file = fs::File::from(fd);
    let mut magic = [0; 2];
    if file.read_exact(&mut magic).is_err() || &magic != b"#!" {
        return false;
    }
    if file.take(4096).read_to_end(&mut header).is_err() {
        return false;
    }
    // Includes env-node shebangs and npm/pnpm POSIX wrappers that invoke Node.
    header
        .split(|b| !(b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-'))
        .any(|word| word == b"node")
}

pub(super) async fn resolve(engine: EngineCli) -> Result<ResolvedLaunch, &'static str> {
    resolve_spec(engine.discovery(), None).await
}

pub(super) fn validate_override(path: &Path) -> Result<PathBuf, &'static str> {
    if !path
        .to_str()
        .is_some_and(crate::manifest::safe_absolute_path)
    {
        return Err("runtime_invalid_binary_override");
    }
    if let Some(entry) = super::managed_entry::resolve(path) {
        return entry;
    }
    checked_executable(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            "runtime_permission_denied"
        } else {
            "runtime_invalid_binary_override"
        }
    })
}

pub(super) async fn resolve_spec(
    discovery: &'static RuntimeDiscoverySpec,
    override_path: Option<PathBuf>,
) -> Result<ResolvedLaunch, &'static str> {
    resolve_in_spec(discovery, ResolveContext::from_host(), override_path).await
}

#[cfg(all(test, unix))]
async fn resolve_in(
    engine: EngineCli,
    context: ResolveContext,
) -> Result<ResolvedLaunch, &'static str> {
    resolve_in_spec(engine.discovery(), context, None).await
}

async fn resolve_in_spec(
    discovery: &'static RuntimeDiscoverySpec,
    context: ResolveContext,
    override_path: Option<PathBuf>,
) -> Result<ResolvedLaunch, &'static str> {
    #[cfg(windows)]
    return tokio::task::spawn_blocking(move || {
        let path = context.fast_path(discovery);
        match override_path {
            Some(program) => {
                let entry = validate_override(&program)?;
                if entry
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
                {
                    return Ok(path.resolved(entry));
                }
                let interpreter = if super::dependencies::uses_bun(&entry) {
                    "bun.exe"
                } else {
                    "node.exe"
                };
                let node = path
                    .dirs
                    .iter()
                    .find_map(|dir| executable(&dir.join(interpreter)))
                    .ok_or(if interpreter == "bun.exe" {
                        "runtime_missing_interpreter_bun"
                    } else {
                        "runtime_missing_interpreter_node"
                    })?;
                let mut launch = path.resolved(node);
                launch.script = Some(entry);
                Ok(launch)
            }
            None => path.resolve(discovery),
        }
    })
    .await
    .map_err(|_| "runtime_probe_unavailable")?;
    #[cfg(unix)]
    {
        let (context, path, explicit, ready) = tokio::task::spawn_blocking(move || {
            let explicit = override_path
                .as_deref()
                .map(validate_override)
                .transpose()?;
            let path = context.fast_path(discovery);
            let ready = explicit
                .clone()
                .or_else(|| path.locate(discovery).ok())
                .filter(|program| !uses_node(program) || path.has_node());
            Ok::<_, &'static str>((context, path, explicit, ready))
        })
        .await
        .map_err(|_| "runtime_probe_unavailable")??;
        if let Some(program) = ready {
            return Ok(path.resolved(program));
        }
        if discovery.binary_names.is_empty() && explicit.is_none() {
            return Err("runtime_not_installed");
        }
        let shell_dirs = shell::cached_path(context.clone(), path.joined()).await;
        tokio::task::spawn_blocking(move || {
            let mut path = path;
            path.extend(shell_dirs);
            let installed = explicit.map_or_else(|| path.locate(discovery), Ok);
            if installed.is_err() || !path.has_node() {
                context.add_nvm_fallback(discovery, &mut path, installed.is_err());
            }
            let program = installed.or_else(|_| path.locate(discovery))?;
            Ok(path.resolved(program))
        })
        .await
        .map_err(|_| "runtime_probe_unavailable")?
    }
}

/// Read-only installation discovery does not start a CLI or a login shell.
pub(super) fn discover(discovery: &RuntimeDiscoverySpec) -> bool {
    check_discovery(discovery).is_ok()
}

fn check_discovery(discovery: &RuntimeDiscoverySpec) -> Result<(), &'static str> {
    let context = ResolveContext::from_host();
    let path = context.fast_path(discovery);
    #[cfg(windows)]
    return path.resolve(discovery).map(|_| ());
    #[cfg(unix)]
    {
        let mut path = path;
        if path.locate(discovery).is_ok() {
            return Ok(());
        }
        path.extend(shell::observed_path(&context));
        if path.locate(discovery).is_ok() {
            return Ok(());
        }
        context.add_nvm_fallback(discovery, &mut path, true);
        path.locate(discovery).map(|_| ())
    }
}

pub(crate) async fn resolve_toolchain_path(programs: &[&str]) -> OsString {
    toolchain_path(ResolveContext::from_host(), programs).await
}

#[cfg(all(test, unix))]
pub(crate) async fn finder_toolchain(home: &Path, programs: &[&str]) -> OsString {
    toolchain_path(
        ResolveContext {
            home: Some(home.to_owned()),
            inherited_path: "/usr/bin:/bin:/usr/sbin:/sbin".into(),
            shell: None,
        },
        programs,
    )
    .await
}

async fn toolchain_path(context: ResolveContext, programs: &[&str]) -> OsString {
    let path = context.fast_path(EngineCli::Codex.discovery());
    #[cfg(unix)]
    let mut path = path;
    #[cfg(unix)]
    {
        if let Some(home) = &context.home {
            path.extend([".mise/shims", ".fnm/current/bin"].map(|dir| home.join(dir)));
        }
        path.extend([PathBuf::from("/usr/local/sbin")]);
        let missing = |path: &SearchPath| {
            !path.has_node()
                || programs.iter().any(|name| {
                    !path
                        .dirs
                        .iter()
                        .any(|dir| executable(&dir.join(name)).is_some())
                })
        };
        if missing(&path) {
            path.extend(shell::cached_path(context.clone(), path.joined()).await);
            if missing(&path)
                && let Some(root) = context.nvm_root()
            {
                for (_, bin) in nvm_bins(&root) {
                    if !path.has_node()
                        || programs
                            .iter()
                            .any(|name| executable(&bin.join(name)).is_some())
                    {
                        path.extend([bin]);
                    }
                    if !missing(&path) {
                        break;
                    }
                }
            }
        }
    }
    #[cfg(windows)]
    let _ = programs;
    path.joined()
}

/// Only known npm entry points may stand in for a Windows shim. Never pass
/// a batch file or any text read from it to Command.
#[cfg(windows)]
pub(crate) fn resolve_program_in_path(
    program: &str,
    path: &std::ffi::OsStr,
) -> Result<std::process::Command, std::io::ErrorKind> {
    let mut search = SearchPath::default();
    search.extend(env::split_paths(path));
    let mut spec = EngineCli::Codex.discovery().clone();
    spec.binary_names = vec![program.strip_suffix(".exe").unwrap_or(program).to_owned()];
    spec.windows_npm_entry = match program {
        "npm" => Some("node_modules/npm/bin/npm-cli.js".into()),
        "npx" => Some("node_modules/npm/bin/npx-cli.js".into()),
        "pnpm" => Some("node_modules/pnpm/bin/pnpm.cjs".into()),
        _ => None,
    };
    let launch = search.windows_launch(&spec)?;
    let mut command = std::process::Command::new(launch.program);
    if let Some(script) = launch.script {
        command.arg(script);
    }
    Ok(command)
}

#[cfg(unix)]
pub(crate) fn resolve_program_in_path(
    program: &str,
    path: &OsStr,
) -> Result<std::process::Command, std::io::ErrorKind> {
    use std::io::ErrorKind;
    let mut failure = ErrorKind::NotFound;
    for dir in env::split_paths(path).filter(|dir| dir.is_absolute()) {
        let candidate = dir.join(program);
        match checked_executable(&candidate) {
            // Preserve the invoked symlink name for multicall binaries such as rustup.
            Ok(_) => return Ok(std::process::Command::new(candidate)),
            Err(error) if error.kind() != ErrorKind::NotFound => failure = error.kind(),
            _ => {}
        }
    }
    Err(failure)
}

/// Locate npm, node, or uv using the same PATH, version-manager, and Homebrew dirs as CLI discovery.
pub(crate) fn locate_host_tool(name: &str) -> Option<PathBuf> {
    let base = EngineCli::Codex.discovery();
    let spec = RuntimeDiscoverySpec {
        binary_names: vec![name.to_owned()],
        static_dirs_unix: base.static_dirs_unix.clone(),
        static_dirs_win: base.static_dirs_win.clone(),
        version_args: Vec::new(),
        default_acp_args: Vec::new(),
        binary_acp_args: std::collections::BTreeMap::new(),
        version_regex: None,
        min_version: None,
        install_hint: None,
        login_hint: None,
        windows_npm_entry: None,
    };
    let context = ResolveContext::from_host();
    let path = context.fast_path(&spec);
    #[cfg(unix)]
    {
        let mut path = path;
        if let Ok(found) = path.locate(&spec) {
            return Some(found);
        }
        path.extend(shell::observed_path(&context));
        if let Ok(found) = path.locate(&spec) {
            return Some(found);
        }
        context.add_nvm_fallback(&spec, &mut path, true);
        path.locate(&spec).ok()
    }
    #[cfg(windows)]
    {
        for dir in &path.dirs {
            for candidate in [
                format!("{name}.exe"),
                format!("{name}.cmd"),
                name.to_owned(),
            ] {
                let file = dir.join(&candidate);
                if file.is_file() {
                    return Some(file);
                }
            }
        }
        None
    }
}

pub(super) fn refresh_shell_path() {
    #[cfg(unix)]
    shell::refresh();
}

#[cfg(unix)]
mod shell {
    use super::*;
    use std::{os::unix::ffi::OsStringExt, process::Stdio, time::Duration};
    use tokio::{io::AsyncReadExt, process::Command, sync::Mutex, time::Instant};

    const BEGIN: &[u8] = b"__PEER_PATH_BEGIN__";
    const END: &[u8] = b"__PEER_PATH_END__";
    const PRINT: &str =
        "command printf '\\n__PEER_PATH_BEGIN__\\n%s\\n__PEER_PATH_END__\\n' \"$PATH\"";
    const LIMIT: u64 = 16 * 1024;
    const TTL: Duration = Duration::from_secs(60);
    const TIMEOUT: Duration = Duration::from_millis(400);

    struct Observation {
        completed: Instant,
        dirs: Vec<PathBuf>,
    }

    static CACHE: std::sync::LazyLock<
        Mutex<std::collections::HashMap<ResolveContext, Observation>>,
    > = std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

    pub(super) fn refresh() {
        // An in-flight lookup already rereads startup files for this request.
        if let Ok(mut entries) = CACHE.try_lock() {
            entries.remove(&ResolveContext::from_host());
        }
    }

    pub(super) fn observed_path(context: &ResolveContext) -> Vec<PathBuf> {
        CACHE
            .try_lock()
            .ok()
            .and_then(|entries| {
                entries
                    .get(context)
                    .filter(|entry| entry.completed.elapsed() < TTL)
                    .map(|entry| entry.dirs.clone())
            })
            .unwrap_or_default()
    }

    pub(super) async fn cached_path(context: ResolveContext, path: OsString) -> Vec<PathBuf> {
        // Finish cleanup and publish one observation even if the requesting RPC disconnects.
        tokio::spawn(async move {
            let mut entries = CACHE.lock().await;
            entries.retain(|_, entry| entry.completed.elapsed() < TTL);
            if let Some(entry) = entries.get(&context) {
                return entry.dirs.clone();
            }
            let dirs = login_path(&context, &path).await.unwrap_or_default();
            entries.insert(
                context,
                Observation {
                    completed: Instant::now(),
                    dirs: dirs.clone(),
                },
            );
            dirs
        })
        .await
        .unwrap_or_default()
    }

    pub(super) async fn login_path(context: &ResolveContext, path: &OsStr) -> Option<Vec<PathBuf>> {
        let home = context.home.as_ref()?.canonicalize().ok()?;
        let configured = context.shell.as_deref().unwrap_or_else(|| {
            if cfg!(target_os = "macos") {
                Path::new("/bin/zsh")
            } else {
                Path::new("/bin/bash")
            }
        });
        let shell = executable(configured)?;
        if !matches!(shell.file_name()?.to_str()?, "zsh" | "bash" | "sh" | "dash") {
            return None;
        }
        let mut child = Command::new(&shell)
            .args(["-lic", PRINT])
            .current_dir("/")
            .env_clear()
            .env("HOME", &home)
            .env("SHELL", &shell)
            .env("PATH", path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .ok()?;
        let pid = child.id()?;
        let stdout = child.stdout.take()?;
        let mut output = Vec::new();
        let read =
            tokio::time::timeout(TIMEOUT, stdout.take(LIMIT + 1).read_to_end(&mut output)).await;
        // Signal the process group before reaping its leader.
        if !crate::recorder::stop_owned_group(&mut child, pid, Duration::from_millis(25)).await {
            return None;
        }
        read.ok()?.ok()?;
        if output.len() as u64 > LIMIT {
            return None;
        }
        let mut lines = output.split(|&b| b == b'\n');
        lines.find(|line| *line == BEGIN)?;
        let value = lines.next()?;
        (lines.next() == Some(END) && !lines.any(|line| line == BEGIN))
            .then(|| env::split_paths(&OsString::from_vec(value.to_vec())).collect())
    }
}

#[cfg(all(test, unix))]
pub(super) fn fixture_launch(program: &Path) -> ResolvedLaunch {
    ResolveContext::from_host()
        .fast_path(EngineCli::Codex.discovery())
        .resolved(executable(program).unwrap())
}

#[cfg(all(test, unix))]
mod unix_tests {
    use super::*;
    use crate::harness::{VERSION_PROBE_BUDGET, codex, process::ManagedCli};
    use std::{
        os::unix::fs::{PermissionsExt, symlink},
        time::{Duration, Instant},
    };

    const FINDER_PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";

    fn context(home: &Path) -> ResolveContext {
        ResolveContext {
            home: Some(home.to_owned()),
            inherited_path: FINDER_PATH.into(),
            shell: None,
        }
    }

    fn write(path: PathBuf, contents: &str, mode: u32) -> PathBuf {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, contents).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    #[tokio::test]
    async fn inherited_toolchain_precedes_discovered_directories() {
        let root = tempfile::tempdir().unwrap();
        let mut ctx = context(root.path());
        let bin = root.path().join("explicit");
        ctx.inherited_path = bin.clone().into_os_string();
        write(root.path().join(".local/bin/node"), "fixture", 0o755);
        let node = write(bin.join("node"), "fixture", 0o755);
        let path = toolchain_path(ctx, &["node"]).await;
        assert_eq!(
            resolve_program_in_path("node", &path)
                .unwrap()
                .get_program(),
            node.as_os_str()
        );
    }

    #[tokio::test]
    async fn finder_path_skips_non_executables_directories_and_broken_links() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().canonicalize().unwrap();
        let mut context = context(&home);
        let dirs = ["directory", "non-executable", "dangling"].map(|dir| home.join(dir));
        fs::create_dir_all(dirs[0].join("codex")).unwrap();
        write(dirs[1].join("codex"), "#!/bin/sh", 0o600);
        fs::create_dir(&dirs[2]).unwrap();
        symlink(home.join("missing"), dirs[2].join("codex")).unwrap();
        let inherited = [
            PathBuf::new(),
            PathBuf::from("."),
            PathBuf::from("bin"),
            dirs[0].clone(),
            dirs[1].clone(),
            dirs[2].clone(),
            dirs[1].join("."),
        ];
        let finder = env::split_paths(OsStr::new(FINDER_PATH));
        context.inherited_path = env::join_paths(inherited.into_iter().chain(finder)).unwrap();
        let target = write(home.join("package/codex"), "#!/bin/sh", 0o700);
        let local = home.join(".local/bin");
        fs::create_dir_all(&local).unwrap();
        symlink(&target, local.join("codex")).unwrap();
        let launch = resolve_in(EngineCli::Codex, context.clone()).await.unwrap();
        assert_eq!(launch.program, target);
        let effective: Vec<_> = env::split_paths(&launch.effective_path).collect();
        assert_eq!(&effective[..3], &dirs);
        assert!(effective.iter().all(|path| path.is_absolute()));
        assert_eq!(effective.iter().filter(|path| **path == dirs[1]).count(), 1);
        assert!(effective.contains(&local));
        assert!(effective.contains(&target.parent().unwrap().to_owned()));

        let first = write(dirs[1].join("codex"), "#!/bin/sh", 0o700);
        assert_eq!(
            resolve_in(EngineCli::Codex, context).await.unwrap().program,
            first
        );
    }

    #[tokio::test]
    async fn finder_node_shebang_uses_one_launch_for_version_handshake_and_schema() {
        // Model Finder without a system Node. Ubuntu runners can have a Node
        // ahead of NVM in both inherited and statically discovered directories.
        static DISCOVERY: std::sync::LazyLock<RuntimeDiscoverySpec> =
            std::sync::LazyLock::new(|| RuntimeDiscoverySpec {
                static_dirs_unix: vec!["~/.local/bin".into()],
                ..EngineCli::Codex.discovery().clone()
            });
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().canonicalize().unwrap();
        let finder_bin = home.join("finder-bin");
        fs::create_dir(&finder_bin).unwrap();
        let node = home.join(".nvm/versions/node/v20.7.0/bin");
        write(node.join("node"), "#!/bin/sh\nexec /bin/sh \"$@\"", 0o700);
        write(
            home.join(".nvm/versions/node/v22.0.0/bin/node"),
            "#!/bin/sh\nexit 99",
            0o700,
        );
        write(home.join(".nvm/alias/default"), "lts/test\n", 0o600);
        write(home.join(".nvm/alias/lts/test"), "v20.7.0\n", 0o600);
        let program = write(
            home.join(".local/bin/codex"),
            r#"#!/usr/bin/env node
exec /bin/sh "${0%/*}/fixture" "$@"
"#,
            0o700,
        );
        write(
            program.with_file_name("fixture"),
            r#"set -eu
test "${PEER_MODEL_API_KEY-unset}" = unset
test "${OPENAI_API_KEY-unset}" = unset
test "$(cd "$HOME"; pwd -P)" = "$(pwd -P)"
case "$1:${2-}" in
  --version:) printf '%s\n' 'codex-cli 0.174.0' ;;
  app-server:--stdio)
    read -r init
    printf '%s\n' '{"id":1,"result":{"userAgent":"fixture"}}'
    read -r ready
    read -r models
    printf '%s\n' '{"id":2,"result":{"data":[],"nextCursor":null}}'
    ;;
  app-server:generate-json-schema)
    /bin/mkdir "$4/v2"
    printf '%s\n' '{"properties":{"model":{},"sandbox":{},"approvalPolicy":{},"approvalsReviewer":{},"cwd":{}}}' > "$4/v2/ThreadStartParams.json"
    printf '%s\n' '{"properties":{"threadId":{},"input":{},"model":{},"effort":{}}}' > "$4/v2/TurnStartParams.json"
    ;;
  *) exit 99 ;;
esac
"#,
            0o600,
        );
        let mut context = context(&home);
        context.inherited_path = finder_bin.into_os_string();
        let launch = resolve_in_spec(&DISCOVERY, context, None).await.unwrap();
        assert_eq!(launch.program, program);
        let dirs: Vec<_> = env::split_paths(&launch.effective_path).collect();
        assert_eq!(
            dirs.iter().find_map(|dir| executable(&dir.join("node"))),
            Some(node.join("node"))
        );
        assert!(!dirs.contains(&home.join(".nvm/versions/node/v22.0.0/bin")));
        let sandbox = tempfile::tempdir().unwrap();
        let version = ManagedCli::collect(
            &launch,
            &["--version"],
            sandbox.path(),
            VERSION_PROBE_BUDGET,
            256,
            "runtime_invalid_version",
            super::super::process::CliEnvironment::Native,
        )
        .await
        .unwrap();
        assert_eq!(version, b"codex-cli 0.174.0\n");
        let (handshake, caps) = tokio::join!(
            codex::handshake(&launch, sandbox.path()),
            codex::schema(&launch, sandbox.path())
        );
        handshake.unwrap();
        assert!(caps.unwrap().supports_direct_chat);
    }

    #[tokio::test]
    async fn guardian_distinguishes_nonzero_exit_missing_interpreter_and_timeout() {
        let fixture = tempfile::tempdir().unwrap();
        let dir = fixture.path();
        for (code, script) in [
            (
                "runtime_nonzero_exit",
                "#!/bin/sh\nprintf 'codex-cli 0.174.0\\n'; exit 7",
            ),
            (
                "runtime_interpreter_or_command_missing",
                "#!/usr/bin/env peer-188-missing-interpreter\n",
            ),
            (
                "runtime_probe_timeout",
                "#!/bin/sh\nprintf 'codex-cli 0.174.0\\n'; exec /bin/sleep 5",
            ),
        ] {
            let program = write(dir.join("codex"), script, 0o700);
            let launch = fixture_launch(&program);
            assert_eq!(
                ManagedCli::collect(
                    &launch,
                    &["--version"],
                    dir,
                    Duration::from_millis(100),
                    256,
                    "runtime_invalid_version",
                    super::super::process::CliEnvironment::Native,
                )
                .await,
                Err(code)
            );
        }
    }

    #[tokio::test]
    async fn slow_shell_is_reaped_and_nvm_fallback_is_deterministic() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().canonicalize().unwrap();
        let mut context = context(&home);
        context.shell = Some(write(
            home.join("bash"),
            r#"#!/bin/sh
test "$PWD" = / || exit 1
/bin/sleep 10 &
printf '%s %s\n' "$$" "$!" > "$HOME/shell-pids"
wait
"#,
            0o700,
        ));
        let versions = ["v20.9.0", "v20.10.0"];
        let mut programs = Vec::new();
        for version in versions {
            let bin = home.join(".nvm/versions/node").join(version).join("bin");
            write(bin.join("node"), "#!/bin/sh", 0o700);
            programs.push(write(bin.join("claude"), "#!/bin/sh", 0o700));
        }
        let started = Instant::now();
        let launch = resolve_in(EngineCli::Claude, context.clone())
            .await
            .unwrap();
        assert_eq!(launch.program, programs[1]);
        let elapsed = started.elapsed();
        assert!(
            elapsed >= Duration::from_millis(390) && elapsed < Duration::from_millis(650),
            "{elapsed:?}"
        );
        for raw in fs::read_to_string(home.join("shell-pids"))
            .unwrap()
            .split_ascii_whitespace()
        {
            let pid = rustix::process::Pid::from_raw(raw.parse().unwrap()).unwrap();
            let deadline = tokio::time::Instant::now() + Duration::from_millis(250);
            tokio::time::timeout_at(deadline, async {
                while rustix::process::test_kill_process(pid) != Err(rustix::io::Errno::SRCH) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
        }
        assert_eq!(
            resolve_in(EngineCli::Claude, context)
                .await
                .unwrap()
                .program,
            launch.program
        );
    }

    #[tokio::test]
    async fn shell_banner_is_ignored_and_concurrent_requests_share_one_lookup() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().canonicalize().unwrap();
        let context = ResolveContext {
            shell: Some(write(
                home.join("bash"),
                r#"#!/bin/sh
printf 'call\n' >> "$HOME/shell-calls"
printf 'ignored banner\n__PEER_PATH_BEGIN__\n%s/project-bin:.\n__PEER_PATH_END__\nignored footer\n' "$HOME"
"#,
                0o700,
            )),
            ..context(&home)
        };
        let program = write(home.join("project-bin/codex"), "#!/bin/sh", 0o700);
        let (first, second) = tokio::join!(
            resolve_in(EngineCli::Codex, context.clone()),
            resolve_in(EngineCli::Codex, context.clone())
        );
        for result in [first, second] {
            let launch = result.unwrap();
            assert_eq!(launch.program, program);
            assert!(env::split_paths(&launch.effective_path).all(|dir| dir.is_absolute()));
        }
        assert_eq!(
            fs::read_to_string(home.join("shell-calls")).unwrap(),
            "call\n"
        );

        write(
            home.join("bash"),
            "#!/bin/sh\nwhile :; do printf 'noisy startup\\n'; done",
            0o700,
        );
        assert!(
            shell::login_path(&context, OsStr::new(FINDER_PATH))
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn omp_finder_discovery() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().canonicalize().unwrap();
        let spec = &crate::manifest::ManifestCatalog::get("omp")
            .unwrap()
            .discovery;
        assert_eq!(spec.default_acp_args, ["acp"]);
        assert!(
            spec.static_dirs_win
                .iter()
                .any(|s| s == r"%LOCALAPPDATA%\omp")
        );
        let program = write(home.join(".local/bin/omp"), "#!/bin/sh", 0o700);
        assert_eq!(
            resolve_in_spec(spec, context(&home), None)
                .await
                .unwrap()
                .program,
            program
        );
    }

    #[tokio::test]
    async fn pi_adapter_ignores_the_vendor_binary_and_keeps_node_on_the_launch_path() {
        static DISCOVERY: std::sync::LazyLock<
            peer_protocol::runtime_manifest::RuntimeDiscoverySpec,
        > = std::sync::LazyLock::new(|| {
            let mut discovery = crate::manifest::ManifestCatalog::get("pi")
                .unwrap()
                .discovery
                .clone();
            discovery.static_dirs_unix = vec!["~/.local/bin".into()];
            discovery
        });
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().canonicalize().unwrap();
        let shell = write(
            home.join("bash"),
            "#!/bin/sh\nprintf '\\n__PEER_PATH_BEGIN__\\n%s\\n__PEER_PATH_END__\\n' \"$PATH\"\n",
            0o700,
        );
        let isolated = ResolveContext {
            shell: Some(shell),
            ..context(&home)
        };
        write(home.join(".local/bin/pi"), "#!/bin/sh\nexit 0\n", 0o700);
        assert_eq!(
            resolve_in_spec(&DISCOVERY, isolated.clone(), None)
                .await
                .unwrap_err(),
            "runtime_not_installed"
        );
        let bin = home.join(".local/bin");
        write(bin.join("node"), "#!/bin/sh\nexit 0\n", 0o700);
        let program = write(bin.join("pi-acp"), "#!/usr/bin/env node\nexit 0\n", 0o700);
        let launch = resolve_in_spec(&DISCOVERY, isolated, None).await.unwrap();
        assert_eq!(launch.program, program);
        let dirs: Vec<_> = env::split_paths(&launch.effective_path).collect();
        assert!(
            dirs.iter()
                .any(|dir| executable(&dir.join("node")).is_some()),
            "{}",
            launch.effective_path.to_string_lossy()
        );
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use std::fs;

    #[test]
    fn windows_path_prefers_exe_and_resolves_known_npm_entries_without_cmd() {
        let fixture = tempfile::tempdir().unwrap();
        let npm = fixture.path().join("npm");
        let node = fixture.path().join("node");
        fs::create_dir_all(&npm).unwrap();
        fs::create_dir_all(&node).unwrap();
        let mut path = SearchPath::default();
        path.extend([
            PathBuf::from("."),
            npm.clone(),
            fixture.path().join("NPM"),
            node.clone(),
        ]);
        assert_eq!(path.dirs, [npm.clone(), node.clone()]);
        let script = npm.join(
            EngineCli::Codex
                .discovery()
                .windows_npm_entry
                .as_deref()
                .unwrap(),
        );
        fs::create_dir_all(script.parent().unwrap()).unwrap();
        fs::write(&script, "").unwrap();
        fs::write(npm.join("codex.cmd"), "This text must never be run").unwrap();
        assert_eq!(
            path.resolve(EngineCli::Codex.discovery()).unwrap_err(),
            "runtime_spawn_failed"
        );

        let dirs = [npm.clone(), node.clone()];
        let mut path = SearchPath::default();
        path.extend(dirs.clone());
        fs::write(node.join("node.exe"), "").unwrap();
        let pnpm = npm.join("node_modules/pnpm/bin/pnpm.cjs");
        fs::create_dir_all(pnpm.parent().unwrap()).unwrap();
        fs::write(npm.join("pnpm.cmd"), "must never execute").unwrap();
        assert!(resolve_program_in_path("pnpm", &path.joined()).is_err());
        fs::write(&pnpm, "").unwrap();
        let command = resolve_program_in_path("pnpm", &path.joined()).unwrap();
        assert_eq!(
            command.get_program(),
            node.join("node.exe").canonicalize().unwrap().as_os_str()
        );
        assert_eq!(
            command.get_args().next(),
            Some(pnpm.canonicalize().unwrap().as_os_str())
        );
        let launch = path.resolve(EngineCli::Codex.discovery()).unwrap();
        assert_eq!(
            launch.program,
            node.join("node.exe").canonicalize().unwrap()
        );
        assert_eq!(launch.script, Some(script.canonicalize().unwrap()));

        let mut path = SearchPath::default();
        path.extend(dirs);
        let exe = npm.join("codex.exe");
        fs::write(&exe, "").unwrap();
        let launch = path.resolve(EngineCli::Codex.discovery()).unwrap();
        assert_eq!(launch.program, exe.canonicalize().unwrap());
        assert_eq!(launch.script, None);
    }
}
