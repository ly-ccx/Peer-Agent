//! Both Worker docks keep inline images in the same edit as their text.
//! File locators and incomplete selections never become partial messages.
use super::*;
use crate::ui::composer::attachments::{
    MAX_IMAGE_ATTACHMENT_BYTES, attachments_from_paste, composer_attachments_strip,
};
use nsh_core::element::{Input, element_ref};

impl WorkerEditor {
    pub(super) fn with_images(
        &self,
        body: View,
        field: Input,
        theme: Signal<FrostTheme>,
        draft: Memo<Draft>,
        readable: Memo<bool>,
        zh: bool,
    ) -> (View, Input) {
        let owner = self.clone();
        let editor = element_ref();
        let field = field
            .element_ref(&editor)
            .paste_behavior(nsh_core::PasteBehavior::Report)
            .paste_max_size(MAX_IMAGE_ATTACHMENT_BYTES)
            .on_paste(move |event: &PasteEvent| {
                if !readable.get_untracked()
                    || !draft.with_untracked(|d| d.instance == owner.instance)
                {
                    return;
                }
                if !event.files.is_empty() || !event.uris.is_empty() || !event.too_large.is_empty()
                {
                    let mut accepted = false;
                    owner.update(|row| {
                        if row.mode == Mode::Worker
                            && !event.files.is_empty()
                            && event.uris.is_empty()
                            && event.too_large.is_empty()
                            && event.files.iter().all(|f| {
                                f.len == f.data.len() as u64 && f.len <= MAX_IMAGE_ATTACHMENT_BYTES
                            })
                        {
                            let (new, large) = attachments_from_paste(event, "worker");
                            if !large && new.len() == event.files.len() && row.append_images(new) {
                                accepted = true;
                                return;
                            }
                        }
                        row.status = if zh {
                            "未粘贴，请在子线程中使用完整的 PNG 或 WebP 图片。"
                        } else {
                            "Nothing pasted. Use complete PNG or WebP images in the worker."
                        }
                        .into();
                    });
                    if !accepted {
                        return;
                    }
                }
                if !event.text.is_empty() {
                    editor.insert_text(event.text.clone());
                }
            });
        let remove = self.clone();
        let body = body.child(dynamic(move || {
            if !readable.get() {
                return view();
            }
            let row = draft.get();
            if row.instance != remove.instance || row.mode != Mode::Worker {
                return view();
            }
            let owner = remove.clone();
            composer_attachments_strip(
                theme,
                zh,
                &row.files,
                Rc::new(move |index, expected| {
                    if readable.get_untracked() {
                        owner.update(|d| {
                            if d.revision == row.revision && d.files.get(index) == Some(expected) {
                                d.remove_image(index);
                            }
                        });
                    }
                }),
            )
        }));
        (body, field)
    }
}
