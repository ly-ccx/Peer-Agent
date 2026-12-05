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
        let probe = Self::probe(binding.kind).await;
        let code = match probe.diagnostic.as_deref() {
            Some("runtime_not_installed") => "runtime_not_installed",
            Some("runtime_kind_reserved") => "runtime_kind_reserved",
            Some(_) => "runtime_probe_failed",
            None if !probe.admission_blockers.is_empty() => "runtime_capability_mismatch",
            None => "runtime_private_approval_unverified",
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
