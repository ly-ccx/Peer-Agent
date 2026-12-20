//! `ExternalPreviewGate`: one-time read-only confirmation boundary for paths outside
//! the authorized project workspace root.
//!
//! Security invariant:
//! Before reading ANY file bytes outside `workspace_root`, the caller MUST pass through
//! [`evaluate_external_gate`] and obtain explicit user approval via [`external_preview_gate_card`].

#![forbid(unsafe_code)]

use std::{
    path::{Component, Path, PathBuf},
    rc::Rc,
};

use nsh_core::{element::View, geometry::px, prelude::*};

use crate::{
    rpc::ExternalPreviewRequest,
    ui::{
        controls::{primary_button, raised_section_card, secondary_button},
        i18n::UiStrings,
        icons::{PeerIconName, peer_icon},
        theme::{
            FONT_SIZE_BODY, FONT_SIZE_META, FONT_SIZE_MICRO, FONT_STACK_MONO, FrostTheme,
            RADIUS_ROW,
        },
    },
};

/// Result of checking whether `candidate_path` may be read directly or requires one-time gate approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExternalGateDecision {
    /// Target lies inside `workspace_root` (or was already explicitly approved for this session).
    Allowed { canonical_path: String },
    /// Target lies outside `workspace_root` and has NOT been approved yet: refuse reading bytes!
    RequiresConfirmation { canonical_path: String },
    /// Target path is invalid (empty, NUL, or control characters).
    RejectedInvalidPath,
}

/// Lexically normalizes a path without requiring filesystem existence.
pub fn normalize_lexical_path(raw: &str) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in Path::new(raw).components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !matches!(
                    out.components().next_back(),
                    None | Some(Component::RootDir | Component::Prefix(_) | Component::ParentDir)
                ) {
                    out.pop();
                } else if !out.is_absolute() {
                    out.push("..");
                }
            }
            Component::Normal(s) => out.push(s),
        }
    }
    out
}

/// Returns `true` iff `candidate` lies strictly within `workspace_root` after lexical
/// normalization and (when present on disk) symlink canonicalization.
pub fn is_within_workspace_root(workspace_root: &str, candidate: &str) -> bool {
    if workspace_root.trim().is_empty() || candidate.trim().is_empty() {
        return false;
    }
    let root_norm = normalize_lexical_path(workspace_root);
    let target_norm = normalize_lexical_path(candidate);
    if target_norm.strip_prefix(&root_norm).is_err() {
        return false;
    }
    // If both exist physically on disk, also verify resolved symlink targets stay inside root.
    if let (Ok(phys_root), Ok(phys_target)) = (
        std::fs::canonicalize(&root_norm),
        std::fs::canonicalize(&target_norm),
    ) {
        return phys_target.strip_prefix(&phys_root).is_ok();
    }
    true
}

/// Evaluates whether reading `requested_path` requires the one-time external read-only gate.
pub fn evaluate_external_gate(
    workspace_root: &str,
    requested_path: &str,
    approved_external_paths: &[String],
) -> ExternalGateDecision {
    if requested_path.trim().is_empty()
        || requested_path
            .chars()
            .any(|c| c == '\0' || (c as u32) <= 0x1F || (c as u32) == 0x7F)
    {
        return ExternalGateDecision::RejectedInvalidPath;
    }

    let normalized = normalize_lexical_path(requested_path);
    let canonical = std::fs::canonicalize(&normalized)
        .unwrap_or(normalized)
        .to_string_lossy()
        .to_string();

    if is_within_workspace_root(workspace_root, requested_path)
        || approved_external_paths.iter().any(|p| p == &canonical)
    {
        ExternalGateDecision::Allowed {
            canonical_path: canonical,
        }
    } else {
        ExternalGateDecision::RequiresConfirmation {
            canonical_path: canonical,
        }
    }
}

