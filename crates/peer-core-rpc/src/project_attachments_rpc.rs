//! Project-Agent inline canvas reading, workspace input-image reading, and
//! path-based attachment ingestion (ADR 158 & ADR 165 §3.3 / Wave 2B).
//!
//! - `project.inline_canvas.read`: reads authorized workspace/scratch `.html`/`.htm`/`.svg`
//!   files (`<= 512 KiB`), strictly enforcing `canonicalize` root containment and hydrating
//!   safe relative local images (`<= 256 KiB` each, `<= 1 MiB` total) to `data:` URLs.
//! - `project.bot.read_input_image`: reads verified content-addressed workspace image blobs
//!   (`project-runtime/<ws>/attachment-blobs/<sha256>.<ext>`), rejecting symlinks/mismatches.
//! - `attachments.ingest_path`: ingests a user-selected local file path via bounded 64 KiB
//!   streaming chunks into workspace content-addressed storage so large attachments bypass
//!   base64 JSON-RPC inflation over IPC.

use crate::{project_bot::encode_base64, protocol::RpcError, server::ServerContext};
use peer_project_agent::{
    BotProfile, BotProfileStore, ProjectRegistry,
    attachments::{
        MAX_FILE_ATTACHMENT_BYTES, MAX_IMAGE_ATTACHMENT_BYTES, MAX_TEXT_ATTACHMENT_BYTES,
        normalize_user_upload, sanitize_attachment_filename,
    },
    is_valid_workspace_id,
};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};

pub const INLINE_CANVAS_BYTE_LIMIT: usize = 512 * 1024;
pub const INLINE_CANVAS_IMAGE_BYTE_LIMIT: usize = 256 * 1024;
pub const INLINE_CANVAS_IMAGE_TOTAL_LIMIT: usize = 1024 * 1024;
const STREAM_CHUNK_BYTES: usize = 64 * 1024;

const PROTECTED_DATA_HOME_ENTRIES: &[&str] = &[
    "approvals",
    "bot-bus",
    "bus",
    "conversations",
    "core-daemon.json",
    "goal-plans",
    "groups",
    "llm-providers",
    "llm-providers.json",
    "logs",
    "mcp",
    "mcp-servers.json",
    "project-runtime",
    "projects",
    "routines",
    "runtime-instances.json",
    "settings.json",
    "usage",
    "vault",
];

fn ok_fail(code: &str) -> Value {
    json!({ "ok": false, "code": code })
}

pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("tmp");
    let tmp = path.with_file_name(format!(".{file_name}.{}.tmp", uuid::Uuid::new_v4()));
    let write_res = (|| -> std::io::Result<()> {
        let mut f = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp)?;
        std::io::Write::write_all(&mut f, bytes)?;
        let _ = f.sync_all();
        drop(f);
        fs::rename(&tmp, path)?;
        Ok(())
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    write_res
}

fn valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn has_dot_dot_segment(raw: &str) -> bool {
    raw.split(['/', '\\']).any(|seg| seg == "..")
}

fn image_ext_for_mime(mime: &str) -> Option<&'static str> {
    match mime {
        "image/png" => Some("png"),
        "image/jpeg" | "image/jpg" => Some("jpg"),
        "image/gif" => Some("gif"),
        "image/webp" => Some("webp"),
        "image/bmp" => Some("bmp"),
        "image/tiff" => Some("tiff"),
        "image/avif" => Some("avif"),
        "image/heic" => Some("heic"),
        "image/heif" => Some("heif"),
        "image/svg+xml" => Some("svg"),
        _ => None,
    }
}

fn inline_canvas_image_mime(ext: &str) -> Option<&'static str> {
    match ext {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "svg" => Some("image/svg+xml"),
        _ => None,
    }
}

fn image_mime_for_ext(ext: &str) -> Option<(&'static str, &'static str)> {
    match ext {
        "png" => Some(("png", "image/png")),
        "jpg" | "jpeg" => Some(("jpg", "image/jpeg")),
        "gif" => Some(("gif", "image/gif")),
        "webp" => Some(("webp", "image/webp")),
        "bmp" => Some(("bmp", "image/bmp")),
        "tif" | "tiff" => Some(("tiff", "image/tiff")),
        "avif" => Some(("avif", "image/avif")),
        "heic" => Some(("heic", "image/heic")),
        "heif" => Some(("heif", "image/heif")),
        "svg" => Some(("svg", "image/svg+xml")),
        _ => None,
    }
}

fn text_mime_for_ext(ext: &str) -> Option<&'static str> {
    match ext {
        "txt" | "log" | "env" | "gitignore" => Some("text/plain"),
        "md" | "markdown" => Some("text/markdown"),
        "json" | "jsonl" => Some("application/json"),
        "yaml" | "yml" => Some("text/yaml"),
        "toml" => Some("application/toml"),
        "xml" => Some("application/xml"),
        "csv" => Some("text/csv"),
        "html" | "htm" => Some("text/html"),
        "css" | "scss" => Some("text/css"),
        "js" | "mjs" | "cjs" => Some("text/javascript"),
        "ts" | "tsx" | "jsx" => Some("text/typescript"),
        "rs" | "py" | "go" | "java" | "c" | "h" | "cpp" | "hpp" | "sh" | "zsh" | "bash" | "sql"
        | "rb" | "php" | "swift" | "kt" => Some("text/plain"),
        _ => None,
    }
}

