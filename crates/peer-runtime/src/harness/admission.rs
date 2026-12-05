//! Production admission. Neither PATH discovery nor a working wire protocol
//! proves confinement of an external process or a bound on provider rounds.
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
        let mut probe = Self::probe(binding.kind).await;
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
            }
            require(
                caps.supports_pre_dispatch_round_limit,
                "pre_dispatch_round_limit",
                "The host must enforce the round ceiling before sampling.",
            );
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
