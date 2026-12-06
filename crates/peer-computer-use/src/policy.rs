use crate::{ActionKind, Owner, ReasonCode, Sha256Digest, WindowStamp};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AllowedApp {
    pub bundle_id: String,
    pub executable_sha256: Sha256Digest,
    pub display_name: String,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ComputerUsePolicy {
    pub enabled: bool,
    pub allowed_apps: Vec<AllowedApp>,
    /// Missing Bot entries are closed. Values can only narrow the device list.
    pub bot_apps: BTreeMap<String, BTreeSet<String>>,
}

impl ComputerUsePolicy {
    pub fn load(bytes: &[u8]) -> Self {
        serde_json::from_slice::<Self>(bytes)
            .ok()
            .filter(Self::valid)
            .unwrap_or_default()
    }

    pub fn valid(&self) -> bool {
        let mut ids = BTreeSet::new();
        self.allowed_apps.iter().all(|app| {
            !app.bundle_id.is_empty()
                && app.executable_sha256 != [0; 32]
                && ids.insert(app.bundle_id.as_str())
        }) && self
            .bot_apps
            .values()
            .all(|apps| apps.iter().all(|id| ids.contains(id.as_str())))
    }

    pub(crate) fn permits(&self, owner: &Owner, window: &WindowStamp) -> bool {
        let app = &window.app;
        self.enabled
            && self
                .bot_apps
                .get(&owner.bot)
                .is_some_and(|apps| apps.contains(&app.bundle_id))
            && self.allowed_apps.iter().any(|allowed| {
                allowed.bundle_id == app.bundle_id
                    && allowed.executable_sha256 == app.executable_sha256
            })
    }
}

pub const fn default_stop_hotkey() -> &'static str {
    if cfg!(target_os = "macos") {
        "Command+Shift+."
    } else {
        "Control+Shift+."
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeFact {
    #[default]
    Unknown,
    Unsupported,
    NotGranted,
    Granted,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Preflight {
    pub accessibility: ProbeFact,
    pub screen_capture: ProbeFact,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TccState {
    Unknown,
    AccessibilityOnly,
    ScreenCaptureOnly,
    Denied,
    Granted,
}

impl Preflight {
    pub fn state(self) -> TccState {
        use ProbeFact::*;
        match (self.accessibility, self.screen_capture) {
            (Granted, Granted) => TccState::Granted,
            (Granted, _) => TccState::AccessibilityOnly,
            (_, Granted) => TccState::ScreenCaptureOnly,
            (NotGranted, NotGranted) => TccState::Denied,
            _ => TccState::Unknown,
        }
    }

    pub(crate) fn allows(self, action: ActionKind) -> bool {
        // Capture also needs AX safety metadata for complete masks.
        self.accessibility == ProbeFact::Granted
            && (!matches!(action, ActionKind::CaptureWindow | ActionKind::ClickCoord)
                || self.screen_capture == ProbeFact::Granted)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PolicyDraft {
    pub expected_revision: u64,
    pub policy: ComputerUsePolicy,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PolicyConflict {
    Changed,
    Invalid,
    Exhausted,
    StorageUnavailable,
}

/// This host-only reason is evaluated before permission or any content reads.
pub(crate) fn check_binding(
    policy: &ComputerUsePolicy,
    owner: &Owner,
    target: &WindowStamp,
) -> Result<(), ReasonCode> {
    if !policy.enabled {
        return Err(ReasonCode::Disabled);
    }
    if !target.valid() {
        return Err(ReasonCode::StaleTarget);
    }
    crate::SensitiveSurfaceGuard::check_app(&target.app)?;
    if !policy.permits(owner, target) {
        return Err(ReasonCode::AppNotAllowed);
    }
    Ok(())
}
