//! Shared multimodal attachment representation and transport guardrails for
//! external CLI harnesses (ACP, Codex App-Server, Claude Code).
use base64::{Engine as _, engine::general_purpose::STANDARD};
use peer_protocol::runtime_harness::RuntimeKind;
use sha2::{Digest, Sha256};
use std::{fmt, io::Write, path::PathBuf, time::Duration};

/// Maximum number of image attachments accepted on a single external runtime turn.
pub const EXTERNAL_MAX_IMAGE_COUNT: usize = 8;
/// Maximum decoded byte size per image for ACP and Codex turns (10 MiB).
pub const EXTERNAL_MAX_IMAGE_BYTES_DEFAULT: usize = 10 * 1024 * 1024;
/// Maximum decoded byte size per image for Claude Code turns (5 MiB Anthropic API ceiling).
pub const EXTERNAL_MAX_IMAGE_BYTES_CLAUDE: usize = 5 * 1024 * 1024;
/// Maximum total decoded bytes across all images in a single external runtime turn (16 MiB).
pub const EXTERNAL_MAX_TOTAL_IMAGE_BYTES: usize = 16 * 1024 * 1024;
/// Maximum encoded NDJSON frame bytes for multimodal prompts over stdio (24 MiB).
pub const MULTIMODAL_FRAME_LIMIT: usize = 24 * 1024 * 1024;
/// Write timeout for multimodal prompt frames over stdio.
pub const MULTIMODAL_WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// Validated image attachment ready for native external harness delivery.
///
/// The `Debug` implementation intentionally omits raw bytes and base64 payloads
/// so logs, diagnostics, and traces never leak binary image contents.
#[derive(Clone, PartialEq, Eq)]
pub struct ExternalImageAttachment {
    pub mime_type: String,
    pub bytes: Vec<u8>,
    pub name: Option<String>,
}

impl ExternalImageAttachment {
    pub fn base64(&self) -> String {
        STANDARD.encode(&self.bytes)
    }

    pub fn sha256_prefix(&self) -> String {
        let digest = format!("{:x}", Sha256::digest(&self.bytes));
        digest.chars().take(12).collect()
    }

    pub fn extension(&self) -> Option<&'static str> {
        image_ext_for_external_mime(&self.mime_type)
    }
}

impl fmt::Debug for ExternalImageAttachment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExternalImageAttachment")
            .field("mime_type", &self.mime_type)
            .field("bytes_len", &self.bytes.len())
            .field("sha256_prefix", &self.sha256_prefix())
            .field("name", &self.name)
            .finish()
    }
}

pub fn max_external_image_bytes(kind: RuntimeKind) -> usize {
    match kind {
        RuntimeKind::ClaudeCode => EXTERNAL_MAX_IMAGE_BYTES_CLAUDE,
        _ => EXTERNAL_MAX_IMAGE_BYTES_DEFAULT,
    }
}

pub fn is_supported_external_image_mime(mime: &str) -> bool {
    matches!(
        mime,
        "image/png" | "image/jpeg" | "image/webp" | "image/gif"
    )
}

pub fn image_ext_for_external_mime(mime: &str) -> Option<&'static str> {
    match mime {
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpg"),
        "image/webp" => Some("webp"),
        "image/gif" => Some("gif"),
        _ => None,
    }
}

/// Verify that leading magic bytes match the declared external image MIME type.
pub fn matches_image_magic(mime: &str, bytes: &[u8]) -> bool {
    match mime {
        "image/png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "image/jpeg" => {
            bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF
        }
        "image/webp" => bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP",
        "image/gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        _ => false,
    }
}

