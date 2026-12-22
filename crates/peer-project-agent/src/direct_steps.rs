//! Project only bounded, settled workspace tool facts from canonical Bot turn traces.
use crate::runner::{activity_tool_summary, redact_continuity_text, tool_continuity_summary};
use peer_protocol::{BotDirectAction as Action, BotDirectStatus as Status, BotDirectStep};
use serde_json::Value;
use std::collections::HashSet;

fn action(capability: Option<&str>, name: &str) -> Option<Action> {
    // Older turns recorded the provider alias and call identity, without the capability ID.
    Some(match capability {
        Some(id) => match id {
            "local.file.read" => Action::ReadFile,
            "local.file.write" => Action::WriteFile,
            "local.file.edit" => Action::EditFile,
            "local.file.list" => Action::ListFiles,
            "local.file.search" | "local.search.aggregate" => Action::SearchFiles,
            "local.tool-result.read" => Action::ReadResult,
            "local.git.query" => Action::QueryGit,
            "local.shell.exec" => Action::RunCommand,
            "local.shell.stop" => Action::StopCommand,
            "local.web.fetch" => Action::WebFetch,
            "local.web.search" => Action::WebSearch,
            id if id.starts_with("local.skill.") => Action::ReadSkill,
            id if id.starts_with("local.mcp.") => Action::RunTool,
            _ => return None,
        },
        None => match name {
            "read_file" | "read_files" => Action::ReadFile,
            "write_file" => Action::WriteFile,
            "edit_file" => Action::EditFile,
            "list_files" => Action::ListFiles,
            "search_files" | "batch_search" => Action::SearchFiles,
            "read_tool_result" => Action::ReadResult,
            "git_query" => Action::QueryGit,
            "bash" | "codex.commandExecution" => Action::RunCommand,
            "codex.fileChange" => Action::EditFile,
            "codex.webSearch" => Action::WebSearch,
            name if name.starts_with("codex.mcp.") => Action::RunTool,
            "shell_stop" => Action::StopCommand,
            "web_fetch" => Action::WebFetch,
            "web_search" => Action::WebSearch,
            name if name.starts_with("skill__") => Action::ReadSkill,
            name if name.starts_with("mcp__") => Action::RunTool,
            _ => return None,
        },
    })
}

fn target(action: Action, tool: &str, input: &Value) -> Option<String> {
    let raw = match action {
        Action::RunCommand => input["command"].as_str(),
        Action::StopCommand => input["taskId"].as_str(),
        Action::WebFetch => input["url"].as_str(),
        Action::SearchFiles => input["query"].as_str(),
        Action::ReadSkill | Action::RunTool => Some(tool),
        _ => None,
    };
    raw.map(|text| redact_continuity_text(text.lines().next().unwrap_or_default(), 120))
        .or_else(|| activity_tool_summary(tool, input))
        .filter(|text| !text.is_empty())
}

