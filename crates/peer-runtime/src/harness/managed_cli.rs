//! One private executable alias per attempt. Never resolve a caller's PATH.
use same_file::Handle;
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    sync::OnceLock,
};

struct Core {
    path: PathBuf,
    identity: Handle,
}
static CORE: OnceLock<Option<Core>> = OnceLock::new();
/// An in-process RPC harness has no shipping CLI. Pin its own executable only
/// for the transport fixture, so tests can assert identity without searching PATH.
#[cfg(feature = "test-fixtures")]
pub fn pin_control_test_harness() {
    CORE.get_or_init(|| {
        let path = env::current_exe().ok()?.canonicalize().ok()?;
        Some(Core {
            identity: Handle::from_path(&path).ok()?,
            path,
        })
    });
}

pub fn freeze_core_executable() {
    CORE.get_or_init(|| {
        let path = env::current_exe().ok()?.canonicalize().ok()?;
        let stem = path.file_stem()?.to_str()?;
        if !cfg!(any(test, feature = "test-fixtures")) && !matches!(stem, "peer-native" | "peer") {
            return None;
        }
        Some(Core {
            identity: Handle::from_path(&path).ok()?,
            path,
        })
    });
}
pub(super) struct Alias {
    dir: tempfile::TempDir,
}
impl Alias {
    pub(super) fn create() -> io::Result<Self> {
        freeze_core_executable();
        let core = CORE
            .get()
            .and_then(Option::as_ref)
            .ok_or_else(|| io::Error::other("runtime_core_identity_unavailable"))?;
        let dir = tempfile::Builder::new().prefix("peer-cli-").tempdir()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};
            fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700))?;
            symlink(&core.path, dir.path().join("peer"))?;
        }
        #[cfg(windows)]
        fs::hard_link(&core.path, dir.path().join("peer.exe"))?;
        let alias = Self { dir };
        if Handle::from_path(alias.path())? != core.identity {
            return Err(io::Error::other("runtime_core_identity_changed"));
        }
        Ok(alias)
    }
    pub(super) fn path(&self) -> PathBuf {
        self.dir
            .path()
            .join(if cfg!(windows) { "peer.exe" } else { "peer" })
    }
    pub(super) fn bin(&self) -> &Path {
        self.dir.path()
    }
}

/// Check the opened handle before reading. Never follow links or wait on FIFOs.
pub fn open_managed_input(root: &Path, path: &Path) -> Option<fs::File> {
    let root = root.canonicalize().ok()?;
    let target = super::runtime_file_target(&root, path)?;
    if !target.starts_with(&root)
        || super::permissions::protected_runtime_path(&target)
        || !target.is_file()
    {
        return None;
    }
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(
            (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
        );
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(0x00200000);
    }
    let file = opts.open(&target).ok()?;
    if !file.metadata().ok()?.is_file()
        || super::runtime_file_target(&root, path)? != target
        || Handle::from_file(file.try_clone().ok()?).ok()? != Handle::from_path(&target).ok()?
    {
        return None;
    }
    Some(file)
}

/// Strict AST validator for fast-passing pure managed `peer` CLI invocations
/// across ACP, Codex, and Claude Code approval bridges under `CliFirst`.
///
/// Guarantees:
/// - Only active when the current attempt is in `ControlSurfaceMode::CliFirst`.
/// - Rejects compound injection (`;`, `&`, `||`, `$(`, backticks, subshells,
///   redirects `>`/`>>`/`<`, arbitrary `$VAR` expansion, protected paths).
/// - Accepts single or `&&`-chained invocations of the managed `peer` CLI
///   (literal `peer`, the attempt's private alias path, or `$PEER_CLI_BIN` /
///   `$PEER_CLI_COMMAND`), optional single-quoted heredoc `<<'EOF'`, optional
///   static literal `printf`/`echo | peer ...` stdin feed, and optional pure
///   read-only stdout filter pipe (`| jq`, `head`, `tail`, `wc`, `grep`, `rg`,
///   `cut`, `tr`, `sort`, `uniq`, `cat`).
pub(super) fn is_pure_managed_peer_cli_command(command: &str) -> bool {
    if !super::launch_resources::cli_active() {
        return false;
    }
    let alias = super::launch_resources::managed_cli_alias_path();
    is_pure_managed_peer_cli_command_with_alias(command, alias.as_deref())
}

