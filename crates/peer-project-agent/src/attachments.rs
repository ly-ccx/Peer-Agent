//! Multimodal user upload admission, local image loading, and canonical history
//! attachment projection (`packages/runtime-node/src/project-agent/input-attachments.mjs`
//! and `crates/peer-runtime/src/canonical_history.rs`).

use crate::{ProjectError, atomic_write, is_valid_input_id, is_valid_workspace_id};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use peer_protocol::runtime_harness::RuntimeKind;
use peer_runtime::harness::{
    EXTERNAL_MAX_IMAGE_COUNT, EXTERNAL_MAX_TOTAL_IMAGE_BYTES, ExternalImageAttachment,
    is_supported_external_image_mime, matches_image_magic as matches_external_image_magic,
    max_external_image_bytes,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};

pub const INPUT_ATTACHMENT_LIMIT: usize = 100;
pub const MAX_IMAGE_ATTACHMENT_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_TEXT_ATTACHMENT_BYTES: usize = 512 * 1024;
pub const MAX_FILE_ATTACHMENT_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_ATTACHMENT_FILENAME_CHARS: usize = 120;
pub const FALLBACK_ATTACHMENT_FILENAME: &str = "attachment.bin";
/// Images larger than this decoded threshold are stored out-of-line in
/// `<workspace_runtime>/attachment-blobs/<sha256>.<ext>` so JSONL logs and RPC frames
/// stay compact even with 100+ high-resolution screenshots.
pub const INLINE_IMAGE_THRESHOLD_BYTES: usize = 32 * 1024;

fn base64_encode(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

fn base64_decode_strict(s: &str) -> Result<Vec<u8>, ProjectError> {
    if s.is_empty() {
        return Err(ProjectError::new(
            "INVALID_ATTACHMENT",
            "attachment image data is invalid",
        ));
    }
    STANDARD
        .decode(s)
        .map_err(|_| ProjectError::new("INVALID_ATTACHMENT", "attachment image data is invalid"))
}

fn clip_token(raw: Option<&str>, limit: usize, fallback: &str) -> String {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return fallback.to_owned();
    };
    s.chars().take(limit).collect()
}

fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_windows_reserved_stem(upper: &str) -> bool {
    matches!(
        upper,
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Sanitize an attachment filename consistently across Core and RPC staging:
/// basename only, strips separators / control chars / `..` / leading dots, keeps Unicode
/// letters/digits, `_`, `-`, and a safe extension up to 120 Unicode scalar values.
pub fn sanitize_attachment_filename(raw: &str) -> String {
    if raw.is_empty() {
        return FALLBACK_ATTACHMENT_FILENAME.to_owned();
    }
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let mut cleaned = String::with_capacity(base.len());
    for ch in base.chars() {
        if ch.is_control() {
            continue;
        }
        if ch == '_' || ch == '-' || ch == '.' || ch.is_alphanumeric() {
            cleaned.push(ch);
        } else {
            cleaned.push('_');
        }
    }
    let mut collapsed = String::with_capacity(cleaned.len());
    let mut prev: Option<char> = None;
    for ch in cleaned.chars() {
        if (ch == '.' || ch == '_') && prev == Some(ch) {
            continue;
        }
        collapsed.push(ch);
        prev = Some(ch);
    }
    let trimmed = collapsed.trim_matches(['.', '_', '-']);
    if trimmed.is_empty() {
        return FALLBACK_ATTACHMENT_FILENAME.to_owned();
    }

    let (mut stem, ext) = match trimmed.rfind('.') {
        Some(dot) if dot > 0 => {
            let candidate_ext = &trimmed[dot + 1..];
            if !candidate_ext.is_empty()
                && candidate_ext.len() <= 16
                && candidate_ext.bytes().all(|b| b.is_ascii_alphanumeric())
            {
                let s = trimmed[..dot].trim_end_matches(['.', '_', '-']);
                (s.to_owned(), format!(".{candidate_ext}"))
            } else {
                (trimmed.to_owned(), String::new())
            }
        }
        _ => (trimmed.to_owned(), String::new()),
    };
    if stem.is_empty() {
        stem = "attachment".to_owned();
    }

    let first_segment = stem.split('.').next().unwrap_or("").to_ascii_uppercase();
    if is_windows_reserved_stem(&first_segment) {
        stem = format!("file_{stem}");
    }

    let ext_chars = ext.chars().count();
    let max_stem_chars = MAX_ATTACHMENT_FILENAME_CHARS
        .saturating_sub(ext_chars)
        .max(1);
    if stem.chars().count() > max_stem_chars {
        stem = stem.chars().take(max_stem_chars).collect();
    }
    stem = stem.trim_end_matches(['.', '_', '-']).to_owned();
    if stem.is_empty() {
        stem = "attachment".to_owned();
    }
    let result = format!("{stem}{ext}");
    if result.is_empty() || result == "." || result == ".." {
        FALLBACK_ATTACHMENT_FILENAME.to_owned()
    } else {
        result
    }
}

fn is_valid_safe_mime_type(mime: &str) -> bool {
    let Some((top, sub)) = mime.split_once('/') else {
        return false;
    };
    !top.is_empty()
        && !sub.is_empty()
        && mime.len() <= 64
        && top
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-'))
        && sub
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-'))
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

fn is_valid_image_mime_subtype(mime: &str) -> bool {
    let Some(sub) = mime.strip_prefix("image/") else {
        return false;
    };
    !sub.is_empty()
        && sub
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-'))
}

/// Normalize and validate one user attachment matching `input-attachments.mjs#normalizeUserUpload`.
pub fn normalize_user_upload(item: &Value) -> Result<Value, ProjectError> {
    normalize_user_upload_with_bytes(item).map(|(value, _)| value)
}

/// A restored image must be the entire occurrence, without silent clipping
/// of its identity or a size inferred from the damaged body.
pub(crate) fn restored_upload(item: &Value) -> Result<Value, ProjectError> {
    let (normalized, bytes) = normalize_user_upload_with_bytes(item)?;
    if normalized["kind"] == "image"
        && (normalized["id"] != item["id"]
            || normalized["name"] != item["name"]
            || normalized["mimeType"] != item["mimeType"]
            || bytes.is_none_or(|body| body.is_empty() || normalized["size"] != body.len() as u64))
    {
        return Err(ProjectError::code("INVALID_ATTACHMENT"));
    }
    Ok(normalized)
}

fn normalize_user_upload_with_bytes(
    item: &Value,
) -> Result<(Value, Option<Vec<u8>>), ProjectError> {
    let Some(obj) = item.as_object() else {
        return Err(ProjectError::new(
            "INVALID_ATTACHMENT",
            "attachment must be an object",
        ));
    };
    let size_u64 = obj
        .get("size")
        .or_else(|| obj.get("sizeBytes"))
        .and_then(Value::as_u64)
        .filter(|s| *s <= (u64::MAX / 2))
        .ok_or_else(|| ProjectError::new("INVALID_ATTACHMENT", "attachment size is invalid"))?;

    let id = clip_token(obj.get("id").and_then(Value::as_str), 80, "attachment");
    let name = clip_token(obj.get("name").and_then(Value::as_str), 240, "file");
    let mime_type = clip_token(
        obj.get("mimeType").and_then(Value::as_str),
        100,
        "application/octet-stream",
    );

    match obj.get("kind").and_then(Value::as_str) {
        Some("image") => {
            let url = obj.get("dataUrl").and_then(Value::as_str).ok_or_else(|| {
                ProjectError::new("INVALID_ATTACHMENT", "attachment image data is invalid")
            })?;
            let rest = url.strip_prefix("data:").ok_or_else(|| {
                ProjectError::new("INVALID_ATTACHMENT", "attachment image data is invalid")
            })?;
            let (header, b64) = rest.split_once(',').ok_or_else(|| {
                ProjectError::new("INVALID_ATTACHMENT", "attachment image data is invalid")
            })?;
            let url_mime = header.strip_suffix(";base64").ok_or_else(|| {
                ProjectError::new("INVALID_ATTACHMENT", "attachment image data is invalid")
            })?;
            if !is_valid_image_mime_subtype(url_mime) || url_mime != mime_type {
                return Err(ProjectError::new(
                    "INVALID_ATTACHMENT",
                    "attachment image data is invalid",
                ));
            }
            if size_u64 > MAX_IMAGE_ATTACHMENT_BYTES as u64
                || b64.len() > MAX_IMAGE_ATTACHMENT_BYTES.div_ceil(3) * 4
            {
                return Err(ProjectError::new(
                    "INVALID_ATTACHMENT",
                    "attachment image exceeds 32 MiB",
                ));
            }
            let decoded = base64_decode_strict(b64)?;
            if decoded.len() > MAX_IMAGE_ATTACHMENT_BYTES {
                return Err(ProjectError::new(
                    "INVALID_ATTACHMENT",
                    "attachment image exceeds 32 MiB",
                ));
            }
            Ok((
                json!({
                    "id": id,
                    "name": name,
                    "mimeType": mime_type,
                    "size": size_u64,
                    "sourceKind": "user_upload",
                    "kind": "image",
                    "dataUrl": url,
                }),
                Some(decoded),
            ))
        }
        Some("text") => {
            let text = obj.get("text").and_then(Value::as_str).ok_or_else(|| {
                ProjectError::new("INVALID_ATTACHMENT", "attachment text is invalid")
            })?;
            if size_u64 > MAX_TEXT_ATTACHMENT_BYTES as u64 || text.len() > MAX_TEXT_ATTACHMENT_BYTES
            {
                return Err(ProjectError::new(
                    "INVALID_ATTACHMENT",
                    "attachment text exceeds 512 KiB",
                ));
            }
            Ok((
                json!({
                    "id": id,
                    "name": name,
                    "mimeType": mime_type,
                    "size": size_u64,
                    "sourceKind": "user_upload",
                    "kind": "text",
                    "text": text,
                }),
                None,
            ))
        }
        Some("folder") => Ok((folders::normalize(item)?, None)),
        Some("file") => {
            if size_u64 == 0 || size_u64 > MAX_FILE_ATTACHMENT_BYTES {
                return Err(ProjectError::new(
                    "INVALID_ATTACHMENT",
                    "attachment file size is invalid",
                ));
            }
            let digest = obj
                .get("blobDigest")
                .and_then(Value::as_str)
                .filter(|s| is_valid_sha256_hex(s))
                .ok_or_else(|| {
                    ProjectError::new("INVALID_ATTACHMENT", "attachment file digest is invalid")
                })?;
            let sanitized_name =
                sanitize_attachment_filename(obj.get("name").and_then(Value::as_str).unwrap_or(""));
            // Never trust or retain caller-supplied `filePath` / `localPath`.
            Ok((
                json!({
                    "id": id,
                    "name": sanitized_name,
                    "mimeType": mime_type,
                    "size": size_u64,
                    "sourceKind": "user_upload",
                    "kind": "file",
                    "blobDigest": digest,
                }),
                None,
            ))
        }
        Some("unsupported") => Ok((
            json!({
                "id": id,
                "name": name,
                "mimeType": mime_type,
                "size": size_u64,
                "sourceKind": "user_upload",
                "kind": "unsupported",
            }),
            None,
        )),
        _ => Err(ProjectError::new(
            "INVALID_ATTACHMENT",
            "attachment kind is invalid",
        )),
    }
}

pub fn normalize_input_attachments(items: &[Value]) -> Result<Vec<Value>, ProjectError> {
    if items.len() > INPUT_ATTACHMENT_LIMIT {
        return Err(ProjectError::new(
            "ATTACHMENT_LIMIT",
            "attachments exceed limit of 100",
        ));
    }
    items.iter().map(normalize_user_upload).collect()
}

/// Prepare the exact history representation without writing anything before
/// runtime admission. External runtimes still inspect the original inline bytes.
pub(crate) struct StagedUploads {
    pub inline: Vec<Value>,
    pub records: Vec<Value>,
    blobs: Vec<(PathBuf, Vec<u8>)>,
}

impl StagedUploads {
    pub fn prepare(runtime_ws_root: &Path, items: &[Value]) -> Result<Self, ProjectError> {
        if items.len() > INPUT_ATTACHMENT_LIMIT {
            return Err(ProjectError::new(
                "ATTACHMENT_LIMIT",
                "attachments exceed limit of 100",
            ));
        }
        let mut inline = Vec::with_capacity(items.len());
        let mut records = Vec::with_capacity(items.len());
        let mut blobs = Vec::new();
        for upload in items {
            let (item, decoded) = normalize_user_upload_with_bytes(upload)?;
            if let Some(raw) = decoded
                && raw.len() > INLINE_IMAGE_THRESHOLD_BYTES
                && let Some(ext) = item["mimeType"].as_str().and_then(image_ext_for_mime)
            {
                let digest = format!("{:x}", Sha256::digest(&raw));
                let path = runtime_ws_root
                    .join("attachment-blobs")
                    .join(format!("{digest}.{ext}"));
                records.push(json!({
                    "id": item["id"], "name": item["name"], "mimeType": item["mimeType"],
                    "size": item["size"], "sourceKind": "user_upload", "kind": "image",
                    "blobDigest": digest, "filePath": path.to_string_lossy(),
                }));
                blobs.push((path, raw));
            } else {
                records.push(item.clone());
            }
            inline.push(item);
        }
        Ok(Self {
            inline,
            records,
            blobs,
        })
    }

    pub fn persist(self) -> Result<Vec<Value>, ProjectError> {
        for (path, raw) in self.blobs {
            if !path.exists() {
                atomic_write(&path, &raw)?;
            }
        }
        Ok(self.records)
    }
}

/// Normalize untrusted incoming user uploads and spill image attachments larger than
/// `INLINE_IMAGE_THRESHOLD_BYTES` into content-addressed raw files under
/// `<runtime_ws_root>/attachment-blobs/<sha256>.<ext>` so JSONL logs and RPC frames remain small.
pub fn persist_input_attachments(
    runtime_ws_root: &Path,
    items: &[Value],
) -> Result<Vec<Value>, ProjectError> {
    StagedUploads::prepare(runtime_ws_root, items)?.persist()
}

/// Normalize an already-persisted upload record (accepts both inline `dataUrl` images and
/// host-persisted `blobDigest` images without trusting any caller-supplied `filePath`).
fn normalize_persisted_upload(item: &Value) -> Result<Value, ProjectError> {
    let Some(obj) = item.as_object() else {
        return Err(ProjectError::new(
            "INVALID_ATTACHMENT",
            "attachment must be an object",
        ));
    };
    if obj.get("kind").and_then(Value::as_str) == Some("image")
        && obj
            .get("dataUrl")
            .and_then(Value::as_str)
            .is_none_or(|s| s.trim().is_empty())
        && let Some(digest) = obj
            .get("blobDigest")
            .and_then(Value::as_str)
            .filter(|s| is_valid_sha256_hex(s))
    {
        let size = obj
            .get("size")
            .or_else(|| obj.get("sizeBytes"))
            .and_then(Value::as_u64)
            .filter(|s| *s <= MAX_IMAGE_ATTACHMENT_BYTES as u64)
            .ok_or_else(|| ProjectError::new("INVALID_ATTACHMENT", "attachment size is invalid"))?
            as usize;
        let id = clip_token(obj.get("id").and_then(Value::as_str), 80, "attachment");
        let name = clip_token(obj.get("name").and_then(Value::as_str), 240, "file");
        let mime_type = clip_token(
            obj.get("mimeType").and_then(Value::as_str),
            100,
            "application/octet-stream",
        );
        if !is_valid_image_mime_subtype(&mime_type) || image_ext_for_mime(&mime_type).is_none() {
            return Err(ProjectError::new(
                "INVALID_ATTACHMENT",
                "attachment image data is invalid",
            ));
        }
        let mut out = json!({
            "id": id,
            "name": name,
            "mimeType": mime_type,
            "size": size,
            "sourceKind": "user_upload",
            "kind": "image",
            "blobDigest": digest,
        });
        if let Some(fp) = obj
            .get("filePath")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            out["filePath"] = json!(fp);
        }
        return Ok(out);
    }
    normalize_user_upload(item)
}

fn verify_staged_file_in_digest_dir(canon_digest_dir: &Path, candidate: &Path) -> Option<PathBuf> {
    let meta = fs::symlink_metadata(candidate).ok()?;
    if meta.file_type().is_symlink()
        || !meta.is_file()
        || meta.len() == 0
        || meta.len() > MAX_FILE_ATTACHMENT_BYTES
    {
        return None;
    }
    let canon = fs::canonicalize(candidate).ok()?;
    (canon.parent() == Some(canon_digest_dir)).then_some(canon)
}

/// Resolve and verify a managed local file attachment under
/// `<data_home>/project-runtime/<workspace_id>/attachment-files/<blobDigest>/<sanitized_name>`.
/// Never trusts any caller-supplied `filePath` and strictly rejects symlinks or path traversal.
pub fn resolve_workspace_file_attachment_path(
    data_home: &Path,
    workspace_id: &str,
    att: &Value,
) -> Option<PathBuf> {
    if att["kind"].as_str() != Some("file") {
        return None;
    }
    let ws = workspace_id.trim();
    if !is_valid_workspace_id(ws) {
        return None;
    }
    let digest = att["blobDigest"]
        .as_str()
        .filter(|s| is_valid_sha256_hex(s))?;

    let runtime_ws = data_home.join("project-runtime").join(ws);
    let runtime_ws_meta = fs::symlink_metadata(&runtime_ws).ok()?;
    if runtime_ws_meta.file_type().is_symlink() || !runtime_ws_meta.is_dir() {
        return None;
    }
    let files_root = runtime_ws.join("attachment-files");
    let files_root_meta = fs::symlink_metadata(&files_root).ok()?;
    if files_root_meta.file_type().is_symlink() || !files_root_meta.is_dir() {
        return None;
    }
    let digest_dir = files_root.join(digest);
    let digest_dir_meta = fs::symlink_metadata(&digest_dir).ok()?;
    if digest_dir_meta.file_type().is_symlink() || !digest_dir_meta.is_dir() {
        return None;
    }

    let canon_files_root = fs::canonicalize(&files_root).ok()?;
    let canon_digest_dir = fs::canonicalize(&digest_dir).ok()?;
    if canon_digest_dir != canon_files_root.join(digest) {
        return None;
    }

    let sanitized = sanitize_attachment_filename(att["name"].as_str().unwrap_or(""));
    let sanitized_path = Path::new(&sanitized);
    let mut comps = sanitized_path.components();
    if matches!(comps.next(), Some(std::path::Component::Normal(_)))
        && comps.next().is_none()
        && let Some(found) =
            verify_staged_file_in_digest_dir(&canon_digest_dir, &digest_dir.join(&sanitized))
    {
        return Some(found);
    }

    // Fallback: if the digest directory contains a unique non-symlink regular file, match it safely.
    let mut regular_files = Vec::new();
    for entry in fs::read_dir(&digest_dir).ok()? {
        let entry = entry.ok()?;
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let ft = entry.file_type().ok()?;
        if ft.is_symlink() || !ft.is_file() {
            continue;
        }
        regular_files.push(entry.path());
        if regular_files.len() > 1 {
            return None;
        }
    }
    if regular_files.len() == 1 {
        return verify_staged_file_in_digest_dir(&canon_digest_dir, &regular_files[0]);
    }
    None
}

/// Resolve an image attachment's `data:<mime>;base64,...` URL, loading verified raw bytes from
/// `<data_home>/project-runtime/<workspace_id>/attachment-blobs/<blobDigest>.<ext>` when stored
/// out-of-line. Never trusts arbitrary `filePath` values from JSON.
pub fn resolve_workspace_image_data_url(
    data_home: &Path,
    workspace_id: &str,
    att: &Value,
) -> Option<String> {
    if let Some(url) = att["dataUrl"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| att["url"].as_str().filter(|s| !s.trim().is_empty()))
    {
        return Some(url.to_owned());
    }
    let blob_path = verified_workspace_blob_path(data_home, workspace_id, att)?;
    let mime = att["mimeType"].as_str()?;
    let bytes = read_verified_blob_bytes(&blob_path, att["blobDigest"].as_str()?)?;
    Some(format!("data:{mime};base64,{}", base64_encode(&bytes)))
}

fn verified_workspace_blob_path(
    data_home: &Path,
    workspace_id: &str,
    att: &Value,
) -> Option<PathBuf> {
    let ws = workspace_id.trim();
    if !is_valid_workspace_id(ws) {
        return None;
    }
    let digest = att["blobDigest"]
        .as_str()
        .filter(|s| is_valid_sha256_hex(s))?;
    let mime = att["mimeType"].as_str()?;
    let ext = image_ext_for_mime(mime)?;
    Some(
        data_home
            .join("project-runtime")
            .join(ws)
            .join("attachment-blobs")
            .join(format!("{digest}.{ext}")),
    )
}

fn read_verified_blob_bytes(path: &Path, expected_digest: &str) -> Option<Vec<u8>> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() as usize > MAX_IMAGE_ATTACHMENT_BYTES {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    if bytes.is_empty() || bytes.len() > MAX_IMAGE_ATTACHMENT_BYTES {
        return None;
    }
    let actual = format!("{:x}", Sha256::digest(&bytes));
    (actual == expected_digest).then_some(bytes)
}

/// Verified image bytes extracted either from an inline base64 `dataUrl` or from a
/// workspace content-addressed `attachment-blobs/<sha256>.<ext>` file. Never trusts
/// any caller-supplied `filePath` and rejects symlinks or digest mismatches.
pub(crate) fn read_verified_attachment_bytes(
    data_home: &Path,
    workspace_id: &str,
    att: &Value,
) -> Result<(String, Vec<u8>), ProjectError> {
    if let Some(url) = att["dataUrl"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| att["url"].as_str().filter(|s| !s.trim().is_empty()))
    {
        let rest = url
            .strip_prefix("data:")
            .ok_or_else(|| ProjectError::code("CONVERSATION_ATTACHMENT_MIME_UNSUPPORTED"))?;
        let (header, b64) = rest
            .split_once(',')
            .ok_or_else(|| ProjectError::code("CONVERSATION_ATTACHMENT_MIME_UNSUPPORTED"))?;
        let url_mime = header
            .strip_suffix(";base64")
            .ok_or_else(|| ProjectError::code("CONVERSATION_ATTACHMENT_MIME_UNSUPPORTED"))?;
        if let Some(declared) = att["mimeType"].as_str().filter(|s| !s.trim().is_empty())
            && declared != url_mime
        {
            return Err(ProjectError::code(
                "CONVERSATION_ATTACHMENT_MIME_UNSUPPORTED",
            ));
        }
        if b64.len() > MAX_IMAGE_ATTACHMENT_BYTES.div_ceil(3) * 4 {
            return Err(ProjectError::code("CONVERSATION_ATTACHMENT_TOO_LARGE"));
        }
        let decoded = base64_decode_strict(b64)
            .map_err(|_| ProjectError::code("CONVERSATION_ATTACHMENT_MIME_UNSUPPORTED"))?;
        return Ok((url_mime.to_owned(), decoded));
    }
    let mime = att["mimeType"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| ProjectError::code("CONVERSATION_ATTACHMENT_MIME_UNSUPPORTED"))?;
    let blob_path = verified_workspace_blob_path(data_home, workspace_id, att)
        .ok_or_else(|| ProjectError::code("CONVERSATION_ATTACHMENT_UNSUPPORTED"))?;
    let digest = att["blobDigest"]
        .as_str()
        .ok_or_else(|| ProjectError::code("CONVERSATION_ATTACHMENT_UNSUPPORTED"))?;
    let bytes = read_verified_blob_bytes(&blob_path, digest)
        .ok_or_else(|| ProjectError::code("CONVERSATION_ATTACHMENT_UNSUPPORTED"))?;
    Ok((mime.to_owned(), bytes))
}

#[derive(Debug, Default)]
pub(crate) struct PreparedExternalAttachments {
    pub images: Vec<ExternalImageAttachment>,
    pub text_blocks: Vec<String>,
}

fn sanitize_attachment_label(raw: Option<&str>, fallback: &str) -> String {
    let cleaned: String = raw
        .unwrap_or("")
        .chars()
        .filter(|ch| !ch.is_control() && *ch != '[' && *ch != ']')
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed.chars().take(64).collect()
    }
}

/// Validate and extract attachments for external engines (ACP, Codex, Claude Code).
///
/// Enforces:
/// - `attachment_refs` or `kind == "unsupported"` → `CONVERSATION_ATTACHMENT_UNSUPPORTED`
/// - Image MIME whitelist (`png|jpeg|webp|gif`) + magic-byte match → `CONVERSATION_ATTACHMENT_MIME_UNSUPPORTED`
/// - Per-turn count (`<= 8`), per-image limit (5 MiB Claude / 10 MiB ACP & Codex), total (`<= 16 MiB`) → `CONVERSATION_ATTACHMENT_TOO_LARGE`
/// - `kind == "text"` (UTF-8, `<= 512 KiB`) formatted as `[Attached file: <name>]\n<text>`
pub(crate) fn validate_external_input_attachments(
    kind: RuntimeKind,
    data_home: &Path,
    workspace_id: &str,
    attachments: Option<&[Value]>,
    attachment_refs: &[String],
) -> Result<PreparedExternalAttachments, ProjectError> {
    if !attachment_refs.is_empty() {
        return Err(ProjectError::code("CONVERSATION_ATTACHMENT_UNSUPPORTED"));
    }
    let Some(items) = attachments.filter(|items| !items.is_empty()) else {
        return Ok(PreparedExternalAttachments::default());
    };
    let per_image_limit = max_external_image_bytes(kind);
    let mut prepared = PreparedExternalAttachments::default();
    let mut total_image_bytes = 0usize;
    for item in items {
        match item["kind"].as_str() {
            Some("image") => {
                if prepared.images.len() >= EXTERNAL_MAX_IMAGE_COUNT {
                    return Err(ProjectError::code("CONVERSATION_ATTACHMENT_TOO_LARGE"));
                }
                let (mime, bytes) = read_verified_attachment_bytes(data_home, workspace_id, item)?;
                if !is_supported_external_image_mime(&mime)
                    || !matches_external_image_magic(&mime, &bytes)
                {
                    return Err(ProjectError::code(
                        "CONVERSATION_ATTACHMENT_MIME_UNSUPPORTED",
                    ));
                }
                if bytes.len() > per_image_limit {
                    return Err(ProjectError::code("CONVERSATION_ATTACHMENT_TOO_LARGE"));
                }
                total_image_bytes = total_image_bytes.saturating_add(bytes.len());
                if total_image_bytes > EXTERNAL_MAX_TOTAL_IMAGE_BYTES {
                    return Err(ProjectError::code("CONVERSATION_ATTACHMENT_TOO_LARGE"));
                }
                let name = item["name"]
                    .as_str()
                    .map(|raw| sanitize_attachment_label(Some(raw), "image"));
                prepared.images.push(ExternalImageAttachment {
                    mime_type: mime,
                    bytes,
                    name,
                });
            }
            Some("text") => {
                let text = item["text"]
                    .as_str()
                    .ok_or_else(|| ProjectError::code("CONVERSATION_ATTACHMENT_UNSUPPORTED"))?;
                if text.len() > MAX_TEXT_ATTACHMENT_BYTES {
                    return Err(ProjectError::code("CONVERSATION_ATTACHMENT_TOO_LARGE"));
                }
                let name = sanitize_attachment_label(item["name"].as_str(), "file");
                prepared
                    .text_blocks
                    .push(format!("[Attached file: {name}]\n{text}"));
            }
            Some("folder") => {
                let folder = folders::resolve(data_home, workspace_id, item)?;
                prepared
                    .text_blocks
                    .push(folders::hint(item, &folder, true));
            }
            Some("file") => {
                let resolved_path =
                    resolve_workspace_file_attachment_path(data_home, workspace_id, item)
                        .ok_or_else(|| ProjectError::code("CONVERSATION_ATTACHMENT_MISSING"))?;
                let sanitized_name =
                    sanitize_attachment_filename(item["name"].as_str().unwrap_or(""));
                let name = sanitize_attachment_label(Some(&sanitized_name), "file");
                let mime = item["mimeType"]
                    .as_str()
                    .map(str::trim)
                    .filter(|m| is_valid_safe_mime_type(m))
                    .unwrap_or("application/octet-stream");
                let bytes = item["size"].as_f64().unwrap_or(0.0).max(0.0);
                let size_str = format_attachment_size(bytes);
                prepared.text_blocks.push(format!(
                    "[Attached file: {name} ({mime}, {size_str})]\nLocal path: {}",
                    resolved_path.display()
                ));
            }
            _ => {
                return Err(ProjectError::code("CONVERSATION_ATTACHMENT_UNSUPPORTED"));
            }
        }
    }
    Ok(prepared)
}

pub(crate) fn append_external_text_attachments(prompt: String, text_blocks: &[String]) -> String {
    if text_blocks.is_empty() {
        return prompt;
    }
    let joined = text_blocks.join("\n\n");
    if prompt.trim().is_empty() {
        joined
    } else {
        format!("{prompt}\n\n{joined}")
    }
}

/// Produce compact, base64-free attachment placeholders for the 8 KiB cross-engine
/// silent context bridge (`HandoffFacts::observe`). Never includes `dataUrl`,
/// `blobDigest`, or filesystem paths.
pub(crate) fn summarize_attachments_for_handoff(attachments: &[Value]) -> Option<String> {
    const MAX_LISTED: usize = 4;
    if attachments.is_empty() {
        return None;
    }
    let mut parts = Vec::with_capacity(attachments.len().min(MAX_LISTED) + 1);
    for att in attachments.iter().take(MAX_LISTED) {
        if !att.is_object() {
            continue;
        }
        if att["kind"].as_str() == Some("image") {
            let name = sanitize_attachment_label(att["name"].as_str(), "image");
            let mime = att["mimeType"]
                .as_str()
                .filter(|m| is_valid_image_mime_subtype(m) && m.len() <= 64)
                .unwrap_or("image");
            parts.push(format!("[attached image: {name}, {mime}]"));
        } else if att["kind"].as_str() == Some("file") {
            let sanitized = sanitize_attachment_filename(att["name"].as_str().unwrap_or(""));
            let name = sanitize_attachment_label(Some(&sanitized), "attachment");
            let mime = att["mimeType"]
                .as_str()
                .map(str::trim)
                .filter(|m| is_valid_safe_mime_type(m))
                .unwrap_or("application/octet-stream");
            parts.push(format!("[attached file: {name}, {mime}]"));
        } else {
            let name = sanitize_attachment_label(att["name"].as_str(), "attachment");
            parts.push(format!("[attached file: {name}]"));
        }
    }
    if parts.is_empty() {
        return None;
    }
    if attachments.len() > MAX_LISTED {
        parts.push(format!("(+{} more)", attachments.len() - MAX_LISTED));
    }
    Some(parts.join(" "))
}

fn image_media_type(path: &Path) -> Option<(&'static str, &'static str)> {
    Some(
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "png" => ("png", "image/png"),
            "jpg" | "jpeg" => ("jpg", "image/jpeg"),
            "gif" => ("gif", "image/gif"),
            "webp" => ("webp", "image/webp"),
            "bmp" => ("bmp", "image/bmp"),
            "tif" | "tiff" => ("tiff", "image/tiff"),
            _ => return None,
        },
    )
}

