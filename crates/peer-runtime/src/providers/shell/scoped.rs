//! Frozen worktree command arguments.
//!
//! Echo stays in-process. Other admitted commands run as direct argv, never `sh -c`.
//! Pipes and `&&` / `||` are parsed here; command substitution, interpreters, Git
//! metadata writes, and paths outside the write root stay denied.
use super::*;
use crate::input_diagnostic::InputDiagnostic;
use std::{ffi::OsStr, io::ErrorKind};
use write_scope::{BUILD_CONFLICT, COMMAND_DENIED};

pub(super) struct ScopedCommand {
    scope: WriteScope,
    cwd: PathBuf,
    cwd_input: Option<String>,
    argv: Vec<String>,
    paths: Vec<CheckedPath>,
    echo_text: Option<String>,
    plan: Option<Vec<Step>>,
}

struct CheckedPath {
    input: String,
    expected: PathBuf,
    read_only: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Link {
    First,
    And,
    Or,
    Pipe,
}

struct Step {
    link: Link,
    cwd: PathBuf,
    argv: Vec<String>,
    stdout_null: bool,
    stderr_null: bool,
    stderr_to_stdout: bool,
    stdout_file: Option<(PathBuf, bool)>,
    stderr_file: Option<(PathBuf, bool)>,
}

const GOVERNED_HEADS: &[&str] = &[
    "ls", "cat", "head", "tail", "wc", "rg", "grep", "find", "diff", "sort", "uniq", "cut", "tr",
    "stat", "file", "basename", "dirname", "git", "cd", "node", "python", "python3", "cargo",
    "pnpm", "npm", "npx", "bun", "rustc", "go", "make", "true", "false", "test",
];

const GIT_READ: &[&str] = &[
    "status",
    "diff",
    "log",
    "show",
    "rev-parse",
    "blame",
    "grep",
    "ls-files",
    "describe",
    "shortlog",
];

fn command_word(word: &str) -> bool {
    !word.is_empty()
        && word.bytes().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(
                    c,
                    b'-' | b'_' | b'.' | b'/' | b'\\' | b':' | b'=' | b'+' | b'@' | b','
                )
        })
}

fn blocked_resource(word: &str) -> bool {
    matches!(
        word.to_ascii_lowercase().as_str(),
        "dev"
            | "serve"
            | "start"
            | "--watch"
            | "--port"
            | "--host"
            | "-p"
            | "--target-dir"
            | "--build-dir"
            | "--out-dir"
            | "--outdir"
            | "--cache"
            | "--prefix"
            | "--global"
            | "--install-dir"
    )
}

fn wants_governed(command: &str) -> bool {
    let trimmed = command.trim();
    if trimmed.contains([
        '|', '&', '>', '<', '$', '`', ';', '\n', '\r', '\\', '(', ')',
    ]) {
        return true;
    }
    let head = trimmed.split_whitespace().next().unwrap_or("");
    let head = head.strip_suffix(".exe").unwrap_or(head);
    GOVERNED_HEADS.contains(&head)
}

impl ScopedCommand {
    pub(super) fn prepare(
        scope: &WriteScope,
        command: &str,
        cwd_input: Option<&str>,
        background: bool,
    ) -> Result<Self, InputDiagnostic> {
        if wants_governed(command) {
            return prepare_governed(scope, command, cwd_input, background);
        }
        prepare_legacy(scope, command, cwd_input, background)
    }

    pub(super) fn cwd(&self) -> &Path {
        &self.cwd
    }

    pub(super) fn echo(&self) -> Option<String> {
        if let Some(text) = &self.echo_text {
            return Some(text.clone());
        }
        (self.plan.is_none() && self.argv.first().map(String::as_str) == Some("echo"))
            .then(|| format!("{}\n", self.argv[1..].join(" ")))
    }

    pub(super) fn governed(&self) -> bool {
        self.plan.is_some()
    }

    pub(super) fn facts(&self) -> Value {
        let enforcement = if self.echo().is_some() {
            "in_process_echo"
        } else if self.plan.is_some() {
            "governed_argv"
        } else {
            "in_process_echo"
        };
        self.scope.facts(enforcement)
    }

    pub(super) fn check_current(&self) -> Result<(), HostError> {
        if self.scope.cwd(self.cwd_input.as_deref()).as_ref().ok() != Some(&self.cwd)
            || self.paths.iter().any(|checked| {
                let resolved = if checked.read_only {
                    self.scope.file_read(&self.cwd, &checked.input)
                } else {
                    self.scope.file(&self.cwd, &checked.input)
                };
                resolved.as_ref().ok() != Some(&checked.expected)
            })
        {
            return Err(HostError("write_scope_changed"));
        }
        Ok(())
    }

    pub(super) fn programs(&self) -> Vec<&str> {
        self.plan
            .iter()
            .flatten()
            .map(|step| step.argv[0].as_str())
            .filter(|name| !matches!(*name, "cd" | "echo") && !name.contains(['/', '\\']))
            .collect()
    }

    pub(super) fn run_with_path(self, path: &OsStr) -> RunResult {
        execute(
            &self.plan.expect("governed plan checked before dispatch"),
            path,
        )
    }
}

