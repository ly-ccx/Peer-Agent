//! Port of the existing Node shell classifier, including wrapper/segment rules.
use crate::capability::ShellRisk as HostShellRisk;
fn has(set: &str, name: &str) -> bool {
    set.split(' ').any(|s| s == name)
}
fn name(s: &str) -> String {
    std::path::Path::new(s)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase()
}
fn words(s: &str) -> Vec<String> {
    s.split_whitespace()
        .map(|s| {
            if s.len() >= 2
                && (s.starts_with('"') && s.ends_with('"')
                    || s.starts_with('\'') && s.ends_with('\''))
            {
                &s[1..s.len() - 1]
            } else {
                s
            }
        })
        .filter(|s| !s.is_empty())
        .filter(|s| {
            let Some((k, _)) = s.split_once('=') else {
                return true;
            };
            !(!k.is_empty()
                && k.bytes().enumerate().all(|(i, b)| {
                    b == b'_' || b.is_ascii_alphabetic() || i > 0 && b.is_ascii_digit()
                }))
        })
        .map(str::to_owned)
        .collect()
}
fn segments(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quote = None;
    let mut escaped = false;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if escaped {
            current.push(c);
            escaped = false;
            continue;
        }
        if c == '\\' {
            current.push(c);
            escaped = true;
            continue;
        }
        if let Some(q) = quote {
            current.push(c);
            if c == q {
                quote = None
            }
            continue;
        }
        if c == '\'' || c == '"' {
            quote = Some(c);
            current.push(c);
            continue;
        }
        if (c == '&' || c == '|') && chars.peek() == Some(&c) {
            chars.next();
            out.push(std::mem::take(&mut current));
            continue;
        }
        if c == ';' || c == '|' {
            out.push(std::mem::take(&mut current));
            continue;
        }
        current.push(c)
    }
    out.push(current);
    out
}
fn segment(s: &str, depth: usize) -> Result<u8, &'static str> {
    if s.contains("$(") || s.contains('`') {
        return Ok(3);
    }
    if s.split_whitespace().any(|s| has("> >> 1> 2> &> << <<<", s)) {
        return Ok(2);
    }
    let tokens = words(s);
    if tokens.is_empty() {
        return Ok(0);
    }
    let mut i = 0;
    while has("builtin command env", &name(&tokens[i])) && i < tokens.len() - 1 {
        i += 1
    }
    let n = name(&tokens[i]);
    let args = &tokens[i + 1..];
    if has("bash sh zsh", &n) {
        if let Some(i) = args
            .iter()
            .position(|s| s == "-c" || s == "-lc")
            .filter(|i| *i + 1 < args.len())
        {
            if depth >= 16 {
                return Err("shell_classification_limit");
            }
            return classify_inner(&args[i + 1..].join(" "), depth + 1);
        }
        return Ok(3);
    }
    if has(
        "dd diskutil halt kill killall mkfs pkill poweroff reboot rm shutdown",
        &n,
    ) {
        return Ok(5);
    }
    if has("launchctl mount sudo su systemctl umount", &n) {
        return Ok(4);
    }
    if has(
        "curl nc ncat netcat open rsync scp ssh telnet wget cargo make node npm npx pnpm python python3 ruby yarn",
        &n,
    ) {
        return Ok(3);
    }
    if has("chmod chown cp install mkdir mv perl tee touch", &n) {
        return Ok(2);
    }
    if n == "git" {
        let sub = args
            .iter()
            .find(|s| !s.starts_with('-'))
            .map(|s| name(s))
            .unwrap_or_default();
        return Ok(
            if has("branch diff log rev-parse show status tag version", &sub) {
                1
            } else {
                2
            },
        );
    }
    Ok(
        if has(
            "cat date echo find grep head ls printf pwd rg sed tail test true false wc whoami which type",
            &n,
        ) {
            1
        } else {
            3
        },
    )
}
fn classify_inner(s: &str, depth: usize) -> Result<u8, &'static str> {
    segments(s)
        .iter()
        .map(|s| segment(s, depth))
        .try_fold(0, |a, b| b.map(|b| a.max(b)))
}
pub(super) fn classify(s: &str) -> Result<HostShellRisk, &'static str> {
    if diagnostic(s) {
        return Ok(HostShellRisk::LocalRead);
    }
    Ok(match classify_inner(s, 0)? {
        0 => return Err("empty_command"),
        1 => HostShellRisk::LocalRead,
        2 => HostShellRisk::LocalWrite,
        3 => HostShellRisk::ExternalWrite,
        4 => return Err("privileged_command"),
        _ => return Err("destructive_command"),
    })
}

