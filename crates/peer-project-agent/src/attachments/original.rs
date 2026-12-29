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