fn prepare_legacy(
    scope: &WriteScope,
    command: &str,
    cwd_input: Option<&str>,
    background: bool,
) -> Result<ScopedCommand, InputDiagnostic> {
    let cwd = scope.cwd(cwd_input)?;
    let argv: Vec<String> = command
        .split_ascii_whitespace()
        .map(str::to_owned)
        .collect();
    let executable = argv.first().ok_or(COMMAND_DENIED)?.to_ascii_lowercase();
    let executable = executable.strip_suffix(".exe").unwrap_or(&executable);
    if background
        || command.contains(['\r', '\n'])
        || !argv.iter().all(|word| command_word(word))
        || !executable
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        || matches!(
            executable,
            "cd" | "pushd"
                | "popd"
                | "set-location"
                | "git"
                | "git-lfs"
                | "sh"
                | "bash"
                | "zsh"
                | "fish"
                | "cmd"
                | "powershell"
                | "pwsh"
                | "env"
                | "sudo"
        )
    {
        return Err(COMMAND_DENIED);
    }
    if matches!(executable, "vite" | "webpack-dev-server" | "http-server")
        || argv
            .iter()
            .skip(1)
            .any(|word| blocked_resource(word.split('=').next().unwrap_or(word)))
    {
        return Err(BUILD_CONFLICT);
    }
    let mut paths = Vec::new();
    for directory in ["node_modules", "target", "dist", "build", ".next", ".turbo"] {
        let expected = cwd.join(directory);
        let observed = scope.file(&cwd, directory).map_err(|_| BUILD_CONFLICT)?;
        if observed != expected {
            return Err(BUILD_CONFLICT);
        }
        paths.push(CheckedPath {
            input: directory.to_owned(),
            expected: observed,
            read_only: false,
        });
    }
    for word in &argv[1..] {
        let value = word
            .split_once('=')
            .map_or(word.as_str(), |(_, value)| value);
        if !word.starts_with('-') || value.contains(['/', '\\', ':']) || word.contains('=') {
            let path = scope.file(&cwd, value).map_err(|_| COMMAND_DENIED)?;
            paths.push(CheckedPath {
                input: value.to_owned(),
                expected: path,
                read_only: false,
            });
        }
    }
    Ok(ScopedCommand {
        scope: scope.clone(),
        cwd,
        cwd_input: cwd_input.map(str::to_owned),
        argv,
        paths,
        echo_text: None,
        plan: None,
    })
}

fn prepare_governed(
    scope: &WriteScope,
    command: &str,
    cwd_input: Option<&str>,
    background: bool,
) -> Result<ScopedCommand, InputDiagnostic> {
    if background
        || command.contains(['\r', '\n', '$', '`', ';', '\\', '<', '(', ')'])
        || command.contains('\u{0}')
    {
        return Err(COMMAND_DENIED);
    }
    let cwd = scope.cwd(cwd_input)?;
    let mut paths = Vec::new();
    for directory in ["node_modules", "target", "dist", "build", ".next", ".turbo"] {
        let expected = cwd.join(directory);
        let observed = scope.file(&cwd, directory).map_err(|_| BUILD_CONFLICT)?;
        if observed != expected {
            return Err(BUILD_CONFLICT);
        }
        paths.push(CheckedPath {
            input: directory.to_owned(),
            expected: observed,
            read_only: false,
        });
    }
    let tokens = tokenize(command)?;
    let mut current = cwd.clone();
    let mut steps = Vec::new();
    let mut link = Link::First;
    let mut words = Vec::new();
    let mut redirects: Vec<Redirect> = Vec::new();
    for token in tokens {
        match token {
            Tok::Word(word) => {
                if let Some(redirect) = redirects
                    .iter_mut()
                    .rev()
                    .find(|item| item.target.is_none() && !matches!(item.kind, Redir::ErrToOut))
                {
                    redirect.target = Some(word);
                    continue;
                }
                words.push(word);
            }
            Tok::And | Tok::Or | Tok::Pipe => {
                close_segment(
                    scope,
                    &mut current,
                    link,
                    &mut words,
                    &mut redirects,
                    &mut steps,
                    &mut paths,
                )?;
                link = match token {
                    Tok::And => Link::And,
                    Tok::Or => Link::Or,
                    Tok::Pipe => Link::Pipe,
                    _ => Link::First,
                };
            }
            Tok::Out => redirects.push(Redirect {
                kind: Redir::Out,
                target: None,
            }),
            Tok::Append => redirects.push(Redirect {
                kind: Redir::Append,
                target: None,
            }),
            Tok::ErrOut => redirects.push(Redirect {
                kind: Redir::Err,
                target: None,
            }),
            Tok::ErrAppend => redirects.push(Redirect {
                kind: Redir::ErrAppend,
                target: None,
            }),
            Tok::ErrToOut => redirects.push(Redirect {
                kind: Redir::ErrToOut,
                target: Some(String::new()),
            }),
        }
    }
    close_segment(
        scope,
        &mut current,
        link,
        &mut words,
        &mut redirects,
        &mut steps,
        &mut paths,
    )?;
    if steps.is_empty() {
        return Err(COMMAND_DENIED);
    }
    let echo_text = echo_reduction(&steps);
    let argv = steps
        .first()
        .map(|step| step.argv.clone())
        .unwrap_or_default();
    let plan = if echo_text.is_some() {
        None
    } else {
        Some(steps)
    };
    Ok(ScopedCommand {
        scope: scope.clone(),
        cwd,
        cwd_input: cwd_input.map(str::to_owned),
        argv,
        paths,
        echo_text,
        plan,
    })
}

#[derive(Clone, Copy)]
enum Redir {
    Out,
    Append,
    Err,
    ErrAppend,
    ErrToOut,
}

struct Redirect {
    kind: Redir,
    target: Option<String>,
}

enum Tok {
    Word(String),
    And,
    Or,
    Pipe,
    Out,
    Append,
    ErrOut,
    ErrAppend,
    ErrToOut,
}

