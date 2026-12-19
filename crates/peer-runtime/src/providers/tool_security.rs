//! Non-overridable restrictions apply before preparation (which can inspect
//! the target), and before any approval or session grant can take effect.
use super::HostError;
use crate::harness::permissions::{command_accesses_protected_resource, protected_runtime_path};
use peer_store::memory_markdown::redact_credential_text;
use serde_json::{Value, json};
use std::path::{Component, Path};

// Only the inspection copy may omit a protected ancestor of a managed worktree.
// Leave partial matches and parent traversal visible to the command guard.
fn mask_workspace(command: &str, root: &Path) -> Option<String> {
    let prefix = root.to_str()?.trim_end_matches(std::path::is_separator);
    if prefix.is_empty() || !protected_runtime_path(root) {
        return None;
    }
    let boundary = |c: char| c.is_whitespace() || matches!(c, '\'' | '"' | ';' | '&' | '|');
    let mut masked = String::new();
    let mut cursor = 0;
    for (start, _) in command.match_indices(prefix) {
        if command[..start]
            .chars()
            .next_back()
            .is_some_and(|c| !boundary(c) && !matches!(c, '=' | '<' | '>' | '('))
        {
            continue;
        }
        let end = start + prefix.len();
        let suffix = &command[end..];
        if let Some(rest) = suffix.strip_prefix(['/', '\\']) {
            let path = rest.split(boundary).next().unwrap_or_default();
            if rest.starts_with("..") || path.split(['/', '\\']).any(|part| part == "..") {
                continue;
            }
        } else if !suffix.is_empty() && !suffix.starts_with(boundary) {
            continue;
        }
        masked.push_str(&command[cursor..start]);
        masked.push('.');
        cursor = end;
    }
    if cursor == 0 {
        return None;
    }
    masked.push_str(&command[cursor..]);
    Some(masked)
}

pub(crate) fn hard_denial(code: &str) -> bool {
    matches!(
        code,
        "protected_tool_target_denied" | "protected_payload_denied" | "protected_command_denied"
    )
}

pub(super) fn check_target(
    capability: &str,
    args: &Value,
    workspace: &Path,
    home: &Path,
    matter: Option<&Path>,
) -> Result<(), HostError> {
    if !capability.starts_with("local.file.")
        && !matches!(capability, "local.shell.exec" | "local.image.read")
    {
        return Ok(());
    }
    let denied = HostError("protected_tool_target_denied");
    let raw = Path::new(
        args["path"]
            .as_str()
            .or_else(|| args["cwd"].as_str())
            .unwrap_or(".")
            .trim(),
    );
    if let Some(root) = matter {
        if matches!(capability, "local.file.read" | "local.image.read")
            && raw.is_absolute()
            && super::file::mounted_read(root, raw, capability).is_some()
        {
            return Ok(());
        }
        if matches!(capability, "local.file.edit" | "local.file.write")
            && raw
                .to_string_lossy()
                .replace('\\', "/")
                .trim_start_matches("./")
                .eq_ignore_ascii_case("spec.md")
        {
            return Err(denied);
        }
    }
    if let Some(code) = denial(capability, args, workspace) {
        return Err(HostError(code));
    }
    // A custom data home may have no .peer-agent component.
    if let (Ok(home), Ok(work)) = (home.canonicalize(), workspace.canonicalize()) {
        let managed = home.join("projects/managed");
        if work.starts_with(&managed) && work.parent() != Some(&managed) {
            return Err(denied);
        }
        let managed_self = work.parent() == Some(&managed);
        let joined = work.join(raw);
        let real = super::write_scope::resolve_prefix(&joined, true);
        if managed_self
            && (raw.components().any(|c| c == Component::ParentDir)
                || real.as_ref().is_none_or(|path| !path.starts_with(&work)))
        {
            return Err(denied);
        }
        if let Some(path) = &real {
            // Custom data homes can also contain separately authorized user
            // paths and saved tool results. Protect the host-owned namespaces.
            if let Ok(relative) = path.strip_prefix(&home) {
                let first = relative
                    .components()
                    .next()
                    .map(|part| part.as_os_str().to_string_lossy().to_ascii_lowercase());
                if matches!(
                    first.as_deref(),
                    Some(
                        "project-runtime"
                            | "global-bot-bootstrap.json"
                            | "settings.json"
                            | "llm-providers.json"
                            | "credentials.vault.json"
                    )
                ) || (first.as_deref() == Some("projects")
                    && !(managed_self && path.starts_with(&work)))
                {
                    return Err(denied);
                }
            }
            if matter.is_some()
                && matches!(capability, "local.file.write" | "local.file.edit")
                && path
                    .strip_prefix(&work)
                    .is_ok_and(|p| p.to_string_lossy().eq_ignore_ascii_case("spec.md"))
            {
                return Err(denied);
            }
        }
        if managed_self && let Some(command) = args["command"].as_str() {
            // Check literal operands relative to the requested working directory.
            // The scoped command parser and OS sandbox still govern execution.
            let cwd = real.as_deref().ok_or(denied)?;
            for word in command
                .split(|c: char| c.is_whitespace() || "'\";|&<>=()".contains(c))
                .filter(|part| !part.is_empty())
            {
                let operand = Path::new(word);
                if operand.components().any(|c| c == Component::ParentDir) {
                    return Err(denied);
                }
                if let Some(target) = super::write_scope::resolve_prefix(&cwd.join(operand), true)
                    && ((target.starts_with(&home) && !target.starts_with(&work))
                        || target.strip_prefix(&work).is_ok_and(protected_runtime_path))
                {
                    return Err(denied);
                }
            }
        }
    }
    Ok(())
}

