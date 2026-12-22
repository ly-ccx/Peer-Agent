//! ACP may send a human title in place of the tool identifier.
use super::*;

fn command(cmd: &str) -> String {
    cmd.split_whitespace()
        .map(|part| {
            let path = part.trim_matches(['\'', '"']);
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
    let (head, tail) = clean.split_once(char::is_whitespace)?;
    let args = tail.trim();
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