fn tokenize(input: &str) -> Result<Vec<Tok>, InputDiagnostic> {
    let chars: Vec<char> = input.chars().collect();
    let mut index = 0;
    let mut tokens = Vec::new();
    while index < chars.len() {
        let ch = chars[index];
        if ch.is_whitespace() {
            index += 1;
            continue;
        }
        if ch == '\'' {
            index += 1;
            let start = index;
            while index < chars.len() && chars[index] != '\'' {
                index += 1;
            }
            if index >= chars.len() {
                return Err(COMMAND_DENIED);
            }
            tokens.push(Tok::Word(chars[start..index].iter().collect()));
            index += 1;
            continue;
        }
        if ch == '"' {
            index += 1;
            let mut word = String::new();
            while index < chars.len() && chars[index] != '"' {
                if matches!(chars[index], '$' | '`' | '\\') {
                    return Err(COMMAND_DENIED);
                }
                word.push(chars[index]);
                index += 1;
            }
            if index >= chars.len() {
                return Err(COMMAND_DENIED);
            }
            index += 1;
            tokens.push(Tok::Word(word));
            continue;
        }
        if ch == '&' {
            if chars.get(index + 1) == Some(&'&') {
                tokens.push(Tok::And);
                index += 2;
                continue;
            }
            return Err(COMMAND_DENIED);
        }
        if ch == '|' {
            if chars.get(index + 1) == Some(&'|') {
                tokens.push(Tok::Or);
                index += 2;
                continue;
            }
            tokens.push(Tok::Pipe);
            index += 1;
            continue;
        }
        if ch == '>' {
            if chars.get(index + 1) == Some(&'>') {
                tokens.push(Tok::Append);
                index += 2;
            } else {
                tokens.push(Tok::Out);
                index += 1;
            }
            continue;
        }
        if ch == '2' && chars.get(index + 1) == Some(&'>') {
            if chars.get(index + 2) == Some(&'&') && chars.get(index + 3) == Some(&'1') {
                tokens.push(Tok::ErrToOut);
                index += 4;
                continue;
            }
            if chars.get(index + 2) == Some(&'>') {
                tokens.push(Tok::ErrAppend);
                index += 3;
                continue;
            }
            tokens.push(Tok::ErrOut);
            index += 2;
            continue;
        }
        if matches!(ch, '$' | '`' | ';' | '<' | '\\' | '(' | ')') {
            return Err(COMMAND_DENIED);
        }
        let start = index;
        while index < chars.len()
            && !chars[index].is_whitespace()
            && !matches!(
                chars[index],
                '&' | '|' | '>' | '<' | ';' | '$' | '`' | '\\' | '\'' | '"'
            )
        {
            index += 1;
        }
        if start == index {
            return Err(COMMAND_DENIED);
        }
        tokens.push(Tok::Word(chars[start..index].iter().collect()));
    }
    if tokens.is_empty() {
        return Err(COMMAND_DENIED);
    }
    Ok(tokens)
}

fn close_segment(
    scope: &WriteScope,
    virtual_cwd: &mut PathBuf,
    link: Link,
    words: &mut Vec<String>,
    redirects: &mut Vec<Redirect>,
    steps: &mut Vec<Step>,
    paths: &mut Vec<CheckedPath>,
) -> Result<(), InputDiagnostic> {
    if words.is_empty() {
        return Err(COMMAND_DENIED);
    }
    let step = admit(scope, virtual_cwd, link, words, redirects, paths)?;
    if step.argv.first().map(String::as_str) == Some("cd") {
        *virtual_cwd = step.cwd.clone();
    }
    steps.push(step);
    words.clear();
    redirects.clear();
    Ok(())
}

enum ArgPaths {
    All,
    PathLike,
    Grep,
}

fn admit(
    scope: &WriteScope,
    cwd: &Path,
    link: Link,
    words: &[String],
    redirects: &[Redirect],
    paths: &mut Vec<CheckedPath>,
) -> Result<Step, InputDiagnostic> {
    let executable = words.first().ok_or(COMMAND_DENIED)?;
    if executable.contains(['/', '\\']) || executable.starts_with('.') {
        return Err(COMMAND_DENIED);
    }
    let name = executable.strip_suffix(".exe").unwrap_or(executable);
    if !name
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
    {
        return Err(COMMAND_DENIED);
    }
    let mut stdout_null = false;
    let mut stderr_null = false;
    let mut stderr_to_stdout = false;
    let mut stdout_file = None;
    let mut stderr_file = None;
    for redirect in redirects {
        let target = redirect.target.as_deref().ok_or(COMMAND_DENIED)?;
        match redirect.kind {
            Redir::ErrToOut => stderr_to_stdout = true,
            Redir::Out | Redir::Append => {
                if stdout_file.is_some() || stdout_null {
                    return Err(COMMAND_DENIED);
                }
                if target == "/dev/null" {
                    stdout_null = true;
                } else {
                    stdout_file = Some((
                        bind_write(scope, cwd, target, paths)?,
                        matches!(redirect.kind, Redir::Append),
                    ));
                }
            }
            Redir::Err | Redir::ErrAppend => {
                if stderr_file.is_some() || stderr_null || stderr_to_stdout {
                    return Err(COMMAND_DENIED);
                }
                if target == "/dev/null" {
                    stderr_null = true;
                } else {
                    stderr_file = Some((
                        bind_write(scope, cwd, target, paths)?,
                        matches!(redirect.kind, Redir::ErrAppend),
                    ));
                }
            }
        }
    }
    if name == "cd" {
        if link == Link::Pipe || words.len() != 2 || stdout_file.is_some() || stderr_file.is_some()
        {
            return Err(COMMAND_DENIED);
        }
        let directory = bind_write(scope, cwd, &words[1], paths)?;
        if !directory.is_dir() || !scope.contains(&directory) {
            return Err(COMMAND_DENIED);
        }
        return Ok(Step {
            link,
            cwd: directory,
            argv: words.to_vec(),
            stdout_null,
            stderr_null,
            stderr_to_stdout,
            stdout_file,
            stderr_file,
        });
    }
    if matches!(name, "vite" | "webpack-dev-server" | "http-server") {
        return Err(BUILD_CONFLICT);
    }
    if name == "git" {
        admit_git(scope, cwd, words, paths)?;
    } else if !allowed_name(name) || dangerous_args(name, words) {
        return Err(COMMAND_DENIED);
    }
    if !matches!(name, "rg" | "grep")
        && words.iter().skip(1).any(|word| {
            blocked_resource(word.split('=').next().unwrap_or(word))
                || matches!(word.as_str(), "vite" | "webpack-dev-server" | "http-server")
        })
    {
        return Err(BUILD_CONFLICT);
    }
    let mode = match name {
        "grep" | "rg" => ArgPaths::Grep,
        "git" | "cargo" | "pnpm" | "npm" | "npx" | "bun" | "node" | "python" | "python3"
        | "rustc" | "go" | "make" | "echo" | "true" | "false" | "test" => ArgPaths::PathLike,
        _ => ArgPaths::All,
    };
    if name != "git" {
        bind_args(scope, cwd, words, mode, read_only(name), paths)?;
    }
    Ok(Step {
        link,
        cwd: cwd.to_path_buf(),
        argv: words.to_vec(),
        stdout_null,
        stderr_null,
        stderr_to_stdout,
        stdout_file,
        stderr_file,
    })
}

