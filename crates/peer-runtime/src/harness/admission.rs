//! Production admission. Neither PATH discovery nor a working wire protocol
//! proves confinement of an external process or that approvals are enforced.
use super::RuntimeCatalog;
use peer_protocol::runtime_harness::*;
use serde::Serialize;

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessRole {
    Direct,
    Worker,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeDenied {
    pub code: &'static str,
    pub role: HarnessRole,
    pub kind: RuntimeKind,
    pub version: Option<String>,
    pub blockers: Vec<RuntimeAdmissionDiagnostic>,
}
impl RuntimeCatalog {
    pub async fn admit(binding: &RuntimeBinding, role: HarnessRole) -> Result<(), RuntimeDenied> {
        if binding.validate().is_err() || binding.kind == RuntimeKind::Peer {
            return Self::admit_observed(binding, role, None);
        }
        Self::admit_observed(binding, role, Some(&Self::probe(binding.kind).await))
    }

    /// Observe the same installation once for diagnostics and default-binding admission.
    pub async fn probe_admission(
        kind: RuntimeKind,
        role: HarnessRole,
    ) -> (RuntimeProbeResult, Result<(), RuntimeDenied>) {
        let probe = Self::probe(kind).await;
        let binding = RuntimeBinding {
            kind,
            ..RuntimeBinding::default()
        };
        let admission = Self::admit_observed(&binding, role, Some(&probe));
        (probe, admission)
    }

    pub(super) fn admit_observed(
        binding: &RuntimeBinding,
        role: HarnessRole,
        probe: Option<&RuntimeProbeResult>,
    ) -> Result<(), RuntimeDenied> {
        let denied = |code| RuntimeDenied {
            code,
            role,
            kind: binding.kind,
            version: None,
            blockers: vec![],
        };
        binding.validate().map_err(denied)?;
        if binding.kind == RuntimeKind::Peer {
            return Self::validate_binding(binding).map_err(denied);
        }
        if binding.profile_override.is_some() {
            return Err(denied("runtime_profile_unavailable"));
        }
        let mut probe = probe
            .cloned()
            .ok_or_else(|| denied("runtime_probe_failed"))?;
        probe
            .admission_blockers
            .retain(|blocker| blocker.missing_capability != "pre_dispatch_round_limit");
        if let Some(caps) = &probe.capabilities {
            let mut require = |ok: bool, capability: &str, reason: &str| {
                if !ok
                    && !probe
                        .admission_blockers
                        .iter()
                        .any(|b| b.missing_capability == capability)
                {
                    probe.admission_blockers.push(RuntimeAdmissionDiagnostic {
                        code: format!("runtime_{capability}_unavailable"),
                        missing_capability: capability.to_owned(),
                        reason: reason.to_owned(),
                    });
                }
            };
            if matches!(role, HarnessRole::Direct) {
                require(
                    caps.supports_direct_chat,
                    "direct_chat",
                    "Direct input requires a supported chat session.",
                );
                if matches!(binding.kind, RuntimeKind::Codex | RuntimeKind::ClaudeCode)
                    && caps.supports_direct_chat
                {
                    require(
                        caps.supports_persistent_thread && caps.supports_resume,
                        "persistent_thread",
                        "The application server must support thread resume.",
                    );
                    require(
                        caps.supports_approval_bridge == ApprovalBridge::Callback,
                        "approval_bridge",
                        "The application server must support host approval callbacks.",
                    );
                    require(
                        binding.kind != RuntimeKind::Codex || !caps.models.is_empty(),
                        "model_catalog",
                        "The application server did not return a usable model catalog.",
                    );
                }
            }
            require(
                caps.supports_process_tree_containment,
                "process_tree_containment",
                "The host must stop every process before releasing its claim.",
            );
            require(
                caps.supports_cancel,
                "cancel",
                "The active turn must support interruption.",
            );
            if let Some(model) = &binding.model {
                require(
                    caps.models.contains(model),
                    "model",
                    "The requested model was not confirmed by this engine.",
                );
            }
            if let Some(effort) = &binding.effort {
                require(
                    caps.efforts.contains(effort),
                    "effort",
                    "The requested effort was not confirmed by this engine.",
                );
            }
        }
        let expected_protocol = match binding.kind {
            RuntimeKind::Codex => Some("codex_app_server"),
            RuntimeKind::ClaudeCode => Some("claude_stream_json"),
            RuntimeKind::Acp => Some("acp_stdio"),
            _ => None,
        };
        if expected_protocol.is_some()
            && matches!(role, HarnessRole::Direct)
            && probe.diagnostic.is_none()
            && probe.protocol.as_deref() == expected_protocol
            && probe.version.is_some()
            && probe.capabilities.is_some()
            && probe.admission_blockers.is_empty()
        {
            return Ok(());
        }
        let code = match probe.diagnostic.as_deref() {
            Some("runtime_not_installed") => "runtime_not_installed",
            Some("runtime_kind_reserved") => "runtime_kind_reserved",
            Some(_) => "runtime_probe_failed",
            None if !probe.admission_blockers.is_empty() => "runtime_capability_mismatch",
            None => "runtime_host_admission_unverified",
        };
        Err(RuntimeDenied {
            code,
            role,
            kind: binding.kind,
            version: probe.version,
            blockers: probe.admission_blockers,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_direct_requires_containment_even_with_a_verified_protocol() {
        let binding = RuntimeBinding {
            kind: RuntimeKind::Codex,
            ..Default::default()
        };
        let mut probe = super::super::PeerBuiltinHarness::probe();
        probe.kind = RuntimeKind::Codex;
        probe.instance_id = "local:codex".into();
        probe.protocol = Some("codex_app_server".into());
        let caps = probe.capabilities.as_mut().unwrap();
        caps.supports_approval_bridge = ApprovalBridge::Callback;
        caps.models = vec!["fixture-model".into()];
        RuntimeCatalog::admit_observed(&binding, HarnessRole::Direct, Some(&probe)).unwrap();

        probe
            .capabilities
            .as_mut()
            .unwrap()
            .supports_process_tree_containment = false;
        let denied = RuntimeCatalog::admit_observed(&binding, HarnessRole::Direct, Some(&probe))
            .unwrap_err();
        assert_eq!(denied.code, "runtime_capability_mismatch");
        assert_eq!(denied.blockers.len(), 1);
        assert_eq!(
            denied.blockers[0].code,
            "runtime_process_tree_containment_unavailable"
        );
    }

    #[test]
    fn adr152_g04_round_probe_is_advisory_and_real_constraints_remain() {
        let binding = RuntimeBinding {
            kind: RuntimeKind::Codex,
            model: Some("unlisted-model".into()),
            effort: Some("high".into()),
            ..Default::default()
        };
        let caps = RuntimeCapabilities {
            supports_direct_chat: false,
            supports_persistent_thread: false,
            supports_mid_turn_steer: false,
            supports_approval_bridge: ApprovalBridge::ReadOnly,
            supports_mcp_passthrough: false,
            supports_browser_native: false,
            supports_resume: false,
            supports_cancel: false,
            supports_pre_dispatch_round_limit: false,
            supports_process_tree_containment: false,
            quota_source: QuotaSource::Log,
            models: vec![],
            efforts: vec![],
        };
        let probe = RuntimeProbeResult {
            kind: RuntimeKind::Codex,
            instance_id: "fixture".into(),
            version: Some("0.174.0".into()),
            protocol: Some("codex_app_server".into()),
            capabilities: Some(caps),
            diagnostic: None,
            admission_blockers: vec![RuntimeAdmissionDiagnostic {
                code: "runtime_hard_round_limit_unverified".into(),
                missing_capability: "pre_dispatch_round_limit".into(),
                reason: "Legacy probe".into(),
            }],
        };
        let denied = RuntimeCatalog::admit_observed(&binding, HarnessRole::Direct, Some(&probe))
            .unwrap_err();
        assert_eq!(denied.code, "runtime_capability_mismatch");
        let missing: Vec<_> = denied
            .blockers
            .iter()
            .map(|blocker| blocker.missing_capability.as_str())
            .collect();
        assert_eq!(
            missing,
            [
                "direct_chat",
                "process_tree_containment",
                "cancel",
                "model",
                "effort"
            ]
        );
    }
}
