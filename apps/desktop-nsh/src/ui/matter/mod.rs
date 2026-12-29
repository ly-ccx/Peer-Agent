//! Right-column `MatterDetailView` chronological timeline & `TaskWorkspaceView`.

#![forbid(unsafe_code)]

use super::{i18n::UiStrings, theme::FrostTheme};
use nsh_core::{element::View, prelude::*};

/// Passive dossier prose keeps external navigation on the existing approved controls.
fn prose(theme: Signal<FrostTheme>, strings: UiStrings, body: &str) -> View {
    super::conversation::markdown::rich_markdown_view(
        theme,
        strings,
        body,
        false,
        use_context::<super::airspace::OverlayAirspaceCoordinator>().unwrap_or_default(),
        super::action_feedback::link(crate::state::RuntimeBridge::global()),
        None,
    )
    .flex_shrink_0()
}

mod associations;
pub mod cards;
pub mod detail_view;
pub mod focus_slot;
pub(crate) mod reconcile;
pub mod task_workspace;
mod timeline;

pub use cards::FocusCardCallbacks;
pub use detail_view::{MatterDetailCallbacks, matter_detail_card};
pub use focus_slot::{DeliveryReviewKind, MatterFocusSlot, select_matter_focus_slot};
pub use task_workspace::{TaskWorkspaceCallbacks, task_workspace_card};

/// Live signal for the active `MatterDetailSnapshot` passed into `task_workspace_card`
/// so header status capsules and the optional detail drawer update in-place without
/// unmounting `task_workspace_card` or `worker_stream::live` on every step update.
#[derive(Clone, Copy)]
pub(crate) struct MatterDetailSignal(pub Option<Signal<Option<crate::rpc::MatterDetailSnapshot>>>);

pub(crate) mod fixture;
pub(crate) mod matter_composer;
mod worker_brief;
mod worker_effort;
mod worker_stream;
mod worker_tool;
mod worker_transcript;

#[cfg(test)]
pub(crate) use worker_stream::{TestTranscriptOverride, WorkerMountProbe};