fn file_mime_for_ext(ext: &str) -> Option<&'static str> {
    match ext {
        "mp4" | "m4v" => Some("video/mp4"),
        "mov" => Some("video/quicktime"),
        "webm" => Some("video/webm"),
        "mkv" => Some("video/x-matroska"),
        "avi" => Some("video/x-msvideo"),
        "mpeg" | "mpg" => Some("video/mpeg"),
        "ogv" => Some("video/ogg"),
        "3gp" => Some("video/3gpp"),
        "mp3" => Some("audio/mpeg"),
        "wav" => Some("audio/wav"),
        "m4a" => Some("audio/mp4"),
        "flac" => Some("audio/flac"),
        "ogg" => Some("audio/ogg"),
        "opus" => Some("audio/opus"),
        "aac" => Some("audio/aac"),
        "pdf" => Some("application/pdf"),
        "zip" => Some("application/zip"),
        "gz" | "tgz" => Some("application/gzip"),
        "tar" => Some("application/x-tar"),
        "7z" => Some("application/x-7z-compressed"),
        "rar" => Some("application/vnd.rar"),
        "bz2" => Some("application/x-bzip2"),
        "xz" => Some("application/x-xz"),
        "doc" => Some("application/msword"),
        "docx" => Some("application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
        "xls" => Some("application/vnd.ms-excel"),
        "xlsx" => Some("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
        "ppt" => Some("application/vnd.ms-powerpoint"),
        "pptx" => Some("application/vnd.openxmlformats-officedocument.presentationml.presentation"),
        "epub" => Some("application/epub+zip"),
        "wasm" => Some("application/wasm"),
        "sqlite" | "db" => Some("application/vnd.sqlite3"),
        other => text_mime_for_ext(other),
    }
}

fn resolve_file_mime<'a>(explicit_mime: Option<&'a str>, ext: &str) -> &'a str {
    let trimmed = explicit_mime.map(str::trim).filter(|s| !s.is_empty());
    match trimmed {
        Some(m) if !m.eq_ignore_ascii_case("application/octet-stream") => m,
        _ => file_mime_for_ext(ext).unwrap_or("application/octet-stream"),
    }
}

fn matches_raster_magic(mime: &str, bytes: &[u8]) -> bool {
    match mime {
        "image/png" => bytes.len() >= 8 && bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "image/jpeg" | "image/jpg" => bytes.len() >= 3 && bytes.starts_with(&[0xff, 0xd8, 0xff]),
        "image/gif" => {
            bytes.len() >= 6 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"))
        }
        "image/webp" => bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP",
        "image/bmp" => bytes.len() >= 2 && bytes.starts_with(b"BM"),
        "image/tiff" => {
            bytes.len() >= 4 && (bytes.starts_with(b"II*\x00") || bytes.starts_with(b"MM\x00*"))
        }
        "image/svg+xml" => std::str::from_utf8(bytes)
            .map(|s| s.contains("<svg") || s.contains("<SVG"))
            .unwrap_or(false),
        "image/avif" | "image/heic" | "image/heif" => bytes.len() >= 12 && &bytes[4..8] == b"ftyp",
        _ => false,
    }
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn inside_root(root: &Path, target: &Path) -> bool {
    target == root || target.starts_with(root)
}

fn path_denied_code(file: &str) -> Option<&'static str> {
    if file.trim().is_empty() {
        return Some("INVALID_INPUT");
    }
    if file.contains('\0') || has_dot_dot_segment(file) {
        return Some("PATH_DENIED");
    }
    None
}

fn find_attr_in_tag(tag: &str) -> Option<(usize, usize)> {
    // Locate `src="..."`, `href="..."`, or `xlink:href="..."` (single or double quotes, case-insensitive).
    let bytes = tag.as_bytes();
    let lower = tag.to_ascii_lowercase();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let rest = &lower[j..];
            let name_len = if rest.starts_with("xlink:href") {
                Some(10)
            } else if rest.starts_with("href") {
                Some(4)
            } else if rest.starts_with("src") {
                Some(3)
            } else {
                None
            };
            if let Some(nlen) = name_len {
                let mut k = j + nlen;
                while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                    k += 1;
                }
                if k < bytes.len() && bytes[k] == b'=' {
                    k += 1;
                    while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                        k += 1;
                    }
                    if k < bytes.len() && (bytes[k] == b'"' || bytes[k] == b'\'') {
                        let quote = bytes[k];
                        let val_start = k + 1;
                        if let Some(rel_end) = tag[val_start..].find(quote as char) {
                            return Some((val_start, val_start + rel_end));
                        }
                    }
                }
            }
        }
        i += 1;
    }
    None
}

fn resolve_inline_image_data_url(
    raw: &str,
    directory: &Path,
    roots: &[PathBuf],
    used: &mut usize,
) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lowered = trimmed.to_ascii_lowercase();
    if lowered.starts_with("data:") || lowered.starts_with("blob:") {
        return Some(raw.to_owned());
    }
    if lowered.starts_with("file:")
        || lowered.starts_with("http:")
        || lowered.starts_with("https:")
        || has_dot_dot_segment(raw)
        || Path::new(raw).is_absolute()
    {
        return None;
    }
    let ext = Path::new(raw)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())?;
    let mime = inline_canvas_image_mime(&ext)?;
    let candidate = normalize_lexical(&directory.join(raw));
    if !roots.iter().any(|r| inside_root(r, &candidate)) {
        return None;
    }
    let real = fs::canonicalize(&candidate).ok()?;
    if !roots.iter().any(|r| inside_root(r, &real)) {
        return None;
    }
    let meta = fs::metadata(&real).ok()?;
    if !meta.is_file()
        || meta.len() as usize > INLINE_CANVAS_IMAGE_BYTE_LIMIT
        || used.saturating_add(meta.len() as usize) > INLINE_CANVAS_IMAGE_TOTAL_LIMIT
    {
        return None;
    }
    let bytes = fs::read(&real).ok()?;
    if bytes.len() > INLINE_CANVAS_IMAGE_BYTE_LIMIT
        || used.saturating_add(bytes.len()) > INLINE_CANVAS_IMAGE_TOTAL_LIMIT
    {
        return None;
    }
    *used += bytes.len();
    Some(format!("data:{mime};base64,{}", encode_base64(&bytes)))
}

fn hydrate_inline_canvas_images(html: &str, directory: &Path, roots: &[PathBuf]) -> String {
    let mut out = String::with_capacity(html.len());
    let mut used = 0usize;
    let lower = html.to_ascii_lowercase();
    let mut cursor = 0usize;

    while let Some(rel_lt) = lower[cursor..].find('<') {
        let tag_start = cursor + rel_lt;
        let rest = &lower[tag_start + 1..];
        let is_img_tag = if rest.starts_with("image") {
            rest.as_bytes()
                .get(5)
                .is_none_or(|b| b.is_ascii_whitespace() || *b == b'>' || *b == b'/')
        } else if rest.starts_with("img") {
            rest.as_bytes()
                .get(3)
                .is_none_or(|b| b.is_ascii_whitespace() || *b == b'>' || *b == b'/')
        } else {
            false
        };
        if !is_img_tag {
            out.push_str(&html[cursor..tag_start + 1]);
            cursor = tag_start + 1;
            continue;
        }
        let Some(rel_gt) = html[tag_start..].find('>') else {
            break;
        };
        let tag_end = tag_start + rel_gt + 1;
        out.push_str(&html[cursor..tag_start]);
        let tag = &html[tag_start..tag_end];
        if let Some((val_start, val_end)) = find_attr_in_tag(tag) {
            let raw_val = &tag[val_start..val_end];
            if !raw_val.is_empty() {
                let replacement =
                    resolve_inline_image_data_url(raw_val, directory, roots, &mut used)
                        .unwrap_or_default();
                out.push_str(&tag[..val_start]);
                out.push_str(&replacement);
                out.push_str(&tag[val_end..]);
            } else {
                out.push_str(tag);
            }
        } else {
            out.push_str(tag);
        }
        cursor = tag_end;
    }
    out.push_str(&html[cursor..]);
    out
}

