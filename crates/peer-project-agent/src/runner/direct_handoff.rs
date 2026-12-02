use peer_runtime::{CancellationToken, git_probe::GitStatusProbe};
use serde_json::{Value, json};
use std::path::Path;

pub(super) async fn prepare(
    workspace: &Path,
    settled: &[Value],
    tool: &str,
    args: &mut Value,
    cancel: &CancellationToken,
) -> Result<Value, &'static str> {
    let (field, max) = if tool == "message_session" {
        ("text", 8_000)
    } else {
        ("brief", 4_000)
    };
    let remaining = args[field]
        .as_str()
        .filter(|text| !text.trim().is_empty())
        .ok_or("project_handoff_remaining_work_required")?;
    let git = match GitStatusProbe::default().observe(workspace, cancel).await {
        Ok(status) if status["consistent"] == true => status,
        Ok(_) => return Err("project_handoff_checkout_changed"),
        Err(error) if error.0 == "git_not_repository" => json!({"repository":false}),
        Err(error) => return Err(error.0),
    };
    let isolated = args["isolation"] != "none";
    let receipt = json!({
        "remaining":remaining,
        "verification":args["successCriteria"],
        "directCheckout":workspace,
        "git":git,
        "settled":settled,
        "uncommittedChangesTransferred":if isolated { Some(false) } else { None },
    });
    let isolation_notice = if isolated {
        "Uncommitted changes in the direct checkout are absent from an isolated checkout. "
    } else {
        ""
    };
    let facts = json!({"git":git,"settled":settled});
    let brief = format!(
        "{remaining}

Host handoff facts from the direct turn. {isolation_notice}Reference these settled effects and execute only the remaining work. {facts}"
    );
    if brief.chars().count() > max {
        return Err("project_handoff_brief_limit");
    }
    args[field] = json!(brief);
    Ok(receipt)
}