/// Materialize verified turn images into an isolated per-turn temporary directory
/// (`0o700` dir, `0o600` regular files, fixed safe filenames) for Codex `localImage`.
/// Never exposes `~/.peer-agent` paths or caller-supplied filenames.
pub(super) fn materialize_codex_turn_images(
    images: &[ExternalImageAttachment],
) -> Result<(tempfile::TempDir, Vec<PathBuf>), &'static str> {
    let dir = tempfile::Builder::new()
        .prefix("peer-codex-img-")
        .tempdir()
        .map_err(|_| "runtime_image_materialize_failed")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))
            .map_err(|_| "runtime_image_materialize_failed")?;
    }
    let mut paths = Vec::with_capacity(images.len());
    for (idx, image) in images.iter().enumerate() {
        let ext = image
            .extension()
            .ok_or("CONVERSATION_ATTACHMENT_MIME_UNSUPPORTED")?;
        if !matches_image_magic(&image.mime_type, &image.bytes) {
            return Err("CONVERSATION_ATTACHMENT_MIME_UNSUPPORTED");
        }
        let path = dir.path().join(format!("image-{:02}.{ext}", idx + 1));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts
            .open(&path)
            .map_err(|_| "runtime_image_materialize_failed")?;
        file.write_all(&image.bytes)
            .map_err(|_| "runtime_image_materialize_failed")?;
        file.flush()
            .map_err(|_| "runtime_image_materialize_failed")?;
        paths.push(path);
    }
    Ok((dir, paths))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_png() -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        bytes.extend_from_slice(&[0u8; 32]);
        bytes
    }

    #[test]
    fn debug_never_leaks_raw_bytes_or_base64() {
        let img = ExternalImageAttachment {
            mime_type: "image/png".into(),
            bytes: sample_png(),
            name: Some("secret-screen.png".into()),
        };
        let b64 = img.base64();
        let dbg = format!("{img:?}");
        assert!(dbg.contains("image/png"));
        assert!(dbg.contains(&img.sha256_prefix()));
        assert!(!dbg.contains(&b64));
    }

    #[test]
    fn magic_bytes_and_mime_whitelist_enforced() {
        assert!(is_supported_external_image_mime("image/png"));
        assert!(is_supported_external_image_mime("image/jpeg"));
        assert!(is_supported_external_image_mime("image/webp"));
        assert!(is_supported_external_image_mime("image/gif"));
        assert!(!is_supported_external_image_mime("image/svg+xml"));
        assert!(!is_supported_external_image_mime("image/heic"));

        assert!(matches_image_magic("image/png", &sample_png()));
        assert!(!matches_image_magic("image/png", b"<svg></svg>"));
        assert!(matches_image_magic("image/jpeg", b"\xff\xd8\xff\xe0"));
        assert!(matches_image_magic(
            "image/webp",
            b"RIFF\x00\x00\x00\x00WEBP"
        ));
        assert!(matches_image_magic("image/gif", b"GIF89a\x01\x00"));
        assert!(!matches_image_magic("image/gif", b"NOTGIF"));
    }

    #[test]
    fn codex_materializer_uses_isolated_permissions_safe_names_and_drops_cleanly() {
        let img = ExternalImageAttachment {
            mime_type: "image/png".into(),
            bytes: sample_png(),
            name: Some("../../etc/passwd.png".into()),
        };
        let (dir, paths) = materialize_codex_turn_images(std::slice::from_ref(&img)).unwrap();
        let dir_path = dir.path().to_path_buf();
        assert_eq!(paths.len(), 1);
        let file = &paths[0];
        assert!(file.starts_with(&dir_path));
        assert_eq!(
            file.file_name().and_then(|n| n.to_str()),
            Some("image-01.png")
        );
        assert!(!file.to_string_lossy().contains(".peer-agent"));
        assert_eq!(std::fs::read(file).unwrap(), img.bytes);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = std::fs::metadata(&dir_path).unwrap().permissions().mode() & 0o777;
            let file_mode = std::fs::metadata(file).unwrap().permissions().mode() & 0o777;
            assert_eq!(dir_mode, 0o700);
            assert_eq!(file_mode, 0o600);
        }
        drop(dir);
        assert!(!dir_path.exists());
    }
}