// The ordinary classifier estimates risk for approval. Delegated read-only
// execution additionally needs positive recognition of every pipeline stage.
// Accept literal arguments only, without wrappers, expansions or redirection.
pub(crate) fn diagnostic(command: &str) -> bool {
    if command.contains([
        '\n', '\r', '>', '<', '&', '`', '$', '\\', '!', '#', '{', '}',
    ]) {
        return false;
    }
    command.split('|').all(|stage| {
        let stage = stage.trim_matches([' ', '\t']);
        if let Some(rest) = stage.strip_prefix("sqlite3 -readonly ") {
            return sqlite_select(rest);
        }
        if stage.contains([';', '(', ')']) {
            return false;
        }
        let mut tokens = stage.split([' ', '\t']).filter(|t| !t.is_empty());
        let Some(program) = tokens.next() else {
            return false;
        };
        let mut args = Vec::new();
        for token in tokens {
            // Pathname expansion could inject options from checkout filenames.
            if unquote(token).is_none() && token.contains(['*', '?', '[']) {
                return false;
            }
            let word = unquote(token).unwrap_or(token);
            if word.contains(['\'', '"']) {
                return false;
            }
            args.push(word);
        }
        match program {
            "ls" | "cat" | "head" | "tail" | "wc" | "pwd" | "which" | "stat" | "grep" | "echo"
            | "whoami" => true,
            "file" => args.iter().all(|arg| {
                !arg.starts_with('-')
                    || matches!(*arg, "-b" | "-i" | "--mime" | "--mime-type" | "--")
            }),
            "rg" => args
                .iter()
                .all(|arg| !arg.starts_with("--pre") && !arg.starts_with("--hostname-bin")),
            "find" => args.iter().all(|arg| {
                !arg.starts_with('-')
                    || matches!(
                        *arg,
                        "-name"
                            | "-iname"
                            | "-type"
                            | "-path"
                            | "-ipath"
                            | "-maxdepth"
                            | "-mindepth"
                            | "-print"
                            | "-print0"
                            | "-size"
                            | "-mtime"
                            | "-newer"
                            | "-empty"
                            | "-not"
                            | "-o"
                            | "-a"
                            | "-prune"
                    )
            }),
            "git" => {
                let Some((sub, options)) = args.split_first() else {
                    return false;
                };
                matches!(
                    *sub,
                    "log" | "show" | "status" | "diff" | "rev-parse" | "merge-base" | "version"
                ) && options.iter().all(|arg| {
                    !arg.starts_with('-')
                        || matches!(
                            *arg,
                            "--" | "-s"
                                | "-b"
                                | "-p"
                                | "-n"
                                | "-1"
                                | "--short"
                                | "--stat"
                                | "--oneline"
                                | "--name-only"
                                | "--name-status"
                                | "--cached"
                                | "--staged"
                                | "--porcelain"
                                | "--branch"
                                | "--all"
                                | "--graph"
                                | "--show-toplevel"
                                | "--abbrev-ref"
                                | "--verify"
                                | "--is-ancestor"
                                | "--no-ext-diff"
                                | "--no-textconv"
                                | "--no-patch"
                                | "--no-color"
                        )
                        || arg
                            .strip_prefix("-n")
                            .or_else(|| arg.strip_prefix("--max-count="))
                            .is_some_and(|v| v.parse::<u32>().is_ok())
                })
            }
            _ => false,
        }
    })
}

// Suppress optional Git writes and repository-configured helpers. Never read
// startup commands from the user SQLite shell profile.
pub(super) fn diagnostic_script(command: &str) -> String {
    command
        .split('|')
        .map(diagnostic_stage)
        .collect::<Vec<_>>()
        .join(" | ")
}

