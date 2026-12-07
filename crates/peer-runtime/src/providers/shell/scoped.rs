//! Frozen Worktree command arguments and the in-process echo fallback.
use super::*;
use crate::input_diagnostic::InputDiagnostic;
use write_scope::{BUILD_CONFLICT, COMMAND_DENIED};

pub(super) struct ScopedCommand {
    scope: WriteScope,
    cwd: PathBuf,
    // Re-derive the same paths before returning the in-process result.
    cwd_input: Option<String>,
    argv: Vec<String>,
    paths: Vec<(String, PathBuf)>,
}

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

impl ScopedCommand {
    pub(super) fn prepare(
        scope: &WriteScope,
        command: &str,
        cwd_input: Option<&str>,
        background: bool,
    ) -> Result<Self, InputDiagnostic> {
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
            paths.push((directory.to_owned(), observed));
        }
        for word in &argv[1..] {
            let value = word
                .split_once('=')
                .map_or(word.as_str(), |(_, value)| value);
            if !word.starts_with('-') || value.contains(['/', '\\', ':']) || word.contains('=') {
                let path = scope.file(&cwd, value).map_err(|_| COMMAND_DENIED)?;
                paths.push((value.to_owned(), path));
            }
        }
        Ok(Self {
            scope: scope.clone(),
            cwd,
            cwd_input: cwd_input.map(str::to_owned),
            argv,
            paths,
        })
    }

    pub(super) fn cwd(&self) -> &Path {
        &self.cwd
    }

    pub(super) fn echo(&self) -> Option<String> {
        (self.argv[0] == "echo").then(|| format!("{}\n", self.argv[1..].join(" ")))
    }

    pub(super) fn facts(&self) -> Value {
        self.scope.facts("in_process_echo")
    }

    pub(super) fn check_current(&self) -> Result<(), HostError> {
        if self.scope.cwd(self.cwd_input.as_deref()).as_ref().ok() != Some(&self.cwd)
            || self.paths.iter().any(|(input, expected)| {
                self.scope.file(&self.cwd, input).as_ref().ok() != Some(expected)
            })
        {
            return Err(HostError("write_scope_changed"));
        }
        Ok(())
    }
}