pub(super) const ACP_COMMAND_INPUT_KEYS: &[&str] = &[
    "command",
    "cmd",
    "CommandLine",
    "commandLine",
    "command_line",
];

pub(super) const ACP_NON_MCP_RAW_INPUT_KEYS: &[&str] = &[
    "command",
    "cmd",
    "CommandLine",
    "commandLine",
    "command_line",
    "diff",
    "edits",
    "file_path",
    "target_file",
    "url",
];

pub(super) fn acp_raw_command(tool: &serde_json::Value) -> Option<&str> {
    for source in [&tool["rawInput"], &tool["args"]] {
        for key in ACP_COMMAND_INPUT_KEYS {
            if let Some(cmd) = source.get(*key).and_then(serde_json::Value::as_str) {
                return Some(cmd);
            }
        }
    }
    None
}

/// ACP omits the cwd when the command inherits the host launch directory.
pub(super) fn acp_command_cwd(workspace: &Path, tool: &serde_json::Value) -> Option<PathBuf> {
    let mut cwd = None;
    for input in [&tool["rawInput"], &tool["args"]] {
        for key in ["cwd", "Cwd", "workingDirectory", "working_directory"] {
            if let Some(value) = input.get(key) {
                let raw = value.as_str()?.trim();
                if raw.is_empty() || raw.chars().any(char::is_control) {
                    return None;
                }
                let path = workspace.join(raw);
                if cwd.as_ref().is_some_and(|other| other != &path) {
                    return None;
                }
                cwd = Some(path);
            }
        }
    }
    Some(cwd.unwrap_or_else(|| workspace.to_owned()))
}

pub(super) fn admits_acp_managed_peer_cli(
    read_only: bool,
    is_execute: bool,
    tool: &serde_json::Value,
) -> bool {
    !read_only && is_execute && acp_raw_command(tool).is_some_and(is_pure_managed_peer_cli_command)
}

pub(super) fn can_fast_pass_codex_peer_cli(
    readonly_worker: bool,
    access: Option<peer_protocol::LocalAccessLevel>,
    item: &serde_json::Value,
) -> bool {
    !readonly_worker
        && access != Some(peer_protocol::LocalAccessLevel::RestrictedLocal)
        && item["type"] == "commandExecution"
        && item["command"]
            .as_str()
            .is_some_and(is_pure_managed_peer_cli_command)
}

pub(super) async fn fast_pass_codex_managed_peer_cli(
    harness: &mut super::codex::CodexAppServerHarness,
    ticket: uuid::Uuid,
    id: &str,
    cancel: &crate::CancellationToken,
    observe: &mut (dyn FnMut(super::codex::CodexObservation) + Send),
) -> Result<Option<super::codex::CodexObservation>, &'static str> {
    use super::HarnessRuntime;
    use super::codex::{CodexObservation, CodexOperation};
    harness.resolve_direct_ticket(ticket, true).await?;
    let settled = loop {
        let observation = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                let _ = harness.cancel_turn().await;
                return Err("CANCELLED");
            }
            result = harness.drive(CodexOperation::Next) => result?,
        };
        match &observation {
            CodexObservation::Item {
                completed: true,
                item,
            } if item["id"] == id => break observation,
            CodexObservation::Completed { .. } => {
                return Err(harness.approval_gap("terminal_before_item"));
            }
            CodexObservation::Approval { ticket, .. } => {
                harness.resolve_direct_ticket(*ticket, false).await?;
            }
            _ => observe(observation),
        }
    };
    Ok(Some(settled))
}

pub(super) fn is_pure_managed_peer_cli_command_with_alias(
    command: &str,
    alias_path: Option<&Path>,
) -> bool {
    let trimmed = command.trim();
    if trimmed.is_empty() || trimmed.len() > 64 * 1024 {
        return false;
    }
    if crate::providers::tool_security::command_accesses_protected_with_attachments(trimmed, None) {
        return false;
    }
    let unwrapped = unwrap_single_shell_wrapper(trimmed);
    let (body, heredoc_delim) = match strip_single_quoted_heredoc(&unwrapped) {
        Some(parts) => parts,
        None => return false,
    };
    if body.contains('\n') || body.contains('\r') {
        return false;
    }
    let _ = heredoc_delim;
    let Some(chains) = split_top_level_and_chains(&body) else {
        return false;
    };
    if chains.is_empty() {
        return false;
    }
    for chain in chains {
        if !validate_peer_pipeline(&chain, alias_path) {
            return false;
        }
    }
    true
}