fn allowed_name(name: &str) -> bool {
    matches!(
        name,
        "ls" | "cat"
            | "head"
            | "tail"
            | "wc"
            | "rg"
            | "grep"
            | "find"
            | "diff"
            | "sort"
            | "uniq"
            | "cut"
            | "tr"
            | "stat"
            | "file"
            | "basename"
            | "dirname"
            | "echo"
            | "true"
            | "false"
            | "test"
            | "node"
            | "python"
            | "python3"
            | "cargo"
            | "pnpm"
            | "npm"
            | "npx"
            | "bun"
            | "rustc"
            | "go"
            | "make"
    )
}

fn short_cluster(word: &str, flag: char) -> bool {
    let Some(flags) = word.strip_prefix('-') else {
        return false;
    };
    !flags.is_empty() && !flags.starts_with('-') && flags.contains(flag)
}

fn dangerous_args(name: &str, words: &[String]) -> bool {
    if name == "find"
        && words.iter().any(|word| {
            matches!(
                word.as_str(),
                "-exec"
                    | "-execdir"
                    | "-ok"
                    | "-okdir"
                    | "-delete"
                    | "-fls"
                    | "-fprint"
                    | "-fprintf"
                    | "-fprint0"
            )
        })
    {
        return true;
    }
    if matches!(name, "python" | "python3") && words.iter().any(|word| short_cluster(word, 'c')) {
        return true;
    }
    if name == "node"
        && words.iter().any(|word| {
            matches!(
                word.as_str(),
                "--eval" | "--print" | "--require" | "--import" | "--loader"
            ) || word.starts_with("--eval=")
                || word.starts_with("--require=")
                || word.starts_with("--import=")
                || word.starts_with("--loader=")
                || short_cluster(word, 'e')
                || short_cluster(word, 'p')
                || short_cluster(word, 'r')
        })
    {
        return true;
    }
    if matches!(name, "grep" | "rg")
        && words.iter().any(|word| {
            matches!(word.as_str(), "-f" | "--file" | "--pre")
                || word.starts_with("--file=")
                || word.starts_with("--pre=")
                || short_cluster(word, 'f')
        })
    {
        return true;
    }
    name == "sort"
        && words.iter().any(|word| {
            matches!(word.as_str(), "-o" | "--output")
                || word.starts_with("--output=")
                || short_cluster(word, 'o')
        })
}

fn read_only(name: &str) -> bool {
    matches!(
        name,
        "ls" | "cat"
            | "head"
            | "tail"
            | "wc"
            | "rg"
            | "grep"
            | "find"
            | "diff"
            | "sort"
            | "uniq"
            | "cut"
            | "tr"
            | "stat"
            | "file"
            | "basename"
            | "dirname"
            | "echo"
            | "true"
            | "false"
            | "test"
            | "git"
    )
}

fn admit_git(
    scope: &WriteScope,
    cwd: &Path,
    words: &[String],
    paths: &mut Vec<CheckedPath>,
) -> Result<(), InputDiagnostic> {
    if words.iter().skip(1).any(|arg| {
        arg == "--output"
            || arg.starts_with("--output=")
            || arg == "--config-env"
            || arg.starts_with("--config-env=")
    }) {
        return Err(COMMAND_DENIED);
    }
    let mut index = 1;
    let mut subcommand = None;
    while index < words.len() {
        let arg = &words[index];
        if arg == "-c" || arg.starts_with("-c") && arg != "-C" {
            return Err(COMMAND_DENIED);
        }
        if arg == "--output"
            || arg.starts_with("--output=")
            || arg == "--config-env"
            || arg.starts_with("--config-env=")
        {
            return Err(COMMAND_DENIED);
        }
        if arg == "-C" {
            let value = words.get(index + 1).ok_or(COMMAND_DENIED)?;
            bind_read(scope, cwd, value, paths)?;
            index += 2;
            continue;
        }
        if arg == "--git-dir" || arg == "--work-tree" {
            let value = words.get(index + 1).ok_or(COMMAND_DENIED)?;
            bind_write(scope, cwd, value, paths)?;
            index += 2;
            continue;
        }
        if let Some((flag, value)) = arg.split_once('=')
            && matches!(flag, "--git-dir" | "--work-tree")
        {
            bind_write(scope, cwd, value, paths)?;
            index += 1;
            continue;
        }
        if arg.starts_with('-') {
            index += 1;
            continue;
        }
        subcommand = Some(arg.as_str());
        index += 1;
        break;
    }
    let subcommand = subcommand.ok_or(COMMAND_DENIED)?;
    if !GIT_READ.contains(&subcommand) {
        return Err(COMMAND_DENIED);
    }
    for arg in &words[index..] {
        if looks_like_path(arg) {
            bind_read(scope, cwd, arg, paths)?;
        }
    }
    Ok(())
}

fn takes_grep_value(word: &str) -> bool {
    matches!(
        word,
        "-C" | "-A" | "-B" | "-m" | "-g" | "--glob" | "-t" | "--type" | "-e"
    )
}

fn bind_value(
    scope: &WriteScope,
    cwd: &Path,
    value: &str,
    read: bool,
    paths: &mut Vec<CheckedPath>,
) -> Result<(), InputDiagnostic> {
    if value.is_empty() {
        return Ok(());
    }
    if read {
        bind_read(scope, cwd, value, paths)?;
    } else {
        bind_write(scope, cwd, value, paths)?;
    }
    Ok(())
}

fn bind_args(
    scope: &WriteScope,
    cwd: &Path,
    words: &[String],
    mode: ArgPaths,
    read: bool,
    paths: &mut Vec<CheckedPath>,
) -> Result<(), InputDiagnostic> {
    let mut index = 1;
    let mut pattern_pending = matches!(mode, ArgPaths::Grep);
    while index < words.len() {
        let word = &words[index];
        if let Some((_, value)) = word.split_once('=') {
            bind_value(scope, cwd, value, read, paths)?;
            index += 1;
            continue;
        }
        if is_flag(word) {
            index += if matches!(mode, ArgPaths::Grep) && takes_grep_value(word) {
                2
            } else {
                1
            };
            continue;
        }
        if pattern_pending && !looks_like_path(word) {
            pattern_pending = false;
            index += 1;
            continue;
        }
        pattern_pending = false;
        let check = match mode {
            ArgPaths::PathLike => looks_like_path(word),
            ArgPaths::All | ArgPaths::Grep => !is_numeric(word),
        };
        if check {
            bind_value(scope, cwd, word, read, paths)?;
        }
        index += 1;
    }
    Ok(())
}

