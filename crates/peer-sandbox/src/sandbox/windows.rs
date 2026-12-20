use super::{SandboxAvailability, SandboxLimitation};

pub(super) fn availability() -> SandboxAvailability {
    SandboxAvailability::PartialOrUnavailable {
        reason: SandboxLimitation::WindowsJobOnly,
    }
}
