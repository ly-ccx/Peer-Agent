//! Cross-platform CJK / IME composition state guard (macOS `NSTextInputClient`
//! `markedText` + `CompositionChange` + `KeyEvent.is_composing`) and ADR 115
//! ghost input prediction state machine.
//!
//! Core invariant:
//! While `composing == true` or `marked_text` is non-empty, pressing `Enter` MUST
//! only confirm the IME candidate and MUST NEVER trigger message submission.
//! Once composition ends (`composing == false` and `marked_text` empty), `Enter`
//! submits while `Shift+Enter` inserts a newline.

#![forbid(unsafe_code)]

use crate::rpc::InputPredictionCandidate;
use nsh_core::prelude::Composition;

/// Deterministic IME composition state machine protecting Composer & Decision Gate
/// inputs from accidental CJK Enter submission across macOS, Windows, and Linux.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImeCompositionGuard {
    pub composing: bool,
    pub marked_text: String,
    /// Monotonic epoch timestamp (ms) when the most recent composition ended,
    /// guarding against synthetic post-composition Enter events on the same tick.
    pub last_commit_ms: Option<u64>,
}

/// Grace window after composition end where a trailing Enter keydown from the
/// same OS IME confirmation tick is still absorbed rather than submitted.
pub const IME_POST_COMMIT_GRACE_MS: u64 = 40;

impl ImeCompositionGuard {
    pub fn new() -> Self {
        Self::default()
    }

    /// Updates state from a native `CompositionChange` event (macOS `NSTextInputClient`,
    /// Win32 TSF/IMM, GTK4 IMContext, or `nsh_testing::Headless::compose`).
    pub fn on_composition_change(&mut self, comp: &Composition, now_ms: u64) {
        let was_composing = self.composing || !self.marked_text.is_empty();
        self.composing = comp.composing;
        self.marked_text = if comp.composing {
            comp.text.clone()
        } else {
            String::new()
        };
        if was_composing && !comp.composing {
            self.last_commit_ms = Some(now_ms);
        }
    }

    /// Directly synchronizes marked text state (for explicit `NSTextInputClient` checks).
    pub fn set_marked_text(&mut self, marked: Option<&str>, now_ms: u64) {
        let was_composing = self.composing || !self.marked_text.is_empty();
        match marked.filter(|s| !s.is_empty()) {
            Some(text) => {
                self.composing = true;
                self.marked_text = text.to_owned();
            }
            None => {
                self.composing = false;
                self.marked_text.clear();
                if was_composing {
                    self.last_commit_ms = Some(now_ms);
                }
            }
        }
    }

    /// Returns `true` when an IME composition is active (either via `composing` flag
    /// or non-empty `marked_text`).
    pub fn is_composing(&self) -> bool {
        self.composing || !self.marked_text.is_empty()
    }

    /// Decides whether pressing `Enter` should submit the composer draft.
    /// Strictly returns `false` if:
    /// - `shift_held` is true (`Shift+Enter` always inserts a newline);
    /// - `event_is_composing` is true (`KeyEvent::is_composing`);
    /// - `self.is_composing()` is true (`CompositionChange` / `markedText` active);
    /// - `now_ms` falls within the same-tick post-commit grace window.
    pub fn should_submit_on_enter(
        &self,
        shift_held: bool,
        event_is_composing: bool,
        now_ms: u64,
    ) -> bool {
        if shift_held || event_is_composing || self.is_composing() {
            return false;
        }
        if let Some(commit_ms) = self.last_commit_ms
            && now_ms.saturating_sub(commit_ms) < IME_POST_COMMIT_GRACE_MS
        {
            return false;
        }
        true
    }

    /// Resets composition state cleanly (e.g. when switching Bots or clearing composer).
    pub fn reset(&mut self) {
        self.composing = false;
        self.marked_text.clear();
        self.last_commit_ms = None;
    }
}

/// ADR 115 ghost input prediction state with `Tab` accept and `Esc`/edit/blur cancel.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GhostPredictionState {
    pub candidate: Option<InputPredictionCandidate>,
    pub draft_version: i64,
}

impl GhostPredictionState {
    pub fn set_candidate(&mut self, cand: InputPredictionCandidate) {
        if cand.draft_version == self.draft_version && !cand.text.is_empty() {
            self.candidate = Some(cand);
        }
    }

