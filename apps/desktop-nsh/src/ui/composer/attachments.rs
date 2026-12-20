//! Composer QuoteChip & Attachment pipeline:
//! - Native file/image picker (`pick_files` / `pick_images`),
//! - Drag-and-drop files/folders (`FileDropEvent`),
//! - Clipboard screenshot & file-list paste (`PasteEvent` + `clipboard_image`),
//! - Strict 48 MiB (`MAX_ATTACHMENT_BYTES`) guard,
//! - Borderless Frost v2 `QuoteChip` & attachment preview chips.

#![forbid(unsafe_code)]

use std::{path::Path, rc::Rc};

use nsh_core::{
    element::View,
    geometry::px,
    picker::{PickedFile, PickedStatus},
    prelude::*,
};

use crate::{
    rpc::{AttachmentKind, ComposerAttachmentPayload, QuoteReference},
    ui::{
        controls::icon_button,
        i18n::UiStrings,
        icons::{PeerIconName, peer_icon},
        theme::{FONT_SIZE_MICRO, FrostTheme, RADIUS_CHIP, RADIUS_ROW},
    },
};

/// Maximum single pasted/picked image or file attachment size (48 MiB).
pub const MAX_ATTACHMENT_BYTES: u64 = 48 * 1024 * 1024;

/// Formats attachment size cleanly (`18 KB`, `2.4 MB`).
pub fn format_attachment_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{} KB", (bytes as f64 / 1024.0).ceil() as u64)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// Validates that an attachment size is within the 48 MiB ceiling.
pub fn validate_attachment_size(bytes: u64) -> bool {
    bytes <= MAX_ATTACHMENT_BYTES
}

/// Converts natively picked files (`pick_files` / `pick_images`) into
/// [`ComposerAttachmentPayload`] items while enforcing the 48 MiB guard.
pub fn attachments_from_picked_files(
    files: Vec<PickedFile>,
    id_prefix: &str,
) -> (Vec<ComposerAttachmentPayload>, bool) {
    let mut out = Vec::new();
    let mut any_too_large = false;
    for (idx, file) in files.into_iter().enumerate() {
        let len = file.len;
        if file.status != PickedStatus::Read || !validate_attachment_size(len) {
            if !validate_attachment_size(len) {
                any_too_large = true;
            }
            continue;
        }
        let kind = if file.mime.starts_with("image/") {
            AttachmentKind::Image
        } else {
            AttachmentKind::File
        };
        out.push(ComposerAttachmentPayload {
            id: format!("{id_prefix}-{idx}-{}", file.name),
            name: file.name,
            mime_type: file.mime,
            size_bytes: len,
            kind,
            local_path: (!file.relative_path.is_empty()).then_some(file.relative_path),
            data_url: None,
        });
    }
    (out, any_too_large)
}

/// Extracts image screenshots and local file paths from a native [`PasteEvent`]
/// while enforcing the 48 MiB ceiling.
pub fn attachments_from_paste(
    ev: &PasteEvent,
    id_prefix: &str,
) -> (Vec<ComposerAttachmentPayload>, bool) {
    let mut out = Vec::new();
    let mut any_too_large = !ev.too_large.is_empty();

    for (idx, file) in ev.files.iter().enumerate() {
        if !validate_attachment_size(file.len) {
            any_too_large = true;
            continue;
        }
        let kind = if file.mime.starts_with("image/") {
            AttachmentKind::Image
        } else {
            AttachmentKind::File
        };
        out.push(ComposerAttachmentPayload {
            id: format!("{id_prefix}-paste-{idx}-{}", file.name),
            name: if file.name.trim().is_empty() {
                "screenshot.png".to_owned()
            } else {
                file.name.clone()
            },
            mime_type: file.mime.clone(),
            size_bytes: file.len,
            kind,
            local_path: None,
            data_url: None,
        });
    }

    let dropped = attachments_from_drop_uris(&ev.uris, &format!("{id_prefix}-uri"));
    out.extend(dropped);

    (out, any_too_large)
}

