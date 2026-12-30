//! The transport can be connected before the conditional preferences read.
//! Keep direct-write pages in their read state until the editor has a basis.
//! A reload only reads. No click is replayed against an unseen version.
use super::*;
use crate::state_wave4::edits::PreferenceCapability;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Status {
    Loading,
    Offline,
    Unsupported,
    Unauthorized,
    ReadFailed,
}

fn required(section: SettingsSection) -> &'static [&'static str] {
    match section {
        SettingsSection::Appearance => &[
            "appearance.mode",
            "appearance.diffStyle",
            "appearance.chatAmbientStyle",
            "appearance.chatAmbientFlow",
            "appearance.glassOpacity",
            "appearance.bodyFontSize",
            "appearance.codeFontSize",
        ],
        SettingsSection::Shortcuts => &["shortcuts.*", "emergencyStopHotkey"],
        _ => &[],
    }
}

/// Only for isolated presentation snapshots. Never fill a live bridge's read,
/// including settings-proof and follow-system, which exercise the real Core.
#[doc(hidden)]
pub fn prepare_frozen_preference_controls(s: &mut RuntimeSnapshot) {
    s.edits.source.generation = s.generation;
    s.edits.source.connection = 1;
    s.edits.preference_capability = PreferenceCapability::Conditional;
    for section in [SettingsSection::Appearance, SettingsSection::Shortcuts] {
        for &field in required(section) {
            s.edits
                .revisions
                .insert(field.into(), "visual-fixture".into());
        }
    }
}

pub(super) fn status(s: &RuntimeSnapshot, section: SettingsSection) -> Option<Status> {
    let fields = required(section);
    if fields.is_empty() {
        return None;
    }
    if !s.connected || s.reconnecting {
        return Some(Status::Offline);
    }
    let edits = &s.edits;
    Some(match edits.preference_capability {
        PreferenceCapability::Unknown => Status::Loading,
        PreferenceCapability::Unauthorized => Status::Unauthorized,
        PreferenceCapability::LegacyUnsupported => Status::Unsupported,
        PreferenceCapability::ReadFailed => Status::ReadFailed,
        PreferenceCapability::Conditional => {
            if edits.source.connection == 0 || edits.source.generation != s.generation {
                return Some(Status::Loading);
            }
            if fields
                .iter()
                .all(|field| edits.revisions.get(*field).is_some_and(|r| !r.is_empty()))
            {
                return None;
            }
            Status::ReadFailed
        }
    })
}

pub(super) fn notice(theme: Signal<FrostTheme>, zh: bool, status: Status) -> View {
    let (cn, en) = match status {
        Status::Loading => ("正在读取设置…", "Loading settings…"),
        Status::Offline => (
            "连接中断，恢复连接后可修改设置。",
            "Reconnect before changing settings.",
        ),
        Status::Unsupported => (
            "请更新本地服务后再修改设置。",
            "Update Core to change settings.",
        ),
        Status::Unauthorized => (
            "请恢复授权后刷新设置。",
            "Restore access and refresh settings.",
        ),
        Status::ReadFailed => (
            "未能读取完整设置，请重新读取。",
            "Settings are incomplete. Refresh to try again.",
        ),
    };
    let refresh = use_context::<crate::ui::shell_wave4::SettingsDispatch>();
    view()
        .test_id("settings-readiness")
        .w_full()
        .flex_row()
        .gap(px(8.))
        .items_center()
        .child(
            text(if zh { cn } else { en })
                .flex_1()
                .min_w_0()
                .text_size(px(crate::ui::theme::FONT_SIZE_META))
                .text_color(move || theme.get().palette().graphite_soft),
        )
        .when_some(refresh, |v, read| {
            v.child(
                secondary_button(
                    theme,
                    if zh { "重新读取" } else { "Refresh" },
                    None,
                    move || (read.0)(crate::state::AppCommand::RefreshSettings),
                )
                .test_id("settings-read-retry"),
            )
        })
}

#[test]
fn settings_writers_require_current_source_and_their_own_fields() {
    use SettingsSection::{Appearance, Shortcuts};
    let mut s = RuntimeSnapshot {
        connected: true,
        generation: 4,
        ..Default::default()
    };
    assert_eq!(status(&s, Appearance), Some(Status::Loading));
    assert_eq!(status(&s, Shortcuts), Some(Status::Loading));
    assert_eq!(status(&s, SettingsSection::General), None);
    prepare_frozen_preference_controls(&mut s);
    assert_eq!(status(&s, Appearance), None);
    assert_eq!(status(&s, Shortcuts), None);
    s.edits.revisions.remove("shortcuts.*");
    assert_eq!(status(&s, Shortcuts), Some(Status::ReadFailed));
    assert_eq!(status(&s, Appearance), None);
    s.reconnecting = true;
    assert_eq!(status(&s, Appearance), Some(Status::Offline));
    s.reconnecting = false;
    s.generation += 1;
    assert_eq!(status(&s, Appearance), Some(Status::Loading));
    for (capability, reason) in [
        (PreferenceCapability::Unauthorized, Status::Unauthorized),
        (PreferenceCapability::LegacyUnsupported, Status::Unsupported),
        (PreferenceCapability::ReadFailed, Status::ReadFailed),
    ] {
        s.edits.preference_capability = capability;
        assert_eq!(status(&s, Appearance), Some(reason));
    }
}
