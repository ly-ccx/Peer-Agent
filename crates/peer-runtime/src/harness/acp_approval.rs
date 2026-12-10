//! ACP votes use the same staged provider/Grant/settlement mechanism as Codex.
//! Full local access may allow a legal tool directly. Confirm stages a real
//! approval. Read-only never reaches the host for a write or a command.
use super::{AcpEvent, AcpPermission, GenericAcpClientDriver};
use crate::{
    CancellationToken,
    conversation_host::DirectTurnToolExecutor,
    harness::{
        AcpPermissions, RuntimePermissionDecision, RuntimePermissionTranslator, RuntimeToolAccess,
        codex_approval::{ACP_ACCESS_ALIAS, ACP_FILE_ALIAS, CodexApprovalBridge, command_cwd},
        permissions::protected_runtime_path,
        runtime_file_target,
    },
    model::ModelToolCall,
    providers::{CapabilityProvider, EffectOutcome},
};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};

#[derive(Clone)]
pub struct AcpApprovalBridge(CodexApprovalBridge);

impl Default for AcpApprovalBridge {
    fn default() -> Self {
        Self(CodexApprovalBridge::for_acp())
    }
}

impl AcpApprovalBridge {
    pub(in crate::harness) fn worker() -> Self {
        Self(CodexApprovalBridge::for_acp_worker())
    }

    pub fn capabilities() -> [String; 1] {
        ["local.file.edit".into()]
    }

    pub fn provider(&self) -> Box<dyn CapabilityProvider> {
        Box::new(self.0.clone())
    }

    pub async fn review(
        &self,
        driver: &mut GenericAcpClientDriver,
        host: &mut DirectTurnToolExecutor<'_>,
        request: AcpPermission,
        permissions: AcpPermissions,
        cancel: &CancellationToken,
    ) -> Result<Vec<AcpEvent>, &'static str> {
        let (id, item, alias) = match admit_acp_tool(&driver.cwd, &request, permissions) {
            AcpAdmission::Deny => {
                driver.resolve_permission(false, false).await?;
                return Ok(vec![]);
            }
            AcpAdmission::Allow => {
                driver.resolve_permission(true, false).await?;
                return Ok(vec![]);
            }
            AcpAdmission::Ask { id, item, alias } => (id, item, alias),
        };
        let projection = host.projection_guard().map_err(|err| err.0)?;
        let (mut admission, outcome) = self.0.stage(item.clone())?;
        let effect = host.execute_with_id(
            // ACP tool IDs only have uniqueness within a session.
            format!("acp-{}", uuid::Uuid::new_v4()),
            ModelToolCall {
                name: alias.into(),
                arguments: item,
                native_chat: None,
            },
        );
        tokio::pin!(effect);
        let mut finished = false;
        let mut allowed = false;
        let decision = async {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err("CANCELLED"),
                upstream = driver.waiting_for_permission() => {
                    upstream?;
                    driver.resolve_permission(false, true).await?;
                    return Err("runtime_approval_cancelled");
                }
                result = &mut effect => {
                    finished = true;
                    driver.resolve_permission(false, false).await?;
                    return result.map(|_| vec![]).map_err(|err| err.0);
                }
                admitted = &mut admission => {
                    if admitted.is_err()
                        || cancel.is_cancelled()
                        || projection.check().is_err()
                        || matches!(
                            admit_acp_tool(&driver.cwd, &request, permissions),
                            AcpAdmission::Deny
                        )
                    {
                        driver.resolve_permission(false, false).await?;
                        let _ = outcome.send(EffectOutcome::not_dispatched("runtime_authority_changed"));
                        return Ok(vec![]);
                    }
                }
            }
            allowed = true;
            driver.resolve_permission(true, false).await?;
            let mut intervening = Vec::new();
            loop {
                let event = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err("CANCELLED"),
                    result = &mut effect => {
                        finished = true;
                        result.map_err(|err| err.0)?;
                        return Err("runtime_attempt_effect_unknown");
                    }
                    event = driver.next() => event?,
                };
                match &event {
                    AcpEvent::Tool {
                        id: tool_id,
                        update,
                    } if tool_id == &id
                        && matches!(update["status"].as_str(), Some("completed" | "failed")) =>
                    {
                        let result = if update["status"] == "completed" {
                            EffectOutcome {
                                status: "success",
                                output: json!({"status":"completed"}),
                                error: None,
                                input_diagnostic: None,
                                artifacts: vec![],
                                ended: true,
                                materialization: None,
                                not_dispatched: false,
                            }
                        } else {
                            EffectOutcome::failed("runtime_acp_tool_failed")
                        };
                        let _ = outcome.send(result);
                        intervening.push(event);
                        return Ok(intervening);
                    }
                    AcpEvent::Completed { .. } => return Err("runtime_attempt_effect_unknown"),
                    AcpEvent::Permission(_) => driver.resolve_permission(false, false).await?,
                    _ if intervening.len() >= 32 => return Err("runtime_approval_interleaved"),
                    _ => intervening.push(event),
                }
            }
        };
        let mut result = tokio::time::timeout(Duration::from_secs(300), decision)
            .await
            .unwrap_or(Err("runtime_approval_expired"));
        self.0.clear();
        let stop = result.is_err();
        if stop || !allowed && !finished {
            cancel.cancel();
        }
        let (cleanup, settled) = tokio::join!(
            async { if stop { driver.cancel().await } else { Ok(()) } },
            async {
                if finished {
                    Ok(())
                } else {
                    effect.await.map(|_| ()).map_err(|error| error.0)
                }
            },
        );
        cleanup?;
        if allowed && let Err(error) = settled {
            result = Err(error);
        }
        result
    }
}