fn denial(capability: &str, args: &Value, workspace: &Path) -> Option<&'static str> {
    let payload = match capability {
        "local.file.write" => args["content"].as_str(),
        "local.file.edit" => args["new_string"].as_str(),
        "local.image.read" | "local.file.read" | "local.file.search" | "local.file.list"
        | "local.shell.exec" => None,
        _ => return None,
    };
    let canonical = std::fs::canonicalize(workspace).ok();
    let roots =
        std::iter::once(workspace).chain(canonical.as_deref().filter(|root| *root != workspace));
    if capability == "local.shell.exec"
        && let Some(command) = args["command"].as_str()
    {
        if crate::manifest::contains_high_confidence_secret(command) {
            return Some("protected_command_denied");
        }
        let mut inspected = std::borrow::Cow::Borrowed(command);
        for root in roots.clone() {
            if let Some(masked) = mask_workspace(&inspected, root) {
                inspected = std::borrow::Cow::Owned(masked);
            }
        }
        if command_accesses_protected_resource(&inspected) {
            return Some("protected_command_denied");
        }
    }
    for path in ["path", "cwd"]
        .iter()
        .filter_map(|key| args[key].as_str())
        .map(Path::new)
    {
        let target = roots
            .clone()
            .find_map(|root| path.strip_prefix(root).ok())
            .filter(|relative| !relative.components().any(|c| c == Component::ParentDir))
            .unwrap_or(path);
        if protected_runtime_path(target) {
            return Some("protected_tool_target_denied");
        }
        if crate::manifest::contains_high_confidence_secret(&target.to_string_lossy()) {
            return Some("protected_payload_denied");
        }
    }
    payload
        .is_some_and(crate::manifest::contains_high_confidence_secret)
        .then_some("protected_payload_denied")
}

pub(crate) fn target(args: &Value, workspace: &Path) -> String {
    let protected = args["command"].as_str().and_then(|line| {
        line.split_whitespace()
            .map(|part| part.trim_matches(['\'', '"', ';']))
            .find(|part| part.starts_with("~/") && protected_runtime_path(Path::new(part)))
    });
    let Some(raw) = args["path"]
        .as_str()
        .or(protected)
        .or_else(|| args["cwd"].as_str())
    else {
        return if args["command"].is_string() {
            "shell"
        } else {
            "local"
        }
        .into();
    };
    let path = Path::new(raw);
    let relative = path.strip_prefix(workspace).unwrap_or(path);
    let display = if relative.is_absolute() {
        relative
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("external")
    } else {
        relative.to_str().unwrap_or("local")
    };
    if display.contains(['\r', '\n', '\0'])
        || crate::manifest::contains_high_confidence_secret(display)
    {
        return "[REDACTED]".into();
    }
    redact_credential_text(display).chars().take(256).collect()
}

pub(crate) fn diagnose(result: &mut Value, name: &str, args: &Value, workspace: &Path) {
    let target = args["target"]
        .as_str()
        .filter(|_| result["error"]["code"].as_str().is_some_and(hard_denial))
        .map(str::to_owned)
        .unwrap_or_else(|| target(args, workspace));
    for key in ["error", "output"] {
        if let Some(fields) = result[key].as_object_mut() {
            fields.insert("deniedTool".into(), json!(name));
            fields.insert("target".into(), json!(target));
        }
    }
}

