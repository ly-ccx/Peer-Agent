//! A native editor consumes arrows, Tab and Return before ordinary key-down
//! handlers. Install exact NSH bindings only for the focused editor and its
//! open choices. Losing focus, dismissal or unmount drops the registrations.
//! NSH suspends the keymap during IME composition.
use nsh_core::{
    element::{KeyOptions, on_key_with},
    keymap::When,
    prelude::*,
};

pub(crate) fn focused_keys(
    field: ElementRef,
    enabled: impl Fn() -> bool + 'static,
    bind: impl Fn(KeyOptions) + 'static,
) {
    let focused = signal(false);
    field.on_focus_in(move || focused.set(true));
    field.on_focus_out(move || focused.set(false));
    effect(move || {
        if focused.get() && enabled() {
            bind(KeyOptions {
                when: When::Always,
                for_focus: true,
                ..Default::default()
            });
        }
    });
}

/// Both keyboard and pointer selection must refer to the rendered list.
pub(crate) fn choice_arrows(options: KeyOptions, index: Signal<usize>, count: usize) {
    if count == 0 {
        return;
    }
    let options = KeyOptions {
        repeat: true,
        ..options
    };
    on_key_with("down", options, move |_| {
        index.update(|i| *i = ((*i).min(count - 1) + 1) % count);
    });
    on_key_with("up", options, move |_| {
        index.update(|i| {
            *i = if *i == 0 {
                count - 1
            } else {
                (*i).min(count - 1) - 1
            }
        });
    });
}