fn read_inline_canvas_from_roots(file: &str, roots: &[PathBuf]) -> Value {
    if let Some(code) = path_denied_code(file) {
        return ok_fail(code);
    }
    let ext = Path::new(file)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if !matches!(ext.as_str(), "html" | "htm" | "svg") {
        return ok_fail("UNSUPPORTED_TYPE");
    }
    let root_reals: Vec<PathBuf> = roots
        .iter()
        .filter(|r| !r.as_os_str().is_empty())
        .filter_map(|r| fs::canonicalize(r).ok())
        .collect();
    if root_reals.is_empty() {
        return ok_fail("PATH_DENIED");
    }

    let file_path = Path::new(file);
    let candidates: Vec<PathBuf> = if file_path.is_absolute() {
        vec![normalize_lexical(file_path)]
    } else {
        root_reals
            .iter()
            .map(|r| normalize_lexical(&r.join(file_path)))
            .collect()
    };

    let mut saw_outside = false;
    let mut found: Option<PathBuf> = None;
    for candidate in candidates {
        let Ok(real) = fs::canonicalize(&candidate) else {
            if !root_reals.iter().any(|r| inside_root(r, &candidate)) {
                saw_outside = true;
            }
            continue;
        };
        if !root_reals.iter().any(|r| inside_root(r, &real)) {
            saw_outside = true;
            continue;
        }
        found = Some(real);
        break;
    }
    let Some(target) = found else {
        return ok_fail(if saw_outside {
            "PATH_DENIED"
        } else {
            "NOT_FOUND"
        });
    };

    let Ok(meta) = fs::metadata(&target) else {
        return ok_fail("NOT_FOUND");
    };
    if !meta.is_file() {
        return ok_fail("UNSUPPORTED_TYPE");
    }
    if meta.len() as usize > INLINE_CANVAS_BYTE_LIMIT {
        return json!({ "ok": false, "code": "OVERSIZE", "bytes": meta.len() });
    }
    let Ok(bytes) = fs::read(&target) else {
        return ok_fail("NOT_FOUND");
    };
    if bytes.len() > INLINE_CANVAS_BYTE_LIMIT {
        return json!({ "ok": false, "code": "OVERSIZE", "bytes": bytes.len() });
    }
    let html = String::from_utf8_lossy(&bytes).into_owned();
    let dir = target.parent().unwrap_or_else(|| Path::new(""));
    let hydrated = hydrate_inline_canvas_images(&html, dir, &root_reals);
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_owned();
    json!({
        "ok": true,
        "html": hydrated,
        "bytes": bytes.len(),
        "fileName": file_name,
    })
}

// ---------------------------------------------------------------------------
// 1. project.inline_canvas.read
// ---------------------------------------------------------------------------

