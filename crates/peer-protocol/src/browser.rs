//! Runtime identities for the browser provider and its exact Vault scopes.
use serde::{Deserialize, Serialize};

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetKind {
    ManagedIsolated,
    EmbeddedWorkbench,
    ExplicitAttach,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserOriginScope {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub target_kind: TargetKind,
    pub profile_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowserCapability {
    Session,
    Observe,
    Navigate,
    Scroll,
    Hover,
    Wait,
    Interact,
    Dialog,
    Transfer,
}

impl BrowserCapability {
    pub const ALL: [Self; 9] = [
        Self::Session,
        Self::Observe,
        Self::Navigate,
        Self::Scroll,
        Self::Hover,
        Self::Wait,
        Self::Interact,
        Self::Dialog,
        Self::Transfer,
    ];

    pub fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::Session => ("browser_session", "local.browser.session"),
            Self::Observe => ("browser_observe", "local.browser.observe"),
            Self::Navigate => ("browser_navigate", "local.browser.navigate"),
            Self::Scroll => ("browser_scroll", "local.browser.scroll"),
            Self::Hover => ("browser_hover", "local.browser.hover"),
            Self::Wait => ("browser_wait", "local.browser.wait"),
            Self::Interact => ("browser_interact", "local.browser.interact"),
            Self::Dialog => ("browser_dialog", "local.browser.dialog"),
            Self::Transfer => ("browser_transfer", "local.browser.transfer"),
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|capability| capability.names().1 == id)
    }

    pub fn persistent_on_managed_origin(self) -> bool {
        matches!(
            self,
            Self::Session
                | Self::Observe
                | Self::Navigate
                | Self::Scroll
                | Self::Hover
                | Self::Wait
        )
    }
}

/// The durable tool segment commits to the complete in-memory input without retaining it.
pub fn argument_commitment(digest: &str) -> serde_json::Value {
    serde_json::json!({"browserArgumentsSha256":digest})
}

/// The open waiter's opaque ID commits to the exact public scope and operation.
/// Changes to a stored approval must never change the review shown for that waiter.
pub fn approval_scope_digest(
    capability: &str,
    tool_call_id: &str,
    operation_digest: &str,
    scope: &serde_json::Value,
    suggested_rule: Option<&crate::vault::VaultScopeConstraint>,
) -> Result<String, crate::DigestError> {
    crate::approval_args_digest(&serde_json::json!([
        capability,
        tool_call_id,
        operation_digest,
        scope,
        suggested_rule
    ]))
}

/// Check persisted call identity. Only a host-recorded browser capability can use a commitment.
pub fn matches_recorded_arguments(
    capability: &str,
    recorded: &serde_json::Value,
    digest: &str,
) -> bool {
    if BrowserCapability::from_id(capability).is_some() {
        return recorded == &argument_commitment(digest);
    }
    crate::approval_args_digest(recorded).ok().as_deref() == Some(digest)
}

/// Local interactive host input. This control is not projected as a model tool.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserControlRequest {
    pub workspace_id: String,
    pub conversation_id: String,
    #[serde(flatten)]
    pub operation: BrowserControl,
}
#[derive(Deserialize, Serialize)]
#[serde(
    tag = "action",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum BrowserControl {
    Status,
    Sessions,
    Profiles,
    CreateProfile {
        name: String,
    },
    DeleteProfile {
        profile_id: String,
    },
    SelectProfile {
        profile_id: String,
    },
    Discover {
        endpoint_file: String,
        #[serde(default)]
        discovery_id: Option<String>,
    },
    Attach {
        instance_id: String,
        target_id: String,
        ttl_seconds: u32,
    },
    Detach {
        selection_id: String,
    },
    Revoke {
        selection_id: String,
    },
}

/// Interactive input may select only the daemon connection the user just reviewed.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowserTurnSelection {
    pub selection_id: String,
    pub conversation_id: String,
    pub connection_generation: u64,
}

/// Durable input identity for a single, user-selected daemon attachment.
/// Its presence restricts execution. Only the original socket owner can admit it.
pub const ATTACH_INPUT_PREFIX: &str = "browser-attach-";

pub fn attach_input_id(selection: &str) -> String {
    format!("{ATTACH_INPUT_PREFIX}{selection}")
}