fn matches_image_magic(mime: &str, data: &[u8]) -> bool {
    match mime {
        "image/png" => {
            data.len() >= 24 && data.starts_with(b"\x89PNG\r\n\x1a\n") && &data[12..16] == b"IHDR"
        }
        "image/jpeg" => data.len() >= 4 && data.starts_with(b"\xff\xd8\xff"),
        "image/gif" => {
            data.len() >= 13 && (data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a"))
        }
        "image/webp" => data.len() >= 16 && data.starts_with(b"RIFF") && &data[8..12] == b"WEBP",
        "image/bmp" => data.len() >= 14 && data.starts_with(b"BM"),
        "image/tiff" => {
            data.len() >= 8 && (data.starts_with(b"II*\x00") || data.starts_with(b"MM\x00*"))
        }
        _ => false,
    }
}

/// Read a user-specified local image file (`<= 8 MiB`), verify format/magic bytes,
/// base64-encode as `data:<mime>;base64,...`, and return a normalized `user_upload` object.
pub fn load_local_image_attachment(
    workspace_root: &Path,
    raw_path: &str,
    id: Option<&str>,
) -> Result<Value, ProjectError> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() || trimmed.contains("://") {
        return Err(ProjectError::code("attachment_not_local"));
    }
    let rel = Path::new(trimmed);
    let (_ext, mime) =
        image_media_type(rel).ok_or_else(|| ProjectError::code("attachment_format_unsupported"))?;
    let candidate = if rel.is_absolute() {
        rel.to_path_buf()
    } else {
        workspace_root.join(rel)
    };
    let canon = fs::canonicalize(&candidate)
        .map_err(|e| ProjectError::new("attachment_read_failed", e.to_string()))?;
    let meta = fs::symlink_metadata(&canon)
        .map_err(|e| ProjectError::new("attachment_read_failed", e.to_string()))?;
    if !meta.is_file() || meta.len() == 0 {
        return Err(ProjectError::code("attachment_not_regular"));
    }
    if meta.len() as usize > MAX_IMAGE_ATTACHMENT_BYTES {
        return Err(ProjectError::code("attachment_size_limit"));
    }
    let mut data = Vec::with_capacity(meta.len() as usize);
    File::open(&canon)
        .and_then(|mut f| f.read_to_end(&mut data))
        .map_err(|e| ProjectError::new("attachment_read_failed", e.to_string()))?;
    if data.is_empty() || data.len() > MAX_IMAGE_ATTACHMENT_BYTES {
        return Err(ProjectError::code("attachment_size_limit"));
    }
    if !matches_image_magic(mime, &data) {
        return Err(ProjectError::code("attachment_format_invalid"));
    }
    let b64 = base64_encode(&data);
    let data_url = format!("data:{mime};base64,{b64}");
    let name = canon
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("image")
        .to_owned();
    let att_id = match id
        .map(str::trim)
        .filter(|s| !s.is_empty() && is_valid_input_id(s))
    {
        Some(custom) => custom.to_owned(),
        None => {
            let digest = format!("{:x}", Sha256::digest(&data));
            format!("img-{}", &digest[..16])
        }
    };
    Ok(json!({
        "id": clip_token(Some(&att_id), 80, "attachment"),
        "name": clip_token(Some(&name), 240, "file"),
        "mimeType": clip_token(Some(mime), 100, "application/octet-stream"),
        "size": data.len(),
        "sourceKind": "user_upload",
        "kind": "image",
        "dataUrl": data_url,
    }))
}

