//! Composer QuoteChip & Attachment pipeline:
//! - Native path picker (`pick_paths`),
//! - Drag-and-drop files/folders (`FileDropEvent`),
//! - Clipboard screenshot & file-list paste (`PasteEvent` + `clipboard_image`),
//! - Tiered ceilings: 32 MiB images, 512 KiB inline UTF-8 text, 512 MiB managed files,
//! - Core streaming path staging (`attachments.ingest_path`) and Frost v2 preview chips.

#![forbid(unsafe_code)]

use std::{
    path::{Path, PathBuf},
    rc::Rc,
};

use nsh_core::{
    element::{ImageSrc, View, image},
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
        theme::{FONT_SIZE_MICRO, FrostTheme, RADIUS_CHIP, RADIUS_INSET, RADIUS_SM},
    },
};

/// Maximum single image attachment size (32 MiB).
pub const MAX_IMAGE_ATTACHMENT_BYTES: u64 = 32 * 1024 * 1024;
/// Maximum inline UTF-8 text attachment size (512 KiB); larger text files stage as managed files.
pub const MAX_INLINE_TEXT_ATTACHMENT_BYTES: u64 = 512 * 1024;
/// Maximum single managed file attachment size (512 MiB).
pub const MAX_ATTACHMENT_BYTES: u64 = 512 * 1024 * 1024;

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

/// Validates that a managed file attachment size is within the 512 MiB ceiling.
pub fn validate_attachment_size(bytes: u64) -> bool {
    bytes <= MAX_ATTACHMENT_BYTES
}

pub(crate) fn file_mime_for_name(name: &str) -> &'static str {
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "avi" => "video/x-msvideo",
        "mpeg" | "mpg" => "video/mpeg",
        "ogv" => "video/ogg",
        "3gp" => "video/3gpp",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "m4a" => "audio/mp4",
        "flac" => "audio/flac",
        "ogg" => "audio/ogg",
        "opus" => "audio/opus",
        "aac" => "audio/aac",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "gz" | "tgz" => "application/gzip",
        "tar" => "application/x-tar",
        "7z" => "application/x-7z-compressed",
        "rar" => "application/vnd.rar",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "json" | "jsonl" => "application/json",
        "md" | "markdown" => "text/markdown",
        "csv" => "text/csv",
        "txt" | "log" | "rs" | "py" | "ts" | "tsx" | "js" | "jsx" | "go" | "java" | "c" | "cpp"
        | "h" | "sh" | "toml" | "yaml" | "yml" | "sql" => "text/plain",
        _ => "application/octet-stream",
    }
}

/// Selects the semantic Frost v2 SVG icon for an attachment chip (Composer & UserBubble).
pub fn attachment_icon(att: &ComposerAttachmentPayload) -> PeerIconName {
    match att.kind {
        AttachmentKind::Image => PeerIconName::Image,
        AttachmentKind::Folder => PeerIconName::Folder,
        AttachmentKind::Unsupported => PeerIconName::Warning,
        AttachmentKind::Text => PeerIconName::FileText,
        AttachmentKind::File => {
            let mime = if att.mime_type.is_empty()
                || att
                    .mime_type
                    .eq_ignore_ascii_case("application/octet-stream")
            {
                file_mime_for_name(&att.name)
            } else {
                att.mime_type.as_str()
            };
            if mime.starts_with("video/") || mime.starts_with("audio/") {
                PeerIconName::Play
            } else if matches!(
                mime,
                "application/zip"
                    | "application/gzip"
                    | "application/x-tar"
                    | "application/x-7z-compressed"
                    | "application/vnd.rar"
                    | "application/x-bzip2"
                    | "application/x-xz"
            ) {
                PeerIconName::Package
            } else {
                PeerIconName::FileText
            }
        }
    }
}