pub fn handle_inline_canvas_read(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let workspace_id = params
        .get("workspaceId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let file = params.get("file").and_then(Value::as_str).unwrap_or("");
    if let Some(code) = path_denied_code(file) {
        return Ok(ok_fail(code));
    }
    if !is_valid_workspace_id(workspace_id) {
        return Ok(ok_fail("PATH_DENIED"));
    }
    let data_home = &ctx.config.data_home;
    let Some(profile) = BotProfileStore::new(data_home)
        .read(workspace_id)
        .filter(BotProfile::is_active)
    else {
        return Ok(ok_fail("PATH_DENIED"));
    };
    let _ = profile;
    let mut roots = Vec::new();
    if let Ok(Some(entry)) = ProjectRegistry::new(data_home).get(workspace_id) {
        if !entry.real_path.trim().is_empty() {
            roots.push(PathBuf::from(entry.real_path));
        } else if !entry.path.trim().is_empty() {
            roots.push(PathBuf::from(entry.path));
        }
    }
    let scratch_dir = data_home
        .join("projects")
        .join(workspace_id)
        .join("scratch");
    if scratch_dir.is_dir() {
        roots.push(scratch_dir);
    }
    Ok(read_inline_canvas_from_roots(file, &roots))
}

// ---------------------------------------------------------------------------
// 2. project.bot.read_input_image
// ---------------------------------------------------------------------------

pub fn handle_read_input_image(ctx: &ServerContext, params: Value) -> Result<Value, RpcError> {
    let workspace_id = params
        .get("workspaceId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let blob_digest = params
        .get("blobDigest")
        .and_then(Value::as_str)
        .unwrap_or("");
    let mime_type = params.get("mimeType").and_then(Value::as_str).unwrap_or("");
    if !is_valid_workspace_id(workspace_id) || !valid_sha256_hex(blob_digest) {
        return Ok(ok_fail("NOT_FOUND"));
    }
    let Some(ext) = image_ext_for_mime(mime_type) else {
        return Ok(ok_fail("NOT_FOUND"));
    };
    let data_home = &ctx.config.data_home;
    if BotProfileStore::new(data_home)
        .read(workspace_id)
        .filter(BotProfile::is_active)
        .is_none()
    {
        return Ok(ok_fail("NOT_FOUND"));
    }

    let ws_dir = data_home.join("project-runtime").join(workspace_id);
    if !fs::symlink_metadata(&ws_dir).is_ok_and(|m| m.is_dir()) {
        return Ok(ok_fail("NOT_FOUND"));
    }
    let blobs_dir = ws_dir.join("attachment-blobs");
    if fs::symlink_metadata(&blobs_dir).is_ok_and(|m| m.is_dir()) {
        let file = blobs_dir.join(format!("{blob_digest}.{ext}"));
        if let Ok(meta) = fs::symlink_metadata(&file)
            && meta.is_file()
            && meta.len() > 0
            && (meta.len() as usize) <= MAX_IMAGE_ATTACHMENT_BYTES
            && let Ok(bytes) = fs::read(&file)
            && !bytes.is_empty()
            && bytes.len() <= MAX_IMAGE_ATTACHMENT_BYTES
        {
            let actual = format!("{:x}", Sha256::digest(&bytes));
            if actual == blob_digest {
                return Ok(json!({
                    "ok": true,
                    "dataUrl": format!("data:{mime_type};base64,{}", encode_base64(&bytes)),
                }));
            }
        }
    }

    // Fallback: allow reading a verified draft upload blob if its digest was passed directly.
    if let Ok(hydrated) = ctx
        .project_host
        .host()
        .drafts()
        .read_blob_by_digest(workspace_id, blob_digest)
        && hydrated.get("kind").and_then(Value::as_str) == Some("image")
        && hydrated.get("mimeType").and_then(Value::as_str) == Some(mime_type)
        && let Some(data_url) = hydrated.get("dataUrl").and_then(Value::as_str)
    {
        return Ok(json!({ "ok": true, "dataUrl": data_url }));
    }

    Ok(ok_fail("NOT_FOUND"))
}

// ---------------------------------------------------------------------------
// 3. attachments.ingest_path (ADR 165 §3.3)
// ---------------------------------------------------------------------------

fn is_protected_data_home_path(data_home: &Path, canon_target: &Path) -> bool {
    let Ok(canon_home) = fs::canonicalize(data_home) else {
        return false;
    };
    if !inside_root(&canon_home, canon_target) {
        return false;
    }
    let Ok(rel) = canon_target.strip_prefix(&canon_home) else {
        return false;
    };
    let Some(first) = rel.components().next() else {
        return true;
    };
    let first_str = first.as_os_str().to_string_lossy();
    PROTECTED_DATA_HOME_ENTRIES
        .iter()
        .any(|entry| *entry == first_str.as_ref())
}

fn stream_read_from_file(
    file: &mut File,
    max_bytes: usize,
) -> Result<(Vec<u8>, String), &'static str> {
    let mut hasher = Sha256::new();
    let mut out = Vec::new();
    let mut buf = [0u8; STREAM_CHUNK_BYTES];
    loop {
        let n = file.read(&mut buf).map_err(|_| "ATTACHMENT_READ_FAILED")?;
        if n == 0 {
            break;
        }
        if out.len().saturating_add(n) > max_bytes {
            return Err("ATTACHMENT_TOO_LARGE");
        }
        hasher.update(&buf[..n]);
        out.extend_from_slice(&buf[..n]);
    }
    let digest = format!("{:x}", hasher.finalize());
    Ok((out, digest))
}

fn ensure_private_dir(path: &Path) -> Result<(), &'static str> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err("PATH_DENIED");
        }
        return Ok(());
    }
    fs::create_dir_all(path).map_err(|_| "ATTACHMENT_WRITE_FAILED")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
    }
    let meta = fs::symlink_metadata(path).map_err(|_| "ATTACHMENT_WRITE_FAILED")?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err("PATH_DENIED");
    }
    Ok(())
}

/// Stream-stage an opened regular file into
/// `<ws_runtime_dir>/attachment-files/<sha256>/<sanitized_name>` using fixed 64 KiB
/// chunks (zero whole-file RAM buffering), `0o600` temp file permissions, atomic rename,
/// and content-addressed deduplication.
fn stream_stage_managed_file(
    ws_runtime_dir: &Path,
    source: &mut File,
    sanitized_name: &str,
) -> Result<(String, u64), &'static str> {
    let files_root = ws_runtime_dir.join("attachment-files");
    ensure_private_dir(&files_root)?;

    let tmp_path = files_root.join(format!(".{}.tmp", uuid::Uuid::new_v4()));
    let mut open_tmp = fs::OpenOptions::new();
    open_tmp.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open_tmp.mode(0o600);
    }
    let mut tmp_file = open_tmp
        .open(&tmp_path)
        .map_err(|_| "ATTACHMENT_WRITE_FAILED")?;

    let stream_res = (|| -> Result<(String, u64), &'static str> {
        let mut hasher = Sha256::new();
        let mut total: u64 = 0;
        let mut buf = [0u8; STREAM_CHUNK_BYTES];
        loop {
            let n = source
                .read(&mut buf)
                .map_err(|_| "ATTACHMENT_READ_FAILED")?;
            if n == 0 {
                break;
            }
            total = total.saturating_add(n as u64);
            if total > MAX_FILE_ATTACHMENT_BYTES {
                return Err("ATTACHMENT_TOO_LARGE");
            }
            hasher.update(&buf[..n]);
            tmp_file
                .write_all(&buf[..n])
                .map_err(|_| "ATTACHMENT_WRITE_FAILED")?;
        }
        if total == 0 {
            return Err("ATTACHMENT_EMPTY");
        }
        let _ = tmp_file.sync_all();
        Ok((format!("{:x}", hasher.finalize()), total))
    })();
    drop(tmp_file);

    let (digest, total) = match stream_res {
        Ok(pair) => pair,
        Err(code) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(code);
        }
    };

    let digest_dir = files_root.join(&digest);
    if let Err(code) = ensure_private_dir(&digest_dir) {
        let _ = fs::remove_file(&tmp_path);
        return Err(code);
    }

    let final_path = digest_dir.join(sanitized_name);
    if let Ok(existing) = fs::symlink_metadata(&final_path) {
        if existing.file_type().is_symlink() || !existing.is_file() {
            let _ = fs::remove_file(&tmp_path);
            return Err("PATH_DENIED");
        }
        if existing.len() == total {
            let _ = fs::remove_file(&tmp_path);
            return Ok((digest, total));
        }
    }

    if fs::rename(&tmp_path, &final_path).is_err() {
        let _ = fs::remove_file(&tmp_path);
        if let Ok(existing) = fs::symlink_metadata(&final_path)
            && !existing.file_type().is_symlink()
            && existing.is_file()
            && existing.len() == total
        {
            return Ok((digest, total));
        }
        return Err("ATTACHMENT_WRITE_FAILED");
    }

    Ok((digest, total))
}