/// Extract normalized attachments carried by anchored parent messages (deduped by `id`).
pub fn attachments_from_messages(
    messages: &[Value],
    anchor_message_ids: &[String],
) -> Result<Vec<Value>, ProjectError> {
    attachments_from_messages_inner(messages, anchor_message_ids, false)
}

/// Extract persisted attachments (including out-of-line `blobDigest` image records) carried by
/// anchored parent messages (deduped by `id`).
pub fn attachments_from_messages_persisted(
    messages: &[Value],
    anchor_message_ids: &[String],
) -> Result<Vec<Value>, ProjectError> {
    attachments_from_messages_inner(messages, anchor_message_ids, true)
}

fn attachments_from_messages_inner(
    messages: &[Value],
    anchor_message_ids: &[String],
    allow_blob_refs: bool,
) -> Result<Vec<Value>, ProjectError> {
    let anchors: HashSet<&str> = anchor_message_ids.iter().map(String::as_str).collect();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for msg in messages {
        let Some(id) = msg["id"].as_str() else {
            continue;
        };
        if !anchors.contains(id) {
            continue;
        }
        let Some(raw) = msg["attachments"].as_array() else {
            continue;
        };
        if raw.len() > INPUT_ATTACHMENT_LIMIT {
            return Err(ProjectError::code("ATTACHMENT_LIMIT"));
        }
        for raw_item in raw {
            let item = if allow_blob_refs {
                normalize_persisted_upload(raw_item)?
            } else {
                normalize_user_upload(raw_item)?
            };
            let att_id = item["id"].as_str().unwrap_or("").to_owned();
            if seen.insert(att_id) {
                out.push(item);
                if out.len() > INPUT_ATTACHMENT_LIMIT {
                    return Err(ProjectError::code("ATTACHMENT_LIMIT"));
                }
            }
        }
    }
    Ok(out)
}