fn unwrap_single_shell_wrapper(cmd: &str) -> String {
    for prefix in [
        "/bin/zsh -lc ",
        "/bin/bash -lc ",
        "/bin/sh -lc ",
        "/bin/zsh -c ",
        "/bin/bash -c ",
        "/bin/sh -c ",
        "zsh -lc ",
        "bash -lc ",
        "sh -lc ",
        "zsh -c ",
        "bash -c ",
        "sh -c ",
    ] {
        if let Some(rest) = cmd.strip_prefix(prefix) {
            let rest = rest.trim();
            if rest.len() >= 2 {
                if rest.starts_with('\'') && rest.ends_with('\'') {
                    let inner = &rest[1..rest.len() - 1];
                    if !inner.contains('\'') {
                        return inner.to_owned();
                    }
                } else if rest.starts_with('"') && rest.ends_with('"') {
                    let inner = &rest[1..rest.len() - 1];
                    let mut out = String::with_capacity(inner.len());
                    let mut escaped = false;
                    let mut clean = true;
                    for ch in inner.chars() {
                        if escaped {
                            if matches!(ch, '"' | '\\' | '$' | '`') {
                                out.push(ch);
                            } else {
                                out.push('\\');
                                out.push(ch);
                            }
                            escaped = false;
                            continue;
                        }
                        if ch == '\\' {
                            escaped = true;
                        } else if ch == '"' {
                            clean = false;
                            break;
                        } else {
                            out.push(ch);
                        }
                    }
                    if clean && !escaped {
                        return out;
                    }
                }
            }
        }
    }
    cmd.to_owned()
}