pub(crate) fn attachment_error_message(code: &str, strings: UiStrings) -> &'static str {
    match code {
        "FOLDER_MAIN_CHAT_ONLY" => {
            if strings.locale.is_zh() {
                "请在本机主聊中选择文件夹。"
            } else {
                "Select folders in a local main chat."
            }
        }
        "FOLDER_REFERENCE_UNAVAILABLE" => {
            if strings.locale.is_zh() {
                "无法引用此文件夹。请移除后重新选择可读的原目录。"
            } else {
                "Couldn’t reference this folder. Remove it and select a readable original directory."
            }
        }
        "ATTACHMENT_TOO_LARGE" => strings.composer_attachment_too_large,
        "ATTACHMENT_EMPTY" => strings.composer_attachment_empty,
        _ => strings.composer_attachment_stage_failed,
    }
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
        size_bytes: peer_contract::AttachmentByteSize(Some(data.len() as u64)),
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
    } else if data.len() <= MAX_INLINE_TEXT_ATTACHMENT_BYTES as usize
        && !data.contains(&0)
        && let Ok(text) = std::str::from_utf8(data)
    {
        a.text = Some(text.to_owned());
        a.kind = AttachmentKind::Text;
    } else if a.mime_type.is_empty() || a.mime_type.eq_ignore_ascii_case("application/octet-stream")
    {
        a.mime_type = file_mime_for_name(&a.name).to_owned();
    }
    a
}

fn within_limit(name: &str, mime: &str, size: u64) -> bool {
    validate_attachment_size(size)
        && (size <= MAX_IMAGE_ATTACHMENT_BYTES || image_mime(name, mime).is_none())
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
            let name = line.trim_end_matches(['\r', '\n']);
            if !name.is_empty() && items.iter().any(|a| a.name == name) {
                return false;
            }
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

// A URL and bytes can describe different selections with identical names
// and lengths. Preserve each occurrence in the order provided.
pub(super) fn merge_native_files(
    items: &mut Vec<ComposerAttachmentPayload>,
    more: Vec<ComposerAttachmentPayload>,
) {
    items.extend(more);
}

/// Builds attachment entries from OS-picked or dropped local paths without reading
/// file contents into desktop memory. Enforces 32 MiB image / 512 MiB file ceilings
/// and flags empty or oversize files via the returned error code.
pub fn attachments_from_local_paths(
    paths: &[PathBuf],
    prefix: &str,
) -> (Vec<ComposerAttachmentPayload>, Option<&'static str>) {
    let mut out = Vec::new();
    let mut err: Option<&'static str> = None;
    for path in paths {
        if !path.is_absolute() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
            continue;
        };
        let meta = selected_file_metadata(path);
        let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
        let size_bytes = if is_dir {
            0
        } else {
            meta.as_ref().map_or(0, |m| m.len())
        };
        if !is_dir {
            if meta.is_some() && size_bytes == 0 {
                err.get_or_insert("ATTACHMENT_EMPTY");
                continue;
            }
            if !within_limit(&name, "", size_bytes) {
                err = Some("ATTACHMENT_TOO_LARGE");
                continue;
            }
        }
        let Some(path_str) = path.to_str() else {
            continue;
        };
        let (kind, mime_type) = if is_dir {
            (AttachmentKind::Folder, "inode/directory".into())
        } else if let Some(mime) = image_mime(&name, "") {
            (AttachmentKind::Image, mime)
        } else {
            (AttachmentKind::File, file_mime_for_name(&name).into())
        };
        out.push(ComposerAttachmentPayload {
            id: attachment_id(prefix),
            name,
            mime_type,
            size_bytes: peer_contract::AttachmentByteSize(Some(size_bytes)),
            kind,
            local_path: Some(path_str.into()),
            ..Default::default()
        });
    }
    (out, err)
}

pub fn attachments_from_drop_uris(uris: &[String], prefix: &str) -> Vec<ComposerAttachmentPayload> {
    let paths: Vec<PathBuf> = uris.iter().filter_map(|uri| local_path(uri)).collect();
    attachments_from_local_paths(&paths, prefix).0
}

pub(crate) fn attachments_from_drop_uris_checked(
    uris: &[String],
    prefix: &str,
) -> (Vec<ComposerAttachmentPayload>, Option<&'static str>) {
    let paths: Vec<PathBuf> = uris.iter().filter_map(|uri| local_path(uri)).collect();
    attachments_from_local_paths(&paths, prefix)
}

