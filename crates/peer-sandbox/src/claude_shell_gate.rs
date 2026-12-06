use crate::sandbox::SandboxAvailability;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    use DenialReason::*;
    let checks = [
        (
            matches!(
                input.permission,
                self::PermissionTier::Ask | self::PermissionTier::AutoWorkspace
            ),
            PermissionTier,
        ),
        (
            matches!(input.sandbox, SandboxAvailability::VerifiedFull),
            SandboxUnavailable,
        ),
        (input.worktree_verified, WorktreeUnverified),
        (
            input.private_approval_bridge_verified,
            PrivateApprovalBridgeUnavailable,
        ),
        (input.egress_binding_verified, EgressUnverified),
        (
            input.credentials != CredentialIsolation::Unverified,
            CredentialIsolationUnverified,
        ),
        (
            input.single_use_launch_ticket_verified,
            LaunchTicketUnverified,
        ),
    ];
    checks
        .into_iter()
        .find_map(|(passed, reason)| (!passed).then_some(ClaudeShellAdmission::Denied(reason)))
        .unwrap_or(ClaudeShellAdmission::Allowed)
}