/// Strips a single trailing single-quoted heredoc (`<<'EOF'\n...\nEOF` or `<<-'EOF'`)
/// because single-quoted heredocs perform ZERO shell expansion. Rejects unquoted
/// or double-quoted heredocs and any multi-line command without a valid heredoc.
fn strip_single_quoted_heredoc(cmd: &str) -> Option<(String, Option<String>)> {
    if !cmd.contains('\n') && !cmd.contains('\r') {
        return Some((cmd.to_owned(), None));
    }
    let normalized = cmd.replace("\r\n", "\n");
    let (first_line, rest) = normalized.split_once('\n')?;
    // Find `<<'DELIM'` or `<<-'DELIM'` on first_line outside quotes.
    let bytes = first_line.as_bytes();
    let mut i = 0;
    let mut in_single = false;
    let mut in_double = false;
    let mut heredoc_pos = None;
    while i < bytes.len() {
        let b = bytes[i];
        if in_single {
            if b == b'\'' {
                in_single = false;
            }
            i += 1;
            continue;
        }
        if in_double {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'\'' => in_single = true,
            b'"' => in_double = true,
            b'<' if i + 1 < bytes.len() && bytes[i + 1] == b'<' => {
                if heredoc_pos.is_some() {
                    return None;
                }
                heredoc_pos = Some(i);
                i += 2;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    let pos = heredoc_pos?;
    let mut tail = &first_line[pos + 2..];
    if let Some(t) = tail.strip_prefix('-') {
        tail = t;
    }
    let tail = tail.trim_start();
    if !tail.starts_with('\'') {
        return None;
    }
    let after_open = &tail[1..];
    let end_quote = after_open.find('\'')?;
    let delim = &after_open[..end_quote];
    if delim.is_empty()
        || !delim
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
    {
        return None;
    }
    if !after_open[end_quote + 1..].trim().is_empty() {
        return None;
    }
    // Verify the heredoc body terminates cleanly with `delim` on the final line.
    let lines: Vec<&str> = rest.lines().collect();
    let last = lines.last()?.trim_start_matches('\t');
    if last != delim {
        return None;
    }
    // Ensure no second command follows after a closing delimiter line.
    if lines[..lines.len() - 1]
        .iter()
        .any(|line| line.trim_start_matches('\t') == delim)
    {
        return None;
    }
    let header = first_line[..pos].trim_end().to_owned();
    Some((header, Some(delim.to_owned())))
}

/// Splits a single-line command on top-level `&&` while hard-rejecting `;`, `||`,
/// single `&`, redirects `>`/`<`, command substitutions `$(`/backticks, and subshells `(`/`)`.
fn split_top_level_and_chains(cmd: &str) -> Option<Vec<String>> {
    let chars: Vec<char> = cmd.chars().collect();
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut in_param_brace = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if in_single {
            if c == '\'' {
                in_single = false;
            }
            current.push(c);
            i += 1;
            continue;
        }
        if in_double {
            if c == '\\' && i + 1 < chars.len() {
                current.push(c);
                current.push(chars[i + 1]);
                i += 2;
                continue;
            }
            if c == '`' || (c == '$' && i + 1 < chars.len() && chars[i + 1] == '(') {
                return None;
            }
            if c == '"' {
                in_double = false;
            }
            current.push(c);
            i += 1;
            continue;
        }
        match c {
            '\'' => {
                in_single = true;
                current.push(c);
                i += 1;
            }
            '"' => {
                in_double = true;
                current.push(c);
                i += 1;
            }
            '\\' if i + 1 < chars.len() => {
                current.push(c);
                current.push(chars[i + 1]);
                i += 2;
            }
            ';' | '>' | '<' | '`' | '(' | ')' => return None,
            '$' if i + 1 < chars.len() && chars[i + 1] == '(' => return None,
            '$' if i + 1 < chars.len() && chars[i + 1] == '{' => {
                if in_param_brace {
                    return None;
                }
                in_param_brace = true;
                current.push('$');
                current.push('{');
                i += 2;
            }
            '{' => return None,
            '}' => {
                if !in_param_brace {
                    return None;
                }
                in_param_brace = false;
                current.push('}');
                i += 1;
            }
            '|' if i + 1 < chars.len() && chars[i + 1] == '|' => return None,
            '&' => {
                if i + 1 < chars.len() && chars[i + 1] == '&' {
                    let seg = current.trim().to_owned();
                    if seg.is_empty() {
                        return None;
                    }
                    parts.push(seg);
                    current.clear();
                    i += 2;
                } else {
                    return None;
                }
            }
            _ => {
                current.push(c);
                i += 1;
            }
        }
    }
    if in_single || in_double {
        return None;
    }
    let tail = current.trim().to_owned();
    if tail.is_empty() {
        return None;
    }
    parts.push(tail);
    Some(parts)
}

fn split_top_level_pipes(cmd: &str) -> Option<Vec<String>> {
    let chars: Vec<char> = cmd.chars().collect();
    let mut stages = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if in_single {
            if c == '\'' {
                in_single = false;
            }
            current.push(c);
            i += 1;
            continue;
        }
        if in_double {
            if c == '\\' && i + 1 < chars.len() {
                current.push(c);
                current.push(chars[i + 1]);
                i += 2;
                continue;
            }
            if c == '"' {
                in_double = false;
            }
            current.push(c);
            i += 1;
            continue;
        }
        match c {
            '\'' => {
                in_single = true;
                current.push(c);
                i += 1;
            }
            '"' => {
                in_double = true;
                current.push(c);
                i += 1;
            }
            '|' => {
                let stage = current.trim().to_owned();
                if stage.is_empty() {
                    return None;
                }
                stages.push(stage);
                current.clear();
                i += 1;
            }
            _ => {
                current.push(c);
                i += 1;
            }
        }
    }
    let tail = current.trim().to_owned();
    if tail.is_empty() {
        return None;
    }
    stages.push(tail);
    Some(stages)
}

#[derive(Debug)]
struct ShellToken {
    raw: String,
    unquoted: String,
    has_unquoted_or_double_dollar: bool,
}

fn tokenize_stage(stage: &str) -> Option<Vec<ShellToken>> {
    let chars: Vec<char> = stage.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        let mut raw = String::new();
        let mut unquoted = String::new();
        let mut has_dollar = false;
        let mut in_single = false;
        let mut in_double = false;
        while i < chars.len() {
            let c = chars[i];
            if in_single {
                raw.push(c);
                if c == '\'' {
                    in_single = false;
                } else {
                    unquoted.push(c);
                }
                i += 1;
                continue;
            }
            if in_double {
                raw.push(c);
                if c == '\\' && i + 1 < chars.len() {
                    let next = chars[i + 1];
                    raw.push(next);
                    unquoted.push(next);
                    i += 2;
                    continue;
                }
                if c == '"' {
                    in_double = false;
                } else {
                    if c == '$' {
                        has_dollar = true;
                    }
                    unquoted.push(c);
                }
                i += 1;
                continue;
            }
            if c.is_whitespace() {
                break;
            }
            match c {
                '\'' => {
                    in_single = true;
                    raw.push(c);
                    i += 1;
                }
                '"' => {
                    in_double = true;
                    raw.push(c);
                    i += 1;
                }
                '\\' if i + 1 < chars.len() => {
                    raw.push(c);
                    raw.push(chars[i + 1]);
                    unquoted.push(chars[i + 1]);
                    i += 2;
                }
                _ => {
                    if c == '$' {
                        has_dollar = true;
                    }
                    raw.push(c);
                    unquoted.push(c);
                    i += 1;
                }
            }
        }
        if in_single || in_double {
            return None;
        }
        tokens.push(ShellToken {
            raw,
            unquoted,
            has_unquoted_or_double_dollar: has_dollar,
        });
    }
    Some(tokens)
}

