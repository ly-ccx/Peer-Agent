use super::{DecisionContext, PermissionCall};
use crate::git_read::text::redact_approval;
use serde_json::{Value, json};

fn redact_arguments(value: &mut Value) {
    match value {
        Value::String(text) => *text = redact_approval(text),
        Value::Array(items) => items.iter_mut().for_each(redact_arguments),
        Value::Object(fields) => {
            for (key, value) in fields.iter_mut() {
                let canonical = key.to_ascii_lowercase().replace(['-', '_'], "");
                if ["secret", "password", "token", "apikey", "authorization"]
                    .iter()
                    .any(|suffix| canonical.ends_with(suffix))
                {
                    *value = json!("[REDACTED]");
                } else {
                    redact_arguments(value);
                }
            }
        }
        _ => {}
    }
}

/// Use the prepared request and the Provider's resolved directory. A partial
/// argument preview cannot authorize an operation.
pub(super) fn build(
    call: PermissionCall<'_>,
    scope: &Value,
    ctx: &DecisionContext<'_>,
) -> Option<String> {
    let arguments = crate::providers::browser::argument_record(call.capability, call.args);
    let source = arguments.as_ref().unwrap_or(call.args);
    if !source.is_object()
        || serde_json::to_vec(source).ok()?.len() > peer_store::APPROVAL_REVIEW_MAX_BYTES
    {
        return None;
    }
    let mut arguments = source.clone();
    if let (Some(args), Some(cwd)) = (arguments.as_object_mut(), call.cwd) {
        args.insert("cwd".into(), json!(cwd.to_string_lossy()));
    }
    redact_arguments(&mut arguments);
    let mut review = json!({
        "tool": call.tool,
        "arguments": arguments,
        "riskLevel": ctx.risk_level,
        "reason": ctx.reason,
        "reasonCode": ctx.reason_code,
    });
    if let Some(plan) = scope.get("groupReview") {
        review["groupReview"] = plan.clone();
    }
    if let Some(plan) = scope.get("fileReview") {
        review["fileReview"] = plan.clone();
    }
    if let Some(path) = scope["path"].as_str() {
        review["targetPath"] = json!(redact_approval(path));
    }
    let review = serde_json::to_string_pretty(&review).ok()?;
    (review.len() <= peer_store::APPROVAL_REVIEW_MAX_BYTES).then_some(review)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_uses_resolved_directory_and_removes_credentials() {
        let args =
            json!({"command": "tool --api-key 'private value'\nprintenv TMPDIR", "cwd": "."});
        let call = PermissionCall {
            call: "call",
            capability: "local.shell.exec",
            tool: "bash",
            args: &args,
            cwd: Some(std::path::Path::new("/task/worktree")),
            write_scope: None,
            resource_scopes: &[],
            requires_process_approval: true,
            requires_once_approval: false,
            requires_scoped_approval: false,
            destructive_review: None,
        };
        let ctx = DecisionContext {
            risk_level: "L1_local_read",
            reason: "Test review",
            reason_code: "approval_required_no_os_sandbox",
            session_key: None,
            suggested_rule_scope: None,
        };
        let review = build(call, &Value::Null, &ctx).unwrap();
        assert!(!review.contains("private"));
        let parsed: Value = serde_json::from_str(&review).unwrap();
        assert_eq!(
            parsed["arguments"]["command"],
            "tool --api-key [REDACTED]\nprintenv TMPDIR"
        );
        assert_eq!(parsed["arguments"]["cwd"], "/task/worktree");
    }
}