enum AcpClass {
    Read,
    Search,
    Think,
    Edit,
    Delete,
    Move,
    Execute,
    Fetch,
    Mcp,
    Other,
}

#[derive(Debug)]
enum AcpAdmission {
    Allow,
    Deny,
    Ask {
        id: String,
        item: Value,
        alias: &'static str,
    },
}

fn admit_acp_tool(
    workspace: &Path,
    request: &AcpPermission,
    permissions: AcpPermissions,
) -> AcpAdmission {
    let tool = &request.tool;
    if scope_blocked(workspace, tool) {
        return AcpAdmission::Deny;
    }
    let (class, mcp_read) = classify(tool);
    let id = super::safe_id(&tool["toolCallId"]).unwrap_or_else(|| "acp-tool".into());
    if class_is_edit(&class)
        && let Some((proposal_id, item)) = proposal(workspace, request, permissions)
    {
        return match vote(permissions.translator(), &class, mcp_read) {
            Vote::Deny => AcpAdmission::Deny,
            Vote::Allow => AcpAdmission::Allow,
            Vote::Ask => AcpAdmission::Ask {
                id: proposal_id,
                item,
                alias: ACP_FILE_ALIAS,
            },
        };
    }
    match vote(permissions.translator(), &class, mcp_read) {
        Vote::Deny => AcpAdmission::Deny,
        Vote::Allow => AcpAdmission::Allow,
        Vote::Ask => AcpAdmission::Ask {
            id: id.clone(),
            item: prompt_item(workspace, &id, tool, &class),
            alias: ACP_ACCESS_ALIAS,
        },
    }
}

fn class_is_edit(class: &AcpClass) -> bool {
    matches!(class, AcpClass::Edit)
}

enum Vote {
    Allow,
    Deny,
    Ask,
}

fn vote(policy: RuntimePermissionTranslator, class: &AcpClass, mcp_read: bool) -> Vote {
    let read = matches!(class, AcpClass::Read | AcpClass::Search | AcpClass::Think)
        || matches!(class, AcpClass::Mcp) && mcp_read;
    match policy {
        RuntimePermissionTranslator::ReadOnly => {
            if read {
                Vote::Allow
            } else {
                Vote::Deny
            }
        }
        RuntimePermissionTranslator::FullAccess => Vote::Allow,
        RuntimePermissionTranslator::Ask | RuntimePermissionTranslator::AutoWorkspace => {
            if read {
                Vote::Allow
            } else {
                Vote::Ask
            }
        }
    }
}

fn classify(tool: &Value) -> (AcpClass, bool) {
    let kind = tool["kind"].as_str().unwrap_or("");
    let title = tool["title"].as_str().unwrap_or("");
    let raw_name = tool["rawInput"]["toolName"].as_str().unwrap_or("");
    let server = tool["rawInput"]["serverName"].as_str().unwrap_or("");
    let mcp = kind == "mcp" || !server.is_empty() || title.contains('/') || raw_name.contains('/');
    if mcp {
        let name = if !raw_name.is_empty() {
            raw_name
        } else {
            title
        };
        return (AcpClass::Mcp, looks_like_read(name));
    }
    let class = match kind {
        "read" => AcpClass::Read,
        "search" => AcpClass::Search,
        "think" => AcpClass::Think,
        "edit" => AcpClass::Edit,
        "delete" => AcpClass::Delete,
        "move" => AcpClass::Move,
        "execute" => AcpClass::Execute,
        "fetch" => AcpClass::Fetch,
        _ => classify_text(&format!("{kind} {title} {raw_name}")),
    };
    (class, false)
}