fn format_attachment_size(bytes: f64) -> String {
    if bytes < 1024.0 {
        format!("{bytes} B")
    } else if bytes < 1_048_576.0 {
        format!("{:.1} KB", (bytes / 1024.0 * 10.0).round() / 10.0)
    } else {
        format!("{:.1} MB", (bytes / 1_048_576.0 * 10.0).round() / 10.0)
    }
}

/// Project a canonical persisted `user_input` message (with optional text/image/unsupported
/// attachments) into a model-ready message matching `peer_runtime::canonical_history::user`.
pub fn project_user_message_for_model(msg: &Value) -> Option<Value> {
    project_user_message_for_turn(None, msg, &[])
}

/// Project a canonical persisted `user_input` message into a model-ready message, hydrating
/// out-of-line workspace image blobs (`blobDigest`) into data URLs on demand.
pub fn project_user_message_for_model_in_workspace(
    data_home: &Path,
    workspace_id: &str,
    msg: &Value,
) -> Option<Value> {
    project_user_message_for_turn(Some((data_home, workspace_id)), msg, &[])
}

pub(crate) fn project_user_message_for_turn(
    workspace_ctx: Option<(&Path, &str)>,
    msg: &Value,
    active: &[peer_runtime::providers::SelectedFolder],
) -> Option<Value> {
    if msg["role"].as_str() != Some("user") {
        return None;
    }
    let mut blocks: Vec<String> = Vec::new();
    let mut images: Vec<String> = Vec::new();
    if let Some(s) = msg["content"].as_str().filter(|s| !s.trim().is_empty()) {
        blocks.push(s.to_owned());
    }
    if let Some(atts) = msg["attachments"].as_array() {
        for a in atts {
            if !a.is_object() {
                continue;
            }
            let kind = a["kind"].as_str().unwrap_or("");
            if kind == "text" || kind == "unsupported" {
                let name = a["name"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("attachment");
                let mime = a["mimeType"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(if kind == "text" {
                        "text/plain"
                    } else {
                        "application/octet-stream"
                    });
                let bytes = a["size"].as_f64().unwrap_or(0.0).max(0.0);
                let size_str = format_attachment_size(bytes);
                let tail = if kind == "text" {
                    format!("Content:\n```\n{}\n```", a["text"].as_str().unwrap_or(""))
                } else {
                    "Content is not included because this file type is not supported yet."
                        .to_owned()
                };
                blocks.push(format!(
                    "Attached file: {name}\nMIME: {mime}\nSize: {size_str}\n{tail}"
                ));
            } else if kind == "folder" {
                // History describes a past selection. Only the current direct
                // input can install its read handle in the tool projection.
                if let Some(folder) = a["blobDigest"]
                    .as_str()
                    .and_then(|key| active.iter().find(|f| f.matches_digest(key)))
                {
                    blocks.push(folders::hint(a, folder, false));
                } else {
                    let name = sanitize_attachment_label(a["name"].as_str(), "folder");
                    blocks.push(format!(
                        "[Earlier folder selection {name}, no longer attached]"
                    ));
                }
            } else if kind == "file" {
                let name = sanitize_attachment_filename(a["name"].as_str().unwrap_or(""));
                let mime = a["mimeType"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("application/octet-stream");
                let bytes = a["size"].as_f64().unwrap_or(0.0).max(0.0);
                let size_str = format_attachment_size(bytes);
                let tail = match workspace_ctx
                    .and_then(|(home, ws)| resolve_workspace_file_attachment_path(home, ws, a))
                {
                    Some(resolved_path) => format!(
                        "Local path: {}\nNote: This file is stored locally at the path above. Use your local tools/scripts to inspect or process it.",
                        resolved_path.display()
                    ),
                    None => "Local file is unavailable on disk.".to_owned(),
                };
                blocks.push(format!(
                    "Attached file: {name}\nMIME: {mime}\nSize: {size_str}\n{tail}"
                ));
            } else if kind == "image" {
                let resolved = match workspace_ctx {
                    Some((home, ws)) => resolve_workspace_image_data_url(home, ws, a),
                    None => a["dataUrl"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| a["url"].as_str().filter(|s| !s.trim().is_empty()))
                        .map(str::to_owned),
                };
                if let Some(url) = resolved {
                    images.push(url);
                }
            }
        }
    }
    if let Some(extra_imgs) = msg["images"].as_array() {
        for img in extra_imgs {
            let u = img["url"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| img["dataUrl"].as_str().filter(|s| !s.trim().is_empty()));
            if let Some(url) = u
                && !images.iter().any(|existing| existing == url)
            {
                images.push(url.to_owned());
            }
        }
    }

    let joined_text = blocks.join("\n\n");
    if joined_text.is_empty() && images.is_empty() {
        return None;
    }
    if images.is_empty() {
        return Some(json!({
            "role": "user",
            "content": joined_text,
        }));
    }
    let mut parts: Vec<Value> = Vec::new();
    if !joined_text.is_empty() {
        parts.push(json!({ "type": "text", "text": joined_text }));
    }
    for url in images {
        parts.push(json!({ "type": "image_url", "image_url": { "url": url } }));
    }
    Some(json!({
        "role": "user",
        "content": parts,
    }))
}

/// Materialize `kind == "image"` data-URL attachments into regular files inside `dir` for
/// delegated worker `ConversationOptions.image_paths`.
pub fn materialize_image_attachments(
    dir: &Path,
    attachments: &[Value],
) -> Result<Vec<PathBuf>, ProjectError> {
    materialize_image_attachments_inner(None, dir, attachments)
}

/// Materialize `kind == "image"` attachments (both inline `dataUrl` and out-of-line `blobDigest`
/// files) into regular files inside `dir` for delegated worker `ConversationOptions.image_paths`.
pub fn materialize_image_attachments_in_workspace(
    data_home: &Path,
    workspace_id: &str,
    dir: &Path,
    attachments: &[Value],
) -> Result<Vec<PathBuf>, ProjectError> {
    materialize_image_attachments_inner(Some((data_home, workspace_id)), dir, attachments)
}

fn materialize_image_attachments_inner(
    workspace_ctx: Option<(&Path, &str)>,
    dir: &Path,
    attachments: &[Value],
) -> Result<Vec<PathBuf>, ProjectError> {
    let mut paths = Vec::new();
    let image_items: Vec<&Value> = attachments
        .iter()
        .filter(|a| a["kind"].as_str() == Some("image"))
        .collect();
    if image_items.is_empty() {
        return Ok(paths);
    }
    fs::create_dir_all(dir).map_err(|e| ProjectError::new("IO_ERROR", e.to_string()))?;
    for (idx, att) in image_items.iter().enumerate() {
        if let Some(url) = att["dataUrl"].as_str().filter(|s| !s.trim().is_empty()) {
            let Some((header, b64)) = url.strip_prefix("data:").and_then(|r| r.split_once(','))
            else {
                continue;
            };
            let mime = header.strip_suffix(";base64").unwrap_or("");
            let Some(ext) = image_ext_for_mime(mime) else {
                continue;
            };
            let raw = base64_decode_strict(b64)?;
            let out_path = dir.join(format!("att-{}-{idx}.{ext}", uuid::Uuid::new_v4()));
            fs::write(&out_path, &raw).map_err(|e| ProjectError::new("IO_ERROR", e.to_string()))?;
            paths.push(out_path);
            continue;
        }
        if let Some((home, ws)) = workspace_ctx
            && let Some(blob_path) = verified_workspace_blob_path(home, ws, att)
            && let Some(digest) = att["blobDigest"].as_str()
            && let Some(ext) = att["mimeType"].as_str().and_then(image_ext_for_mime)
            && let Some(raw) = read_verified_blob_bytes(&blob_path, digest)
        {
            let out_path = dir.join(format!("att-{}-{idx}.{ext}", uuid::Uuid::new_v4()));
            fs::write(&out_path, &raw).map_err(|e| ProjectError::new("IO_ERROR", e.to_string()))?;
            paths.push(out_path);
        }
    }
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn sample_png_bytes() -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        bytes.extend_from_slice(&13u32.to_be_bytes());
        bytes.extend_from_slice(b"IHDR");
        bytes.extend_from_slice(&[0u8; 13]);
        bytes
    }

    #[test]
    fn normalizes_image_text_unsupported_and_rejects_oversized_or_invalid() {
        let raw_png = sample_png_bytes();
        let data_url = format!("data:image/png;base64,{}", base64_encode(&raw_png));
        let img = normalize_user_upload(&json!({
            "id": "att-1",
            "name": "shot.png",
            "mimeType": "image/png",
            "size": raw_png.len(),
            "kind": "image",
            "dataUrl": data_url,
        }))
        .unwrap();
        assert_eq!(img["kind"], "image");
        assert_eq!(img["sourceKind"], "user_upload");

        let txt = normalize_user_upload(&json!({
            "id": "att-2",
            "name": "notes.txt",
            "mimeType": "text/plain",
            "size": 5,
            "kind": "text",
            "text": "hello",
        }))
        .unwrap();
        assert_eq!(txt["text"], "hello");

        let unsup = normalize_user_upload(&json!({
            "id": "att-3",
            "name": "blob.bin",
            "mimeType": "application/octet-stream",
            "size": 12,
            "kind": "unsupported",
        }))
        .unwrap();
        assert_eq!(unsup["kind"], "unsupported");

        assert!(
            normalize_user_upload(&json!({
                "id": "bad",
                "name": "bad.png",
                "mimeType": "image/jpeg",
                "size": raw_png.len(),
                "kind": "image",
                "dataUrl": img["dataUrl"],
            }))
            .is_err()
        );
        assert!(
            normalize_user_upload(&json!({
                "id": "big",
                "name": "big.txt",
                "mimeType": "text/plain",
                "size": MAX_TEXT_ATTACHMENT_BYTES + 1,
                "kind": "text",
                "text": "x",
            }))
            .is_err()
        );
        let too_many = vec![txt.clone(); INPUT_ATTACHMENT_LIMIT + 1];
        assert_eq!(
            normalize_input_attachments(&too_many).unwrap_err().code,
            "ATTACHMENT_LIMIT"
        );
    }

    #[test]
    fn loads_local_png_projects_multimodal_history_and_materializes_files() {
        let dir = tempdir().unwrap();
        let png = sample_png_bytes();
        fs::write(dir.path().join("screen.png"), &png).unwrap();

        let att = load_local_image_attachment(dir.path(), "screen.png", Some("s1")).unwrap();
        let msg = json!({
            "id": "input-1",
            "role": "user",
            "kind": "user_input",
            "content": "What is in this screenshot?",
            "attachments": [att],
        });
        let projected = project_user_message_for_model(&msg).unwrap();
        assert_eq!(projected["role"], "user");
        let parts = projected["content"].as_array().unwrap();
        assert_eq!(parts[0]["type"], "text");
        assert_eq!(parts[1]["type"], "image_url");

        let extracted = attachments_from_messages(&[msg], &[String::from("input-1")]).unwrap();
        assert_eq!(extracted.len(), 1);
        let mat_dir = dir.path().join("mat");
        let files = materialize_image_attachments(&mat_dir, &extracted).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(fs::read(&files[0]).unwrap(), png);
    }

    #[test]
    fn persists_large_image_out_of_line_and_projects_or_materializes_from_workspace_blob() {
        let dir = tempdir().unwrap();
        let data_home = dir.path();
        let ws = "ws-large-img";
        let ws_root = data_home.join("project-runtime").join(ws);

        let mut large_png = sample_png_bytes();
        large_png.resize(INLINE_IMAGE_THRESHOLD_BYTES + 4096, 0x42);
        let data_url = format!("data:image/png;base64,{}", base64_encode(&large_png));

        let raw_att = json!({
            "id": "att-big-1",
            "name": "8k-shot.png",
            "mimeType": "image/png",
            "size": large_png.len(),
            "kind": "image",
            "dataUrl": data_url,
        });

        let persisted = persist_input_attachments(&ws_root, &[raw_att]).unwrap();
        assert_eq!(persisted.len(), 1);
        assert!(persisted[0].get("dataUrl").is_none());
        let digest = persisted[0]["blobDigest"].as_str().unwrap();
        let file_path = PathBuf::from(persisted[0]["filePath"].as_str().unwrap());
        assert!(file_path.exists());
        assert_eq!(fs::read(&file_path).unwrap(), large_png);

        let msg = json!({
            "id": "input-big-1",
            "role": "user",
            "kind": "user_input",
            "content": "inspect 8k image",
            "attachments": persisted,
        });
        let projected = project_user_message_for_model_in_workspace(data_home, ws, &msg).unwrap();
        let parts = projected["content"].as_array().unwrap();
        assert_eq!(parts[1]["type"], "image_url");
        assert_eq!(parts[1]["image_url"]["url"], data_url);

        let extracted =
            attachments_from_messages_persisted(&[msg], &[String::from("input-big-1")]).unwrap();
        assert_eq!(extracted.len(), 1);
        let mat_dir = dir.path().join("mat-out");
        let files = materialize_image_attachments_in_workspace(data_home, ws, &mat_dir, &extracted)
            .unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(fs::read(&files[0]).unwrap(), large_png);

        // Corrupting the blob on disk fails sha256 verification and refuses to return stale bytes.
        fs::write(&file_path, b"corrupted").unwrap();
        assert!(
            resolve_workspace_image_data_url(
                data_home,
                ws,
                &json!({ "kind": "image", "mimeType": "image/png", "blobDigest": digest })
            )
            .is_none()
        );
    }

    #[test]
    fn video_metadata_never_becomes_a_path_or_image() {
        let file = json!({"id":"video","name":"wzths.mp4","mimeType":"video/mp4","kind":"unsupported","size":128});
        let home = tempfile::tempdir().unwrap();
        for kind in [
            RuntimeKind::Codex,
            RuntimeKind::Acp,
            RuntimeKind::ClaudeCode,
        ] {
            let error = validate_external_input_attachments(
                kind,
                home.path(),
                "test",
                Some(std::slice::from_ref(&file)),
                &[],
            )
            .err()
            .unwrap();
            assert_eq!(error.code, "CONVERSATION_ATTACHMENT_UNSUPPORTED");
        }
        let msg = json!({"role":"user","content":"能读到吗","attachments":[file]});
        let projection = project_user_message_for_model(&msg).unwrap().to_string();
        assert!(projection.contains("wzths.mp4") && projection.contains("Content is not included"));
    }
    #[test]
    fn external_attachment_validator_enforces_mime_magic_size_count_and_handoff_placeholders() {
        let dir = tempdir().unwrap();
        let data_home = dir.path();
        let ws = "ws-ext-att";

        let png = sample_png_bytes();
        let png_url = format!("data:image/png;base64,{}", base64_encode(&png));
        let valid_png = json!({
            "id": "a1", "name": "shot.png", "mimeType": "image/png",
            "size": png.len(), "kind": "image", "dataUrl": png_url,
        });
        let text_att = json!({
            "id": "a2", "name": "notes.md", "mimeType": "text/markdown",
            "size": 11, "kind": "text", "text": "hello world",
        });

        // 1. Valid PNG + text succeeds.
        let prepared = validate_external_input_attachments(
            RuntimeKind::Acp,
            data_home,
            ws,
            Some(&[valid_png.clone(), text_att]),
            &[],
        )
        .unwrap();
        assert_eq!(prepared.images.len(), 1);
        assert_eq!(prepared.images[0].mime_type, "image/png");
        assert_eq!(
            prepared.text_blocks,
            vec!["[Attached file: notes.md]\nhello world"]
        );

        // 2. Tampered PNG magic bytes rejected.
        let fake_png = json!({
            "id": "bad1", "name": "fake.png", "mimeType": "image/png",
            "size": 10, "kind": "image",
            "dataUrl": format!("data:image/png;base64,{}", base64_encode(b"not a png!")),
        });
        assert_eq!(
            validate_external_input_attachments(
                RuntimeKind::Codex,
                data_home,
                ws,
                Some(&[fake_png]),
                &[]
            )
            .unwrap_err()
            .code,
            "CONVERSATION_ATTACHMENT_MIME_UNSUPPORTED"
        );

        // 3. SVG rejected.
        let svg = json!({
            "id": "bad2", "name": "x.svg", "mimeType": "image/svg+xml",
            "size": 11, "kind": "image",
            "dataUrl": format!("data:image/svg+xml;base64,{}", base64_encode(b"<svg></svg>")),
        });
        assert_eq!(
            validate_external_input_attachments(RuntimeKind::Acp, data_home, ws, Some(&[svg]), &[])
                .unwrap_err()
                .code,
            "CONVERSATION_ATTACHMENT_MIME_UNSUPPORTED"
        );

        // 4. Unsupported binary attachment & attachment_refs rejected.
        let bin = json!({
            "id": "bad3", "name": "archive.zip", "mimeType": "application/zip",
            "size": 128, "kind": "unsupported",
        });
        assert_eq!(
            validate_external_input_attachments(RuntimeKind::Acp, data_home, ws, Some(&[bin]), &[])
                .unwrap_err()
                .code,
            "CONVERSATION_ATTACHMENT_UNSUPPORTED"
        );
        assert_eq!(
            validate_external_input_attachments(
                RuntimeKind::Codex,
                data_home,
                ws,
                None,
                &["ref-1".into()]
            )
            .unwrap_err()
            .code,
            "CONVERSATION_ATTACHMENT_UNSUPPORTED"
        );

        // 5. >8 images rejected.
        let nine: Vec<Value> = (0..9).map(|_| valid_png.clone()).collect();
        assert_eq!(
            validate_external_input_attachments(RuntimeKind::Acp, data_home, ws, Some(&nine), &[])
                .unwrap_err()
                .code,
            "CONVERSATION_ATTACHMENT_TOO_LARGE"
        );

        // 6. Per-image limit: 6 MiB rejected on ClaudeCode (>5 MiB) but accepted on ACP/Codex (<=10 MiB).
        let mut six_mib = sample_png_bytes();
        six_mib.resize(6 * 1024 * 1024, 0x33);
        let six_mib_att = json!({
            "id": "big6", "name": "big.png", "mimeType": "image/png",
            "size": six_mib.len(), "kind": "image",
            "dataUrl": format!("data:image/png;base64,{}", base64_encode(&six_mib)),
        });
        assert_eq!(
            validate_external_input_attachments(
                RuntimeKind::ClaudeCode,
                data_home,
                ws,
                Some(std::slice::from_ref(&six_mib_att)),
                &[],
            )
            .unwrap_err()
            .code,
            "CONVERSATION_ATTACHMENT_TOO_LARGE"
        );
        assert!(
            validate_external_input_attachments(
                RuntimeKind::Acp,
                data_home,
                ws,
                Some(std::slice::from_ref(&six_mib_att)),
                &[],
            )
            .is_ok()
        );

        // 7. Total >16 MiB (3 x 6 MiB = 18 MiB) rejected on ACP.
        assert_eq!(
            validate_external_input_attachments(
                RuntimeKind::Acp,
                data_home,
                ws,
                Some(&[six_mib_att.clone(), six_mib_att.clone(), six_mib_att]),
                &[],
            )
            .unwrap_err()
            .code,
            "CONVERSATION_ATTACHMENT_TOO_LARGE"
        );

        // 8. Handoff placeholder omits base64/blobDigest/filePath and sanitizes filenames.
        let summary = summarize_attachments_for_handoff(&[
            json!({
                "kind": "image",
                "name": "evil\n[name].png",
                "mimeType": "image/png",
                "dataUrl": png_url,
                "blobDigest": "deadbeef",
                "filePath": "/Users/secret/.peer-agent/x.png",
            }),
            json!({ "kind": "text", "name": "spec.txt" }),
        ])
        .unwrap();
        assert!(summary.contains("[attached image: evilname.png, image/png]"));
        assert!(summary.contains("[attached file: spec.txt]"));
        assert!(!summary.contains("base64"));
        assert!(!summary.contains("deadbeef"));
        assert!(!summary.contains("/Users/secret"));
    }

    #[test]
    fn file_attachment_sanitization_resolution_projection_and_external_engines() {
        // 1. Filename sanitization matches Electron JS `sanitizeAttachmentFilename` parity vectors.
        assert_eq!(sanitize_attachment_filename("wzths.mp4"), "wzths.mp4");
        assert_eq!(
            sanitize_attachment_filename("../../../etc/passwd"),
            "passwd"
        );
        assert_eq!(
            sanitize_attachment_filename("C:\\Users\\alice\\我的视频 (1).MP4"),
            "我的视频_1.MP4"
        );
        assert_eq!(
            sanitize_attachment_filename("..hidden..name..pdf"),
            "hidden.name.pdf"
        );
        assert_eq!(sanitize_attachment_filename("CON.mp4"), "file_CON.mp4");
        assert_eq!(sanitize_attachment_filename("NUL"), "file_NUL");
        assert_eq!(sanitize_attachment_filename("a\0b\nc.tar.gz"), "abc.tar.gz");
        assert_eq!(
            sanitize_attachment_filename(""),
            FALLBACK_ATTACHMENT_FILENAME
        );
        assert_eq!(
            sanitize_attachment_filename("..."),
            FALLBACK_ATTACHMENT_FILENAME
        );
        assert_eq!(
            sanitize_attachment_filename("///"),
            FALLBACK_ATTACHMENT_FILENAME
        );
        let long_name = format!("{}.mp4", "视".repeat(140));
        let sanitized_long = sanitize_attachment_filename(&long_name);
        assert!(sanitized_long.chars().count() <= MAX_ATTACHMENT_FILENAME_CHARS);
        assert!(sanitized_long.ends_with(".mp4"));

        // 2. Normalization strips forged filePath, sanitizes name, and rejects invalid digest/size.
        let digest = "a".repeat(64);
        let normalized = normalize_user_upload(&json!({
            "id": "att-video-1",
            "name": "../../evil/wzths.mp4",
            "mimeType": "video/mp4",
            "size": 11_744_051,
            "kind": "file",
            "blobDigest": digest,
            "filePath": "/etc/passwd",
            "localPath": "/etc/shadow",
        }))
        .unwrap();
        assert_eq!(normalized["kind"], "file");
        assert_eq!(normalized["name"], "wzths.mp4");
        assert_eq!(normalized["blobDigest"], digest);
        assert!(normalized.get("filePath").is_none());
        assert!(normalized.get("localPath").is_none());

        assert_eq!(
            normalize_user_upload(&json!({
                "id": "bad-digest", "name": "wzths.mp4", "mimeType": "video/mp4",
                "size": 100, "kind": "file", "blobDigest": "not-64-hex",
            }))
            .unwrap_err()
            .code,
            "INVALID_ATTACHMENT"
        );
        assert_eq!(
            normalize_user_upload(&json!({
                "id": "zero", "name": "wzths.mp4", "mimeType": "video/mp4",
                "size": 0, "kind": "file", "blobDigest": digest,
            }))
            .unwrap_err()
            .code,
            "INVALID_ATTACHMENT"
        );
        assert_eq!(
            normalize_user_upload(&json!({
                "id": "too-big", "name": "wzths.mp4", "mimeType": "video/mp4",
                "size": MAX_FILE_ATTACHMENT_BYTES + 1, "kind": "file", "blobDigest": digest,
            }))
            .unwrap_err()
            .code,
            "INVALID_ATTACHMENT"
        );

        // 3. Managed path resolution verifies regular non-symlink files inside attachment-files/<digest>.
        let dir = tempdir().unwrap();
        let data_home = dir.path();
        let ws = "ws-video-bot";
        let digest_dir = data_home
            .join("project-runtime")
            .join(ws)
            .join("attachment-files")
            .join(&digest);
        fs::create_dir_all(&digest_dir).unwrap();
        let staged_file = digest_dir.join("wzths.mp4");
        fs::write(&staged_file, b"fake-mp4-stream-payload").unwrap();
        let canonical_staged = fs::canonicalize(&staged_file).unwrap();

        let att = json!({
            "id": "att-video-1",
            "name": "wzths.mp4",
            "mimeType": "video/mp4",
            "size": 11_744_051,
            "sourceKind": "user_upload",
            "kind": "file",
            "blobDigest": digest,
            "filePath": "/etc/passwd",
        });
        assert_eq!(
            resolve_workspace_file_attachment_path(data_home, ws, &att),
            Some(canonical_staged.clone())
        );

        // Unique regular file fallback when client filename slightly differs.
        let alt_name_att = json!({
            "id": "att-video-alt",
            "name": "other-alias.mp4",
            "mimeType": "video/mp4",
            "size": 11_744_051,
            "kind": "file",
            "blobDigest": digest,
        });
        assert_eq!(
            resolve_workspace_file_attachment_path(data_home, ws, &alt_name_att),
            Some(canonical_staged.clone())
        );

        // Rejects workspace traversal and missing workspace.
        assert!(resolve_workspace_file_attachment_path(data_home, "../escape", &att).is_none());
        assert!(resolve_workspace_file_attachment_path(data_home, "other-ws", &att).is_none());

        // Rejects symlinks inside attachment-files.
        #[cfg(unix)]
        {
            let outside = dir.path().join("outside-secret.txt");
            fs::write(&outside, b"outside").unwrap();
            let sym_digest = "b".repeat(64);
            let sym_dir = data_home
                .join("project-runtime")
                .join(ws)
                .join("attachment-files")
                .join(&sym_digest);
            fs::create_dir_all(&sym_dir).unwrap();
            std::os::unix::fs::symlink(&outside, sym_dir.join("escape.mp4")).unwrap();
            let sym_att = json!({
                "id": "att-sym",
                "name": "escape.mp4",
                "mimeType": "video/mp4",
                "size": 7,
                "kind": "file",
                "blobDigest": sym_digest,
            });
            assert!(resolve_workspace_file_attachment_path(data_home, ws, &sym_att).is_none());
        }

        // 4. Peer built-in model projection outputs real Local path when present and honest unavailable note when absent.
        let user_msg = json!({
            "role": "user",
            "content": "分析视频内容",
            "attachments": [att.clone()],
        });
        let projected =
            project_user_message_for_model_in_workspace(data_home, ws, &user_msg).unwrap();
        let text = projected["content"].as_str().unwrap();
        assert!(text.contains("Attached file: wzths.mp4"));
        assert!(text.contains("MIME: video/mp4"));
        assert!(text.contains(&format!("Local path: {}", canonical_staged.display())));
        assert!(text.contains(
            "Note: This file is stored locally at the path above. Use your local tools/scripts to inspect or process it."
        ));

        let missing_att = json!({
            "id": "att-missing",
            "name": "gone.mp4",
            "mimeType": "video/mp4",
            "size": 1024,
            "kind": "file",
            "blobDigest": "f".repeat(64),
        });
        let missing_msg = json!({
            "role": "user",
            "content": "",
            "attachments": [missing_att.clone()],
        });
        let projected_missing =
            project_user_message_for_model_in_workspace(data_home, ws, &missing_msg).unwrap();
        let missing_text = projected_missing["content"].as_str().unwrap();
        assert!(missing_text.contains("Local file is unavailable on disk."));
        assert!(!missing_text.contains("Local path:"));

        // 5. External engines (ACP / Codex / Claude Code) admit kind == "file" and inject Local path.
        for runtime_kind in [
            RuntimeKind::Acp,
            RuntimeKind::Codex,
            RuntimeKind::ClaudeCode,
        ] {
            let prepared = validate_external_input_attachments(
                runtime_kind,
                data_home,
                ws,
                Some(std::slice::from_ref(&att)),
                &[],
            )
            .unwrap();
            assert!(prepared.images.is_empty());
            assert_eq!(prepared.text_blocks.len(), 1);
            let block = &prepared.text_blocks[0];
            assert!(block.starts_with("[Attached file: wzths.mp4 (video/mp4, "));
            assert!(block.contains(&format!("Local path: {}", canonical_staged.display())));

            assert_eq!(
                validate_external_input_attachments(
                    runtime_kind,
                    data_home,
                    ws,
                    Some(std::slice::from_ref(&missing_att)),
                    &[],
                )
                .unwrap_err()
                .code,
                "CONVERSATION_ATTACHMENT_MISSING"
            );
        }

        // 6. Handoff summary never leaks absolute path or blobDigest.
        let handoff = summarize_attachments_for_handoff(&[att]).unwrap();
        assert_eq!(handoff, "[attached file: wzths.mp4, video/mp4]");
        assert!(!handoff.contains(&digest));
        assert!(!handoff.contains("attachment-files"));
        assert!(!handoff.contains("/etc/passwd"));
    }
}

pub mod folders;
pub(crate) mod original;
