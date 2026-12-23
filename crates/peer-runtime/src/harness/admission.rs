//! Production admission. Neither PATH discovery nor a working wire protocol
//! proves confinement of an external process or that approvals are enforced.
use super::RuntimeCatalog;
use peer_protocol::runtime_harness::*;
use serde::{Serialize, Serializer, ser::SerializeStruct};

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessRole {
    Direct,
    Worker,
}

#[derive(Debug)]
pub struct RuntimeDenied {
    pub code: &'static str,
    pub role: HarnessRole,
    pub kind: RuntimeKind,
    pub version: Option<String>,
    pub blockers: Vec<RuntimeAdmissionDiagnostic>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeProbeDiagnostic<'a> {
    pub stage: &'a str,
    pub diagnostic_code: &'a str,
}

impl RuntimeDenied {
    pub fn diagnostic(&self) -> Option<RuntimeProbeDiagnostic<'_>> {
        self.blockers.iter().find_map(|blocker| {
            let stage = blocker.missing_capability.strip_prefix("probe_")?;
            Some(RuntimeProbeDiagnostic {
                stage,
                diagnostic_code: &blocker.code,
            })
        })
    }

    pub(super) fn with_probe_failure(mut self, code: Option<&str>, catalog_timeout: bool) -> Self {
        if let Some(failure) = probe_failure(code, self.version.is_some(), catalog_timeout) {
            self.blockers.push(failure);
        }
        self
    }

    pub(super) fn with_configured_diagnostic(self, catalog_timeout: bool) -> Self {
        // Instance observation returns a probe error verbatim. Capability
        // errors already have their own blockers and may also have a catalog timeout.
        let code = match self.code {
            "runtime_capability_mismatch" | "runtime_host_admission_unverified" => None,
            code => Some(code),
        };
        self.with_probe_failure(code, catalog_timeout)
    }
}

impl Serialize for RuntimeDenied {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let diagnostic = self.diagnostic();
        let mut state =
            serializer.serialize_struct("RuntimeDenied", 5 + usize::from(diagnostic.is_some()))?;
        state.serialize_field("code", self.code)?;
        state.serialize_field("role", &self.role)?;
        state.serialize_field("kind", &self.kind)?;
        state.serialize_field("version", &self.version)?;
        state.serialize_field("blockers", &self.blockers)?;
        if let Some(diagnostic) = diagnostic {
            state.serialize_field("diagnostic", &diagnostic)?;
        }
        state.end()
    }
}

fn staged_failure(
    probe: &peer_protocol::runtime_manifest::RuntimeInstanceProbeResult,
    failure: Option<RuntimeAdmissionDiagnostic>,
) -> Option<RuntimeAdmissionDiagnostic> {
    let Some(stage) = probe.failure_stage.as_deref() else {
        return failure;
    };
    if failure
        .as_ref()
        .is_some_and(|f| f.code == "runtime_model_catalog_timeout")
    {
        return failure;
    }
    let code = failure
        .map(|f| f.code)
        .or_else(|| probe.admission_code.clone())?;
    Some(RuntimeAdmissionDiagnostic {
        code,
        missing_capability: format!("probe_{stage}"),
        reason: format!("Runtime probe failed during {stage}."),
    })
}
fn probe_failure(
    code: Option<&str>,
    version_observed: bool,
    catalog_timeout: bool,
) -> Option<RuntimeAdmissionDiagnostic> {
    let (stage, code) = match code {
        Some("runtime_stop_unconfirmed") if version_observed => {
            ("cleanup", "runtime_stop_unconfirmed")
        }
        Some("runtime_stop_unconfirmed") => ("version_cleanup", "runtime_stop_unconfirmed"),
        Some("runtime_invalid_version") => ("version", "runtime_version_unparseable"),
        Some(code @ "runtime_version_unsupported") => ("version", code),
        Some(
            code @ ("runtime_interpreter_or_command_missing"
            | "runtime_missing_interpreter_bun"
            | "runtime_interpreter_too_old"),
        ) => ("interpreter", code),
        Some(code @ ("runtime_missing_companion_cli" | "runtime_companion_too_old")) => {
            ("companion_cli", code)
        }
        Some(
            code @ ("runtime_spawn_failed" | "runtime_nonzero_exit" | "runtime_probe_timeout"),
        ) if !version_observed => ("version", code),
        Some(
            code @ ("runtime_model_catalog_timeout"
            | "runtime_catalog_probe_timeout"
            | "runtime_catalog_invalid_cursor"
            | "runtime_catalog_cursor_loop"
            | "runtime_catalog_page_limit"
            | "runtime_frame_limit"
            | "runtime_account_unverified"
            | "codex_unauthorized"),
        ) => ("model_catalog", code),
        Some(code) if version_observed => ("handshake", code),
        Some(code) => ("resolve", code),
        None if catalog_timeout => ("model_catalog", "runtime_model_catalog_timeout"),
        None => return None,
    };
    Some(RuntimeAdmissionDiagnostic {
        code: code.into(),
        missing_capability: format!("probe_{stage}"),
        reason: format!("Runtime probe failed during {stage}."),
    })
}

