//! Non-overridable restrictions apply before preparation (which can inspect
//! the target), and before any approval or session grant can take effect.
use crate::harness::permissions::{command_accesses_protected_resource, protected_runtime_path};
use peer_store::memory_markdown::redact_credential_text;
use serde_json::{Value, json};
use std::path::Path;

pub(super) fn denial(capability: &str, args: &Value) -> Option<&'static str> {
    let payload = match capability {
        "local.shell.exec" => {
            if args["command"]
                .as_str()
                .is_some_and(command_accesses_protected_resource)
            {
                return Some("protected_command_denied");
            }
            None
        }
        "local.file.write" => args["content"].as_str(),
        "local.file.edit" => args["new_string"].as_str(),
        "local.file.read" | "local.file.search" | "local.file.list" => None,
        _ => return None,
    };
    if ["path", "cwd"].iter().any(|key| {
        args[key]
            .as_str()
            .is_some_and(|s| protected_runtime_path(Path::new(s)))
    }) {
        return Some("protected_tool_target_denied");
    }
    payload
        .is_some_and(crate::manifest::contains_high_confidence_secret)
        .then_some("protected_payload_denied")
}

pub(super) fn target(args: &Value, workspace: &Path) -> String {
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

pub(super) fn diagnose(result: &mut Value, name: &str, args: &Value, workspace: &Path) {
    let target = args["target"]
        .as_str()
        .filter(|_| {
            matches!(
                result["error"]["code"].as_str(),
                Some(
                    "protected_command_denied"
                        | "protected_tool_target_denied"
                        | "protected_payload_denied"
                )
            )
        })
        .map(str::to_owned)
        .unwrap_or_else(|| target(args, workspace));
    for key in ["error", "output"] {
        if let Some(fields) = result[key].as_object_mut() {
            fields.insert("deniedTool".into(), json!(name));
            fields.insert("target".into(), json!(target));
        }
    }
}

pub(super) fn redact(value: &mut Value) {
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
    fn protected_resources_and_new_credentials_only() {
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
            ".env.production",
            "webhook-sources.json",
        ] {
            for cap in [
                "local.file.read",
                "local.file.write",
                "local.file.edit",
                "local.file.search",
                "local.file.list",
            ] {
                assert!(denial(cap, &json!({"path":path})).is_some(), "{path}");
            }
            assert!(
                denial(
                    "local.shell.exec",
                    &json!({"command":format!("cat {path}")})
                )
                .is_some(),
                "{path}"
            );
        }
        for path in [".env.example", ".env.template", ".env.sample", "doc.md"] {
            assert!(
                denial(
                    "local.file.write",
                    &json!({"path":path,"content":"Bearer Scope\ncredentials"})
                )
                .is_none()
            );
        }
        for command in ["git status", "rg credentials", "grep credentials doc.md"] {
            assert!(denial("local.shell.exec", &json!({"command":command})).is_none());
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
                    &json!({"path":"doc.md","new_string":secret})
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