fn diagnostic_stage(stage: &str) -> String {
    let stage = stage.trim_matches([' ', '\t']);
    if let Some(args) = stage
        .strip_prefix("git")
        .filter(|s| s.starts_with([' ', '\t']))
    {
        let args = args.trim_start_matches([' ', '\t']);
        let (sub, options) = args.split_at(args.find([' ', '\t']).unwrap_or(args.len()));
        let flags = if matches!(sub, "log" | "diff" | "show") {
            " --no-ext-diff --no-textconv"
        } else {
            ""
        };
        format!(
            "git --no-optional-locks --no-pager -c core.fsmonitor=false -c core.hooksPath=/dev/null -c maintenance.auto=false -c submodule.recurse=false {sub}{flags}{options}"
        )
    } else if let Some(args) = stage.strip_prefix("sqlite3 ") {
        let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
        format!("sqlite3 -init {null} {args}")
    } else {
        stage.to_owned()
    }
}

fn unquote(token: &str) -> Option<&str> {
    for q in ['\'', '"'] {
        if let Some(inner) = token.strip_prefix(q).and_then(|s| s.strip_suffix(q)) {
            return Some(inner);
        }
    }
    None
}

fn sqlite_select(rest: &str) -> bool {
    let Some((db, sql)) = rest.trim().split_once(' ') else {
        return false;
    };
    let Some(sql) = unquote(sql.trim()) else {
        return false;
    };
    let sql = sql.trim().strip_suffix(';').unwrap_or(sql);
    !db.starts_with('-')
        && db
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-/".contains(&b))
        && sql
            .split_ascii_whitespace()
            .next()
            .is_some_and(|s| s.eq_ignore_ascii_case("select"))
        && sql
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_., *=()".contains(&b))
        && sql.split('(').skip(1).count() <= 1
        && sql.split_once('(').is_none_or(|(prefix, _)| {
            prefix
                .split_whitespace()
                .last()
                .is_some_and(|s| s.eq_ignore_ascii_case("count"))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delegated_diagnostics_require_literal_read_only_stages() {
        for cmd in [
            "git log --oneline | head -n 5",
            "git merge-base a b",
            "git diff --stat",
            "git status",
            "git rev-parse HEAD",
            "git show HEAD",
            "ls",
            "cat x | grep a | wc -l",
            "tail x",
            "rg -n key src",
            "find . -name '*.rs'",
            "pwd",
            "which rg",
            "file x",
            "stat x",
            "sqlite3 -readonly db 'SELECT count(*) FROM events;'",
        ] {
            assert!(
                diagnostic(cmd) && classify(cmd) == Ok(HostShellRisk::LocalRead),
                "{cmd}"
            );
        }
        for cmd in [
            "touch x",
            "echo a>x",
            "echo x >>out",
            "ls | tee out",
            "rm x",
            "mv x y",
            "sed -i s/a/b/ f",
            "find . -delete",
            "find . -exec touch x +",
            "git tag x",
            "git diff *",
            "find . *",
            "git diff --output=x",
            "git log --ext-diff",
            "rg --pre=touch x",
            "ls & touch x",
            "cat $(touch x)",
            "ls\ntouch x",
            "./ls",
            "sqlite3 -readonly db 'SELECT writefile(x,y)'",
            "sqlite3 -readonly db 'SELECT 1; DELETE FROM t'",
            "sqlite3 -readonly db '.shell ls'",
        ] {
            assert!(!diagnostic(cmd), "{cmd}");
        }
    }
    #[test]
    fn actual_source_shell_policy_is_not_weakened() {
        let f: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../packages/protocol/contracts/native-cli/native-context-wire.json"
        ))
        .unwrap();
        for c in f["shellCases"].as_array().unwrap() {
            let actual = classify(c["command"].as_str().unwrap());
            let risk = c["expected"]["riskLevel"].as_str().unwrap();
            match risk {
                "L0_inert" | "L4_privileged" | "L5_destructive" => {
                    assert!(actual.is_err(), "{}", c["command"])
                }
                _ => {
                    let expected = match risk {
                        "L1_local_read" => HostShellRisk::LocalRead,
                        "L2_local_write" => HostShellRisk::LocalWrite,
                        _ => HostShellRisk::ExternalWrite,
                    };
                    assert!(actual.is_ok_and(|v| v == expected), "{}", c["command"])
                }
            }
        }
    }
}
