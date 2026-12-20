//! Wave 4 top-level Frost v2 modal surfaces:
//! - [`usage_modal`] (`UsageQuotaModal`)
//! - [`search_modal`] (`Cmd+K` Global Search Command Palette)
//! - [`onboarding`] (`BotOnboarding` wizard)

#![forbid(unsafe_code)]

pub mod onboarding;
pub mod search_modal;
pub mod usage_modal;

pub use onboarding::{OnboardingCallbacks, bot_onboarding_modal_overlay};
pub use search_modal::{
    SearchJumpAction, build_global_search_hits, global_search_modal_overlay, hit_to_jump_action,
};
pub use usage_modal::{UsageModalCallbacks, usage_quota_modal_overlay};