/// Streams newly attached local-path entries through Core `attachments.ingest_path`
/// and updates each chip in-place with Core's canonical `kind`, `blobDigest`, `mimeType`,
/// `size`, and sanitized `name`, clearing raw `local_path` once staged.
pub(super) fn stage_local_attachments(
    owner: Option<&crate::ui::drafts::Resident>,
    added: &[ComposerAttachmentPayload],
    attachments: Signal<Vec<ComposerAttachmentPayload>>,
    notice: Signal<Option<&'static str>>,
    strings: UiStrings,
) {
    let Some(before) = attachments.try_get() else {
        return;
    };
    let stages = owner.and_then(|o| o.bridge.append_files(o.point()?, &before, added));
    // Even an offline selection remains editable. It cannot be sent by path.
    attachments.update(|items| items.extend_from_slice(added));
    let (Some(owner), Some(stages)) = (owner, stages) else {
        if added.iter().any(|f| f.kind == AttachmentKind::Folder) {
            notice.set(Some(attachment_error_message(
                "FOLDER_MAIN_CHAT_ONLY",
                strings,
            )));
        }
        return;
    };
    let bridge = &owner.bridge;
    for (item, stage) in added.iter().zip(stages) {
        let Some(stage) = stage else { continue };
        let Some(path) = item
            .local_path
            .clone()
            .filter(|p| Path::new(p).is_absolute())
        else {
            continue;
        };
        let bridge = bridge.clone();
        let ws = owner.workspace.clone();
        let original = item.clone();
        let id = item.id.clone();
        let name = item.name.clone();
        let mime = item.mime_type.clone();
        let _stage = spawn(async move {
            let stage = std::sync::Arc::new(stage);
            let result = bridge
                .ingest_attachment_path(stage.clone(), ws, path, Some(id), Some(name), Some(mime))
                .await
                .unwrap_or_else(|| Err("ATTACHMENT_UNAVAILABLE".into()));
            #[cfg(feature = "local-selftest")]
            let sample = match &result {
                Ok(file) => bridge.sample_upload(&stage, file).await,
                Err(_) => None,
            };
            let Some(mut list) = attachments.try_get() else {
                return;
            };
            if !bridge.stage_current(&stage) || staging_slot(&mut list, &original).is_none() {
                return;
            }
            match result {
                Ok(staged) if bridge.finish_stage(&stage, &list, &staged) => {
                    // Finish the original stage and recheck the editor after
                    // the last read before publishing any verified bytes.
                    #[cfg(feature = "local-selftest")]
                    let staged = sample.unwrap_or(staged);
                    if let Some(slot) = staging_slot(&mut list, &original) {
                        *slot = staged;
                        if !crate::state::drafts::needs_staging(&list)
                            && notice.try_get().flatten() == Some(not_ready(strings))
                        {
                            let _ = notice.try_set(None);
                        }
                        let _ = attachments.try_set(list);
                    }
                }
                result => {
                    let code = result.err().unwrap_or_default();
                    let code = if original.kind == AttachmentKind::Folder
                        && code != "FOLDER_MAIN_CHAT_ONLY"
                    {
                        "FOLDER_REFERENCE_UNAVAILABLE"
                    } else {
                        &code
                    };
                    let _ = notice.try_set(Some(attachment_error_message(code, strings)));
                }
            }
        });
    }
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
    source: ImageSrc,
    len: usize,
}
impl ImageCache {
    fn lookup(&self, ws: &str, key: &str) -> Option<ImageSrc> {
        let mut entries = self.0.borrow_mut();
        let i = entries.iter().position(|e| e.ws == ws && e.key == key)?;
        let entry = entries.remove(i)?;
        let src = entry.source.clone();
        entries.push_front(entry);
        Some(src)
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
            source: source.clone(),
            len,
        });
        while entries.len() > 32 || entries.iter().map(|e| e.len).sum::<usize>() > 16 * 1024 * 1024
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
    let resident = remove
        .as_ref()
        .and_then(|_| crate::ui::drafts::Resident::current(&ws));
    // A path or draft id cannot identify bytes across selections or grants.
    let warm = (!key.starts_with("draft:"))
        .then(|| cache.lookup(&ws, &key))
        .flatten()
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
        // A pending read must not retain a departed conversation's image cache.
        let weak_cache = Rc::downgrade(&cache.0);
        let selection = if let Some(owner) = resident {
            Some((owner.point()?, a.clone()))
        } else {
            None
        };
        let _load = spawn(async move {
            let current = || {
                selection
                    .as_ref()
                    .is_none_or(|(point, file)| bridge.selected_image(point, file))
            };
            if !current() {
                return;
            }
            let data = bridge.input_image(ws.clone(), digest, path, mime).await;
            if !current() {
                return;
            }
            failed.try_set(data.is_none());
            if let Some((digest, url)) = data
                && let Some(entries) = weak_cache.upgrade()
            {
                let cache = ImageCache(entries);
                let source = cache.insert(&ws, digest, url);
                src.try_set(Some(source));
            }
        });
    }
    let image_id = format!("image-{}", a.id);
    let preview_scope: std::sync::Arc<str> = format!("att-img-{}", a.id).into();
    let hero_key: std::sync::Arc<str> = "photo".into();
    let hero_transition =
        nsh_core::LayoutTransition::new(nsh_core::LayoutCurve::bezier(0.22, 1.0, 0.36, 1.0), 240.0);
    let p = theme.get().palette();
    let preview = signal(false);
    let side = if remove.is_some() { 60. } else { 112. };
    let thumb_key = std::sync::Arc::clone(&hero_key);
    let mut tile = view()
        .relative()
        .w(px(side))
        .h(px(side))
        .flex_shrink_0()
        .shared_scope(Some(std::sync::Arc::clone(&preview_scope)))
        .child(
            crate::ui::controls::peer_pressable(theme, a.name.clone(), move || {
                preview.set(loaded.get_untracked())
            })
            .w_full()
            .h_full()
            .rounded(px(crate::ui::theme::RADIUS_CONTROL))
            .border_curve(crate::ui::theme::CURVE)
            .overflow_hidden()
            .bg(p.control_fill)
            .items_center()
            .justify_center()
            .child(dynamic(move || match src.get() {
                Some(url) if !failed.get() && !preview.get() => view()
                    .w(px(side))
                    .h(px(side))
                    .rounded(px(crate::ui::theme::RADIUS_CONTROL))
                    .border_curve(crate::ui::theme::CURVE)
                    .overflow_hidden()
                    .shared_element(Some(std::sync::Arc::clone(&thumb_key)))
                    .shared_resize(nsh_core::SharedResize::Scale)
                    .shared_transition(Some(hero_transition))
                    .child(
                        image(url)
                            .test_id(&image_id)
                            .on_load(
                                move |_: &nsh_core::Size<nsh_core::geometry::DevicePixels>| {
                                    loaded.set(true)
                                },
                            )
                            .on_error(move |_: &str| failed.set(true))
                            .object_fit(nsh_core::ResizeMode::Cover)
                            .w(px(side))
                            .h(px(side)),
                    )
                    .into_element(),
                Some(_) if preview.get() => view().w(px(side)).h(px(side)).into_element(),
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
                .rounded(px(crate::ui::theme::RADIUS_CONTROL))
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
    let preview_title = a.name.clone();
    Some(tile.child(when(
        move || preview.get(),
        move || {
            if let Some(airspace) = use_context::<crate::ui::airspace::OverlayAirspaceCoordinator>()
            {
                airspace.set_open("image_preview", true);
                cleanup(move || airspace.set_open("image_preview", false));
            }
            let close = move || preview.set(false);
            crate::ui::controls::PeerOverlayBackdrop::scrim(theme, close)
                .wrap_modal(
                    preview_title.clone(),
                    view()
                        .w_full()
                        .h_full()
                        .shared_scope(Some(std::sync::Arc::clone(&preview_scope)))
                        .items_center()
                        .justify_center()
                        .child(
                            view()
                                .shared_element(Some(std::sync::Arc::clone(&hero_key)))
                                .shared_resize(nsh_core::SharedResize::Scale)
                                .shared_transition(Some(hero_transition))
                                .rounded(px(crate::ui::theme::RADIUS_PANEL))
                                .border_curve(crate::ui::theme::CURVE)
                                .overflow_hidden()
                                .w(move || px((nsh_core::element::window().width.0 - 112.).max(1.)))
                                .h(
                                    move || {
                                        px((nsh_core::element::window().height.0 - 112.).max(1.))
                                    },
                                )
                                .child(
                                    image(src.get_untracked().expect("loaded image"))
                                        .w_full()
                                        .h_full()
                                        .object_fit(nsh_core::ResizeMode::Contain)
                                        .on_error(move |_: &str| {
                                            failed.set(true);
                                            loaded.set(false);
                                            close()
                                        }),
                                ),
                        )
                        .child(
                            view()
                                .absolute()
                                .top(px(14.))
                                .right(px(14.))
                                .w(px(32.))
                                .h(px(32.))
                                .rounded(px(crate::ui::theme::RADIUS_PANEL))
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
    let (prefix, locate) = if strings.locale.is_zh() {
        ("正在回复", "定位引用来源")
    } else {
        ("Replying to", "Locate quoted source")
    };
    crate::ui::conversation::quote::bar(p, &quote.sender_name, &quote.excerpt, Some(prefix))
        .test_id("composer-quote")
        .w_full()
        .h(px(34.))
        .flex_shrink_0()
        .pl(px(11.))
        .pr(px(5.))
        .rounded(px(RADIUS_INSET))
        .bg(p.graphite_base.opacity(0.055))
        .child(
            view()
                .flex_row()
                .flex_shrink_0()
                .gap(px(1.))
                .child(
                    icon_button(
                        theme,
                        PeerIconName::ArrowUpRight,
                        13.,
                        24.,
                        locate,
                        || false,
                        move || on_locate(target_id.clone()),
                    )
                    .rounded(px(RADIUS_SM)),
                )
                .child(
                    icon_button(
                        theme,
                        PeerIconName::Close,
                        13.,
                        24.,
                        strings.composer_remove_quote,
                        || false,
                        move || on_remove(),
                    )
                    .rounded(px(RADIUS_SM)),
                ),
        )
}

pub(super) fn not_ready(strings: UiStrings) -> &'static str {
    if strings.locale.is_zh() {
        "附件尚未就绪。请稍候或移除未就绪的附件后重新选择。"
    } else {
        "An attachment isn’t ready. Wait or remove it and select it again."
    }
}

fn legacy_folder(att: &ComposerAttachmentPayload) -> bool {
    att.kind == AttachmentKind::Folder && att.size_bytes.0 != Some(0)
}

pub(super) fn staging_notice(
    files: &[ComposerAttachmentPayload],
    strings: UiStrings,
) -> &'static str {
    if files.iter().any(legacy_folder) {
        if strings.locale.is_zh() {
            "未发送。请移除旧版文件夹卡片，重新选择文件夹。已保留输入内容。"
        } else {
            "Not sent. Remove the old folder references and select the folders again. Your draft is unchanged."
        }
    } else {
        not_ready(strings)
    }
}

// History retains the selection label, not the draft receipt or a live grant.
pub(crate) fn history_caption(att: &ComposerAttachmentPayload, zh: bool) -> String {
    if att.kind == AttachmentKind::Folder {
        return if zh {
            "文件夹引用"
        } else {
            "Folder reference"
        }
        .into();
    }
    chip_caption(att, zh)
}

fn chip_caption(att: &ComposerAttachmentPayload, zh: bool) -> String {
    if att.kind == AttachmentKind::Folder {
        let pending = crate::state::drafts::needs_staging(std::slice::from_ref(att));
        return match (pending, zh) {
            (true, true) if legacy_folder(att) => "请重新选择",
            (true, false) if legacy_folder(att) => "Select again",
            (true, true) => "未就绪",
            (true, false) => "Not ready",
            (false, true) => "按需只读",
            (false, false) => "Read on demand",
        }
        .into();
    }
    att.size_bytes
        .0
        .filter(|n| *n > 0)
        .map(format_attachment_size)
        .unwrap_or_default()
}

/// Renders the Composer attachment preview strip with borderless crafted chips,
/// human-readable sizes, and per-item remove buttons.
pub fn composer_attachments_strip(
    theme: Signal<FrostTheme>,
    zh: bool,
    attachments: &[ComposerAttachmentPayload],
    on_remove: Rc<dyn Fn(usize, &ComposerAttachmentPayload)>,
) -> View {
    if attachments.is_empty() {
        return view();
    }
    let p = theme.get().palette();
    let mut row = view().w_full().flex_row().flex_wrap().gap(px(6.0));
    for (index, att) in attachments.iter().enumerate() {
        let expected = att.clone();
        let remove = on_remove.clone();
        let remove_cb: Rc<dyn Fn(String)> = Rc::new(move |_| remove(index, &expected));
        if let Some(tile) = thumbnail(theme, att, Some(remove_cb.clone())) {
            row = row.child(tile);
            continue;
        }
        let icon = attachment_icon(att);
        let aid = att.id.clone();
        let size_str = chip_caption(att, zh);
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
                .child(
                    icon_button(
                        theme,
                        PeerIconName::Close,
                        11.0,
                        18.0,
                        if zh {
                            format!("移除 {}", att.name)
                        } else {
                            format!("Remove {}", att.name)
                        },
                        || false,
                        move || remove_cb(aid.clone()),
                    )
                    .test_id(&format!("composer-remove-attachment-{index}")),
                ),
        );
    }
    row
}

fn staging_slot<'a>(
    files: &'a mut [ComposerAttachmentPayload],
    original: &ComposerAttachmentPayload,
) -> Option<&'a mut ComposerAttachmentPayload> {
    let mut matching = files.iter_mut().filter(|f| f.id == original.id);
    let slot = matching.next()?;
    (matching.next().is_none() && *slot == *original).then_some(slot)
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
    fn attachment_size_guard_enforces_tiered_32mib_image_and_512mib_file_limits() {
        assert!(validate_attachment_size(MAX_ATTACHMENT_BYTES));
        assert!(!validate_attachment_size(MAX_ATTACHMENT_BYTES + 1));
        assert!(within_limit("demo.mp4", "video/mp4", 120 * 1024 * 1024));
        assert!(within_limit("demo.mp4", "video/mp4", MAX_ATTACHMENT_BYTES));
        assert!(!within_limit(
            "demo.mp4",
            "video/mp4",
            MAX_ATTACHMENT_BYTES + 1
        ));
        assert!(within_limit(
            "pic.png",
            "image/png",
            MAX_IMAGE_ATTACHMENT_BYTES
        ));
        assert!(!within_limit(
            "pic.png",
            "image/png",
            MAX_IMAGE_ATTACHMENT_BYTES + 1
        ));
        assert_eq!(format_attachment_size(512), "512 B");
        assert_eq!(format_attachment_size(18_432), "18 KB");
        assert_eq!(format_attachment_size(2 * 1024 * 1024), "2.0 MB");
    }

    #[test]
    fn file_attachment_serialization_icon_and_local_path_intake() {
        let dir = tempfile::tempdir().unwrap();
        let mp4 = dir.path().join("clip.mp4");
        std::fs::write(&mp4, b"fake-mp4-bytes").unwrap();
        let empty = dir.path().join("empty.mp4");
        std::fs::write(&empty, b"").unwrap();
        let archive = dir.path().join("bundle.zip");
        std::fs::write(&archive, b"PK\x03\x04").unwrap();

        let (items, err) = attachments_from_local_paths(&[mp4.clone(), archive.clone()], "pick");
        assert!(err.is_none());
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].kind, AttachmentKind::File);
        assert_eq!(items[0].mime_type, "video/mp4");
        assert_eq!(
            items[0].size_bytes,
            peer_contract::AttachmentByteSize(Some(14))
        );
        assert_eq!(attachment_icon(&items[0]), PeerIconName::Play);
        assert_eq!(items[1].mime_type, "application/zip");
        assert_eq!(attachment_icon(&items[1]), PeerIconName::Package);

        let (empty_items, empty_err) = attachments_from_local_paths(&[empty], "pick");
        assert!(empty_items.is_empty());
        assert_eq!(empty_err, Some("ATTACHMENT_EMPTY"));

        // Verify JSON serialization emits kind: "file" and blobDigest (never "unsupported").
        let digest = "a".repeat(64);
        let staged = ComposerAttachmentPayload {
            id: "att-1".into(),
            name: "clip.mp4".into(),
            mime_type: "video/mp4".into(),
            size_bytes: peer_contract::AttachmentByteSize(Some(14)),
            blob_digest: Some(digest.clone()),
            kind: AttachmentKind::File,
            ..Default::default()
        };
        let encoded = serde_json::to_value(&staged).unwrap();
        assert_eq!(encoded["kind"], "file");
        assert_eq!(encoded["blobDigest"], digest);
        assert!(encoded.get("localPath").is_none());

        // Legacy "unsupported" still deserializes cleanly as AttachmentKind::Unsupported.
        let legacy: ComposerAttachmentPayload = serde_json::from_value(serde_json::json!({
            "id": "att-old",
            "name": "legacy.bin",
            "mimeType": "application/octet-stream",
            "size": 10,
            "kind": "unsupported"
        }))
        .unwrap();
        assert_eq!(legacy.kind, AttachmentKind::Unsupported);
    }

    #[test]
    fn paste_and_drop_extractors_enforce_512mib_guard_and_parse_uris() {
        let mut paste = PasteEvent::default();
        paste
            .files
            .push(PastedFile::new("shot.png", "image/png", vec![0u8; 1024]));
        let mut big = PastedFile::new("huge.png", "image/png", Vec::new());
        big.len = MAX_ATTACHMENT_BYTES + 10;
        paste.too_large.push(big);
        paste.uris.push("file:///tmp/demo/notes.md".to_owned());

        let (items, too_large) = attachments_from_paste(&paste, "t1");
        assert!(too_large, "512 MiB overflow must be flagged");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].kind, AttachmentKind::Image);
        assert_eq!(items[0].name, "shot.png");
        assert_eq!(items[1].kind, AttachmentKind::File);
        assert_eq!(items[1].name, "notes.md");
    }
}

