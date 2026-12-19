//! A wire decision consumes a live host grant. Matches both the projected
//! Provider arguments and the unmodified wire proposal, including its scope.
use crate::session_host::{HostPermissionGrant, NativeSessionHost};
use peer_protocol::runtime_harness::RuntimeFrozenIdentity;
use serde_json::Value;
use sha2::{Digest, Sha256};

pub struct HarnessApproval<'a>(Approval<'a>);
enum Approval<'a> {
    Host {
        host: &'a NativeSessionHost,
        grant: Box<HostPermissionGrant>,
        args: Value,
        wire_digest: String,
    },
    #[cfg(all(test, unix))]
    Fixture,
}
pub(super) fn digest(args: &Value) -> Option<String> {
    Some(format!(
        "{:x}",
        Sha256::digest(peer_protocol::javascript_json_string(args).ok()?)
    ))
}
impl<'a> HarnessApproval<'a> {
    pub fn from_projection(
        host: &'a NativeSessionHost,
        grant: HostPermissionGrant,
        provider_args: Value,
        wire_args: &Value,
    ) -> Option<Self> {
        Some(Self(Approval::Host {
            host,
            grant: Box::new(grant),
            args: provider_args,
            wire_digest: digest(wire_args)?,
        }))
    }
    #[cfg(all(test, unix))]
    pub(super) fn fixture() -> Self {
        Self(Approval::Fixture)
    }
    pub(super) fn permits(
        self,
        f: &RuntimeFrozenIdentity,
        id: &str,
        capability: &str,
        digest: &str,
    ) -> bool {
        match self.0 {
            Approval::Host {
                host,
                grant,
                args,
                wire_digest,
            } => {
                let call = grant.identity();
                call.plan_id == f.run_id
                    && call.stream_id == f.attempt_id
                    && call.tool_call_id == id
                    && call.capability_id == capability
                    && wire_digest == digest
                    && host
                        .validate_permission(&grant, &args, &crate::capability::now())
                        .is_ok()
            }
            #[cfg(all(test, unix))]
            Approval::Fixture => true,
        }
    }
}
