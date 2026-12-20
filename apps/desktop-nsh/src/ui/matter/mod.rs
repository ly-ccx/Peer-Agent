//! Right-column `MatterDetailView` three-zone single-focus architecture & `TaskWorkspaceView`.

#![forbid(unsafe_code)]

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