    pub fn on_draft_changed(&mut self) -> i64 {
        self.draft_version = self.draft_version.saturating_add(1);
        self.candidate = None;
        self.draft_version
    }

    pub fn dismiss(&mut self) {
        self.candidate = None;
    }

    pub fn preview_text(&self) -> Option<&str> {
        self.candidate.as_ref().map(|c| c.text.as_str())
    }

    /// Applies the active ghost prediction (`Tab`) and clears it.
    pub fn accept(&mut self, current_draft: &str) -> Option<String> {
        let cand = self.candidate.take()?;
        self.draft_version = self.draft_version.saturating_add(1);
        if cand.kind == "continuation" {
            Some(format!("{current_draft}{}", cand.text))
        } else if current_draft.trim().is_empty() {
            Some(cand.text)
        } else {
            Some(format!("{current_draft}{}", cand.text))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cjk_ime_guard_blocks_enter_during_composition_and_allows_after_commit() {
        let mut guard = ImeCompositionGuard::new();
        assert!(guard.should_submit_on_enter(false, false, 100));
        assert!(!guard.should_submit_on_enter(true, false, 100));

        // macOS NSTextInputClient starts pinyin composition (`nihao`)
        let mut comp_start = Composition::default();
        comp_start.composing = true;
        comp_start.text = "ni'hao".to_owned();
        guard.on_composition_change(&comp_start, 200);
        assert!(guard.is_composing());
        assert!(
            !guard.should_submit_on_enter(false, false, 210),
            "Enter during CJK preedit MUST NOT submit"
        );
        assert!(
            !guard.should_submit_on_enter(false, true, 210),
            "Enter with KeyEvent.is_composing=true MUST NOT submit"
        );

        // User presses Enter to commit candidate `你好` at t=250
        let mut comp_end = Composition::default();
        comp_end.composing = false;
        comp_end.text = String::new();
        guard.on_composition_change(&comp_end, 250);
        assert!(!guard.is_composing());
        // Same-tick synthetic Enter at t=260 is still absorbed
        assert!(!guard.should_submit_on_enter(false, false, 260));
        // Next intentional Enter at t=320 submits cleanly
        assert!(guard.should_submit_on_enter(false, false, 320));
        // Shift+Enter never submits
        assert!(!guard.should_submit_on_enter(true, false, 320));
    }

    #[test]
    fn macos_marked_text_guard_blocks_submission_while_non_empty() {
        let mut guard = ImeCompositionGuard::new();
        guard.set_marked_text(Some("zhongwen"), 500);
        assert!(guard.is_composing());
        assert!(!guard.should_submit_on_enter(false, false, 520));

        guard.set_marked_text(None, 550);
        assert!(!guard.is_composing());
        assert!(guard.should_submit_on_enter(false, false, 620));
    }

    #[test]
    fn ghost_prediction_accepts_on_tab_and_cancels_on_esc_or_edit() {
        let mut pred = GhostPredictionState::default();
        let ver = pred.on_draft_changed();
        pred.set_candidate(InputPredictionCandidate {
            request_id: "r1".to_owned(),
            kind: "continuation".to_owned(),
            text: "并补充边界回归测试。".to_owned(),
            draft_version: ver,
        });
        assert_eq!(pred.preview_text(), Some("并补充边界回归测试。"));

        let accepted = pred.accept("请实现离线沙箱").expect("accepted");
        assert_eq!(accepted, "请实现离线沙箱并补充边界回归测试。");
        assert!(pred.preview_text().is_none());

        // Stale prediction for old draft version is ignored
        pred.set_candidate(InputPredictionCandidate {
            request_id: "r2".to_owned(),
            kind: "next_turn".to_owned(),
            text: "stale".to_owned(),
            draft_version: ver,
        });
        assert!(pred.preview_text().is_none());

        // Dismiss clears active suggestion
        let v2 = pred.on_draft_changed();
        pred.set_candidate(InputPredictionCandidate {
            request_id: "r3".to_owned(),
            kind: "next_turn".to_owned(),
            text: "继续推进下一步".to_owned(),
            draft_version: v2,
        });
        pred.dismiss();
        assert!(pred.preview_text().is_none());
    }
}