/// Extracts local files or directories from `file://` drop/paste URIs.
pub fn attachments_from_drop_uris(
    uris: &[String],
    id_prefix: &str,
) -> Vec<ComposerAttachmentPayload> {
    let mut out = Vec::new();
    for (idx, uri) in uris.iter().enumerate() {
        let local = uri.strip_prefix("file://").unwrap_or(uri).trim();
        if local.is_empty() {
            continue;
        }
        let path = Path::new(local);
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(local)
            .to_owned();
        let is_dir = path.is_dir();
        let size_bytes = path.metadata().map(|m| m.len()).unwrap_or(0);
        if !is_dir && !validate_attachment_size(size_bytes) {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        let is_img = lower.ends_with(".png")
            || lower.ends_with(".jpg")
            || lower.ends_with(".jpeg")
            || lower.ends_with(".webp")
            || lower.ends_with(".gif");
        let kind = if is_dir {
            AttachmentKind::Folder
        } else if is_img {
            AttachmentKind::Image
        } else {
            AttachmentKind::File
        };
        let mime_type = if is_img {
            "image/png".to_owned()
        } else if is_dir {
            "inode/directory".to_owned()
        } else {
            "application/octet-stream".to_owned()
        };
        out.push(ComposerAttachmentPayload {
            id: format!("{id_prefix}-{idx}-{name}"),
            name,
            mime_type,
            size_bytes,
            kind,
            local_path: Some(local.to_owned()),
            data_url: None,
        });
    }
    out
}

/// Renders the Composer `QuoteChip` bar showing quoted sender, excerpt, locate click,
/// and borderless `Close` SVG remove button.
pub fn composer_quote_bar(
    theme: Signal<FrostTheme>,
    strings: UiStrings,
    quote: &QuoteReference,
    on_locate: Rc<dyn Fn(String)>,
    on_remove: Rc<dyn Fn()>,
) -> View {
    let p = theme.get().palette();
    let target_id = quote.message_id.clone();
    let header = if quote.sender_name.trim().is_empty() {
        quote.excerpt.clone()
    } else {
        format!("{}：{}", quote.sender_name, quote.excerpt)
    };
    let hover_bg = p.control_hover;

    view()
        .w_full()
        .px(px(10.0))
        .py(px(6.0))
        .rounded(px(RADIUS_ROW))
        .bg(p.control_fill)
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            view()
                .flex_1()
                .min_w_0()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .rounded(px(RADIUS_CHIP))
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_press(move || on_locate(target_id.clone()))
                .label(header.clone())
                .child(peer_icon(PeerIconName::Quote, 12.5, p.graphite_soft))
                .child(
                    text(header)
                        .text_size(px(FONT_SIZE_MICRO))
                        .truncate()
                        .flex_1()
                        .text_color(p.graphite_soft),
                ),
        )
        .child(icon_button(
            theme,
            PeerIconName::Close,
            12.0,
            22.0,
            strings.composer_remove_quote,
            || false,
            move || on_remove(),
        ))
}

/// Renders the Composer attachment preview strip with borderless crafted chips,
/// human-readable sizes, and per-item remove buttons.
pub fn composer_attachments_strip(
    theme: Signal<FrostTheme>,
    attachments: &[ComposerAttachmentPayload],
    on_remove: Rc<dyn Fn(String)>,
) -> View {
    if attachments.is_empty() {
        return view();
    }
    let p = theme.get().palette();
    let mut row = view().w_full().flex_row().flex_wrap().gap(px(6.0));
    for att in attachments {
        let icon = match att.kind {
            AttachmentKind::Image => PeerIconName::Image,
            AttachmentKind::Folder => PeerIconName::Folder,
            AttachmentKind::File => PeerIconName::FileText,
        };
        let remove_cb = Rc::clone(&on_remove);
        let aid = att.id.clone();
        let size_str = if att.size_bytes > 0 {
            format_attachment_size(att.size_bytes)
        } else {
            String::new()
        };
        row = row.child(
            view()
                .px(px(9.0))
                .py(px(4.0))
                .rounded(px(RADIUS_CHIP))
                .bg(p.control_fill)
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(peer_icon(icon, 13.0, p.graphite_soft))
                .child(
                    text(att.name.clone())
                        .text_size(px(FONT_SIZE_MICRO))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.graphite_base),
                )
                .when(!size_str.is_empty(), |r| {
                    r.child(
                        text(size_str)
                            .text_size(px(FONT_SIZE_MICRO))
                            .text_color(p.graphite_mute),
                    )
                })
                .child(icon_button(
                    theme,
                    PeerIconName::Close,
                    11.0,
                    18.0,
                    format!("移除 {}", att.name),
                    || false,
                    move || remove_cb(aid.clone()),
                )),
        );
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_size_guard_enforces_48mib_limit() {
        assert!(validate_attachment_size(MAX_ATTACHMENT_BYTES));
        assert!(!validate_attachment_size(MAX_ATTACHMENT_BYTES + 1));
        assert_eq!(format_attachment_size(512), "512 B");
        assert_eq!(format_attachment_size(18_432), "18 KB");
        assert_eq!(format_attachment_size(2 * 1024 * 1024), "2.0 MB");
    }

    #[test]
    fn paste_and_drop_extractors_enforce_48mib_guard_and_parse_uris() {
        let mut paste = PasteEvent::default();
        paste
            .files
            .push(PastedFile::new("shot.png", "image/png", vec![0u8; 1024]));
        let mut big = PastedFile::new("huge.png", "image/png", Vec::new());
        big.len = MAX_ATTACHMENT_BYTES + 10;
        paste.too_large.push(big);
        paste.uris.push("file:///tmp/demo/notes.md".to_owned());

        let (items, too_large) = attachments_from_paste(&paste, "t1");
        assert!(too_large, "48 MB overflow must be flagged");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].kind, AttachmentKind::Image);
        assert_eq!(items[0].name, "shot.png");
        assert_eq!(items[1].kind, AttachmentKind::File);
        assert_eq!(items[1].name, "notes.md");
    }
}