/// Guarded local text reader that enforces [`evaluate_external_gate`] before touching disk:
/// returns `Err("EXTERNAL_PREVIEW_CONFIRMATION_REQUIRED")` without reading a single byte
/// when `requested_path` is outside `workspace_root` and unapproved.
pub fn read_file_with_external_gate(
    workspace_root: &str,
    requested_path: &str,
    approved_external_paths: &[String],
) -> Result<(String, String, bool), &'static str> {
    match evaluate_external_gate(workspace_root, requested_path, approved_external_paths) {
        ExternalGateDecision::RejectedInvalidPath => Err("INVALID_PATH"),
        ExternalGateDecision::RequiresConfirmation { .. } => {
            Err("EXTERNAL_PREVIEW_CONFIRMATION_REQUIRED")
        }
        ExternalGateDecision::Allowed { canonical_path } => {
            let is_external = !is_within_workspace_root(workspace_root, requested_path);
            let text = std::fs::read_to_string(&canonical_path).map_err(|_| "READ_FAILED")?;
            Ok((canonical_path, text, is_external))
        }
    }
}

/// Renders the calm Frost v2 one-time read-only confirmation card for paths outside workspace.
pub fn external_preview_gate_card(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    request: &ExternalPreviewRequest,
    on_approve: Rc<dyn Fn(String)>,
    on_cancel: Rc<dyn Fn()>,
) -> View {
    let p = theme.get().palette();
    let canon = request.canonical_path.clone();

    raised_section_card(theme)
        .p(px(14.0))
        .flex_col()
        .gap(px(10.0))
        .label(strings.wb_ext_gate_title)
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(peer_icon(PeerIconName::Lock, 16.0, p.state_warn))
                .child(
                    text(strings.wb_ext_gate_title)
                        .text_size(px(FONT_SIZE_BODY))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.graphite_base),
                ),
        )
        .child(
            text(strings.wb_ext_gate_desc)
                .text_size(px(FONT_SIZE_META))
                .text_color(p.graphite_soft),
        )
        .child(
            view()
                .p(px(10.0))
                .rounded(px(RADIUS_ROW))
                .bg(p.paper_sunken)
                .child(
                    text(request.canonical_path.clone())
                        .font_family(FONT_STACK_MONO)
                        .text_size(px(FONT_SIZE_MICRO))
                        .text_color(p.graphite_base),
                ),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_end()
                .gap(px(8.0))
                .child(secondary_button(
                    theme,
                    strings.wb_ext_gate_cancel,
                    None,
                    move || on_cancel(),
                ))
                .child(primary_button(
                    theme,
                    strings.wb_ext_gate_approve,
                    Some(PeerIconName::ShieldCheck),
                    move || on_approve(canon.clone()),
                )),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_gate_blocks_unapproved_outside_paths_and_allows_after_explicit_approval() {
        let ws_dir = tempfile::tempdir().expect("ws tempdir");
        let outside_dir = tempfile::tempdir().expect("outside tempdir");
        let inside_file = ws_dir.path().join("notes.md");
        let outside_file = outside_dir.path().join("secret-ref.txt");
        std::fs::write(&inside_file, "inside ok").expect("write inside");
        std::fs::write(&outside_file, "outside readonly content").expect("write outside");

        let ws_root = ws_dir.path().to_string_lossy().to_string();
        let in_str = inside_file.to_string_lossy().to_string();
        let out_str = outside_file.to_string_lossy().to_string();

        // Inside workspace reads directly
        let (_, in_text, in_ext) =
            read_file_with_external_gate(&ws_root, &in_str, &[]).expect("inside allowed");
        assert_eq!(in_text, "inside ok");
        assert!(!in_ext);

        // Outside workspace MUST refuse without approval
        let err = read_file_with_external_gate(&ws_root, &out_str, &[])
            .expect_err("unapproved outside path must be blocked");
        assert_eq!(err, "EXTERNAL_PREVIEW_CONFIRMATION_REQUIRED");

        // Path traversal escaping workspace MUST also be blocked
        let traversal = format!(
            "{ws_root}/../{}",
            outside_file.file_name().expect("name").to_string_lossy()
        );
        assert!(matches!(
            evaluate_external_gate(&ws_root, &traversal, &[]),
            ExternalGateDecision::RequiresConfirmation { .. }
        ));

        // After one-time approval for canonical path, read succeeds in read-only mode
        let approved_canon = match evaluate_external_gate(&ws_root, &out_str, &[]) {
            ExternalGateDecision::RequiresConfirmation { canonical_path } => canonical_path,
            other => panic!("unexpected gate state: {other:?}"),
        };
        let (_, out_text, out_ext) =
            read_file_with_external_gate(&ws_root, &out_str, &[approved_canon])
                .expect("approved external file reads");
        assert_eq!(out_text, "outside readonly content");
        assert!(out_ext);
    }
}
