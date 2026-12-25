//! ACP may send a human title in place of the tool identifier.
use super::*;

fn is_managed_peer_bin_token(token: &str) -> bool {
    let trimmed = token.trim_matches(['\'', '"']);
    matches!(
        trimmed,
        "peer"
            | "$PEER_CLI_BIN"
            | "${PEER_CLI_BIN}"
            | "${PEER_CLI_BIN:-peer}"
            | "$PEER_CLI_COMMAND"
            | "${PEER_CLI_COMMAND}"
            | "${PEER_CLI_COMMAND:-peer}"
    ) || ((trimmed.starts_with('/') || trimmed.contains("peer-cli-"))
        && trimmed.rsplit(['/', '\\']).next() == Some("peer"))
}

fn unwrap_shell_wrapper(cmd: &str) -> &str {
    let trimmed = cmd.trim();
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
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            let rest = rest.trim();
            if rest.len() >= 2
                && ((rest.starts_with('\'') && rest.ends_with('\''))
                    || (rest.starts_with('"') && rest.ends_with('"')))
            {
                return &rest[1..rest.len() - 1];
            }
            return rest;
        }
    }
    trimmed
}

fn command(cmd: &str) -> String {
    let unwrapped = unwrap_shell_wrapper(cmd);
    unwrapped
        .split_whitespace()
        .enumerate()
        .map(|(idx, part)| {
            if idx == 0 && is_managed_peer_bin_token(part) {
                return "peer".into();
            }
            let path = part.trim_matches(['\'', '"']);
            if is_managed_peer_bin_token(part) {
                return "peer".into();
            }
            if path.starts_with('/')
                || path.starts_with("../")
                || path.starts_with("./")
                || path.get(1..3) == Some(":\\")
            {
                filename(path)
            } else {
                part.into()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}
fn filename(path: &str) -> String {
    let path = path
        .trim()
        .trim_matches(['\'', '"'])
        .trim_end_matches(['/', '\\']);
    match path.rsplit_once(['/', '\\']) {
        Some((_, file)) => format!("…/{file}"),
        None => path.into(),
    }
}
fn pattern(args: &str) -> String {
    let mut rest = args.trim();
    while rest.starts_with('-') {
        let Some((flag, tail)) = rest.split_once(char::is_whitespace) else {
            return String::new();
        };
        rest = tail.trim_start();
        if matches!(
            flag,
            "-g" | "--glob" | "-t" | "--type" | "-A" | "-B" | "-C" | "-m"
        ) {
            rest = rest
                .split_once(char::is_whitespace)
                .map_or("", |(_, t)| t.trim_start());
        }
        if flag == "--" {
            break;
        }
    }
    if let Some(quote @ ('"' | '\'')) = rest.chars().next()
        && let Some(i) = rest[1..].find(quote)
    {
        return rest[..i + 2].to_owned();
    }
    rest.split_whitespace().next().unwrap_or("").into()
}
fn title(name: &str) -> Option<(String, String)> {
    let clean = sanitize_visible_prose(name.lines().next()?.trim());
    let unwrapped = unwrap_shell_wrapper(&clean);
    let (head, tail) = unwrapped.split_once(char::is_whitespace)?;
    let args = tail.trim();
    if is_managed_peer_bin_token(head) {
        return Some(("bash".into(), command(unwrapped)));
    }
    let (verb, summary) = match head.to_ascii_lowercase().as_str() {
        "file" | "read" | "view" | "open" => ("read", filename(args)),
        "edit" | "patch" => ("edit", filename(args)),
        "write" | "create" => ("write", filename(args)),
        "mcp" | "mcp:" => {
            let tool = args
                .strip_prefix("Tool ")
                .or_else(|| args.strip_prefix("tool "))
                .unwrap_or(args)
                .trim_start_matches(':')
                .trim();
            let name = tool.split_whitespace().next()?;
            return Some((
                if name.contains('/') {
                    name.into()
                } else {
                    format!("mcp/{name}")
                },
                String::new(),
            ));
        }
        "rg" | "grep" | "ripgrep" => ("grep", pattern(args)),
        "ls" | "git" | "cargo" | "cat" | "find" | "sed" | "python3" | "python" | "sh" | "bash" => {
            ("bash", command(&clean))
        }
        _ => return None,
    };
    Some((verb.into(), summary))
}
pub(super) fn verb(s: &QuietStepItem) -> String {
    title(&s.tool_name).map_or_else(|| canonical(s), |v| v.0)
}
pub(super) fn preview(s: &QuietStepItem) -> String {
    if let Some((v, summary)) = title(&s.tool_name) {
        if !summary.is_empty() {
            return summary;
        }
        if v.contains('/') {
            let arg = s.args_summary.trim();
            let value = serde_json::from_str::<Value>(arg).ok();
            let compact = value
                .as_ref()
                .and_then(|obj| {
                    [
                        "matterId",
                        "workerId",
                        "sessionId",
                        "taskId",
                        "title",
                        "name",
                        "goal",
                        "id",
                    ]
                    .into_iter()
                    .find_map(|key| match &obj[key] {
                        Value::String(v) => Some(target(v)),
                        Value::Number(v) => Some(v.to_string()),
                        _ => None,
                    })
                })
                .unwrap_or_else(|| target(arg));
            if compact == s.tool_name
                || compact == v
                || v.ends_with(&format!("/{compact}"))
                || compact.to_ascii_lowercase().starts_with("mcp ")
            {
                return String::new();
            }
            return compact;
        }
    }
    let raw = summary_target(s);
    if raw == s.tool_name || raw == verb(s) {
        return String::new();
    }
    match verb(s).as_str() {
        "bash" => command(&raw),
        "grep" => title(&raw).filter(|v| v.0 == "grep").map_or(raw, |v| v.1),
        "read" | "edit" | "write" if raw.starts_with("../") => filename(&raw),
        _ => raw,
    }
}
