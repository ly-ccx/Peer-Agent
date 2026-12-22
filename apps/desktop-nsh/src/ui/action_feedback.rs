//! Non-blocking feedback for native menus and workbench commands.
use super::workbench::open_target::OpenTargetSelection;
use crate::state::RuntimeBridge;
use nsh_core::{
    element::{
        ClipboardWrite,
        desktop::{MenuItem, popup_menu},
    },
    prelude::*,
};
use std::{rc::Rc, sync::Arc};

pub(super) fn notice(b: &RuntimeBridge, zh: &str, en: &str) {
    b.update_snapshot(|s| {
        s.command_error = Some(if s.locale.starts_with("zh") { zh } else { en }.into())
    })
}
pub(super) fn copy(b: Arc<RuntimeBridge>, value: String) {
    let write = set_clipboard_text(value.clone());
    let _job = spawn(async move {
        let ok = match write.await {
            ClipboardWrite::Written => true,
            ClipboardWrite::Requested => clipboard_text().await == value,
            _ => false,
        };
        if ok {
            notice(&b, "已复制到剪贴板", "Copied to clipboard")
        } else {
            notice(&b, "复制失败，请重试", "Copy failed. Try again.")
        }
    });
}
pub(super) fn link(b: Arc<RuntimeBridge>) -> Rc<dyn Fn(String)> {
    Rc::new(move |url| {
        let zh = b.snapshot().locale.starts_with("zh");
        let Ok(link) = reqwest::Url::parse(&url) else {
            return notice(&b, "无法识别链接", "Invalid link");
        };
        if !matches!(link.scheme(), "http" | "https") || link.host_str().is_none() {
            return notice(&b, "不支持此类链接", "Unsupported link");
        }
        // Display the destination. Never grant the sandbox openURL access.
        let bridge = b.clone();
        let label = if zh { "复制链接" } else { "Copy link" };
        let entries = vec![
            MenuItem::new(link.host_str().unwrap()).disabled(true),
            MenuItem::new(label).on_select(move || copy(bridge.clone(), url.clone())),
        ];
        let _job = spawn(async move {
            popup_menu(entries).await;
        });
    })
}
pub(super) fn open_target(b: Arc<RuntimeBridge>) -> Rc<dyn Fn(OpenTargetSelection)> {
    use crate::platform::editors::{launch_in_editor, reveal_in_file_manager};
    Rc::new(move |selection| {
        let result = match selection {
            OpenTargetSelection::OpenInEditor { editor_id, path }
            | OpenTargetSelection::OpenParentInEditor { editor_id, path } => {
                launch_in_editor(Some(&editor_id), &path).map(|_| ())
            }
            OpenTargetSelection::Reveal { path } => reveal_in_file_manager(&path),
            OpenTargetSelection::CopyPath { path } => return copy(b.clone(), path),
        };
        if result.is_err() {
            notice(
                &b,
                "打开失败，请检查路径和应用",
                "Could not open. Check the path and the selected app.",
            )
        }
    })
}