fn is_flag(word: &str) -> bool {
    word.starts_with('-') && word != "-" && !looks_like_path(word)
}

fn is_numeric(word: &str) -> bool {
    !word.is_empty() && word.bytes().all(|byte| byte.is_ascii_digit())
}

fn looks_like_path(word: &str) -> bool {
    word == "."
        || word == ".."
        || word == "~"
        || word.starts_with("~/")
        || word.starts_with("./")
        || word.starts_with("../")
        || word.contains('/')
        || word.contains('\\')
}

fn bind_write(
    scope: &WriteScope,
    cwd: &Path,
    input: &str,
    paths: &mut Vec<CheckedPath>,
) -> Result<PathBuf, InputDiagnostic> {
    let path = scope.file(cwd, input).map_err(|_| COMMAND_DENIED)?;
    paths.push(CheckedPath {
        input: path.display().to_string(),
        expected: path.clone(),
        read_only: false,
    });
    Ok(path)
}

fn bind_read(
    scope: &WriteScope,
    cwd: &Path,
    input: &str,
    paths: &mut Vec<CheckedPath>,
) -> Result<PathBuf, InputDiagnostic> {
    let path = scope.file_read(cwd, input).map_err(|_| COMMAND_DENIED)?;
    paths.push(CheckedPath {
        input: path.display().to_string(),
        expected: path.clone(),
        read_only: true,
    });
    Ok(path)
}

fn echo_reduction(steps: &[Step]) -> Option<String> {
    if steps.iter().any(|step| {
        matches!(step.link, Link::Pipe | Link::Or)
            || step.stdout_file.is_some()
            || step.stderr_file.is_some()
            || (step.argv.first().map(String::as_str) != Some("cd")
                && step.argv.first().map(String::as_str) != Some("echo"))
    }) {
        return None;
    }
    let mut out = String::new();
    for step in steps {
        if step.argv.first().map(String::as_str) == Some("cd") {
            continue;
        }
        if step.stdout_null {
            continue;
        }
        out.push_str(&step.argv[1..].join(" "));
        out.push('\n');
    }
    Some(out)
}

#[derive(Debug)]
pub(super) struct ScopedRunError {
    step_index: usize,
    program: String,
    phase: &'static str,
    error_kind: &'static str,
    dispatched_prior_step: bool,
    stdout: String,
    stderr: String,
}

type RunResult = Result<(i32, String, String), ScopedRunError>;

pub(super) fn outcome(result: RunResult) -> EffectOutcome {
    let (code, stdout, stderr, error, not_dispatched) = match result {
        Ok((code, stdout, stderr)) => (code, stdout, stderr, None, false),
        Err(e) => {
            let (code, reason) = match (e.phase, e.error_kind) {
                ("wait", _) => (1, "execution_outcome_unknown"),
                ("spawn", "not_found") => (127, "command_not_found"),
                (_, "permission_denied") => (126, "command_spawn_failed"),
                _ => (1, "command_spawn_failed"),
            };
            let step = json!({"stepIndex":e.step_index,"program":e.program,"phase":e.phase,"errorKind":e.error_kind});
            (
                code,
                e.stdout,
                e.stderr,
                Some((reason, step)),
                !e.dispatched_prior_step && e.phase != "wait",
            )
        }
    };
    let mut output =
        json!({"stdout":stdout,"stderr":stderr,"exitCode":code,"timedOut":false,"cancelled":false});
    let error = error.map(|(reason, step)| {
        output["failedStep"] = step;
        reason
    });
    EffectOutcome {
        status: if code == 0 { "success" } else { "failed" },
        output,
        error,
        artifacts: vec![],
        ended: true,
        materialization: None,
        input_diagnostic: None,
        not_dispatched,
    }
}

fn execute(steps: &[Step], path: &OsStr) -> RunResult {
    let mut dispatched = false;
    let mut last = 0;
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut pending: Option<Vec<u8>> = None;
    for (index, step) in steps.iter().enumerate() {
        if index > 0 {
            match step.link {
                Link::And if last != 0 => {
                    pending = None;
                    continue;
                }
                Link::Or if last == 0 => {
                    pending = None;
                    continue;
                }
                Link::Pipe => {}
                _ => pending = None,
            }
        }
        if step.argv.first().map(String::as_str) == Some("cd") {
            last = 0;
            pending = None;
            continue;
        }
        let piped = steps
            .get(index + 1)
            .is_some_and(|next| next.link == Link::Pipe);
        let produced = match spawn_step(step, pending.take(), path, &mut dispatched) {
            Ok(output) => output,
            Err((phase, kind)) => {
                let name = &step.argv[0];
                let program: String = if name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
                {
                    name.chars().take(64).collect()
                } else {
                    "<program>".into()
                };
                let error_kind = match kind {
                    ErrorKind::NotFound => "not_found",
                    ErrorKind::PermissionDenied => "permission_denied",
                    _ => "io_error",
                };
                let mut stderr = safe_output(&stderr);
                if !stderr.is_empty() && !stderr.ends_with('\n') {
                    stderr.push('\n');
                }
                let message = match (phase, kind) {
                    ("spawn", ErrorKind::NotFound) => format!("command not found: {program}"),
                    _ => format!("failed to {phase} {program}: {error_kind}"),
                };
                stderr.push_str(&format!("{message} (step {})\n", index + 1));
                return Err(ScopedRunError {
                    step_index: index,
                    program,
                    phase,
                    error_kind,
                    dispatched_prior_step: dispatched,
                    stdout: safe_output(&stdout),
                    stderr,
                });
            }
        };
        stderr.extend(produced.2);
        last = produced.0;
        if piped {
            pending = Some(produced.1);
        } else {
            stdout.extend(produced.1);
        }
    }
    Ok((last, safe_output(&stdout), safe_output(&stderr)))
}

fn safe_output(bytes: &[u8]) -> String {
    let mut safe =
        peer_store::memory_markdown::redact_credential_text(&String::from_utf8_lossy(bytes))
            .into_bytes();
    truncate(&mut safe);
    String::from_utf8_lossy(&safe).into_owned()
}