#[cfg(test)]
mod draftguard {
    use super::*;
    use crate::state::drafts::unique_files;

    fn piece(id: &str, text: &str) -> ComposerAttachmentPayload {
        ComposerAttachmentPayload {
            id: id.into(),
            name: "same.txt".into(),
            mime_type: "text/plain".into(),
            size_bytes: peer_contract::AttachmentByteSize(Some(1)),
            text: Some(text.into()),
            kind: AttachmentKind::Text,
            ..Default::default()
        }
    }

    #[test]
    fn guard744_distinct_same_name_and_size() {
        let a = piece("a", "x");
        let b = piece("b", "y");
        let mut files = vec![a.clone()];
        merge_native_files(&mut files, vec![b.clone()]);
        assert_eq!(files, [a, b]);
        assert!(unique_files(&files));
    }

    #[test]
    fn guard744_repeated_ids_stop_intact() {
        let a = piece("a", "x");
        let b = piece("b", "y");
        let mut files = vec![a.clone()];
        merge_native_files(&mut files, vec![b.clone(), a.clone()]);
        assert!(!unique_files(&files));
        assert!(staging_slot(&mut files, &a).is_none());
        assert_eq!(files, [a.clone(), b.clone(), a.clone()]);
        files.swap(0, 1);
        assert!(!unique_files(&files));
        assert_eq!(files, [b, a.clone(), a]);
    }

