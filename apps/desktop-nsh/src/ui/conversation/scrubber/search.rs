//! Native inputs handle ordinary keys before the enclosing view's key-down
//! handler. Bind shortcuts only while the relevant field owns the keyboard.
//! The NSH keymap suspends these bindings during IME composition.
use super::ScrubberLensState;
use crate::ui::airspace::OverlayAirspaceCoordinator;
use nsh_core::{
    element::{KeyOptions, element_ref, on_key_with},
    keymap::When,
    prelude::*,
};

#[derive(Clone, Copy)]
pub(crate) struct ChatSearch {
    pub(super) open: Signal<bool>,
    pub(super) field: ElementRef,
    pub(super) button: ElementRef,
    editor: ElementRef,
    from_editor: Signal<bool>,
    airspace: OverlayAirspaceCoordinator,
}

impl ChatSearch {
    pub(crate) fn new(editor: ElementRef, airspace: OverlayAirspaceCoordinator) -> Self {
        let search = Self {
            open: signal(false),
            field: element_ref(),
            button: element_ref(),
            editor,
            from_editor: signal(false),
            airspace,
        };
        let editing = focused(editor);
        effect(move || {
            if editing.get() && !airspace.is_active() {
                on_key_with(
                    "mod+f",
                    KeyOptions {
                        for_focus: true,
                        ..Default::default()
                    },
                    move |_| search.show(true),
                );
            }
        });
        search
    }

    pub(crate) fn show(self, from_editor: bool) {
        if self.airspace.is_active() {
            return;
        }
        self.from_editor.set(from_editor);
        if self.open.get_untracked() {
            self.field.focus();
        } else {
            self.open.set(true);
        }
    }

    pub(super) fn bind_field(
        self,
        lens: ScrubberLensState,
        step: impl Fn(bool) + Copy + 'static,
        close: impl Fn() + Copy + 'static,
    ) {
        let editing = focused(self.field);
        effect(move || {
            if !self.open.get() || !editing.get() || self.airspace.is_active() {
                return;
            }
            let options = KeyOptions {
                when: When::Always,
                for_focus: true,
                ..Default::default()
            };
            on_key_with("enter", options, move |_| step(true));
            on_key_with("shift+enter", options, move |_| step(false));
            on_key_with("escape", options, move |_| {
                if lens.active() {
                    lens.dismiss();
                    return;
                }
                close();
                if self.from_editor.get_untracked() || self.button.node().is_none() {
                    self.editor.focus();
                } else {
                    self.button.focus();
                }
            });
        });
    }
}

fn focused(field: ElementRef) -> Signal<bool> {
    let active = signal(false);
    field.on_focus_in(move || active.set(true));
    field.on_focus_out(move || active.set(false));
    active
}