fn classify_text(text: &str) -> AcpClass {
    let text = text.to_ascii_lowercase();
    if text.contains("run_command") || text.contains("shell") || text.contains("execute") {
        AcpClass::Execute
    } else if text.contains("delete") {
        AcpClass::Delete
    } else if text.contains("move") || text.contains("rename") {
        AcpClass::Move
    } else if text.contains("edit") || text.contains("write") {
        AcpClass::Edit
    } else if text.contains("fetch") || text.contains("http") {
        AcpClass::Fetch
    } else if text.contains("search") {
        AcpClass::Search
    } else if text.contains("think") {
        AcpClass::Think
    } else if text.contains("read") {
        AcpClass::Read
    } else {
        AcpClass::Other
    }
}

fn looks_like_read(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let tool = name.rsplit(['/', ':']).next().unwrap_or(&name);
    ["read", "list", "get", "search", "status", "show"]
        .iter()
        .any(|word| tool.contains(word))
}

fn scope_blocked(workspace: &Path, tool: &Value) -> bool {
    if payload_secret(tool) {
        return true;
    }
    if let Some(command) = tool["rawInput"]["command"]
        .as_str()
        .or(tool["rawInput"]["cmd"].as_str())
        && command_blocked(command)
    {
        return true;
    }
    let Some(locations) = tool["locations"].as_array() else {
        return false;
    };
    locations.iter().any(|location| {
        let Some(path) = location["path"].as_str() else {
            return true;
        };
        let Some(target) = runtime_file_target(workspace, Path::new(path)) else {
            return true;
        };
        if !target.starts_with(workspace) {
            return true;
        }
        let Ok(relative) = target.strip_prefix(workspace) else {
            return true;
        };
        relative.as_os_str().is_empty() || protected_runtime_path(relative)
    })
}

fn payload_secret(tool: &Value) -> bool {
    let mut texts = Vec::new();
    for key in ["command", "cmd", "path", "url"] {
        if let Some(text) = tool["rawInput"][key].as_str() {
            texts.push(text);
        }
    }
    if let Some(blocks) = tool["content"].as_array() {
        for block in blocks {
            for key in ["path", "newText", "oldText"] {
                if let Some(text) = block[key].as_str() {
                    texts.push(text);
                }
            }
        }
    }
    texts
        .iter()
        .any(|text| crate::manifest::contains_secret(text))
}

fn command_blocked(command: &str) -> bool {
    if crate::manifest::contains_secret(command) {
        return true;
    }
    let lower = command.to_ascii_lowercase();
    [
        ".env",
        ".ssh",
        "credentials.json",
        ".aws",
        ".peer-agent",
        ".netrc",
        "id_rsa",
    ]
    .iter()
    .any(|token| lower.contains(token))
}

fn prompt_item(workspace: &Path, id: &str, tool: &Value, class: &AcpClass) -> Value {
    let title = tool["title"].as_str().unwrap_or(id);
    if matches!(class, AcpClass::Execute) {
        let command = tool["rawInput"]["command"]
            .as_str()
            .or(tool["rawInput"]["cmd"].as_str())
            .unwrap_or(title);
        if let Ok(cwd) = workspace.canonicalize()
            && let Some(cwd) = cwd.to_str()
        {
            let item =
                json!({"type":"acpCommand","id":id,"cwd":cwd,"command":command,"title":title});
            if command_cwd(workspace, &item).is_some() {
                return item;
            }
        }
    }
    let permission = match class {
        AcpClass::Read | AcpClass::Search | AcpClass::Think => "read",
        AcpClass::Mcp => "mcp",
        AcpClass::Fetch => "fetch",
        _ => "external",
    };
    json!({"type":"acpAccess","permission":permission,"id":id,"title":title})
}