fn write_canonical_draft_blob(
    ws_runtime_dir: &Path,
    normalized: &Value,
) -> Result<String, &'static str> {
    // Match exact canonical upload key order (`id, name, mimeType, size, sourceKind, kind, [dataUrl | text | blobDigest]`).
    let mut ordered = Vec::new();
    let push_str = |vec: &mut Vec<String>, key: &str, val: &str| {
        let encoded = serde_json::to_string(val).unwrap_or_else(|_| "\"\"".to_owned());
        vec.push(format!("\"{key}\":{encoded}"));
    };
    push_str(
        &mut ordered,
        "id",
        normalized["id"].as_str().unwrap_or("attachment"),
    );
    push_str(
        &mut ordered,
        "name",
        normalized["name"].as_str().unwrap_or("file"),
    );
    push_str(
        &mut ordered,
        "mimeType",
        normalized["mimeType"]
            .as_str()
            .unwrap_or("application/octet-stream"),
    );
    ordered.push(format!(
        "\"size\":{}",
        normalized["size"].as_u64().unwrap_or(0)
    ));
    push_str(&mut ordered, "sourceKind", "user_upload");
    push_str(
        &mut ordered,
        "kind",
        normalized["kind"].as_str().unwrap_or("unsupported"),
    );
    if let Some(url) = normalized.get("dataUrl").and_then(Value::as_str) {
        push_str(&mut ordered, "dataUrl", url);
    }
    if let Some(text) = normalized.get("text").and_then(Value::as_str) {
        push_str(&mut ordered, "text", text);
    }
    if let Some(blob_digest) = normalized.get("blobDigest").and_then(Value::as_str) {
        push_str(&mut ordered, "blobDigest", blob_digest);
    }
    let body = format!("{{{}}}", ordered.join(","));
    let digest = format!("{:x}", Sha256::digest(body.as_bytes()));
    let blob_path = ws_runtime_dir
        .join("input-draft-blobs")
        .join(format!("{digest}.json"));
    if !blob_path.exists() {
        atomic_write(&blob_path, body.as_bytes()).map_err(|_| "ATTACHMENT_WRITE_FAILED")?;
    }
    Ok(digest)
}

pub(crate) struct IngestedAttachment {
    pub(crate) summary: Value,
    pub(crate) hydrated: Value,
}

pub(crate) fn ingest_attachment_path(
    data_home: &Path,
    workspace_id: &str,
    raw_path: &str,
    explicit_id: Option<&str>,
    explicit_name: Option<&str>,
    explicit_mime: Option<&str>,
) -> Result<IngestedAttachment, &'static str> {
    if !is_valid_workspace_id(workspace_id) {
        return Err("INVALID_INPUT");
    }
    if BotProfileStore::new(data_home)
        .read(workspace_id)
        .filter(BotProfile::is_active)
        .is_none()
    {
        return Err("NOT_FOUND");
    }
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err("INVALID_INPUT");
    }
    if trimmed.contains('\0') || has_dot_dot_segment(trimmed) {
        return Err("PATH_DENIED");
    }
    let req_path = Path::new(trimmed);
    if !req_path.is_absolute() {
        return Err("PATH_DENIED");
    }
    let lmeta = fs::symlink_metadata(req_path).map_err(|_| "NOT_FOUND")?;
    if lmeta.file_type().is_symlink() {
        return Err("PATH_DENIED");
    }
    if !lmeta.is_file() {
        return Err("INVALID_ATTACHMENT");
    }
    let canon = fs::canonicalize(req_path).map_err(|_| "NOT_FOUND")?;
    if is_protected_data_home_path(data_home, &canon) {
        return Err("PATH_DENIED");
    }
    let mut source_file = peer_store::open_readonly_nofollow(req_path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            "NOT_FOUND"
        } else {
            "PATH_DENIED"
        }
    })?;
    let meta = source_file
        .metadata()
        .map_err(|_| "ATTACHMENT_READ_FAILED")?;
    if !meta.is_file() {
        return Err("INVALID_ATTACHMENT");
    }

    let file_name = explicit_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            canon
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "file".to_owned());
    let ext = Path::new(&file_name)
        .extension()
        .or_else(|| canon.extension())
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let image_info = explicit_mime
        .and_then(|m| image_ext_for_mime(m).map(|e| (e, m)))
        .or_else(|| image_mime_for_ext(&ext));
    let ws_runtime_dir = data_home.join("project-runtime").join(workspace_id);

    if let Some((img_ext, mime)) = image_info {
        if meta.len() == 0 {
            return Err("ATTACHMENT_EMPTY");
        }
        if meta.len() as usize > MAX_IMAGE_ATTACHMENT_BYTES {
            return Err("ATTACHMENT_TOO_LARGE");
        }
        let (bytes, blob_digest) =
            stream_read_from_file(&mut source_file, MAX_IMAGE_ATTACHMENT_BYTES)?;
        if bytes.is_empty() {
            return Err("ATTACHMENT_EMPTY");
        }
        if !matches_raster_magic(mime, &bytes) {
            return Err("INVALID_ATTACHMENT");
        }
        let blob_path = ws_runtime_dir
            .join("attachment-blobs")
            .join(format!("{blob_digest}.{img_ext}"));
        if !blob_path.exists() {
            atomic_write(&blob_path, &bytes).map_err(|_| "ATTACHMENT_WRITE_FAILED")?;
        }
        let id = explicit_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("att-{}", &blob_digest[..16]));
        let data_url = format!("data:{mime};base64,{}", encode_base64(&bytes));
        let raw_upload = json!({
            "id": id,
            "name": file_name,
            "mimeType": mime,
            "size": bytes.len(),
            "sourceKind": "user_upload",
            "kind": "image",
            "dataUrl": data_url,
        });
        let hydrated = normalize_user_upload(&raw_upload).map_err(|_| "INVALID_ATTACHMENT")?;
        let draft_digest = write_canonical_draft_blob(&ws_runtime_dir, &hydrated)?;
        let summary = json!({
            "id": hydrated["id"],
            "name": hydrated["name"],
            "mimeType": hydrated["mimeType"],
            "sizeBytes": hydrated["size"],
            "sourceKind": "user_upload",
            "kind": "image",
            "blobDigest": blob_digest,
            "draftBlobDigest": draft_digest,
        });
        return Ok(IngestedAttachment { summary, hydrated });
    }

    let text_mime = explicit_mime
        .filter(|m| m.starts_with("text/") || *m == "application/json" || *m == "application/xml")
        .or_else(|| text_mime_for_ext(&ext));
    if let Some(mime) = text_mime
        && meta.len() as usize <= MAX_TEXT_ATTACHMENT_BYTES
    {
        let (bytes, content_digest) =
            stream_read_from_file(&mut source_file, MAX_TEXT_ATTACHMENT_BYTES)?;
        if let Ok(text) = String::from_utf8(bytes) {
            let id = explicit_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("att-{}", &content_digest[..16]));
            let raw_upload = json!({
                "id": id,
                "name": file_name,
                "mimeType": mime,
                "size": text.len(),
                "sourceKind": "user_upload",
                "kind": "text",
                "text": text,
            });
            let hydrated = normalize_user_upload(&raw_upload).map_err(|_| "INVALID_ATTACHMENT")?;
            let draft_digest = write_canonical_draft_blob(&ws_runtime_dir, &hydrated)?;
            let summary = json!({
                "id": hydrated["id"],
                "name": hydrated["name"],
                "mimeType": hydrated["mimeType"],
                "sizeBytes": hydrated["size"],
                "sourceKind": "user_upload",
                "kind": "text",
                "blobDigest": content_digest,
                "draftBlobDigest": draft_digest,
            });
            return Ok(IngestedAttachment { summary, hydrated });
        }
        // Re-open the verified file handle if non-UTF-8 text bytes fell through to managed file staging.
        source_file = peer_store::open_readonly_nofollow(req_path).map_err(|_| "PATH_DENIED")?;
    }

    // Managed content-addressed streaming file staging (`kind: "file"`) for videos, audio,
    // PDFs, archives, binary files, non-UTF-8 text, and oversized (> 512 KiB) text/log files.
    if meta.len() == 0 {
        return Err("ATTACHMENT_EMPTY");
    }
    if meta.len() > MAX_FILE_ATTACHMENT_BYTES {
        return Err("ATTACHMENT_TOO_LARGE");
    }
    let sanitized_name = sanitize_attachment_filename(&file_name);
    let mime = resolve_file_mime(explicit_mime, &ext);
    let (blob_digest, staged_bytes) =
        stream_stage_managed_file(&ws_runtime_dir, &mut source_file, &sanitized_name)?;
    let id = explicit_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("att-{}", &blob_digest[..16]));
    let raw_upload = json!({
        "id": id,
        "name": sanitized_name,
        "mimeType": mime,
        "size": staged_bytes,
        "sourceKind": "user_upload",
        "kind": "file",
        "blobDigest": blob_digest,
    });
    let hydrated = normalize_user_upload(&raw_upload).map_err(|_| "INVALID_ATTACHMENT")?;
    let draft_digest = write_canonical_draft_blob(&ws_runtime_dir, &hydrated)?;
    let summary = json!({
        "id": hydrated["id"],
        "name": hydrated["name"],
        "mimeType": hydrated["mimeType"],
        "sizeBytes": hydrated["size"],
        "sourceKind": "user_upload",
        "kind": "file",
        "blobDigest": blob_digest,
        "draftBlobDigest": draft_digest,
    });
    Ok(IngestedAttachment { summary, hydrated })
}