    #[test]
    fn guard744_staging_same_id_new_content() {
        let original = piece("a", "x");
        let changed = piece("a", "y");
        let mut files = vec![changed.clone()];
        assert!(staging_slot(&mut files, &original).is_none());
        assert_eq!(files, [changed.clone()]);
        assert_eq!(
            staging_slot(&mut files, &changed).as_deref(),
            Some(&changed)
        );
    }
}

#[test]
fn selected_folders_actual_drop_replaces_directory_inode_size_with_a_read_only_label() {
    let tmp = std::env::temp_dir().join(format!("folder-drop-{}", attachment_id("case")));
    let paths = [tmp.join("actorcore"), tmp.join("actorcore_motions")];
    for p in &paths {
        std::fs::create_dir_all(p).unwrap();
    }
    let (mut items, err) = attachments_from_drop_uris_checked(
        &paths
            .iter()
            .map(|p| format!("file://{}", p.display()))
            .collect::<Vec<_>>(),
        "drop",
    );
    std::fs::remove_dir_all(&tmp).unwrap();
    assert_eq!(err, None);
    assert_eq!(items.len(), 2);
    assert_ne!(items[0].id, items[1].id);
    for f in &mut items {
        assert_eq!(f.kind, AttachmentKind::Folder);
        assert_eq!(f.size_bytes.0, Some(0));
        assert_eq!(chip_caption(f, true), "未就绪");
        f.size_bytes.0 = Some(192);
        assert_eq!(chip_caption(f, true), "请重新选择");
        f.size_bytes.0 = Some(0);
        f.blob_digest = Some("a".repeat(64));
        f.local_path = None;
        assert_eq!(chip_caption(f, true), "未就绪");
        assert_eq!(history_caption(f, true), "文件夹引用");
        f.draft_blob_digest = Some("b".repeat(64));
        assert_eq!(chip_caption(f, true), "按需只读");
    }
}