pub(crate) fn redact(value: &mut Value) {
    match value {
        Value::String(text) => *text = redact_credential_text(text),
        Value::Array(items) => items.iter_mut().for_each(redact),
        Value::Object(fields) => fields.values_mut().for_each(redact),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_worktree_allows_ordinary_absolute_targets() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp
            .path()
            .join(".peer-agent/goal-plans/worktrees/plan-1/plan-1");
        std::fs::create_dir_all(workspace.join("src")).unwrap();
        let canonical = std::fs::canonicalize(&workspace).unwrap();
        for root in [&workspace, &canonical] {
            let file = root.join("src/main.rs");
            for cap in [
                "local.file.read",
                "local.file.write",
                "local.file.edit",
                "local.file.search",
                "local.file.list",
            ] {
                assert_eq!(
                    denial(cap, &json!({"path":file}), &workspace),
                    None,
                    "{cap}"
                );
            }
            for command in [
                format!("cat {}", file.display()),
                format!("cd '{}' && cat \"{}\"", root.display(), file.display()),
                format!("cd {}", root.display()),
            ] {
                assert_eq!(
                    denial(
                        "local.shell.exec",
                        &json!({"cwd":root, "command":command}),
                        &workspace
                    ),
                    None,
                    "{command}"
                );
            }
        }
    }

    #[test]
    fn managed_worktree_preserves_protected_targets_and_traversal_denials() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp
            .path()
            .join(".peer-agent/goal-plans/worktrees/plan-1/plan-1");
        std::fs::create_dir_all(&workspace).unwrap();
        for path in [
            workspace.join(".env"),
            workspace.join(".git/config"),
            workspace.join("../../../credentials.vault.json"),
            workspace.join("../other/file.txt"),
            workspace.with_file_name("plan-10").join("src/main.rs"),
            temp.path()
                .join(".peer-agent/project-runtime/webhook-sources.json"),
        ] {
            for (cap, args) in [
                ("local.file.read", json!({"path":path})),
                ("local.shell.exec", json!({"cwd":path,"command":"pwd"})),
            ] {
                assert_eq!(
                    denial(cap, &args, &workspace),
                    Some("protected_tool_target_denied"),
                    "{args}"
                );
            }
            let command = format!("cat '{}'", path.display());
            assert_eq!(
                denial("local.shell.exec", &json!({"command":command}), &workspace),
                Some("protected_command_denied"),
                "{command}"
            );
        }
        let root = workspace.display();
        for command in [
            format!("cat {root}/../../../.aws/credentials"),
            format!("cat {root}/src/../../other/file.txt"),
            format!("cat {root}\\..\\other\\file.txt"),
            format!("cat {root}/src/main.rs; cat ~/.ssh/id_rsa"),
            format!("cat {root}/src/main.rs ~/.peer-agent/credentials.vault.json"),
            format!("cat prefix{root}/src/main.rs"),
        ] {
            assert_eq!(
                denial("local.shell.exec", &json!({"command":command}), &workspace),
                Some("protected_command_denied"),
                "{command}"
            );
        }
    }

    #[test]
    fn workspace_mask_cannot_hide_credentials() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = &temp
            .path()
            .join(".peer-agent/goal-plans/worktrees/AKIA0123456789ABCDEF");
        let command = format!("cat {}/file.txt", workspace.display());
        assert_eq!(
            denial("local.shell.exec", &json!({"command":command}), workspace),
            Some("protected_command_denied")
        );
    }

    #[test]
    fn protected_resources_and_new_credentials_only() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path();
        for path in crate::manifest::ORDINARY_PATHS {
            assert_eq!(
                denial("local.file.read", &json!({"path":path}), workspace),
                None,
                "{path}"
            );
        }
        for secret in crate::manifest::CREDENTIAL_VALUES {
            assert!(denial("local.file.read", &json!({"path":secret}), workspace).is_some());
        }
        for path in [
            "~/.aws/credentials",
            "~/.ssh/id_rsa",
            "~/.gnupg/key",
            "~/.netrc",
            "~/.npmrc",
            "~/.pypirc",
            "~/.docker/config.json",
            "~/.kube/config",
            "~/.config/gh/hosts.yml",
            ".git/config",
            ".git/hooks/pre-commit",
            ".git/credentials",
            ".env",
            ".env.production",
            ".ssh/config",
            ".peer-agent/state.json",
            "credentials.json",
            "credentials.vault.json",
            "webhook-sources.json",
        ] {
            for cap in [
                "local.file.read",
                "local.file.write",
                "local.file.edit",
                "local.file.search",
                "local.file.list",
            ] {
                assert!(
                    denial(cap, &json!({"path":path}), workspace).is_some(),
                    "{path}"
                );
            }
            assert!(
                denial(
                    "local.shell.exec",
                    &json!({"command":format!("cat {path}")}),
                    workspace
                )
                .is_some(),
                "{path}"
            );
        }
        for path in [".env.example", ".env.template", ".env.sample", "doc.md"] {
            assert!(
                denial(
                    "local.file.write",
                    &json!({"path":path,"content":"Bearer Scope\ncredentials"}),
                    workspace
                )
                .is_none()
            );
        }
        for command in ["git status", "rg credentials", "grep credentials doc.md"] {
            assert!(denial("local.shell.exec", &json!({"command":command}), workspace).is_none());
        }
        for secret in [
            "aAKIA0123456789ABCDEF",
            "ASIA0123456789ABCDEF",
            "sk-test012345678901234567890123456789",
            "-----BEGIN PRIVATE KEY-----",
            "glpat-01234567890123456789",
        ] {
            assert!(
                denial(
                    "local.file.edit",
                    &json!({"path":"doc.md","new_string":secret}),
                    workspace
                )
                .is_some()
            );
        }
        let mut output = json!({"stdout":"TOKEN=value SECRET=value PASSWORD=value KEY=value","stderr":["aAKIA0123456789ABCDEF","Bearer value"]});
        redact(&mut output);
        assert!(!output.to_string().contains("value"));
        assert!(!output.to_string().contains("AKIA"));
    }
}
