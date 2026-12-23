//! Non-blocking feedback for native menus and workbench commands.
use super::{controls::feedback::NoticeTone, workbench::open_target::OpenTargetSelection};
use crate::state::RuntimeBridge;
use nsh_core::{element::ClipboardWrite, prelude::*};
use std::{rc::Rc, sync::Arc};

pub(super) fn notice(b: &RuntimeBridge, zh: &str, en: &str) {
    b.push_notice_localized(NoticeTone::Warning, zh, en);
}
pub(super) fn notice_success(b: &RuntimeBridge, zh: &str, en: &str) {
    b.push_notice_localized(NoticeTone::Success, zh, en);
}
pub(super) fn copy(b: Arc<RuntimeBridge>, value: String) {
    copy_with_feedback(b, value, None);
}
pub(super) fn copy_with_feedback(
    b: Arc<RuntimeBridge>,
    value: String,
    local: Option<Signal<bool>>,
) {
    let write = set_clipboard_text(value.clone());
    let _job = spawn(async move {
        let ok = match write.await {
            ClipboardWrite::Written => true,
            ClipboardWrite::Requested => clipboard_text().await == value,
            _ => false,
        };
        if let Some(feedback) = local
            && ok
        {
            if feedback.try_set(true) {
                nsh_core::element::timer(std::time::Duration::from_millis(1500)).await;
                feedback.try_set(false);
            }
        } else if ok {
            notice_success(&b, "已复制到剪贴板", "Copied to clipboard")
        } else {
            b.push_notice_localized(
                NoticeTone::Error,
                "复制未成功，可手动选中文本复制。",
                "Copy didn't finish. Select the text to copy manually.",
            )
        }
    });
}
#[derive(Clone)]
pub(super) struct LocalLink(pub Rc<dyn Fn(String)>);
pub(super) fn link(b: Arc<RuntimeBridge>) -> Rc<dyn Fn(String)> {
    routed_link(b, use_context::<LocalLink>())
}
pub(super) fn routed_link(b: Arc<RuntimeBridge>, local: Option<LocalLink>) -> Rc<dyn Fn(String)> {
    Rc::new(move |url| {
        let Some(link) = reqwest::Url::parse(&url)
            .ok()
            .filter(|link| matches!(link.scheme(), "http" | "https") && link.host_str().is_some())
        else {
            if let Some(route) = &local {
                return route.0(url);
            }
            return notice(
                &b,
                "当前窗口无法打开本地链接，请在工作台中打开。",
                "No workspace is bound to this conversation.",
            );
        };
        let open = nsh_core::element::open_url(link.to_string());
        let bridge = b.clone();
        let _job = spawn(async move {
            if !open.await {
                notice(
                    &bridge,
                    "无法打开浏览器，请检查默认浏览器设置。",
                    "Cannot open the default browser.",
                )
            }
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
