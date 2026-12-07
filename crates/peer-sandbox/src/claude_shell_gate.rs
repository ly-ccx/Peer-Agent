use crate::sandbox::SandboxAvailability;
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionTier {
    ReadOnly,
    Ask,
    AutoWorkspace,
    FullAccess,
}

/// Host observations for the same frozen action and lease. Each field must be
/// refreshed at launch. Approval and consumption of the permit stay with the host.
#[derive(Debug)]
pub struct ClaudeShellAdmissionInput<'a> {
    pub permission: PermissionTier,
    pub sandbox: &'a SandboxAvailability,
    pub worktree_verified: bool,
    pub private_approval_bridge_verified: bool,
    pub egress_binding_verified: bool,
    pub credentials: CredentialIsolation,
    pub single_use_launch_ticket_verified: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CredentialIsolation {
    Unverified,
    VerifiedGateway,
    VerifiedWithoutPlaintext,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DenialReason {
    PermissionTier,
    SandboxUnavailable,
    WorktreeUnverified,
    PrivateApprovalBridgeUnavailable,
    EgressUnverified,
    CredentialIsolationUnverified,
    LaunchTicketUnverified,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaudeShellAdmission {
    Allowed,
    Denied(DenialReason),
}

pub fn evaluate_claude_shell_admission(
    input: &ClaudeShellAdmissionInput<'_>,
) -> ClaudeShellAdmission {
    input
        .checks()
        .into_iter()
        .find_map(|(reason, verified)| (!verified).then_some(ClaudeShellAdmission::Denied(reason)))
        .unwrap_or(ClaudeShellAdmission::Allowed)
}

impl ClaudeShellAdmissionInput<'_> {
    pub fn checks(&self) -> [(DenialReason, bool); 7] {
        use DenialReason::*;
        [
            (
                PermissionTier,
                matches!(
                    self.permission,
                    self::PermissionTier::Ask | self::PermissionTier::AutoWorkspace
                ),
            ),
            (
                SandboxUnavailable,
                matches!(self.sandbox, SandboxAvailability::VerifiedFull),
            ),
            (WorktreeUnverified, self.worktree_verified),
            (
                PrivateApprovalBridgeUnavailable,
                self.private_approval_bridge_verified,
            ),
            (EgressUnverified, self.egress_binding_verified),
            (
                CredentialIsolationUnverified,
                self.credentials != CredentialIsolation::Unverified,
            ),
            (
                LaunchTicketUnverified,
                self.single_use_launch_ticket_verified,
            ),
        ]
    }
}

impl DenialReason {
    pub fn code(self) -> &'static str {
        match self {
            Self::PermissionTier => "runtime_shell_permission_tier_denied",
            Self::SandboxUnavailable => "runtime_sandbox_unavailable",
            Self::WorktreeUnverified => "runtime_scope_unverified",
            Self::PrivateApprovalBridgeUnavailable => "runtime_private_hook_unavailable",
            Self::EgressUnverified => "runtime_egress_unverified",
            Self::CredentialIsolationUnverified => "runtime_gateway_isolation_unverified",
            Self::LaunchTicketUnverified => "runtime_shell_entry_unverified",
        }
    }
}
