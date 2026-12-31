//! A folder selection never passes through a file-content picker.
use super::*;
use crate::ui::{
    drafts::Resident,
    native_menu::{Anchor, Item, show},
};

pub(super) fn button(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    airspace: OverlayAirspaceCoordinator,
    owner: Option<Resident>,
    files: Signal<Vec<ComposerAttachmentPayload>>,
    notice: Signal<Option<&'static str>>,
) -> View {
    let anchor = nsh_core::element::element_ref();
    let open = signal(false);
    let zh = strings.locale.is_zh();
    icon_button(
        theme,
        PeerIconName::Plus,
        15.,
        30.,
        strings.composer_add_attachment,
        move || open.get(),
        move || {
            let Some(owner) = owner.clone() else {
                notice.set(Some(crate::state::send_check::unsupported(zh)));
                return;
            };
            let Some(point) = owner.point() else {
                notice.set(Some(crate::state::send_check::unsupported(zh)));
                return;
            };
            let choice = |folders: bool, label: &'static str| {
                let owner = owner.clone();
                let point = point.clone();
                Some(Item::new(label, move || {
                    let owner = owner.clone();
                    let point = point.clone();
                    spawn(async move {
                        if !owner.bridge.unchanged(&point, false) {
                            return;
                        }
                        let selection = if folders {
                            file_dialog().open_folders().await
                        } else {
                            file_dialog().open_files().await
                        };
                        if files.try_get().is_none() || !owner.bridge.unchanged(&point, false) {
                            return;
                        }
                        let Ok(paths) = selection else {
                            let _ = notice.try_set(Some(if zh {
                                "无法打开选择器，也可以直接拖入。"
                            } else {
                                "Picker unavailable. You can also drag and drop."
                            }));
                            return;
                        };
                        if paths.is_empty() {
                            return;
                        }
                        let (picked, err) =
                            attachments::attachments_from_local_paths(&paths, "pick");
                        if folders
                            && (picked.len() != paths.len()
                                || picked
                                    .iter()
                                    .any(|p| p.kind != crate::rpc::AttachmentKind::Folder))
                        {
                            let _ = notice.try_set(Some(attachment_error_message(
                                "FOLDER_REFERENCE_UNAVAILABLE",
                                strings,
                            )));
                            return;
                        }
                        let _ =
                            notice.try_set(err.map(|code| attachment_error_message(code, strings)));
                        if !picked.is_empty() {
                            stage_local_attachments(Some(&owner), &picked, files, notice, strings);
                        }
                    });
                }))
            };
            let items = vec![
                choice(
                    false,
                    if zh {
                        "添加文件或图片"
                    } else {
                        "Add files or images"
                    },
                ),
                choice(
                    true,
                    if zh {
                        "引用文件夹（按需只读）"
                    } else {
                        "Reference folders (read on demand)"
                    },
                ),
            ];
            if show(
                airspace,
                "composer-attachments".into(),
                Anchor::Button(anchor),
                items,
                move || {
                    open.try_set(false);
                },
            ) {
                open.set(true);
            }
        },
    )
    .element_ref(&anchor)
    .test_id("composer-attach")
}