impl RuntimeCatalog {
    pub async fn admit(binding: &RuntimeBinding, role: HarnessRole) -> Result<(), RuntimeDenied> {
        if binding.validate().is_err() || binding.kind == RuntimeKind::Peer {
            return Self::admit_observed(binding, role, None);
        }
        let (probe, catalog_timeout) =
            super::process::observe_catalog_timeout(Self::probe(binding.kind)).await;
        Self::admit_observed(binding, role, Some(&probe)).map_err(|denied| {
            denied.with_probe_failure(None, catalog_timeout && probe.diagnostic.is_none())
        })
    }

    /// Observe the same installation once for diagnostics and default-binding admission.
    pub async fn probe_admission(
        kind: RuntimeKind,
        role: HarnessRole,
    ) -> (RuntimeProbeResult, Result<(), RuntimeDenied>) {
        let (probe, catalog_timeout) =
            super::process::observe_catalog_timeout(Self::probe(kind)).await;
        let binding = RuntimeBinding {
            kind,
            ..RuntimeBinding::default()
        };
        let admission = Self::admit_observed(&binding, role, Some(&probe)).map_err(|denied| {
            denied.with_probe_failure(None, catalog_timeout && probe.diagnostic.is_none())
        });
        (probe, admission)
    }

    pub async fn probe_discovered(
        instance: &crate::manifest::FrozenRuntimeInstance,
    ) -> (
        peer_protocol::runtime_manifest::RuntimeInstanceProbeResult,
        Option<RuntimeAdmissionDiagnostic>,
    ) {
        let probe = super::instance::probe_discovered(instance).await;
        let failure = probe_failure(
            probe.observed.diagnostic.as_deref(),
            probe.observed.version.is_some(),
            false,
        );
        let failure = staged_failure(&probe, failure);
        (probe, failure)
    }

    /// Only for a targeted recheck, not background refreshes or setDefault.
    pub fn recheck_account(instance: &crate::manifest::FrozenRuntimeInstance) {
        super::instance::recheck_account(instance)
    }
    pub async fn probe_configured(
        instance: &crate::manifest::FrozenRuntimeInstance,
    ) -> (
        peer_protocol::runtime_manifest::RuntimeInstanceProbeResult,
        Option<RuntimeAdmissionDiagnostic>,
    ) {
        let (probe, catalog_timeout) =
            super::process::observe_catalog_timeout(super::probe_instance(instance)).await;
        let failure = probe_failure(
            probe.observed.diagnostic.as_deref(),
            probe.observed.version.is_some(),
            catalog_timeout,
        );
        let failure = staged_failure(&probe, failure);
        (probe, failure)
    }

    pub async fn admit_configured(
        instance: &crate::manifest::FrozenRuntimeInstance,
        binding: &RuntimeBinding,
    ) -> Result<(), RuntimeDenied> {
        let (admission, catalog_timeout) = super::process::observe_catalog_timeout(async {
            match binding.kind {
                RuntimeKind::Codex => super::admit_codex_instance(instance, binding)
                    .await
                    .map(drop),
                RuntimeKind::ClaudeCode => super::admit_claude_instance(instance, binding)
                    .await
                    .map(drop),
                RuntimeKind::Acp => super::admit_acp_instance(instance, binding).await,
                RuntimeKind::Peer => Self::admit_observed(binding, HarnessRole::Direct, None),
            }
        })
        .await;
        admission.map_err(|denied| denied.with_configured_diagnostic(catalog_timeout))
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
        let diagnostic = probe.diagnostic.as_deref();
        Err(RuntimeDenied {
            code,
            role,
            kind: binding.kind,
            version: probe.version,
            blockers: probe.admission_blockers,
        }
        .with_probe_failure(diagnostic, false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_probe_failures_retain_phase_and_code_under_compatible_denial() {
        let binding = RuntimeBinding {
            kind: RuntimeKind::Codex,
            ..Default::default()
        };
        let mut probe = super::super::PeerBuiltinHarness::probe();
        probe.kind = binding.kind;
        probe.capabilities = None;
        for (version, code, stage) in [
            (None, "runtime_stop_unconfirmed", "version_cleanup"),
            (Some("0.174.0"), "runtime_stop_unconfirmed", "cleanup"),
            (None, "runtime_probe_timeout", "version"),
            (Some("0.174.0"), "runtime_probe_timeout", "handshake"),
            (None, "runtime_spawn_failed", "version"),
            (
                Some("0.179.0"),
                "runtime_catalog_probe_timeout",
                "model_catalog",
            ),
            (None, "runtime_probe_unavailable", "resolve"),
        ] {
            probe.version = version.map(str::to_owned);
            probe.diagnostic = Some(code.to_owned());
            let denied =
                RuntimeCatalog::admit_observed(&binding, HarnessRole::Direct, Some(&probe))
                    .unwrap_err();
            assert_eq!(denied.code, "runtime_probe_failed");
            assert_eq!(denied.blockers[0].code, code);
            let receipt = serde_json::json!(denied);
            assert_eq!(
                receipt["diagnostic"],
                serde_json::json!({"stage":stage,"diagnosticCode":code})
            );
            assert_eq!(receipt["version"], serde_json::json!(version));
        }
    }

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
            supports_image_input: None,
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