pub fn handle_attachments_ingest_path(
    ctx: &ServerContext,
    params: Value,
) -> Result<Value, RpcError> {
    let workspace_id = params
        .get("workspaceId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let raw_path = params
        .get("path")
        .or_else(|| params.get("localPath"))
        .or_else(|| params.get("sourcePath"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let explicit_id = params.get("id").and_then(Value::as_str);
    let explicit_name = params.get("name").and_then(Value::as_str);
    let explicit_mime = params.get("mimeType").and_then(Value::as_str);
    if explicit_mime == Some("inode/directory") {
        // This operation is only reachable from an explicit local selection,
        // never from a path in submit, a model call, a draft or a retry.
        let Some(id) = explicit_id.filter(|_| ctx.input_negotiated()) else {
            return Ok(ok_fail("FOLDER_MAIN_CHAT_ONLY"));
        };
        let home = &ctx.config.data_home;
        let att = match peer_project_agent::attachments::folders::select(
            home,
            workspace_id,
            Path::new(raw_path),
            id,
        ) {
            Ok(a) if explicit_name == a["name"].as_str() => a,
            Ok(_) => return Ok(ok_fail("INVALID_ATTACHMENT")),
            Err(code) => return Ok(ok_fail(code)),
        };
        let dir = home.join("project-runtime").join(workspace_id);
        let draft = match write_canonical_draft_blob(&dir, &att) {
            Ok(value) => value,
            Err(code) => return Ok(ok_fail(code)),
        };
        return Ok(
            json!({"ok":true,"attachment":{"id":att["id"],"name":att["name"],
            "kind":"folder","mimeType":att["mimeType"],"sizeBytes":0,
            "blobDigest":att["blobDigest"],"draftBlobDigest":draft}}),
        );
    }
    match ingest_attachment_path(
        &ctx.config.data_home,
        workspace_id,
        raw_path,
        explicit_id,
        explicit_name,
        explicit_mime,
    ) {
        Ok(ingested) => Ok(json!({
            "ok": true,
            "attachment": ingested.summary,
        })),
        Err(code) => Ok(ok_fail(code)),
    }
}

fn strip_client_path_fields(mut value: Value) -> Value {
    if let Some(obj) = value.as_object_mut() {
        obj.remove("localPath");
        obj.remove("sourcePath");
        obj.remove("filePath");
    }
    value
}

/// Resolve an incoming attachment object that may carry `localPath`/`sourcePath`,
/// `draftBlobDigest`, `blobDigest` (`kind: "file"`), or a draft-backed `id` for `surface`
/// into a canonical upload object. Always strips untrusted client path fields.
pub(crate) fn resolve_incoming_attachment(
    ctx: &ServerContext,
    workspace_id: &str,
    surface: Option<&str>,
    item: Value,
) -> Result<Value, &'static str> {
    if item["kind"] == "folder" {
        if surface != Some("desktop") || !ctx.input_negotiated() {
            return Err("FOLDER_MAIN_CHAT_ONLY");
        }
        let canonical = normalize_user_upload(&item).map_err(|_| "INVALID_ATTACHMENT")?;
        let digest = item["draftBlobDigest"]
            .as_str()
            .filter(|s| valid_sha256_hex(s))
            .ok_or("INVALID_ATTACHMENT")?;
        let saved = ctx
            .project_host
            .host()
            .drafts()
            .read_blob_by_digest(workspace_id, digest)
            .map_err(|_| "FOLDER_REFERENCE_UNAVAILABLE")?;
        if saved != canonical {
            return Err("FOLDER_REFERENCE_UNAVAILABLE");
        }
        peer_project_agent::attachments::folders::resolve(
            &ctx.config.data_home,
            workspace_id,
            &canonical,
        )
        .map_err(|_| "FOLDER_REFERENCE_UNAVAILABLE")?;
        return Ok(canonical);
    }
    if item.get("kind").and_then(Value::as_str) == Some("file")
        && item
            .get("blobDigest")
            .and_then(Value::as_str)
            .is_some_and(valid_sha256_hex)
    {
        return Ok(strip_client_path_fields(item));
    }

    let missing_body = item
        .get("dataUrl")
        .and_then(Value::as_str)
        .map(str::trim)
        .is_none_or(str::is_empty)
        && item.get("text").and_then(Value::as_str).is_none();

    if missing_body && let Some(digest) = item.get("draftBlobDigest").and_then(Value::as_str) {
        let hydrated = ctx
            .project_host
            .host()
            .drafts()
            .read_blob_by_digest(workspace_id, digest)
            .map_err(|err| err.code)?;
        if hydrated["kind"] == "folder" {
            return Err("INVALID_ATTACHMENT");
        }
        if hydrated["kind"] == "text"
            && let Some(key) = item["blobDigest"].as_str()
        {
            let text = hydrated["text"].as_str().ok_or("INVALID_ATTACHMENT")?;
            if item["kind"] != "text"
                || item["mimeType"] != hydrated["mimeType"]
                || item["name"] != hydrated["name"]
                || item["sizeBytes"] != hydrated["size"]
                || format!("{:x}", Sha256::digest(text.as_bytes())) != key
            {
                return Err("INVALID_ATTACHMENT");
            }
        }
        if let Some(expected_id) = item.get("id").and_then(Value::as_str)
            && hydrated.get("id").and_then(Value::as_str) != Some(expected_id)
        {
            return Err("INVALID_ATTACHMENT");
        }
        return Ok(strip_client_path_fields(hydrated));
    }

    if missing_body
        && let Some(local_path) = item
            .get("localPath")
            .or_else(|| item.get("sourcePath"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
    {
        let ingested = ingest_attachment_path(
            &ctx.config.data_home,
            workspace_id,
            local_path,
            item.get("id").and_then(Value::as_str),
            item.get("name").and_then(Value::as_str),
            item.get("mimeType").and_then(Value::as_str),
        )?;
        return Ok(strip_client_path_fields(ingested.hydrated));
    }

    // Fallback: look up draft-backed upload by `id` on `surface`.
    if missing_body
        && let Some(att_id) = item.get("id").and_then(Value::as_str)
        && let Some(surf) = surface.filter(|s| matches!(*s, "desktop" | "quick_chat" | "tui"))
    {
        let draft_file = ctx
            .config
            .data_home
            .join("project-runtime")
            .join(workspace_id)
            .join("input-drafts")
            .join(format!("{surf}.json"));
        if let Ok(raw) = fs::read_to_string(&draft_file)
            && let Ok(parsed) = serde_json::from_str::<Value>(&raw)
            && let Some(digest) = parsed["uploads"][att_id].as_str()
            && valid_sha256_hex(digest)
            && let Ok(hydrated) = ctx
                .project_host
                .host()
                .drafts()
                .read_blob_by_digest(workspace_id, digest)
        {
            if hydrated["kind"] == "folder" {
                return Err("INVALID_ATTACHMENT");
            }
            return Ok(strip_client_path_fields(hydrated));
        }
    }

    Ok(strip_client_path_fields(item))
}

/// Resolve any `localPath`/`sourcePath` or `draftBlobDigest` entries inside
/// `project.bot.writeInputDraft` `uploads` before strict CAS persistence.
pub(crate) fn hydrate_draft_write_uploads(
    ctx: &ServerContext,
    workspace_id: &str,
    params: Value,
) -> Result<Value, &'static str> {
    let Some(mut obj) = params.as_object().cloned() else {
        return Ok(params);
    };
    let Some(uploads) = obj.get("uploads").and_then(Value::as_array) else {
        return Ok(Value::Object(obj));
    };
    let needs_hydration = uploads.iter().any(|item| {
        item.get("localPath").is_some()
            || item.get("sourcePath").is_some()
            || item.get("filePath").is_some()
            || (item.get("draftBlobDigest").is_some()
                && item.get("dataUrl").is_none()
                && item.get("text").is_none()
                && !(item.get("kind").and_then(Value::as_str) == Some("file")
                    && item
                        .get("blobDigest")
                        .and_then(Value::as_str)
                        .is_some_and(valid_sha256_hex)))
    });
    if !needs_hydration {
        return Ok(Value::Object(obj));
    }
    let surface = obj
        .get("surface")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let mut resolved = Vec::with_capacity(uploads.len());
    for item in uploads {
        let hydrated =
            resolve_incoming_attachment(ctx, workspace_id, surface.as_deref(), item.clone())?;
        // Ensure `write_strict` only sees canonical upload keys.
        if let Some(map) = hydrated.as_object() {
            let mut clean = Map::new();
            for key in [
                "id",
                "name",
                "mimeType",
                "size",
                "sourceKind",
                "kind",
                "dataUrl",
                "text",
                "blobDigest",
            ] {
                if let Some(v) = map.get(key) {
                    clean.insert(key.to_owned(), v.clone());
                }
            }
            resolved.push(Value::Object(clean));
        } else {
            resolved.push(hydrated);
        }
    }
    obj.insert("uploads".to_owned(), Value::Array(resolved));
    Ok(Value::Object(obj))
}

#[cfg(test)]
mod tests {
    use super::*;
    use peer_project_agent::attachments::resolve_workspace_file_attachment_path;
    use tempfile::tempdir;

    fn setup_active_workspace(home: &Path, ws_id: &str) {
        let store = BotProfileStore::new(home);
        let conv_id = format!("conv-{ws_id}");
        store
            .create(&peer_project_agent::CreateBotProfile {
                workspace_id: ws_id,
                display_name: "Test Bot",
                managed: false,
                agent_conversation_id: &conv_id,
                avatar_salt: ws_id,
            })
            .unwrap();
    }

    #[test]
    fn ingest_stages_video_and_oversized_text_and_deduplicates_safely() {
        let dir = tempdir().unwrap();
        let home = dir.path().join("home");
        let src_dir = dir.path().join("src");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&src_dir).unwrap();
        let ws = "ws-media-1";
        setup_active_workspace(&home, ws);

        // 1. Video (.mp4) streams into attachment-files/<sha256>/<sanitized_name> with video/mp4 MIME.
        let video_src = src_dir.join("演示 视频 (1).mp4");
        let video_bytes = vec![
            0x00, 0x00, 0x00, 0x18, b'f', b't', b'y', b'p', b'm', b'p', b'4', b'2',
        ];
        fs::write(&video_src, &video_bytes).unwrap();
        let expected_digest = format!("{:x}", Sha256::digest(&video_bytes));

        let ingested = ingest_attachment_path(
            &home,
            ws,
            video_src.to_str().unwrap(),
            Some("att-vid-1"),
            None,
            Some("application/octet-stream"),
        )
        .unwrap();
        assert_eq!(ingested.summary["kind"], "file");
        assert_eq!(ingested.summary["mimeType"], "video/mp4");
        assert_eq!(ingested.summary["sizeBytes"], video_bytes.len());
        assert_eq!(ingested.summary["blobDigest"], expected_digest);
        assert_eq!(ingested.summary["name"], "演示_视频_1.mp4");
        assert!(
            ingested.summary["draftBlobDigest"]
                .as_str()
                .is_some_and(valid_sha256_hex)
        );
        assert!(ingested.hydrated.get("localPath").is_none());
        assert!(ingested.hydrated.get("filePath").is_none());

        let resolved = resolve_workspace_file_attachment_path(&home, ws, &ingested.hydrated)
            .expect("staged video must resolve inside attachment-files");
        assert_eq!(fs::read(&resolved).unwrap(), video_bytes);

        // Deduplicate on second ingest and leave zero .tmp leftovers.
        let again = ingest_attachment_path(
            &home,
            ws,
            video_src.to_str().unwrap(),
            Some("att-vid-2"),
            None,
            None,
        )
        .unwrap();
        assert_eq!(again.summary["blobDigest"], expected_digest);
        let att_root = home
            .join("project-runtime")
            .join(ws)
            .join("attachment-files");
        for entry in fs::read_dir(&att_root).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            assert!(
                !name.ends_with(".tmp"),
                "unexpected leftover temp file: {name}"
            );
        }

        // 2. Oversized text (> 512 KiB) automatically routes to kind: "file" instead of failing.
        let large_log = src_dir.join("server.log");
        let log_bytes = vec![b'L'; MAX_TEXT_ATTACHMENT_BYTES + 4096];
        fs::write(&large_log, &log_bytes).unwrap();
        let log_ingested = ingest_attachment_path(
            &home,
            ws,
            large_log.to_str().unwrap(),
            None,
            None,
            Some("text/plain"),
        )
        .unwrap();
        assert_eq!(log_ingested.summary["kind"], "file");
        assert_eq!(log_ingested.summary["mimeType"], "text/plain");
        assert_eq!(log_ingested.summary["sizeBytes"], log_bytes.len());
        assert!(
            resolve_workspace_file_attachment_path(&home, ws, &log_ingested.hydrated).is_some()
        );

        // 3. Empty file returns ATTACHMENT_EMPTY; directory returns INVALID_ATTACHMENT.
        let empty_mp4 = src_dir.join("empty.mp4");
        fs::write(&empty_mp4, b"").unwrap();
        assert_eq!(
            ingest_attachment_path(&home, ws, empty_mp4.to_str().unwrap(), None, None, None).err(),
            Some("ATTACHMENT_EMPTY")
        );
        assert_eq!(
            ingest_attachment_path(&home, ws, src_dir.to_str().unwrap(), None, None, None).err(),
            Some("INVALID_ATTACHMENT")
        );

        // 4. Symlink source is rejected with PATH_DENIED.
        #[cfg(unix)]
        {
            let link = src_dir.join("link.mp4");
            std::os::unix::fs::symlink(&video_src, &link).unwrap();
            assert_eq!(
                ingest_attachment_path(&home, ws, link.to_str().unwrap(), None, None, None).err(),
                Some("PATH_DENIED")
            );
        }

        // 5. Sparse file exceeding 512 MiB returns ATTACHMENT_TOO_LARGE without buffering.
        let huge_bin = src_dir.join("huge.bin");
        let f = File::create(&huge_bin).unwrap();
        f.set_len(MAX_FILE_ATTACHMENT_BYTES + 1).unwrap();
        drop(f);
        assert_eq!(
            ingest_attachment_path(&home, ws, huge_bin.to_str().unwrap(), None, None, None).err(),
            Some("ATTACHMENT_TOO_LARGE")
        );
    }
}

#[cfg(test)]
mod ordered_tests {
    use super::*;
    #[tokio::test]
    async fn ingest_persist_and_read_preserve_id_and_size() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let engine = crate::CoreEngine::new(
            crate::CoreServerConfig::new("test", home.path().into()),
            Default::default(),
            None,
        )
        .unwrap();
        let ctx = engine.context_for_client(1);
        let (workspace, _) = ctx
            .project_host
            .host()
            .bind_workspace(repo.path(), Some("Files"))
            .unwrap();
        let file = repo.path().join("draft.txt");
        std::fs::write(&file, "hello").unwrap();
        let id = "att-ordered";
        let result = handle_attachments_ingest_path(
            &ctx,
            json!({"id":id,"workspaceId":workspace.workspace_id,"path":file}),
        )
        .unwrap();
        let summary = &result["attachment"];
        assert_eq!(summary["id"], id);
        assert_eq!(summary["sizeBytes"], 5);
        assert!(summary.get("size").is_none());
        let persisted =
            resolve_incoming_attachment(&ctx, &workspace.workspace_id, None, summary.clone())
                .unwrap();
        let wire: peer_contract::wire::Attachment = serde_json::from_value(persisted).unwrap();
        assert_eq!(wire.id, id);
        assert_eq!(wire.size_bytes.0, Some(5));
        assert_eq!(json!(wire)["sizeBytes"], 5);
        engine.shutdown_and_drain().await;
    }
}