pub(crate) fn project(rounds: &[Value]) -> Vec<BotDirectStep> {
    let mut seen = HashSet::new();
    rounds
        .iter()
        .flat_map(|round| round["toolCalls"].as_array().into_iter().flatten())
        .filter_map(|call| {
            let id = call["toolCallId"].as_str().filter(|id| !id.is_empty())?;
            let tool = call["name"].as_str()?;
            let action = action(call["capabilityId"].as_str(), tool)?;
            let result = call.get("result").filter(|result| !result.is_null())?;
            if !seen.insert(id) {
                return None;
            }
            let status = match call["effectStatus"].as_str() {
                Some("success") => Status::Succeeded,
                Some("denied" | "cancelled") => Status::Skipped,
                Some(_) => Status::Failed,
                None if result["dispatchOutcome"] == "not_dispatched"
                    && matches!(
                        result["error"].as_str(),
                        Some("permission_denied" | "permission_cancelled" | "CANCELLED")
                    ) =>
                {
                    Status::Skipped
                }
                None if result["ok"] == false
                    || result.get("error").is_some_and(|error| !error.is_null())
                    || result["dispatchOutcome"] == "not_dispatched" =>
                {
                    Status::Failed
                }
                None => Status::Succeeded,
            };
            let duration_ms = call["endedAtMs"]
                .as_u64()
                .zip(call["startedAtMs"].as_u64())
                .and_then(|(end, start)| end.checked_sub(start));
            let summary = tool_continuity_summary(result, status == Status::Succeeded);
            let conflict = &result["resourceConflict"];
            let blocked_by_legacy_claim = (result["dispatchOutcome"] == "not_dispatched"
                && result["error"] == "execution_resource_conflict"
                && conflict["kind"] == "protection"
                && conflict["code"] == "execution_stop_unconfirmed"
                && conflict["ownerKind"] == "legacy_plan")
                .then(|| conflict["claimId"].as_str())
                .flatten()
                .filter(|id| {
                    id.strip_prefix("claim-").is_some_and(|hash| {
                        hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
                    })
                })
                .map(str::to_owned);
            Some(BotDirectStep {
                tool_call_id: id.to_owned(),
                tool: redact_continuity_text(tool, 120),
                action,
                status,
                target: target(action, tool, &call["input"]),
                duration_ms,
                result_summary: (!matches!(summary.as_str(), "" | "ok" | "failed" | "success"))
                    .then_some(summary),
                blocked_by_legacy_claim,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn compact_direct_steps_keep_identity_outcome_and_target_without_tool_payloads() {
        let steps = project(&[json!({"toolCalls":[
            {"toolCallId":"read","name":"read_file","input":{"path":"notes.md"},
             "result":{"content":"PRIVATE_READ_BODY"},"startedAtMs":20,"endedAtMs":45},
            {"toolCallId":"write","name":"write_file","capabilityId":"local.file.write",
             "input":{"path":"result.md","content":"PRIVATE_WRITE_BODY"},"effectStatus":"denied",
             "result":{"ok":false,"error":"permission_denied","dispatchOutcome":"not_dispatched"}},
            {"toolCallId":"run","name":"bash","capabilityId":"local.shell.exec","effectStatus":"failed",
             "input":{"command":"echo first\necho second"},"result":{"ok":false,"error":"tool_failed"}},
            {"toolCallId":"read","name":"read_file","result":{"content":"duplicate"}},
            {"toolCallId":"delegate","name":"spawn_session","result":{"ok":true}},
            {"toolCallId":"natural","name":"post_reply","result":{"ok":true}},
            {"toolCallId":"pending","name":"write_file","input":{"path":"pending.txt"}},
            {"name":"read_file","result":{"content":"no identity"}}
        ]})]);
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[0].status, Status::Succeeded);
        assert_eq!(steps[0].target.as_deref(), Some("notes.md"));
        assert_eq!(steps[0].duration_ms, Some(25));
        assert_eq!(steps[1].status, Status::Skipped);
        assert_eq!(
            steps[1].result_summary.as_deref(),
            Some("permission_denied")
        );
        assert_eq!(steps[2].status, Status::Failed);
        assert_eq!(steps[2].target.as_deref(), Some("echo first"));
        assert!(!json!(steps).to_string().contains("PRIVATE_"));
    }

    #[test]
    fn only_not_dispatched_legacy_stop_conflicts_offer_review() {
        let claim = format!("claim-{}", "a".repeat(64));
        let call = |id, dispatch| {
            json!({
                "toolCallId": id, "name": "write_file", "effectStatus": "failed",
                "result": {
                    "error": "execution_resource_conflict", "dispatchOutcome": dispatch,
                    "resourceConflict": {
                        "kind": "protection", "ownerKind": "legacy_plan",
                        "code": "execution_stop_unconfirmed", "claimId": claim,
                    },
                },
            })
        };
        let steps = project(&[json!({"toolCalls": [
            call("blocked", "not_dispatched"), call("unknown", "unknown"),
        ]})]);
        assert_eq!(
            steps[0].blocked_by_legacy_claim.as_deref(),
            Some(claim.as_str())
        );
        assert_eq!(steps[1].blocked_by_legacy_claim, None);
    }
}
