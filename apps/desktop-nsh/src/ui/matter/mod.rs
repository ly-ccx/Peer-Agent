//! Right-column `MatterDetailView` three-zone single-focus architecture & `TaskWorkspaceView`.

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

pub mod cards;
pub mod detail_view;
pub mod dossier;
pub mod focus_slot;
pub mod run_dock;
pub mod task_workspace;

pub use cards::FocusCardCallbacks;
pub use detail_view::{MatterDetailCallbacks, matter_detail_card};
pub use dossier::MatterDossierTab;
pub use focus_slot::{DeliveryReviewKind, MatterFocusSlot, select_matter_focus_slot};
pub use task_workspace::{TaskWorkspaceCallbacks, task_workspace_card};
