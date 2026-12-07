//! ACP votes use the same staged provider/Grant/settlement mechanism as Codex.
//! Only a complete file proposal enters the host approval surface.
use super::{AcpEvent, AcpPermission, GenericAcpClientDriver};
use crate::{
    CancellationToken,
    conversation_host::DirectTurnToolExecutor,
    harness::{
        AcpPermissions, RuntimePermissionDecision, RuntimeToolAccess,
        codex_approval::{ACP_FILE_ALIAS, CodexApprovalBridge},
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
        let Some((id, item)) = proposal(&driver.cwd, &request, permissions) else {
            driver.resolve_permission(false, false).await?;
            return Ok(vec![]);
        };
        let projection = host.projection_guard().map_err(|err| err.0)?;
        let (mut admission, outcome) = self.0.stage(item.clone())?;
        let effect = host.execute_with_id(
            // ACP tool IDs only have uniqueness within a session.
            format!("acp-{}", uuid::Uuid::new_v4()),
            ModelToolCall {
                name: ACP_FILE_ALIAS.into(),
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
                    if admitted.is_err() || cancel.is_cancelled() || projection.check().is_err()
                        || proposal(&driver.cwd, &request, permissions).is_none()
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

fn proposal(
    workspace: &Path,
    request: &AcpPermission,
    permissions: AcpPermissions,
) -> Option<(String, Value)> {
    if request.allowed_once.is_none() || request.tool["kind"] != "edit" {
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
            denied: Some("deny".into()),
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
}