fn truncate(buf: &mut Vec<u8>) {
    const LIMIT: usize = 262_144;
    if buf.len() > LIMIT {
        buf.truncate(LIMIT);
    }
}

type StepResult = Result<(i32, Vec<u8>, Vec<u8>), (&'static str, ErrorKind)>;

fn spawn_step(
    step: &Step,
    input: Option<Vec<u8>>,
    path: &OsStr,
    dispatched: &mut bool,
) -> StepResult {
    if step.argv.first().map(String::as_str) == Some("echo") {
        let mut text = step.argv[1..].join(" ");
        text.push('\n');
        let bytes = text.into_bytes();
        // Even an empty stderr redirect can create or truncate the destination.
        if let Some((path, append)) = &step.stderr_file {
            open_redirect(path, *append, dispatched)?;
        }
        if let Some((path, append)) = &step.stdout_file {
            use std::io::Write;
            open_redirect(path, *append, dispatched)?
                .write_all(&bytes)
                .map_err(|e| ("redirect", e.kind()))?;
            return Ok((0, Vec::new(), Vec::new()));
        }
        if step.stdout_null {
            return Ok((0, Vec::new(), Vec::new()));
        }
        return Ok((0, bytes, Vec::new()));
    }
    let name = &step.argv[0];
    let mut command = if name.contains(['/', '\\']) {
        std::process::Command::new(name)
    } else {
        resolve_program_in_path(name, path).map_err(|kind| ("spawn", kind))?
    };
    command.env("PATH", path);
    command.args(&step.argv[1..]).current_dir(&step.cwd);
    command.stdin(if input.is_some() {
        std::process::Stdio::piped()
    } else {
        std::process::Stdio::null()
    });
    if let Some((path, append)) = &step.stdout_file {
        command.stdout(std::process::Stdio::from(open_redirect(
            path, *append, dispatched,
        )?));
    } else if step.stdout_null {
        command.stdout(std::process::Stdio::null());
    } else {
        command.stdout(std::process::Stdio::piped());
    }
    if let Some((path, append)) = &step.stderr_file {
        command.stderr(std::process::Stdio::from(open_redirect(
            path, *append, dispatched,
        )?));
    } else if step.stderr_null {
        command.stderr(std::process::Stdio::null());
    } else {
        command.stderr(std::process::Stdio::piped());
    }
    let mut child = command.spawn().map_err(|e| ("spawn", e.kind()))?;
    *dispatched = true;
    let output = if let Some(mut data) = input {
        truncate(&mut data);
        let mut stdin = child.stdin.take().ok_or(("wait", ErrorKind::Other))?;
        std::thread::scope(|scope| {
            scope.spawn(move || {
                use std::io::Write;
                let _ = stdin.write_all(&data);
            });
            child.wait_with_output()
        })
        .map_err(|e| ("wait", e.kind()))?
    } else {
        child.wait_with_output().map_err(|e| ("wait", e.kind()))?
    };
    let code = output.status.code().unwrap_or(1);
    let mut out = if step.stdout_file.is_some() || step.stdout_null {
        Vec::new()
    } else {
        output.stdout
    };
    let err = if step.stderr_file.is_some() || step.stderr_null {
        Vec::new()
    } else {
        output.stderr
    };
    if step.stderr_to_stdout {
        out.extend(err);
        return Ok((code, out, Vec::new()));
    }
    Ok((code, out, err))
}

fn open_redirect(
    path: &Path,
    append: bool,
    dispatched: &mut bool,
) -> Result<std::fs::File, (&'static str, ErrorKind)> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(append)
        .truncate(!append)
        .open(path)
        .map_err(|e| ("redirect", e.kind()))?;
    *dispatched = true;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope_pair() -> (tempfile::TempDir, tempfile::TempDir, WriteScope) {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let home_path = std::fs::canonicalize(home.path()).unwrap();
        let root_path = std::fs::canonicalize(root.path()).unwrap();
        std::fs::create_dir_all(root_path.join("apps/desktop")).unwrap();
        let scope = WriteScope::open(&home_path, &root_path, "item-313").unwrap();
        (home, root, scope)
    }

    fn prepare(scope: &WriteScope, command: &str) -> Result<ScopedCommand, InputDiagnostic> {
        ScopedCommand::prepare(scope, command, None, false)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn finder_path_reaches_governed_wrapper_and_its_interpreter() {
        use std::os::unix::fs::PermissionsExt;
        let (home, _root, scope) = scope_pair();
        let bin = home.path().join(".local/bin");
        std::fs::create_dir_all(&bin).unwrap();
        for (name, script) in [
            ("pnpm", "#!/usr/bin/env node\n"),
            ("node", "#!/bin/sh\necho fixture-node\n"),
        ] {
            std::fs::write(bin.join(name), script).unwrap();
            std::fs::set_permissions(bin.join(name), std::fs::Permissions::from_mode(0o755))
                .unwrap();
        }
        let cmd = prepare(&scope, "pnpm --version").unwrap();
        let path =
            crate::harness::cli_resolve::finder_toolchain(home.path(), &cmd.programs()).await;
        assert!(
            path.to_string_lossy()
                .starts_with("/usr/bin:/bin:/usr/sbin:/sbin:")
        );
        let result = outcome(cmd.run_with_path(&path));
        assert_eq!(result.output["stdout"], "fixture-node\n");
        assert_eq!(result.status, "success");
    }

    #[cfg(unix)]
    #[test]
    fn scoped_failures_preserve_dispatch_and_output() {
        use std::os::unix::fs::PermissionsExt;
        let (home, root, scope) = scope_pair();
        let bin = home.path();
        let run = |command| {
            outcome(
                prepare(&scope, command)
                    .unwrap()
                    .run_with_path(bin.as_os_str()),
            )
        };
        // Inject a missing executable after admission without widening the governed language.
        let mut cmd = prepare(&scope, "node --version").unwrap();
        cmd.plan.as_mut().unwrap()[0].argv[0] = "nonexistent_peer_tool_xyz".into();
        let missing = outcome(cmd.run_with_path(bin.as_os_str()));
        assert_eq!(missing.status, "failed");
        assert!(missing.not_dispatched);
        assert_eq!(missing.error, Some("command_not_found"));
        assert_eq!(missing.output["exitCode"], 127);
        assert_eq!(
            missing.output["failedStep"],
            json!({"stepIndex":0,"program":"nonexistent_peer_tool_xyz","phase":"spawn","errorKind":"not_found"})
        );
        assert_eq!(
            missing.output["stderr"],
            "command not found: nonexistent_peer_tool_xyz (step 1)\n"
        );
        assert!(run("cd apps && node --version").not_dispatched);
        let echoed = run("echo before 2> empty.txt && node --version");
        assert!(!echoed.not_dispatched);
        assert_eq!(echoed.output["stdout"], "before\n");
        assert!(root.path().join("empty.txt").is_file());
        let tool = bin.join("rg");
        std::fs::write(&tool, "#!/bin/sh\necho before\necho warning >&2\n").unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o644)).unwrap();
        let denied = run("rg --version");
        assert_eq!(denied.error, Some("command_spawn_failed"));
        assert_eq!(
            denied.output["failedStep"]["errorKind"],
            "permission_denied"
        );
        assert_eq!(denied.output["exitCode"], 126);
        assert!(denied.not_dispatched);
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        let partial = run("rg --version && node --version");
        assert!(!partial.not_dispatched);
        assert_eq!(partial.error, Some("command_not_found"));
        assert_eq!(partial.output["failedStep"]["stepIndex"], 1);
        assert_eq!(partial.output["stdout"], "before\n");
        assert_eq!(
            partial.output["stderr"],
            "warning\ncommand not found: node (step 2)\n"
        );
        std::fs::write(&tool, "#!/bin/sh\nexit 2\n").unwrap();
        let failed = run("rg --version");
        assert_eq!(failed.status, "failed");
        assert_eq!(failed.output["exitCode"], 2);
        assert_eq!(failed.error, None);
        assert!(!failed.not_dispatched);
        std::fs::write(&tool, "#!/missing/peer/interpreter\n").unwrap();
        let redirected = run("rg --version > output.txt");
        assert_eq!(redirected.error, Some("command_not_found"));
        assert!(!redirected.not_dispatched);
        assert!(root.path().join("output.txt").is_file());
        let mut redirect = prepare(&scope, "rg --version > output.txt").unwrap();
        redirect.plan.as_mut().unwrap()[0].stdout_file =
            Some((root.path().join("missing/file"), false));
        let failure = outcome(redirect.run_with_path(bin.as_os_str()));
        assert_eq!(failure.output["failedStep"]["phase"], "redirect");
        assert_eq!(failure.error, Some("command_spawn_failed"));
        assert!(failure.not_dispatched);
        let unknown = outcome(Err(ScopedRunError {
            step_index: 0,
            program: "rg".into(),
            phase: "wait",
            error_kind: "io_error",
            dispatched_prior_step: false,
            stdout: String::new(),
            stderr: String::new(),
        }));
        assert_eq!(unknown.error, Some("execution_outcome_unknown"));
        assert!(!unknown.not_dispatched);
        let rejected = ShellProvider::new(ShellHostMode::Work)
            .prepare_in_scope(
                "local.shell.exec",
                json!({"command":"touch shell-sentinel"}),
                root.path(),
                home.path(),
                Some(&scope),
                scope.read_roots(),
            )
            .err()
            .unwrap();
        assert_eq!(rejected.error.0, "runtime_sandbox_unavailable");
        assert!(!root.path().join("shell-sentinel").exists());
    }

    #[test]
    fn governed_compounds_run_and_escape_paths_stay_denied() {
        let (_home, root, scope) = scope_pair();
        let listed = prepare(&scope, "ls -la | head -n 5").unwrap();
        assert!(listed.governed());
        assert!(listed.echo().is_none());
        let (code, stdout, _) = listed
            .run_with_path(&std::env::var_os("PATH").unwrap())
            .unwrap();
        assert_eq!(code, 0);
        assert!(stdout.contains("desktop") || stdout.contains("total") || stdout.contains('.'));

        let changed = prepare(&scope, "cd apps/desktop && echo ok").unwrap();
        assert_eq!(changed.echo().as_deref(), Some("ok\n"));
        assert!(!changed.governed());

        let redirected = prepare(&scope, "echo hi 2>&1").unwrap();
        assert_eq!(redirected.echo().as_deref(), Some("hi\n"));

        let discarded = prepare(&scope, "echo hi >/dev/null").unwrap();
        assert_eq!(discarded.echo().as_deref(), Some(""));

        for command in [
            "echo bad > ../escape.txt",
            "rm -rf /tmp/peer-test",
            "git push origin main",
            "cat ~/.ssh/id_rsa",
            "echo x > .git/config",
            "git reset --hard",
            "sudo pwd",
            "cd ../ && touch outside",
            "bash -lc ls",
            "echo $(id)",
            "touch ../outside",
        ] {
            let error = match prepare(&scope, command) {
                Ok(_) => panic!("expected denial for {command}"),
                Err(error) => error,
            };
            assert_eq!(error.code, "write_scope_denied", "{command}");
            assert_eq!(
                error.reason_code(),
                "command_outside_execution_scope",
                "{command}"
            );
        }
        let inside = prepare(&scope, "touch shell-sentinel").unwrap();
        assert!(inside.echo().is_none());
        assert!(!inside.governed());
        assert!(!root.path().join("shell-sentinel").exists());

        for command in [
            "rg vite apps",
            "rg -C 2 credentials apps",
            "grep -n credentials apps",
        ] {
            let admitted = prepare(&scope, command).unwrap_or_else(|error| {
                panic!("expected {command} to be admitted: {}", error.code)
            });
            assert!(admitted.governed(), "{command}");
        }
        for command in [
            "pnpm --dir=../out test",
            "cargo --manifest-path=../Cargo.toml test",
            "grep -f /etc/passwd foo",
            "rg --file=/etc/passwd foo",
            "git diff --output=../escape.patch",
            "sort -o ../escape.txt",
            "python3 -uc 'print(1)'",
            "node -e 'console.log(1)'",
            "git status && vite",
        ] {
            let error = match prepare(&scope, command) {
                Ok(_) => panic!("expected denial for {command}"),
                Err(error) => error,
            };
            if command == "git status && vite" {
                assert_eq!(error.code, "execution_resource_conflict", "{command}");
            } else {
                assert_eq!(error.code, "write_scope_denied", "{command}");
                assert_eq!(
                    error.reason_code(),
                    "command_outside_execution_scope",
                    "{command}"
                );
            }
        }

        let origin = tempfile::tempdir().unwrap();
        let origin_path = std::fs::canonicalize(origin.path()).unwrap();
        std::fs::write(origin_path.join("README"), "origin-body").unwrap();
        let mut scope = scope;
        scope.allow_read_root(&origin_path).unwrap();
        // The governed language accepts forward slashes and rejects shell
        // escapes. Use ordinary absolute drive paths, including on Windows.
        let operand = |name: &str| {
            let path = origin.path().join(name);
            let text = path.to_str().unwrap();
            #[cfg(windows)]
            let text = text.replace('\\', "/");
            format!("'{text}'")
        };
        let read = prepare(&scope, &format!("cat {}", operand("README"))).unwrap();
        assert!(read.governed());
        let (code, stdout, _) = read
            .run_with_path(&std::env::var_os("PATH").unwrap())
            .unwrap();
        assert_eq!(code, 0);
        assert_eq!(stdout, "origin-body");
        assert!(prepare(&scope, &format!("echo bad > {}", operand("README"))).is_err());
        std::fs::create_dir_all(origin_path.join(".git")).unwrap();
        std::fs::write(origin_path.join(".git").join("config"), "git-secret\n").unwrap();
        assert!(prepare(&scope, &format!("cat {}", operand(".git/config"))).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                origin_path.join(".git").join("config"),
                origin_path.join("notes"),
            )
            .unwrap();
            assert!(
                prepare(
                    &scope,
                    &format!("cat {}", origin_path.join("notes").display()),
                )
                .is_err()
            );
        }
        let legacy = prepare(&scope, "printenv TMPDIR").unwrap();
        assert!(legacy.echo().is_none());
        assert!(!legacy.governed());
        let pwd = prepare(&scope, "pwd").unwrap();
        assert!(!pwd.governed());
        assert!(!root.path().join("../escape.txt").exists());

        let big = root.path().join("big.bin");
        std::fs::write(&big, vec![b'x'; 200_000]).unwrap();
        let piped = prepare(&scope, "cat big.bin | cat").unwrap();
        let (code, stdout, _) = piped
            .run_with_path(&std::env::var_os("PATH").unwrap())
            .unwrap();
        assert_eq!(code, 0);
        assert_eq!(stdout.len(), 200_000);
    }

    #[test]
    fn full_local_external_non_protected_reads_allow_reference_repo_but_block_writes_and_secrets() {
        let base = tempfile::tempdir().unwrap();
        let base_path = std::fs::canonicalize(base.path()).unwrap();
        let home = base_path.join("peer-home");
        let work = base_path.join("Peer-Agent");
        let knowledge = base_path.join("Peer-Knowledge");
        let ssh_dir = base_path.join(".ssh");
        let host_runtime = home.join("project-runtime/matters/m-other");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(knowledge.join("knowledge/decisions")).unwrap();
        std::fs::create_dir_all(knowledge.join(".git")).unwrap();
        std::fs::create_dir_all(&ssh_dir).unwrap();
        std::fs::create_dir_all(&host_runtime).unwrap();
        std::fs::write(
            knowledge.join("knowledge/decisions/00-adr-map.md"),
            "ADR 156 read scope\n",
        )
        .unwrap();
        std::fs::write(knowledge.join(".env"), "SECRET=1\n").unwrap();
        std::fs::write(knowledge.join(".git/config"), "[core]\n").unwrap();
        std::fs::write(ssh_dir.join("id_rsa"), "PRIVATE\n").unwrap();
        std::fs::write(host_runtime.join("spec.md"), "other matter\n").unwrap();
        std::fs::write(home.join("credentials.vault.json"), "{}\n").unwrap();

        let mut scope = WriteScope::open(&home, &work, "plan-ext-read").unwrap();

        // Default (false): external sibling read is denied.
        assert!(
            prepare(
                &scope,
                "cat ../Peer-Knowledge/knowledge/decisions/00-adr-map.md"
            )
            .is_err()
        );

        // FullLocal non-managed flag enabled: external non-protected reads succeed.
        scope.set_external_non_protected_reads(true);
        let read_cmd = prepare(
            &scope,
            "cat ../Peer-Knowledge/knowledge/decisions/00-adr-map.md",
        )
        .unwrap();
        let (code, stdout, _) = read_cmd
            .run_with_path(&std::env::var_os("PATH").unwrap())
            .unwrap();
        assert_eq!(code, 0);
        assert!(stdout.contains("ADR 156 read scope"), "{stdout}");
        assert!(prepare(&scope, "rg 'ADR 156' ../Peer-Knowledge/knowledge/decisions").is_ok());
        assert!(prepare(&scope, "git -C ../Peer-Knowledge status").is_ok());

        let forward_path = |path: &Path| {
            let text = path.to_string_lossy();
            let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
            text.replace('\\', "/")
        };
        // Writes outside executionRoot and all protected/host paths stay hard-denied.
        for denied in [
            "echo bad > ../Peer-Knowledge/evil.md".to_owned(),
            "cat ../Peer-Knowledge/.env".to_owned(),
            "cat ../Peer-Knowledge/.git/config".to_owned(),
            "cat ../.ssh/id_rsa".to_owned(),
            format!("cat '{}'", host_runtime.join("spec.md").display()),
            format!("cat '{}'", forward_path(&host_runtime.join("spec.md"))),
            format!("cat '{}'", home.join("credentials.vault.json").display()),
            format!(
                "cat '{}'",
                forward_path(&home.join("credentials.vault.json"))
            ),
            "git -C ../Peer-Knowledge commit -m nope".to_owned(),
        ] {
            let err = match prepare(&scope, &denied) {
                Ok(_) => panic!("expected command to be denied: {denied}"),
                Err(error) => error,
            };
            assert_eq!(err.code, "write_scope_denied", "{denied}");
        }
        assert!(!knowledge.join("evil.md").exists());
    }
}
