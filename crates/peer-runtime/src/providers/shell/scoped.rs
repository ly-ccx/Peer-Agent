//! Non-persistent command admission for bound Workers. Validate the arguments
//! the host can see and obtain per-call approval for the unsandboxed child.
use super::*;
use crate::input_diagnostic::InputDiagnostic;
use write_scope::{BUILD_CONFLICT, COMMAND_DENIED};

pub(super) struct ScopedCommand {
    scope: WriteScope,
    cwd: PathBuf,
    // Re-derive the same paths immediately before spawn.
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

    pub(super) fn requires_approval(&self) -> bool {
        self.argv[0] != "echo"
    }

    pub(super) fn facts(&self) -> Value {
        self.scope.facts(if self.requires_approval() {
            "approval_required_no_os_sandbox"
        } else {
            "provider_path_checks"
        })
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

    pub(super) fn command(&self) -> Result<tokio::process::Command, HostError> {
        self.check_current()?;
        let (program, args) = self.argv.split_first().expect("admitted command");
        let mut command = match (program.as_str(), args) {
            // echo is the one fixed inert shell operation. Every argument
            // has passed command_word, which excludes single quotes and shell syntax.
            #[cfg(unix)]
            ("echo", args) => platform_shell(&format!("printf '%s\\n' '{}'", args.join(" "))),
            #[cfg(windows)]
            ("echo", args) => platform_shell(&format!("Write-Output '{}'", args.join(" "))),
            #[cfg(windows)]
            ("pwd", []) => platform_shell("(Get-Location).Path"),
            #[cfg(windows)]
            ("printenv", [name])
                if matches!(
                    name.as_str(),
                    "TMPDIR" | "TMP" | "TEMP" | "CARGO_TARGET_DIR"
                ) =>
            {
                platform_shell(&format!("$env:{name}"))
            }
            _ => {
                let mut command = tokio::process::Command::new(program);
                command.args(args);
                command
            }
        };
        for (name, _) in std::env::vars_os() {
            if name
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("GIT_")
            {
                command.env_remove(name);
            }
        }
        let temp = self.scope.temporary();
        command
            .env("TMPDIR", temp)
            .env("TMP", temp)
            .env("TEMP", temp)
            .env("CARGO_HOME", temp.join("cargo-home"))
            .env("CARGO_TARGET_DIR", temp.join("target"))
            .env("CARGO_BUILD_BUILD_DIR", temp.join("cargo-build"))
            .env("npm_config_cache", temp.join("npm-cache"));
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(crate::recorder::CREATE_NO_WINDOW);
        }
        Ok(command)
    }
}
