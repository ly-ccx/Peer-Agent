//! Validation at the native coordination trust boundary.
use crate::{capability::CapabilityError, read_scope::ResolvedReadScope};
use peer_protocol::{
    CoordinationArtifactRef, CoordinationOption, ParentNoticePayload, ParentQuestionPayload,
};
use peer_store::{EvidenceIndexStore, memory_markdown::legacy_memory_secret_reason};
use serde_json::Value;
use std::{collections::HashSet, path::Path};

pub mod journal;

pub const SENSITIVE: &str = "coordination_sensitive_payload";
const INVALID: &str = "tool_arguments_invalid";
const ARTIFACT: &str = "coordination_artifact_out_of_scope";

pub fn coordination_payload_sensitive(value: &Value) -> bool {
    let secret = |s: &str| legacy_memory_secret_reason(s).is_some();
    match value {
        Value::String(value) => secret(value),
        Value::Array(values) => values.iter().any(coordination_payload_sensitive),
        Value::Object(values) => values
            .iter()
            .any(|(key, value)| secret(key) || coordination_payload_sensitive(value)),
        _ => false,
    }
}

pub fn coordination_text(
    text: &str,
    max: usize,
    single_line: bool,
) -> Result<String, &'static str> {
    if legacy_memory_secret_reason(text).is_some() {
        return Err(SENSITIVE);
    }
    let allowed = |c: char| {
        if single_line {
            !c.is_control() && !matches!(c, '\u{2028}' | '\u{2029}')
        } else {
            !c.is_control() || matches!(c, '\n' | '\r' | '\t')
        }
    };
    let trimmed = text.trim();
    if !text.chars().all(allowed) || trimmed.is_empty() || trimmed.chars().count() > max {
        return Err(INVALID);
    }
    Ok(trimmed.to_owned())
}

fn optional_text(text: Option<String>, max: usize) -> Result<Option<String>, &'static str> {
    text.filter(|s| !s.trim().is_empty())
        .map(|s| coordination_text(&s, max, false))
        .transpose()
}

pub fn validate_coordination_options(
    options: &mut [CoordinationOption],
) -> Result<(), &'static str> {
    if options.len() > 5
        || options
            .iter()
            .filter(|o| o.recommended == Some(true))
            .count()
            > 1
    {
        return Err(INVALID);
    }
    let mut seen = HashSet::new();
    for option in options {
        if option.id.is_empty()
            || option.id.len() > 64
            || !option
                .id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            || !seen.insert(&option.id)
        {
            return Err(INVALID);
        }
        option.label = coordination_text(&option.label, 80, true)?;
        option.summary = coordination_text(&option.summary, 300, false)?;
    }
    Ok(())
}

fn normalize_refs(refs: &mut [CoordinationArtifactRef]) -> Result<(), &'static str> {
    if refs.len() > 8 {
        return Err(INVALID);
    }
    for reference in refs {
        let value = match reference {
            CoordinationArtifactRef::WorkspacePath { path } => path,
            CoordinationArtifactRef::Evidence { r#ref } => r#ref,
        };
        *value = coordination_text(value, 1024, true)?;
    }
    Ok(())
}

pub fn validate_coordination_artifact(
    reference: &CoordinationArtifactRef,
    workspace: &Path,
    home: &Path,
    worker_conversation: &str,
    capability: &str,
) -> Result<(), CapabilityError> {
    let invalid = || CapabilityError(ARTIFACT);
    match reference {
        CoordinationArtifactRef::WorkspacePath { path } => {
            // Treat both separators as separators on every host.
            if path.contains(['\\', ':'])
                || path.split('/').any(|part| matches!(part, "" | "." | ".."))
            {
                return Err(invalid());
            }
            let scope = ResolvedReadScope::observe_sync(
                workspace.join(path),
                capability.to_owned(),
                workspace.to_owned(),
            )
            .map_err(|_| invalid())?;
            let root = ResolvedReadScope::observe_sync(
                workspace.to_owned(),
                capability.to_owned(),
                workspace.to_owned(),
            )
            .map_err(|_| invalid())?;
            let path = Path::new(&scope.facts.path);
            if !root.covers(path) {
                return Err(invalid());
            }
            if path.is_dir() {
                std::fs::read_dir(path).map_err(|_| invalid())?;
            } else {
                std::fs::File::open(path).map_err(|_| invalid())?;
            }
        }
        CoordinationArtifactRef::Evidence { r#ref } => {
            let rows = EvidenceIndexStore::new(home)
                .find(std::slice::from_ref(r#ref), None)
                .map_err(|_| invalid())?;
            if !rows
                .iter()
                .any(|row| row["conversationId"] == worker_conversation)
            {
                return Err(invalid());
            }
        }
    }
    Ok(())
}

fn rejected(value: &Value) -> Result<(), &'static str> {
    if coordination_payload_sensitive(value) {
        return Err(SENSITIVE);
    }
    fn has_null(value: &Value) -> bool {
        match value {
            Value::Null => true,
            Value::Array(values) => values.iter().any(has_null),
            Value::Object(values) => values.values().any(has_null),
            _ => false,
        }
    }
    if has_null(value) {
        return Err(INVALID);
    }
    Ok(())
}

pub fn validate_parent_question(value: Value) -> Result<ParentQuestionPayload, &'static str> {
    rejected(&value)?;
    let mut input: ParentQuestionPayload = serde_json::from_value(value).map_err(|_| INVALID)?;
    input.question = coordination_text(&input.question, 1000, false)?;
    input.context = optional_text(input.context, 2000)?;
    input.blocking_impact = optional_text(input.blocking_impact, 300)?;
    validate_coordination_options(&mut input.options)?;
    normalize_refs(&mut input.artifact_refs)?;
    Ok(input)
}

pub fn validate_parent_notice(value: Value) -> Result<ParentNoticePayload, &'static str> {
    rejected(&value)?;
    let mut input: ParentNoticePayload = serde_json::from_value(value).map_err(|_| INVALID)?;
    input.summary = coordination_text(&input.summary, 300, true)?;
    input.detail = optional_text(input.detail, 2000)?;
    validate_coordination_options(&mut input.options)?;
    normalize_refs(&mut input.artifact_refs)?;
    Ok(input)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn legacy_multiline_question_and_scalar_limits() {
        let q = validate_parent_question(json!({"question": "  first\nsecond \r\n "})).unwrap();
        assert_eq!(q.question, "first\nsecond");
        assert_eq!(q.kind, peer_protocol::ParentQuestionKind::Clarification);
        assert!(
            validate_parent_notice(json!({"kind": "progress", "summary": "文".repeat(300)}))
                .is_ok()
        );
        for summary in ["a\nb", "a\t", "a\u{2028}b"] {
            assert_eq!(
                validate_parent_notice(json!({"kind": "progress", "summary": summary})),
                Err(INVALID)
            );
        }
    }

    #[test]
    fn rejects_addressing_fields_and_sensitive_nested_values() {
        assert_eq!(
            validate_parent_question(json!({"question": "status", "sessionId": "spoof"})),
            Err(INVALID)
        );
        assert_eq!(
            validate_parent_notice(json!({
                "kind":"progress", "summary":"safe",
                "artifactRefs":[{"kind":"workspace_path","path":"api_key=sk-proj-abcdefghijklmnopqrstuvwxyz0123456789"}]
            })),
            Err(SENSITIVE)
        );
    }
}

#[cfg(test)]
mod journal_tests;
