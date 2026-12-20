//! Multi-Bot Group Chat surfaces:
//! - Group thread stream & `@mention` Composer (`group_thread.rs`)
//! - Borderless `@mention` autocomplete picker (`mention_picker.rs`)
//! - 2–6 Bot Group Create/Edit modal (`group_editor.rs`)

#![forbid(unsafe_code)]

pub mod group_editor;
pub mod group_thread;
pub mod mention_picker;
