//! The immutable user original and its direct quote share attachment checks.
//! Work only from canonical upload metadata and content, never preview paths.
use super::{read_verified_attachment_bytes, restored_upload};
use serde_json::Value;
use std::{collections::HashSet, path::Path};

pub(crate) fn intact(home: &Path, ws: &str, parts: &[Value]) -> bool {
    let mut ids = HashSet::new();
    parts.iter().all(|p| {
        if p["sourceKind"] != "user_upload"
            || p["id"]
                .as_str()
                .is_none_or(|id| id.trim().is_empty() || !ids.insert(id))
            || p["name"].as_str().is_none_or(|name| name.trim().is_empty())
        {
            return false;
        }
        // The outbox verifies the ordered metadata. Locations and thumbnails
        // are never evidence of bytes. Only the immutable workspace blob is read.
        match p["kind"].as_str() {
            Some("image") if p.get("blobDigest").is_some() => {
                p.get("dataUrl").is_none()
                    && p.get("url").is_none()
                    && read_verified_attachment_bytes(home, ws, p).is_ok_and(|(_, bytes)| {
                        !bytes.is_empty() && p["size"] == bytes.len() as u64
                    })
            }
            Some("image") => restored_upload(p).is_ok_and(|normalized| normalized == *p),
            Some("text") => {
                p["text"]
                    .as_str()
                    .is_some_and(|v| p["size"] == v.len() as u64)
                    && restored_upload(p).is_ok_and(|normalized| normalized == *p)
            }
            _ => false,
        }
    })
}

/// Reconstruct a queued upload only from the blob staged by this workspace.
/// Reject aliases and damaged existing blobs, even if their filenames match.
pub(crate) fn verified_spill(home: &Path, ws: &str, item: &Value) -> Option<String> {
    if item["kind"] != "image" || item["sourceKind"] != "user_upload" {
        return None;
    }
    let path = super::verified_workspace_blob_path(home, ws, item)?;
    if path.to_str()? != item["filePath"].as_str()? {
        return None;
    }
    let dir = path.parent()?;
    for parent in [dir, dir.parent()?] {
        if !std::fs::symlink_metadata(parent).ok()?.is_dir() {
            return None;
        }
    }
    let bytes = super::read_verified_blob_bytes(&path, item["blobDigest"].as_str()?)?;
    if item["size"].as_u64()? != bytes.len() as u64 {
        return None;
    }
    let mime = item["mimeType"].as_str()?;
    Some(format!(
        "data:{mime};base64,{}",
        super::base64_encode(&bytes)
    ))
}

#[test]
fn spilled_claim_proves_the_workspace_bytes_not_the_locator() {
    use sha2::{Digest, Sha256};
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let bytes = vec![0x42; super::INLINE_IMAGE_THRESHOLD_BYTES + 1];
    let digest = format!("{:x}", Sha256::digest(&bytes));
    let path = home
        .join("project-runtime/w/attachment-blobs")
        .join(format!("{digest}.png"));
    let mut item = serde_json::json!({"kind":"image","mimeType":"image/png","name":"x.png","id":"x",
        "size":bytes.len(),"sourceKind":"user_upload","blobDigest":digest,"filePath":path});
    let read = |i: &Value| verified_spill(home, "w", i);
    assert_eq!(read(&item), None);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, &bytes).unwrap();
    assert_eq!(
        read(&item),
        Some(format!(
            "data:image/png;base64,{}",
            super::base64_encode(&bytes)
        ))
    );
    assert_eq!(verified_spill(home, "sibling", &item), None);
    item["size"] = 1.into();
    assert_eq!(read(&item), None);
    item["size"] = bytes.len().into();
    let other = home.join("sibling.png");
    fs::write(&other, &bytes).unwrap();
    item["filePath"] = serde_json::json!(other);
    assert_eq!(read(&item), None);
    item["filePath"] = serde_json::json!(path);
    fs::write(&path, vec![0x43; bytes.len()]).unwrap();
    assert_eq!(read(&item), None);
    #[cfg(unix)]
    {
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(other, path).unwrap();
        assert_eq!(read(&item), None);
    }
}
