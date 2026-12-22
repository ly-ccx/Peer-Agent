//! Composer QuoteChip & Attachment pipeline:
//! - Native file/image picker (`pick_files` / `pick_images`),
//! - Drag-and-drop files/folders (`FileDropEvent`),
//! - Clipboard screenshot & file-list paste (`PasteEvent` + `clipboard_image`),
//! - Strict 48 MiB (`MAX_ATTACHMENT_BYTES`) guard,
//! - Borderless Frost v2 `QuoteChip` & attachment preview chips.

#![forbid(unsafe_code)]

use std::{path::Path, rc::Rc};

use nsh_core::{
    element::{ImageSrc, View, image, overlay},
    geometry::px,
    picker::{PickedFile, PickedStatus},
    prelude::*,
};

use crate::{
    platform::selected_file_metadata,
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

fn image_mime(name: &str, mime: &str) -> Option<String> {
    if mime.starts_with("image/") {
        return Some(mime.to_owned());
    }
    let ext = Path::new(name).extension()?.to_str()?.to_ascii_lowercase();
    let subtype = match ext.as_str() {
        "jpg" | "jpeg" => "jpeg",
        "tif" | "tiff" => "tiff",
        "png" | "gif" | "webp" | "bmp" | "heic" | "heif" | "avif" => &ext,
        _ => return None,
    };
    Some(format!("image/{subtype}"))
}

pub(crate) fn attachment_id(prefix: &str) -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    format!(
        "{prefix}-{}-{}",
        super::now_ms(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )
}

fn from_bytes(prefix: &str, name: &str, mime: &str, data: &[u8]) -> ComposerAttachmentPayload {
    let mut a = ComposerAttachmentPayload {
        id: attachment_id(prefix),
        name: if name.trim().is_empty() {
            "screenshot.png".into()
        } else {
            name.to_owned()
        },
        size_bytes: data.len() as u64,
        mime_type: mime.to_owned(),
        ..Default::default()
    };
    if let Some(mime) = image_mime(&a.name, mime) {
        a.data_url = Some(format!(
            "data:{mime};base64,{}",
            crate::ui::bot_settings::encode_base64(data)
        ));
        a.mime_type = mime;
        a.kind = AttachmentKind::Image;
    } else if data.len() <= 512 * 1024
        && !data.contains(&0)
        && let Ok(text) = std::str::from_utf8(data)
    {
        a.text = Some(text.to_owned());
        a.kind = AttachmentKind::Text;
    }
    a
}

fn within_limit(name: &str, mime: &str, size: u64) -> bool {
    validate_attachment_size(size) && (size <= 32 * 1024 * 1024 || image_mime(name, mime).is_none())
}

pub fn attachments_from_picked_files(
    files: Vec<PickedFile>,
    prefix: &str,
) -> (Vec<ComposerAttachmentPayload>, bool) {
    let mut large = false;
    let mut out = vec![];
    for f in files {
        if !within_limit(&f.name, &f.mime, f.len)
            || !within_limit(&f.name, &f.mime, f.data.bytes().len() as u64)
        {
            large = true;
            continue;
        }
        if f.status == PickedStatus::Read {
            out.push(from_bytes(prefix, &f.name, &f.mime, f.data.bytes()));
        }
    }
    (out, large)
}

fn local_path(raw: &str) -> Option<std::path::PathBuf> {
    let raw = raw.trim().trim_matches('"');
    if raw.starts_with("file:") {
        return nsh_core::access::file_url_path(raw);
    }
    let path = Path::new(raw);
    path.is_absolute().then(|| path.to_owned())
}

pub fn attachments_from_paste(
    ev: &PasteEvent,
    prefix: &str,
) -> (Vec<ComposerAttachmentPayload>, bool) {
    let mut large = !ev.too_large.is_empty();
    let mut out = Vec::new();
    for f in &ev.files {
        if !within_limit(&f.name, &f.mime, f.len)
            || !within_limit(&f.name, &f.mime, f.data.len() as u64)
        {
            large = true;
            continue;
        }
        out.push(from_bytes(prefix, &f.name, &f.mime, &f.data));
    }
    let mut paths = ev.uris.clone();
    if paths.is_empty()
        && out.is_empty()
        && !large
        && let Some(path) = local_path(&ev.text)
        && selected_file_metadata(&path).is_some_and(|m| m.is_file())
    {
        paths.push(ev.text.clone());
    }
    large |= paths.iter().filter_map(|s| local_path(s)).any(|p| {
        selected_file_metadata(&p).is_some_and(|m| !within_limit(&p.to_string_lossy(), "", m.len()))
    });
    let paths = attachments_from_drop_uris(&paths, prefix);
    merge_native_files(&mut out, paths);
    (out, large)
}

// AppKit can supply the path twice, as a file URL and plain text. Preserve
// unrelated prose and let the native editor insert it at the current selection.
pub fn paste_text(ev: &PasteEvent, items: &[ComposerAttachmentPayload]) -> String {
    if items.is_empty() {
        return ev.text.clone();
    }
    ev.text
        .split_inclusive('\n')
        .filter(|line| {
            let Some(path) = local_path(line) else {
                return true;
            };
            !items.iter().any(|a| {
                a.local_path
                    .as_deref()
                    .is_some_and(|p| Path::new(p) == path)
                    || (a.data_url.is_some()
                        && (path.file_name().is_some_and(|n| n == a.name.as_str())
                            || image_mime(line.trim(), "").is_some()))
            })
        })
        .collect()
}

// Native pasteboards can advertise both the file URL and its byte payload.
pub(super) fn merge_native_files(
    items: &mut Vec<ComposerAttachmentPayload>,
    mut more: Vec<ComposerAttachmentPayload>,
) {
    more.retain(|a| {
        !items
            .iter()
            .any(|b| b.name == a.name && a.size_bytes == b.size_bytes)
    });
    items.extend(more);
}

pub fn attachments_from_drop_uris(uris: &[String], prefix: &str) -> Vec<ComposerAttachmentPayload> {
    uris.iter()
        .filter_map(|uri| {
            let path = local_path(uri)?;
            let name = path.file_name()?.to_str()?.to_owned();
            let meta = selected_file_metadata(&path);
            let size_bytes = meta.as_ref().map_or(0, |m| m.len());
            if !within_limit(&name, "", size_bytes) {
                return None;
            }
            let (kind, mime_type) = if meta.is_some_and(|m| m.is_dir()) {
                (AttachmentKind::Folder, "inode/directory".into())
            } else if let Some(mime) = image_mime(&name, "") {
                (AttachmentKind::Image, mime)
            } else {
                (AttachmentKind::File, "application/octet-stream".into())
            };
            Some(ComposerAttachmentPayload {
                id: attachment_id(prefix),
                name,
                mime_type,
                size_bytes,
                kind,
                local_path: Some(path.to_str()?.into()),
                ..Default::default()
            })
        })
        .collect()
}

#[derive(Clone)]
pub(crate) struct ImageWorkspace(pub String);

// Mounted conversation owns both draft and history sources. Digest keys are
// computed from the same bytes as Core. Never cache by a reusable file path.
#[derive(Clone, Default)]
pub(crate) struct ImageCache(Rc<std::cell::RefCell<std::collections::VecDeque<CachedImage>>>);
struct CachedImage {
    ws: String,
    key: String,
    alias: Option<String>,
    source: ImageSrc,
    len: usize,
}
impl ImageCache {
    fn lookup(&self, ws: &str, key: &str) -> Option<ImageSrc> {
        self.0
            .borrow()
            .iter()
            .find(|e| e.ws == ws && (e.key == key || e.alias.as_deref() == Some(key)))
            .map(|e| e.source.clone())
    }
    fn insert(&self, ws: &str, key: String, url: String) -> ImageSrc {
        if let Some(hit) = self.lookup(ws, &key) {
            return hit;
        }
        let len = url.len();
        let source = ImageSrc::from(url);
        let mut entries = self.0.borrow_mut();
        entries.push_front(CachedImage {
            ws: ws.into(),
            key,
            alias: None,
            source: source.clone(),
            len,
        });
        while entries.len() > 64 || entries.iter().map(|e| e.len).sum::<usize>() > 64 * 1024 * 1024
        {
            entries.pop_back();
        }
        source
    }
}
pub(crate) fn inline_key(url: &str) -> Option<String> {
    use base64::Engine;
    use sha2::{Digest, Sha256};
    let (_, data) = url.split_once(";base64,")?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()?;
    Some(format!("{:x}", Sha256::digest(bytes)))
}

pub(crate) fn thumbnail(
    theme: Signal<FrostTheme>,
    a: &ComposerAttachmentPayload,
    remove: Option<Rc<dyn Fn(String)>>,
) -> Option<View> {
    let mime = image_mime(&a.name, &a.mime_type)?;
    // All three surfaces draw verified in-memory image data. Native media URLs
    // require a filesystem grant that the desktop deliberately does not hold.
    let cache = use_context::<ImageCache>().unwrap_or_default();
    let ws = use_context::<ImageWorkspace>()
        .map(|w| w.0)
        .unwrap_or_default();
    let inline = a.data_url.as_ref().filter(|s| s.starts_with("data:image/"));
    let key = inline
        .and_then(|s| inline_key(s))
        .or_else(|| a.blob_digest.clone())
        .unwrap_or_else(|| format!("draft:{}", a.id));
    let warm = cache
        .lookup(&ws, &key)
        .or_else(|| inline.map(|s| cache.insert(&ws, key.clone(), s.clone())));
    let src = signal(warm);
    let loaded = signal(false);
    let failed = signal(false);
    if src.get_untracked().is_none() {
        let digest = a.blob_digest.clone();
        let path = a.local_path.clone().filter(|s| Path::new(s).is_absolute());
        if ws.is_empty() || path.is_none() && digest.is_none() {
            return None;
        }
        let bridge = use_context::<std::sync::Arc<crate::state::RuntimeBridge>>()
            .unwrap_or_else(crate::state::RuntimeBridge::global);
        let _load = spawn(async move {
            let data = bridge.input_image(ws.clone(), digest, path, mime).await;
            failed.try_set(data.is_none());
            if let Some((digest, url)) = data {
                let source = cache.insert(&ws, digest.clone(), url);
                if key.starts_with("draft:")
                    && let Some(item) = cache
                        .0
                        .borrow_mut()
                        .iter_mut()
                        .find(|e| e.ws == ws && e.key == digest)
                {
                    item.alias = Some(key);
                }
                src.try_set(Some(source));
            }
        });
    }
    let image_id = format!("image-{}", a.id);
    let p = theme.get().palette();
    let preview = signal(false);
    let side = if remove.is_some() { 60. } else { 112. };
    let mut tile = view()
        .relative()
        .w(px(side))
        .h(px(side))
        .flex_shrink_0()
        .child(
            view()
                .w_full()
                .h_full()
                .rounded(px(10.))
                .border_curve(crate::ui::theme::CURVE)
                .overflow_hidden()
                .border_1()
                .border_color(p.hairline)
                .bg(p.control_fill)
                .items_center()
                .justify_center()
                .cursor_pointer()
                .label(a.name.clone())
                .on_press(move || preview.set(loaded.get_untracked()))
                .child(dynamic(move || match src.get() {
                    Some(url) if !failed.get() => image(url)
                        .test_id(&image_id)
                        .on_load(
                            move |_: &nsh_core::Size<nsh_core::geometry::DevicePixels>| {
                                loaded.set(true)
                            },
                        )
                        .on_error(move |_: &str| failed.set(true))
                        .object_fit(nsh_core::ResizeMode::Cover)
                        .w(px(side - 2.))
                        .h(px(side - 2.))
                        .into_element(),
                    _ => peer_icon(
                        PeerIconName::Image,
                        18.,
                        if failed.get() {
                            p.state_danger
                        } else {
                            p.graphite_mute
                        },
                    )
                    .into_element(),
                })),
        );
    if let Some(cb) = remove {
        let id = a.id.clone();
        tile = tile.child(
            view()
                .absolute()
                .right(px(2.))
                .top(px(2.))
                .bg(p.paper_raised)
                .rounded(px(10.))
                .child(icon_button(
                    theme,
                    PeerIconName::Close,
                    11.,
                    20.,
                    format!("移除 {}", a.name),
                    || false,
                    move || cb(id.clone()),
                )),
        );
    }
    Some(tile.child(when(
        move || preview.get(),
        move || {
            if let Some(airspace) = use_context::<crate::ui::airspace::OverlayAirspaceCoordinator>()
            {
                airspace.set_open("image_preview", true);
                cleanup(move || airspace.set_open("image_preview", false));
            }
            let close = move || preview.set(false);
            overlay()
                .on_cancel(close)
                .w_full()
                .h_full()
                .child(
                    view()
                        .absolute()
                        .inset_0()
                        .bg(p.modal_scrim)
                        .items_center()
                        .justify_center()
                        .on_press(close)
                        .child(
                            image(src.get_untracked().expect("loaded image"))
                                .w(move || px((nsh_core::element::window().width.0 - 112.).max(1.)))
                                .h(
                                    move || {
                                        px((nsh_core::element::window().height.0 - 112.).max(1.))
                                    },
                                )
                                .object_fit(nsh_core::ResizeMode::Contain)
                                .on_error(move |_: &str| {
                                    failed.set(true);
                                    loaded.set(false);
                                    close()
                                }),
                        )
                        .child(
                            view()
                                .absolute()
                                .top(px(14.))
                                .right(px(14.))
                                .w(px(32.))
                                .h(px(32.))
                                .rounded(px(16.))
                                .bg(p.paper_raised)
                                .child(icon_button(
                                    theme,
                                    PeerIconName::Close,
                                    17.,
                                    32.,
                                    "关闭预览",
                                    || false,
                                    close,
                                )),
                        ),
                )
                .into_element()
        },
    )))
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
        crate::ui::conversation::markdown::quote_preview(&quote.excerpt)
    } else {
        format!(
            "{}：{}",
            quote.sender_name,
            crate::ui::conversation::markdown::quote_preview(&quote.excerpt)
        )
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
        if let Some(tile) = thumbnail(theme, att, Some(on_remove.clone())) {
            row = row.child(tile);
            continue;
        }
        let icon = match att.kind {
            AttachmentKind::Image => PeerIconName::Image,
            AttachmentKind::Folder => PeerIconName::Folder,
            AttachmentKind::File | AttachmentKind::Text => PeerIconName::FileText,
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
                        .max_w(px(180.))
                        .truncate()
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
    fn dropped_image_path_and_bitmap_representations_preserve_prose() {
        let uri = "file:///tmp/Application%20Support/shot.png";
        let items = attachments_from_drop_uris(&[uri.into()], "drop");
        assert_eq!(
            items[0].local_path.as_deref(),
            Some("/tmp/Application Support/shot.png")
        );
        assert_eq!(items[0].kind, AttachmentKind::Image);
        assert_eq!(
            paste_text(
                &PasteEvent::new("caption\n/tmp/Application Support/shot.png"),
                &items
            ),
            "caption\n"
        );
        assert!(!within_limit("big.HEIC", "", 32 * 1024 * 1024 + 1));
        for ext in ["png", "jpg", "jpeg", "webp", "gif", "bmp", "heic"] {
            assert!(image_mime(&format!("image.{ext}"), "").is_some());
        }
    }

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
