//! The OS preference, the user's selection and the resolved palette are distinct.
//! A previous explicit AppKit override is not a system color-scheme reading.
use crate::{rpc::SettingsAppearanceMode as Mode, state::RuntimeSnapshot, ui::theme::FrostTheme};
use nsh_core::{platform::Appearance, prelude::*};

pub(crate) fn resolve(mode: Mode, os_dark: bool) -> FrostTheme {
    match mode {
        Mode::Dark => FrostTheme::Obsidian,
        Mode::Light => FrostTheme::Paper,
        Mode::System if os_dark => FrostTheme::Obsidian,
        Mode::System => FrostTheme::Paper,
    }
}

#[derive(Default, Clone, Copy, PartialEq)]
struct Choice {
    seq: u64,
    pending: Option<Mode>,
}
impl Choice {
    fn select(&mut self, mode: Mode) {
        self.seq += 1;
        self.pending = Some(mode);
    }
    fn visible(self, saved: Mode, ack: u64) -> Mode {
        self.pending.filter(|_| ack < self.seq).unwrap_or(saved)
    }
    fn reset_for_source_change(
        self,
        prev: crate::state_wave4::edits::Source,
        next: crate::state_wave4::edits::Source,
        ack: u64,
    ) -> Self {
        let client_switched = prev.client != 0 && next.client != 0 && prev.client != next.client;
        Self {
            seq: if client_switched {
                ack
            } else {
                self.seq.max(ack)
            },
            pending: None,
        }
    }
}
#[derive(Clone, Copy)]
pub(crate) struct Selection(Signal<Choice>);
impl Selection {
    pub fn select(self, mode: Mode) -> u64 {
        let mut seq = 0;
        self.0.update(|s| {
            s.select(mode);
            seq = s.seq;
        });
        seq
    }
    pub fn toggle(
        self,
        fallback: FrostTheme,
        saved: Mode,
        ack: u64,
        live_ready: bool,
    ) -> (Mode, u64) {
        let choice = self.0.get_untracked();
        let is_dark = if !live_ready && choice.pending.is_none() {
            fallback.is_dark()
        } else {
            let current = choice.visible(saved, ack);
            let os_dark = current == Mode::System && crate::platform::system_dark(dark());
            resolve(current, os_dark).is_dark()
        };
        let next = if is_dark { Mode::Light } else { Mode::Dark };
        let seq = self.select(next);
        (next, seq)
    }
    pub fn seq(self) -> u64 {
        self.0.get_untracked().seq
    }
}
pub(crate) fn mount(
    theme: Signal<FrostTheme>,
    snapshot: Signal<RuntimeSnapshot>,
    live: bool,
) -> Selection {
    let selection = Selection(signal(Choice {
        seq: snapshot.with_untracked(|s| s.appearance_seq),
        pending: None,
    }));
    provide_context(selection);
    let origin = signal(snapshot.with_untracked(|s| s.edits.source));
    let saved = computed(move || {
        snapshot.with(|s| {
            (
                s.ready,
                s.settings_state.appearance_mode,
                s.appearance_seq,
                s.edits.source,
            )
        })
    });
    effect(move || {
        let (ready, mode, ack, source) = saved.get();
        let prev = origin.get_untracked();
        if source != prev {
            // Reset stale pending previews across BOTH client switches and
            // same-client disconnect/reconnect transitions after initial attach.
            // Never regress Choice.seq on same-client transitions so a late
            // pre-disconnect settlement cannot cancel a newer post-reconnect preview.
            let attached = prev.client != 0 || prev.connection != 0 || prev.attachment != 0;
            if attached {
                let current = selection.0.get_untracked();
                selection
                    .0
                    .set(current.reset_for_source_change(prev, source, ack));
            }
            origin.set(source);
        }
        let choice = selection.0.get();
        if !(live && ready) && choice.pending.is_none() {
            set_color_scheme(if theme.get().is_dark() {
                Appearance::Dark
            } else {
                Appearance::Light
            });
            return;
        }
        let mode = choice.visible(mode, ack);
        // NSH invalidates dark() on OS changes once the override is released.
        // Consult the global preference even during the first, still overridden event.
        let os_dark = mode == Mode::System && crate::platform::system_dark(dark());
        let palette = resolve(mode, os_dark);
        if super::surface_effects::capture() {
            eprintln!(
                "preference={mode:?} resolved={palette:?} seq={} ack={ack}",
                choice.seq
            );
        }
        if theme.get_untracked() != palette {
            theme.set(palette);
        }
        set_color_scheme(match mode {
            Mode::Light => Appearance::Light,
            Mode::Dark => Appearance::Dark,
            Mode::System => Appearance::System,
        });
    });
    selection
}
#[test]
fn immediate_system_and_late_replies() {
    use Mode::*;
    for os in [false, true] {
        let want = if os {
            FrostTheme::Obsidian
        } else {
            FrostTheme::Paper
        };
        let mut choice = Choice::default();
        let opposite = if os { Light } else { Dark };
        choice.select(opposite);
        assert_ne!(resolve(choice.visible(System, 0), os), want);
        choice.select(System);
        assert_eq!(resolve(choice.visible(opposite, 1), os), want);
        for mode in [Light, Dark, System, Dark, System] {
            choice.select(mode);
        }
        for (ack, mode) in [(6, Dark), (3, Light), (5, System), (4, Dark), (7, System)] {
            assert_eq!(resolve(choice.visible(mode, ack), os), want);
        }
        assert_ne!(resolve(choice.visible(System, 7), !os), want);
    }
}