fn proposal(
    workspace: &Path,
    request: &AcpPermission,
    permissions: AcpPermissions,
) -> Option<(String, Value)> {
    if request.tool["kind"] != "edit" {
        return None;
    }
    let id = super::safe_id(&request.tool["toolCallId"])?;
    let [diff] = request.tool["content"].as_array()?.as_slice() else {
        return None;
    };
    let path = diff["path"].as_str()?;
    let locations = request.tool["locations"].as_array()?;
    let [location] = locations.as_slice() else {
        return None;
    };
    if diff["type"] != "diff" || location["path"] != path || !Path::new(path).is_absolute() {
        return None;
    }
    let new_text = diff["newText"].as_str()?;
    let old_text = diff["oldText"].as_str();
    if [Some(path), Some(new_text), old_text]
        .into_iter()
        .flatten()
        .any(crate::manifest::contains_secret)
        || new_text.len() + old_text.map_or(0, str::len) > 8 * 1024
    {
        return None;
    }
    let target = runtime_file_target(workspace, Path::new(path))?;
    let relative = target.strip_prefix(workspace).ok()?;
    if relative.as_os_str().is_empty()
        || permissions.decide(
            RuntimeToolAccess::Write,
            true,
            protected_runtime_path(relative),
        ) == RuntimePermissionDecision::Deny
    {
        return None;
    }
    match (old_text, target.metadata()) {
        (Some(text), Ok(metadata))
            if metadata.len() as usize == text.len()
                && crate::providers::matches_reviewed_file(&target, text) => {}
        (None, Err(error)) if error.kind() == std::io::ErrorKind::NotFound => {}
        _ => return None,
    }
    let kind = if old_text.is_some() { "update" } else { "add" };
    let path = target.to_str()?;
    let item = json!({"id":id,"type":"fileChange","changes":[{"path":path,"kind":{"type":kind},"oldText":old_text,"newText":new_text}]});
    Some((id, item))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::RuntimePermissionTranslator;

    #[test]
    fn proposals_use_shared_runtime_policy_and_workspace_scope() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().canonicalize().unwrap().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let edit = |path: &Path| AcpPermission {
            rpc_id: json!(1),
            allowed_once: Some("allow".into()),
            allow_always: None,
            denied: Some("deny".into()),
            reject_always: None,
            tool: json!({"toolCallId":"edit-1","kind":"edit","locations":[{"path":path}],
                "content":[{"type":"diff","path":path,"newText":"reviewed"}]}),
        };
        for (policy, allowed) in [
            (RuntimePermissionTranslator::ReadOnly, false),
            (RuntimePermissionTranslator::Ask, true),
            (RuntimePermissionTranslator::AutoWorkspace, true),
            (RuntimePermissionTranslator::FullAccess, true),
        ] {
            let permissions = policy.generic_acp();
            assert_eq!(
                proposal(
                    &workspace,
                    &edit(&workspace.join("review.txt")),
                    permissions
                )
                .is_some(),
                allowed
            );
            assert!(proposal(&workspace, &edit(&workspace.join(".env")), permissions).is_none());
            assert!(
                proposal(
                    &workspace,
                    &edit(&workspace.parent().unwrap().join("outside.txt")),
                    permissions,
                )
                .is_none()
            );
        }
    }

    fn permission(tool: Value, kinds: &[&str]) -> AcpPermission {
        AcpPermission::from_request(&json!({
            "id": 7,
            "params": {
                "toolCall": tool,
                "options": kinds.iter().map(|kind| json!({"optionId": format!("id-{kind}"), "kind": kind})).collect::<Vec<_>>(),
            },
        }))
    }

    fn workspace() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().canonicalize().unwrap().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let workspace = workspace.canonicalize().unwrap();
        (dir, workspace)
    }

    #[test]
    fn full_local_allows_execute_mcp_read_and_edit_without_an_allow_once_option() {
        let (_dir, workspace) = workspace();
        let execute = permission(
            json!({
                "toolCallId": "cmd-1", "kind": "execute", "title": "run_command",
                "rawInput": {"command": "git status --short"},
            }),
            &["allow_always", "reject_once"],
        );
        let mcp = permission(
            json!({
                "toolCallId": "mcp-1", "kind": "other", "title": "peer_control/memory_read",
                "rawInput": {"serverName": "peer_control", "toolName": "memory_read"},
            }),
            &["allow_always"],
        );
        let read = permission(
            json!({
                "toolCallId": "read-1", "kind": "read", "title": "read_file",
                "locations": [{"path": workspace.join("notes.txt")}],
            }),
            &["allow_once"],
        );
        std::fs::write(workspace.join("notes.txt"), "kept").unwrap();
        let edit = permission(
            json!({
                "toolCallId": "edit-1", "kind": "edit", "title": "edit_file",
                "locations": [{"path": workspace.join("notes.txt")}],
                "content": [{"type": "diff", "path": workspace.join("notes.txt"), "oldText": "kept", "newText": "kept"}],
            }),
            &["allow_always"],
        );
        let full = RuntimePermissionTranslator::FullAccess.generic_acp();
        for request in [&execute, &mcp, &read, &edit] {
            assert!(
                matches!(
                    admit_acp_tool(&workspace, request, full),
                    AcpAdmission::Allow
                ),
                "{request:?}"
            );
        }
        assert_eq!(
            execute.outcome_body(true, false, false)["optionId"],
            "id-allow_always"
        );
        assert_eq!(
            execute.outcome_body(true, false, true)["optionId"],
            "id-allow_always"
        );
        assert_eq!(mcp.outcome_body(true, false, false)["outcome"], "selected");
        assert_eq!(
            execute.outcome_body(false, false, false)["optionId"],
            "id-reject_once"
        );
    }

    #[test]
    fn read_only_denies_execute_and_edit_and_missing_reject_cancels() {
        let (_dir, workspace) = workspace();
        let readonly = RuntimePermissionTranslator::ReadOnly.generic_acp();
        let execute = permission(
            json!({
                "toolCallId": "cmd-1", "kind": "execute", "title": "run_command",
                "rawInput": {"command": "git status --short"},
            }),
            &["allow_once"],
        );
        let edit = permission(
            json!({
                "toolCallId": "edit-1", "kind": "edit", "title": "edit_file",
                "locations": [{"path": workspace.join("notes.txt")}],
                "content": [{"type": "diff", "path": workspace.join("notes.txt"), "newText": "x"}],
            }),
            &["allow_always"],
        );
        assert!(matches!(
            admit_acp_tool(&workspace, &execute, readonly),
            AcpAdmission::Deny
        ));
        assert!(matches!(
            admit_acp_tool(&workspace, &edit, readonly),
            AcpAdmission::Deny
        ));
        assert_eq!(
            execute.outcome_body(false, false, false)["outcome"],
            "cancelled"
        );
        let read = permission(
            json!({
                "toolCallId": "read-1", "kind": "read", "title": "read_file",
                "locations": [{"path": workspace.join("notes.txt")}],
            }),
            &["allow_once", "reject_once"],
        );
        assert!(matches!(
            admit_acp_tool(&workspace, &read, readonly),
            AcpAdmission::Allow
        ));
    }

    #[test]
    fn confirm_prompts_for_execute_and_edit_without_allowing_or_denying() {
        let (_dir, workspace) = workspace();
        let confirm = RuntimePermissionTranslator::Ask.generic_acp();
        let execute = permission(
            json!({
                "toolCallId": "cmd-1", "kind": "execute", "title": "run_command",
                "rawInput": {"command": "git status --short"},
            }),
            &["allow_once", "reject_once"],
        );
        match admit_acp_tool(&workspace, &execute, confirm) {
            AcpAdmission::Ask { alias, item, .. } => {
                assert_eq!(alias, ACP_ACCESS_ALIAS);
                assert!(item["type"] == "acpCommand" || item["type"] == "acpAccess");
                assert_ne!(item["type"], "cancelled");
            }
            other => panic!("confirm execute must wait for approval, got {other:?}"),
        }
        std::fs::write(workspace.join("notes.txt"), "kept").unwrap();
        let edit = permission(
            json!({
                "toolCallId": "edit-2", "kind": "edit", "title": "edit_file",
                "locations": [{"path": workspace.join("notes.txt")}],
                "content": [{"type": "diff", "path": workspace.join("notes.txt"), "oldText": "kept", "newText": "kept"}],
            }),
            &["allow_once", "reject_once"],
        );
        match admit_acp_tool(&workspace, &edit, confirm) {
            AcpAdmission::Ask { alias, item, .. } => {
                assert_eq!(alias, ACP_FILE_ALIAS);
                assert_eq!(item["type"], "fileChange");
            }
            other => panic!("confirm edit must wait for approval, got {other:?}"),
        }
        let secret = permission(
            json!({
                "toolCallId": "cmd-2", "kind": "execute", "title": "run_command",
                "rawInput": {"command": "cat .env"},
            }),
            &["allow_once"],
        );
        assert!(matches!(
            admit_acp_tool(
                &workspace,
                &secret,
                RuntimePermissionTranslator::FullAccess.generic_acp()
            ),
            AcpAdmission::Deny
        ));
    }

    #[test]
    fn durable_approval_prefers_allow_always_and_falls_back_to_allow_once() {
        let always = permission(
            json!({"toolCallId":"t","kind":"read","title":"read_file"}),
            &["allow_once", "allow_always", "reject_always"],
        );
        assert_eq!(
            always.outcome_body(true, false, true)["optionId"],
            "id-allow_always"
        );
        assert_eq!(
            always.outcome_body(true, false, false)["optionId"],
            "id-allow_once"
        );
        assert_eq!(
            always.outcome_body(false, false, false)["optionId"],
            "id-reject_always"
        );
        let once = permission(
            json!({"toolCallId":"t","kind":"read","title":"read_file"}),
            &["allow_once"],
        );
        assert_eq!(
            once.outcome_body(true, false, true)["optionId"],
            "id-allow_once"
        );
    }
}