fn is_managed_peer_argv0(tok: &ShellToken, alias_path: Option<&Path>) -> bool {
    let u = tok.unquoted.as_str();
    if matches!(
        u,
        "peer"
            | "$PEER_CLI_BIN"
            | "${PEER_CLI_BIN}"
            | "${PEER_CLI_BIN:-peer}"
            | "$PEER_CLI_COMMAND"
            | "${PEER_CLI_COMMAND}"
            | "${PEER_CLI_COMMAND:-peer}"
    ) {
        return true;
    }
    if let Some(alias) = alias_path {
        let cand = Path::new(u);
        if cand == alias
            || cand
                .canonicalize()
                .ok()
                .zip(alias.canonicalize().ok())
                .is_some_and(|(a, b)| a == b)
        {
            return true;
        }
    }
    let _ = &tok.raw;
    false
}

fn is_valid_peer_invocation(tokens: &[ShellToken], alias_path: Option<&Path>) -> bool {
    let Some(first) = tokens.first() else {
        return false;
    };
    if !is_managed_peer_argv0(first, alias_path) {
        return false;
    }
    // Reject any `$VAR` expansion in arguments (prevents leaking tokens/env vars).
    tokens[1..].iter().all(|t| !t.has_unquoted_or_double_dollar)
}

fn is_static_stdin_feeder(tokens: &[ShellToken]) -> bool {
    let Some(first) = tokens.first() else {
        return false;
    };
    matches!(first.unquoted.as_str(), "printf" | "echo")
        && tokens.iter().all(|t| !t.has_unquoted_or_double_dollar)
}

fn is_readonly_stdout_filter(tokens: &[ShellToken]) -> bool {
    let Some(first) = tokens.first() else {
        return false;
    };
    if !matches!(
        first.unquoted.as_str(),
        "jq" | "head" | "tail" | "wc" | "grep" | "rg" | "cut" | "tr" | "sort" | "uniq" | "cat"
    ) {
        return false;
    }
    for tok in &tokens[1..] {
        if tok.has_unquoted_or_double_dollar {
            return false;
        }
        // Reject file-writing / in-place / output flags.
        let arg = tok.unquoted.as_str();
        if matches!(arg, "-i" | "--in-place" | "-o" | "--output")
            || arg.starts_with("--output=")
            || arg.starts_with("-o")
        {
            return false;
        }
    }
    true
}

fn validate_peer_pipeline(chain: &str, alias_path: Option<&Path>) -> bool {
    let Some(stages) = split_top_level_pipes(chain) else {
        return false;
    };
    let mut parsed = Vec::with_capacity(stages.len());
    for stage in &stages {
        let Some(tokens) = tokenize_stage(stage) else {
            return false;
        };
        if tokens.is_empty() {
            return false;
        }
        parsed.push(tokens);
    }
    // Locate the managed `peer` command stage: either stage 0, or stage 1 fed by static printf/echo.
    let peer_idx = if is_valid_peer_invocation(&parsed[0], alias_path) {
        0
    } else if parsed.len() >= 2
        && is_static_stdin_feeder(&parsed[0])
        && is_valid_peer_invocation(&parsed[1], alias_path)
    {
        1
    } else {
        return false;
    };
    // Every stage after `peer` must be a strictly read-only stdout filter.
    parsed[peer_idx + 1..]
        .iter()
        .all(|stage| is_readonly_stdout_filter(stage))
}