#[test]
fn failed_settle_releases_preview_and_back_to_back_toggle_alternates() {
    use Mode::*;
    // Failed op advancing ack to seq releases pending back to confirmed saved mode,
    // while a newer pending seq > ack stays visible.
    let mut choice = Choice::default();
    choice.select(Dark); // seq = 1
    assert_eq!(choice.visible(Light, 0), Dark);
    assert_eq!(choice.visible(Light, 1), Light);
    choice.select(Dark); // seq = 2
    choice.select(Light); // seq = 3
    assert_eq!(choice.visible(Dark, 2), Light);
    assert_eq!(choice.visible(Dark, 3), Dark);
}

#[test]
fn same_client_source_change_never_regresses_seq_and_blocks_late_settle() {
    use crate::state_wave4::edits::Source;
    use Mode::*;

    let s1 = Source {
        client: 1,
        connection: 1,
        generation: 1,
        attachment: 0,
    };
    let s_disc = Source {
        client: 1,
        connection: 0,
        generation: 1,
        attachment: 0,
    };
    let s2 = Source {
        client: 1,
        connection: 2,
        generation: 2,
        attachment: 0,
    };
    let s_other = Source {
        client: 2,
        connection: 1,
        generation: 1,
        attachment: 0,
    };

    // Fast reconnect before pre-disconnect write settles (ack=0): seq must NOT regress to 0.
    let mut choice = Choice::default();
    choice.select(Dark); // seq = 1 on conn 1
    assert_eq!(choice.seq, 1);
    choice = choice.reset_for_source_change(s1, s2, 0);
    assert_eq!(choice.seq, 1);
    assert_eq!(choice.pending, None);
    choice.select(Light); // seq = 2 on conn 2
    assert_eq!(choice.seq, 2);
    // Late conn 1 settlement arrives with ack=1: must NOT cancel conn 2 preview (seq=2).
    assert_eq!(choice.visible(Dark, 1), Light);
    // Conn 2 settles with ack=2: preview releases cleanly to confirmed mode.
    assert_eq!(choice.visible(Light, 2), Light);

    // Same-client disconnect when ack > seq (post-commit disconnect): seq advances to ack (no seq < ack inversion).
    let behind = Choice {
        seq: 0,
        pending: None,
    };
    let caught_up = behind.reset_for_source_change(s1, s_disc, 1);
    assert_eq!(caught_up.seq, 1);
    assert_eq!(caught_up.pending, None);
    let reconnected = caught_up.reset_for_source_change(s_disc, s2, 1);
    assert_eq!(reconnected.seq, 1);
    assert_eq!(reconnected.pending, None);

    // Distinct client switch resets seq cleanly to the new client's ack.
    let switched = reconnected.reset_for_source_change(s2, s_other, 0);
    assert_eq!(switched.seq, 0);
    assert_eq!(switched.pending, None);
}
