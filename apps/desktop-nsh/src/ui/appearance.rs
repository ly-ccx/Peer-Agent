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
}
#[derive(Clone, Copy)]
pub(crate) struct Selection(Signal<Choice>);
impl Selection {
    pub fn select(self, mode: Mode) {
        self.0.update(|s| s.select(mode));
    }
    pub fn seq(self) -> u64 {
        self.0.get_untracked().seq
    }
}
pub(crate) fn mount(theme: Signal<FrostTheme>, snapshot: Signal<RuntimeSnapshot>, live: bool) {
    let selection = Selection(signal(Choice {
        seq: snapshot.with_untracked(|s| s.appearance_seq),
        pending: None,
    }));
    provide_context(selection);
    let origin = signal(snapshot.with_untracked(|s| s.edits.source.client));
    let saved = computed(move || {
        snapshot.with(|s| {
            (
                s.ready,
                s.settings_state.appearance_mode,
                s.appearance_seq,
                s.edits.source.client,
            )
        })
    });
    effect(move || {
        let (ready, mode, ack, client) = saved.get();
        if client != 0 && client != origin.get_untracked() {
            if origin.get_untracked() != 0 {
                selection.0.set(Choice {
                    seq: ack,
                    pending: None,
                });
            }
            origin.set(client);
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
