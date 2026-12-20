use peer_runtime::{CancellationToken, git_probe::GitStatusProbe};
use peer_store::delegation_handoff::{DelegationHandoff, split_legacy_handoff};
use serde_json::{Value, json};
use std::path::Path;

pub(crate) async fn prepare(
    workspace: &Path,
    settled: &[Value],
    tool: &str,
    args: &Value,
    cancel: &CancellationToken,
) -> Result<(DelegationHandoff, Value), &'static str> {
    let (instruction, max) = match tool {
        "message_session" => (&args["text"], 8_000),
        "dispatch_matter_run" => (&args["run"]["instruction"], 4_000),
        _ => (&args["brief"], 4_000),
    };
    let remaining = instruction
        .as_str()
        .filter(|text| !text.trim().is_empty())
        .ok_or("project_handoff_remaining_work_required")?;
    let git = match GitStatusProbe::default().observe(workspace, cancel).await {
        Ok(status) if status["consistent"] == true => status,
        Ok(_) => return Err("project_handoff_checkout_changed"),
        Err(error) if error.0 == "git_not_repository" => json!({"repository":false}),
        Err(error) => return Err(error.0),
    };
    let facts = DelegationHandoff {
        git,
        settled: settled.to_vec(),
    };
    // Bound the whole handoff as in the text-based writer. An incomplete
    // settled-effects envelope is insufficient for resuming safely.
    let over_limit = if tool == "dispatch_matter_run" {
        remaining.len() > peer_store::MAX_MATTER_ARTIFACT_BYTES as usize
    } else {
        remaining.chars().count() + json!(facts).to_string().chars().count() > max
    };
    if over_limit {
        return Err("project_handoff_brief_limit");
    }
    let receipt = json!({
        "remaining":remaining,
        "verification":args["successCriteria"],
        "directCheckout":workspace,
        "git":facts.git,
        "settled":facts.settled,
    });
    Ok((facts, receipt))
}

pub(crate) fn task_text(text: &str) -> &str {
    split_legacy_handoff(text).map_or(text, |(task, _)| task)
}

pub(crate) fn reissued_text<'a>(text: &'a str, handoff: Option<&DelegationHandoff>) -> &'a str {
    if let Some(handoff) = handoff
        && let Some((brief, legacy)) = split_legacy_handoff(text)
        && *handoff == legacy
    {
        return brief;
    }
    text
}

pub(crate) fn task_handoff(plan: &Value) -> Option<DelegationHandoff> {
    serde_json::from_value(plan["delegationOrigin"]["directHandoff"].clone())
        .ok()
        .or_else(|| split_legacy_handoff(plan["goal"].as_str()?).map(|(_, facts)| facts))
}

pub(crate) fn model_context(id: &str, facts: DelegationHandoff, binding: &Value) -> Value {
    let direct_git = facts.git["repository"] != false;
    let worktree = binding["effectiveIsolation"] == "worktree"
        || (binding["effectiveIsolation"].is_null() && binding["executionIsolation"] == "worktree");
    let environment = match (worktree, direct_git) {
        (true, true) => {
            "The Worker uses an isolated Git worktree. Uncommitted changes in the direct checkout were not transferred."
        }
        (true, false) => {
            "The Worker uses a bound Git worktree. The direct workspace root was not a Git checkout."
        }
        (false, true) => "The Worker runs without a separate Git worktree.",
        (false, false) => {
            "The Worker runs without a separate Git worktree. The direct workspace root was not a Git checkout."
        }
    };
    json!({
        "id":id,
        "title":"Settled effects from the parent direct turn",
        "sourceKind":"runtime",
        "trust":"runtime",
        "layer":"L5_TOOL_RULES",
        "content":format!("{environment} Paths in the settled effects refer to the direct workspace. Reference these settled effects and execute only the remaining work. {}", json!(facts)),
    })
}

pub(crate) fn steer_context(message: &mut Value, binding: &Value) -> Option<Value> {
    if message["kind"] != "user_correction" {
        return None;
    }
    let seq = message["steerSeq"].as_u64()?;
    let facts = match message.as_object_mut()?.remove("directHandoff") {
        Some(stored) => serde_json::from_value(stored).ok()?,
        None => {
            let (text, facts) = split_legacy_handoff(message["content"].as_str()?)?;
            message["content"] = json!(text);
            facts
        }
    };
    Some(model_context(
        &format!("delegation-steer-{seq}"),
        facts,
        binding,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn non_git_parent_never_claims_a_checkout_was_left_behind() {
        let root = tempfile::tempdir().unwrap();
        let settled = [json!({"tool":"list_files","status":"success","path":".",
            "evidenceRef":"tool-result://tc-fixture"})];
        let args = json!({"brief":"Check the source"});
        let (facts, _) = prepare(
            root.path(),
            &settled,
            "spawn_session",
            &args,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(args["brief"], "Check the source");
        assert_eq!(facts.git, json!({"repository": false}));
        for (mode, expected) in [
            ("none", "without a separate Git worktree"),
            ("worktree", "uses a bound Git worktree"),
        ] {
            let context = model_context(
                "handoff",
                facts.clone(),
                &json!({"effectiveIsolation":mode}),
            );
            let content = context["content"].as_str().unwrap();
            assert!(content.contains(expected), "{content}");
            assert!(
                content.contains("direct workspace root was not a Git checkout"),
                "{content}"
            );
            assert!(!content.contains("Uncommitted changes"), "{content}");
            assert!(
                content
                    .ends_with(&json!({"git":{"repository":false},"settled":settled}).to_string())
            );
        }
    }
}