#[cfg(all(test, unix))]
#[test]
fn file_input_requires_a_single_regular_workspace_file() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().join("workspace");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("note"), "中文\r\n").unwrap();
    assert!(open_managed_input(&root, Path::new("note")).is_some());
    let other = dir.path().join("outer");
    fs::write(&other, "outside").unwrap();
    symlink(&other, root.join("link")).unwrap();
    fs::write(root.join(".env"), "data").unwrap();
    fs::hard_link(&other, root.join("hard")).unwrap();
    for p in ["link", "hard", "../outer", "/dev/null", ".env", "."] {
        assert!(open_managed_input(&root, Path::new(p)).is_none(), "{p}");
    }
}

#[cfg(test)]
#[test]
fn pure_managed_peer_cli_validator_allows_safe_calls_and_blocks_injections() {
    let alias = Path::new("/tmp/peer-cli-test/peer");
    for allowed in [
        "peer matter list --json",
        "peer matter read 89 --json && peer worktree list --json",
        "\"$PEER_CLI_BIN\" matter list --json",
        "\"${PEER_CLI_COMMAND:-peer}\" matter read --matter-id m-1 --json",
        "${PEER_CLI_COMMAND:-peer} agent-context --json",
        "/tmp/peer-cli-test/peer matter list --json | jq '.data.items | length'",
        "printf '{\"title\":\"T\"}' | \"$PEER_CLI_BIN\" matter dispatch --json-stdin --json",
        "peer matter dispatch --json-stdin --json <<'EOF'\n{\"title\":\"T\"}\nEOF",
        "/bin/zsh -lc 'peer matter list --json'",
        "/bin/sh -c \"peer matter list --json | head -n 5\"",
    ] {
        assert!(
            is_pure_managed_peer_cli_command_with_alias(allowed, Some(alias)),
            "expected allowed: {allowed}"
        );
    }
    for blocked in [
        "",
        "rm -rf /",
        "peer matter list --json && rm -rf /",
        "peer matter list --json; id",
        "peer matter list --json || id",
        "peer matter list --json & id",
        "peer matter list --json | sh",
        "peer matter list --json > /tmp/out.json",
        "peer matter read $(whoami) --json",
        "peer matter read `whoami` --json",
        "peer matter read \"$PEER_CONTROL_TOKEN\" --json",
        "echo $PEER_CONTROL_TOKEN | peer matter dispatch --json-stdin --json",
        "peer matter list --json | jq -o /tmp/x",
        "peer matter dispatch --json-stdin --json <<EOF\n{\"title\":\"$(id)\"}\nEOF",
        "peer matter dispatch --json-stdin --json <<'EOF'\n{}\nEOF\nrm -rf /",
        "/bin/zsh -lc 'peer matter list --json && touch /tmp/pwn'",
        "peer matter read --spec-file .env --json",
        "peer matter read --spec-file ~/.ssh/id_rsa --json",
        "(peer matter list --json)",
    ] {
        assert!(
            !is_pure_managed_peer_cli_command_with_alias(blocked, Some(alias)),
            "expected blocked: {blocked}"
        );
    }
    // Verify real Antigravity (`agy 1.6.4`) ACP `run_command` payload using PascalCase `CommandLine`.
    let agy_allowed = serde_json::json!({
        "toolCallId": "call_1",
        "name": "run_command",
        "kind": "execute",
        "rawInput": {
            "CommandLine": "peer matter list --json",
            "WaitMsBeforeAsync": 5000,
            "toolSummary": "List matters"
        }
    });
    assert_eq!(
        acp_raw_command(&agy_allowed),
        Some("peer matter list --json")
    );
    assert!(is_pure_managed_peer_cli_command_with_alias(
        acp_raw_command(&agy_allowed).unwrap(),
        Some(alias)
    ));
    let agy_blocked = serde_json::json!({
        "toolCallId": "call_2",
        "name": "run_command",
        "kind": "execute",
        "rawInput": { "CommandLine": "peer matter list --json && rm -rf /tmp/x" }
    });
    assert!(!is_pure_managed_peer_cli_command_with_alias(
        acp_raw_command(&agy_blocked).unwrap(),
        Some(alias)
    ));
}
