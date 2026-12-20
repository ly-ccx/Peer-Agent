use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::Instant;

pub type Sha256Digest = [u8; 32];

pub fn sha256(bytes: &[u8]) -> Sha256Digest {
    Sha256::digest(bytes).into()
}

#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Owner {
    pub bot: String,
    pub run: String,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct CallId {
    pub owner: Owner,
    pub id: String,
}

/// Verified by the enclosing Desktop host and re-read by the trusted adapter.
/// Titles, display names and model-supplied process identifiers are excluded.
#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize)]
pub struct AppIdentity {
    pub bundle_id: String,
    pub executable_sha256: Sha256Digest,
    pub publisher: String,
    pub canonical_executable: String,
    pub pid: u32,
    pub process_birth: u64,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize)]
pub enum Surface {
    Native,
    Browser,
    Electron,
    WebView,
    Ambiguous,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize)]
pub struct Geometry {
    pub width: u32,
    pub height: u32,
    pub scale_milli: u32,
    pub layout_generation: u64,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize)]
pub struct WindowStamp {
    pub device: String,
    pub login_session: String,
    pub app: AppIdentity,
    pub window: u64,
    pub generation: u64,
    pub geometry: Geometry,
    pub surface: Surface,
}

impl WindowStamp {
    pub(crate) fn valid(&self) -> bool {
        !self.device.is_empty()
            && !self.login_session.is_empty()
            && !self.app.publisher.is_empty()
            && !self.app.bundle_id.is_empty()
            && self.app.executable_sha256 != [0; 32]
            && !self.app.canonical_executable.is_empty()
            && self.app.pid != 0
            && self.app.process_birth != 0
            && self.window != 0
            && self.generation != 0
            && self.geometry.width != 0
            && self.geometry.height != 0
            && self.geometry.scale_milli != 0
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryMode {
    #[default]
    Background,
    Foreground,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Key {
    Escape,
    Enter,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum DesktopAction {
    InspectTree,
    CaptureWindow,
    ClickRef { element: String },
    ClickCoord { frame: u64, x: u32, y: u32 },
    TypeText { element: String, text: String },
    PressKey { element: String, key: Key },
    Scroll { element: String, lines: i16 },
    ActivateForeground,
}

impl DesktopAction {
    pub fn kind(&self) -> ActionKind {
        match self {
            Self::InspectTree => ActionKind::InspectTree,
            Self::CaptureWindow => ActionKind::CaptureWindow,
            Self::ClickRef { .. } => ActionKind::ClickRef,
            Self::ClickCoord { .. } => ActionKind::ClickCoord,
            Self::TypeText { .. } => ActionKind::TypeText,
            Self::PressKey { .. } => ActionKind::PressKey,
            Self::Scroll { .. } => ActionKind::Scroll,
            Self::ActivateForeground => ActionKind::ActivateForeground,
        }
    }

    pub(crate) fn valid(&self) -> bool {
        (match self {
            Self::TypeText { text, .. } => {
                !text.is_empty() && text.len() <= 4096 && !text.chars().any(char::is_control)
            }
            Self::Scroll { lines, .. } => *lines != 0 && lines.unsigned_abs() <= 20,
            _ => true,
        }) && self.element().is_none_or(|element| element.len() <= 16)
    }

    pub(crate) fn element(&self) -> Option<&str> {
        match self {
            Self::ClickRef { element }
            | Self::TypeText { element, .. }
            | Self::PressKey { element, .. }
            | Self::Scroll { element, .. } => Some(element),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    InspectTree,
    CaptureWindow,
    ClickRef,
    ClickCoord,
    TypeText,
    PressKey,
    Scroll,
    ActivateForeground,
}

impl ActionKind {
    pub fn writes(self) -> bool {
        !matches!(self, Self::InspectTree | Self::CaptureWindow)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Route {
    OsAccessibility,
    BrowserCdp,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Confirmed,
    Unverifiable,
    SuspectedNoop,
    Refused,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasonCode {
    Observed,
    ChangeVerified,
    Unchanged,
    EffectNotVerified,
    DispatchUnknown,
    Disabled,
    UntrustedHost,
    AppNotAllowed,
    SensitiveSurface,
    SensitiveElement,
    InvalidAction,
    UnsupportedAction,
    TccUnavailable,
    StaleTarget,
    StaleObservation,
    StaleElementRef,
    MaskUnproven,
    BrowserUnavailable,
    BrowserDenied,
    PermissionDenied,
    PolicyChanged,
    ForegroundBusy,
    LeaseInvalid,
    Expired,
    Cancelled,
    Stopped,
    Quarantined,
    AlreadyAdmitted,
    AwaitingReconciliation,
    ExecutionStalled,
    JournalUnavailable,
    HelperIdentity,
    HelperProtocol,
    HelperDetached,
    HelperFrameTooLarge,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActionReceipt {
    pub call: CallId,
    pub outcome: Outcome,
    pub reason_code: ReasonCode,
    pub epoch: u64,
    pub lease_fencing_token: Option<u64>,
    pub redacted_preview: Option<u64>,
    pub observed_change_hash: Option<Sha256Digest>,
    pub dispatch_unknown: bool,
    pub quiesced: bool,
    pub route: Route,
    pub delivery: DeliveryMode,
    pub approval_ref: Option<String>,
}

#[derive(Clone)]
pub struct CallRequest {
    pub call: CallId,
    pub target: WindowStamp,
    pub action: DesktopAction,
    pub delivery: DeliveryMode,
    pub observation_revision: Option<u64>,
    pub deadline: Instant,
}
