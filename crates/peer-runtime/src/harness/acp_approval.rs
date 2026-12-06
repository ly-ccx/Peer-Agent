//! ACP votes use the same staged provider/Grant/settlement mechanism as Codex.
//! Only a complete file proposal enters the host approval surface.
use super::{
    AcpEvent, AcpPermission, AcpPermissions, GenericAcpClientDriver, RuntimePermissionDecision,
    RuntimeToolAccess, permissions::protected_runtime_path, runtime_file_target,
};
use crate::{
    CancellationToken,
    conversation_host::DirectTurnToolExecutor,
    harness::codex_approval::{ACP_FILE_ALIAS, CodexApprovalBridge},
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
        if result.is_err() || !allowed && !finished {
            // Cancels only this approval projection, not the caller's token.
            cancel.cancel();
        }
        if !finished {
            let settled = effect.await;
            if allowed && let Err(error) = settled {
                result = Err(error.0);
            }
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
        || permissions.decide(RuntimeToolAccess::Write, true, protected_runtime_path(relative))
            == RuntimePermissionDecision::Deny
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
