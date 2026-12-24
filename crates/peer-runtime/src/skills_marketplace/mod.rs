//! Safe ZIP skill installer and three-marketplace client suite (Builtin, SkillHub,
//! and ADR 136 Qoder Skill Marketplace).

pub mod qoder;
pub mod skillhub;

use peer_store::skill_manage;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::{Cursor, Read},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

pub const SKILL_FILENAME: &str = "SKILL.md";
pub const MAX_ZIP_BYTES: usize = 25 * 1024 * 1024;
pub const MAX_ZIP_FILES: usize = 2_000;
pub const MAX_UNCOMPRESSED_BYTES: usize = 100 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct PreparedSkillPackage {
    pub skill_id: String,
    pub files: BTreeMap<String, Vec<u8>>,
    /// Raw archive entries (normalized `/` path -> bytes) for content-hash verification.
    pub raw_files: BTreeMap<String, Vec<u8>>,
}

#[derive(Debug, Clone, Default)]
pub struct SkillInstallOptions {
    pub scope: String,
    pub workspace_path: Option<PathBuf>,
    pub source: Option<String>,
    pub icon_url: Option<String>,
    pub meta: Option<Map<String, Value>>,
}

pub fn safe_skill_dir_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return None;
    }
    if trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
        || trimmed.contains(':')
    {
        return None;
    }
    if Path::new(trimmed).file_name().and_then(|n| n.to_str()) != Some(trimmed) {
        return None;
    }
    #[cfg(windows)]
    {
        if trimmed
            .chars()
            .any(|c| matches!(c, '*' | '?' | '"' | '<' | '>' | '|'))
            || trimmed.ends_with('.')
            || trimmed.ends_with(' ')
        {
            return None;
        }
    }
    Some(trimmed.to_owned())
}

pub fn is_safe_archive_path(name: &str, is_dir: bool) -> bool {
    let normalized = name.replace('\\', "/");
    let comparable = if is_dir {
        normalized.trim_end_matches('/')
    } else {
        normalized.as_str()
    };
    if comparable.is_empty() || comparable.contains('\0') || comparable.starts_with('/') {
        return false;
    }
    // Reject Windows drive letter prefix like C:/...
    let bytes = comparable.as_bytes();
    if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'/' {
        return false;
    }
    comparable.split('/').all(|part| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && !part.contains('\0')
            && !part.contains(':')
    })
}

fn parse_frontmatter_scalars(markdown: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let trimmed = markdown.trim_start_matches('\u{feff}');
    let Some(rest) = trimmed
        .strip_prefix("---\r\n")
        .or_else(|| trimmed.strip_prefix("---\n"))
    else {
        return out;
    };
    let mut header_lines = Vec::new();
    for line in rest.lines() {
        let stripped = line.trim_end_matches('\r');
        if stripped.trim() == "---" {
            break;
        }
        header_lines.push(stripped);
    }
    for line in header_lines {
        if line.starts_with(' ') || line.starts_with('\t') || line.trim().starts_with('#') {
            continue;
        }
        let Some((key, raw_val)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() {
            continue;
        }
        let mut val = raw_val.trim().to_owned();
        if (val.starts_with('"') && val.ends_with('"') && val.len() >= 2)
            || (val.starts_with('\'') && val.ends_with('\'') && val.len() >= 2)
        {
            val = val[1..val.len() - 1].to_owned();
        }
        out.insert(key.to_owned(), val);
    }
    out
}

/// Validate and extract a skill ZIP archive into memory with strict Zip-Slip,
/// symlink, duplicate-path, conflicting-path, file-count, and Zip-Bomb actual-byte limits.
pub fn prepare_skill_from_zip(
    zip_bytes: &[u8],
    require_description: bool,
) -> Result<PreparedSkillPackage, String> {
    if zip_bytes.is_empty() || zip_bytes.len() > MAX_ZIP_BYTES {
        return Err("zip_size_invalid".into());
    }
    let mut archive =
        zip::ZipArchive::new(Cursor::new(zip_bytes)).map_err(|_| "zip_invalid".to_owned())?;

    let mut seen_names = HashSet::new();
    let mut raw_files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut file_count = 0usize;
    let mut total_uncompressed = 0usize;

    for idx in 0..archive.len() {
        let mut entry = archive
            .by_index(idx)
            .map_err(|_| "zip_invalid".to_owned())?;
        let raw_name = entry.name().replace('\\', "/");
        let is_dir = entry.is_dir() || raw_name.ends_with('/');
        if !is_safe_archive_path(&raw_name, is_dir) {
            return Err("zip_path_escape".into());
        }
        if !seen_names.insert(raw_name.clone()) {
            return Err("zip_duplicate_path".into());
        }
        if let Some(mode) = entry.unix_mode()
            && (mode & 0o170000) == 0o120000
        {
            return Err("zip_symlink_rejected".into());
        }
        if is_dir {
            continue;
        }
        file_count += 1;
        if file_count > MAX_ZIP_FILES {
            return Err("zip_expansion_limit".into());
        }
        let remaining = MAX_UNCOMPRESSED_BYTES.saturating_sub(total_uncompressed);
        let mut buf = Vec::new();
        let mut limited = (&mut entry).take((remaining as u64) + 1);
        limited
            .read_to_end(&mut buf)
            .map_err(|_| "zip_invalid".to_owned())?;
        if buf.len() > remaining {
            return Err("zip_expansion_limit".into());
        }
        total_uncompressed += buf.len();
        raw_files.insert(raw_name, buf);
    }

    // Locate SKILL.md at root or inside a single top-level directory.
    let manifest_key = raw_files
        .keys()
        .find(|k| k.as_str() == SKILL_FILENAME)
        .or_else(|| {
            raw_files
                .keys()
                .find(|k| k.ends_with(&format!("/{SKILL_FILENAME}")) && k.matches('/').count() == 1)
        })
        .cloned()
        .ok_or_else(|| "zip must contain SKILL.md at the root".to_owned())?;

    let prefix = &manifest_key[..manifest_key.len() - SKILL_FILENAME.len()];
    let folder = prefix.trim_end_matches('/');
    let manifest_bytes = raw_files
        .get(&manifest_key)
        .ok_or_else(|| "skill_install_unreadable".to_owned())?;
    let manifest_text =
        std::str::from_utf8(manifest_bytes).map_err(|_| "skill_install_unreadable".to_owned())?;
    let frontmatter = parse_frontmatter_scalars(manifest_text);

    let candidate_id = frontmatter
        .get("name")
        .filter(|s| !s.trim().is_empty())
        .or_else(|| frontmatter.get("skillId").filter(|s| !s.trim().is_empty()))
        .cloned()
        .or_else(|| (!folder.is_empty() && folder != "package").then(|| folder.to_owned()))
        .unwrap_or_else(|| {
            let ms = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            format!("skill-{ms}")
        });

    let skill_id =
        safe_skill_dir_name(&candidate_id).ok_or_else(|| "zip_path_escape".to_owned())?;

    if require_description
        && frontmatter
            .get("description")
            .is_none_or(|d| d.trim().is_empty())
    {
        return Err("skill_install_unreadable".into());
    }

    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for (name, data) in &raw_files {
        let Some(rel) = name.strip_prefix(prefix) else {
            continue;
        };
        if rel.is_empty() {
            continue;
        }
        if !is_safe_archive_path(rel, false) {
            return Err("zip_path_escape".into());
        }
        if files.contains_key(rel) {
            return Err("zip_duplicate_path".into());
        }
        files.insert(rel.to_owned(), data.clone());
    }

    // Check file-vs-directory conflicts across relative paths.
    for rel in files.keys() {
        let mut cursor = rel.as_str();
        while let Some((parent, _)) = cursor.rsplit_once('/') {
            if files.contains_key(parent) {
                return Err("zip_conflicting_paths".into());
            }
            cursor = parent;
        }
    }

    Ok(PreparedSkillPackage {
        skill_id,
        files,
        raw_files,
    })
}

fn assert_install_path(target: &Path, expect_file: bool) -> Result<bool, String> {
    let meta = match fs::symlink_metadata(target) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err("skill_install_path_conflict".into()),
    };
    if meta.file_type().is_symlink() {
        return Err("skill_install_path_conflict".into());
    }
    if expect_file {
        if !meta.is_file() {
            return Err("skill_install_path_conflict".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.nlink() != 1 {
                return Err("skill_install_path_conflict".into());
            }
        }
    } else if !meta.is_dir() {
        return Err("skill_install_path_conflict".into());
    }
    Ok(true)
}

fn assert_install_file(root: &Path, relative: &str) -> Result<(), String> {
    let parts: Vec<&str> = relative.split('/').collect();
    let mut cursor = root.to_path_buf();
    for part in &parts[..parts.len().saturating_sub(1)] {
        cursor = cursor.join(part);
        if !assert_install_path(&cursor, false)? {
            return Ok(());
        }
    }
    if let Some(last) = parts.last() {
        assert_install_path(&cursor.join(last), true)?;
    }
    Ok(())
}

fn write_skill_meta(dir: &Path, patch: &Map<String, Value>) -> Result<(), String> {
    let meta_path = dir.join("_meta.json");
    let mut existing = fs::read_to_string(&meta_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    for (k, v) in patch {
        existing.insert(k.clone(), v.clone());
    }
    let mut body = serde_json::to_string_pretty(&Value::Object(existing))
        .map_err(|_| "skill_install_write_failed".to_owned())?;
    body.push('\n');
    fs::write(&meta_path, body).map_err(|_| "skill_install_write_failed".to_owned())
}

impl PreparedSkillPackage {
    pub fn install_into(
        &self,
        data_home: &Path,
        options: &SkillInstallOptions,
    ) -> Result<Value, String> {
        let install_scope = if options.scope == "workspace" {
            "workspace"
        } else {
            "global"
        };
        let ws = if install_scope == "workspace" {
            let p = options
                .workspace_path
                .as_ref()
                .ok_or_else(|| "workspace_required".to_owned())?;
            Some(p.clone())
        } else {
            None
        };
        let target_root = match &ws {
            Some(w) => w.join("skills"),
            None => data_home.join("skills"),
        };
        let dest_dir = target_root.join(&self.skill_id);

        let mut meta_patch = options.meta.clone().unwrap_or_default();
        if let Some(src) = options
            .source
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            meta_patch.insert("source".into(), Value::String(src.to_owned()));
        }
        if let Some(icon) = options
            .icon_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            meta_patch.insert("iconUrl".into(), Value::String(icon.to_owned()));
        }
        let has_meta = !meta_patch.is_empty();

        if ws.is_some() {
            match fs::create_dir(&target_root) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(_) => return Err("skill_install_target_unavailable".into()),
            }
            assert_install_path(&target_root, false)?;
        } else {
            fs::create_dir_all(&target_root)
                .map_err(|_| "skill_install_target_unavailable".to_owned())?;
        }

        let existing = assert_install_path(&dest_dir, false)?;
        if existing {
            for rel in self.files.keys() {
                assert_install_file(&dest_dir, rel)?;
            }
            if has_meta {
                assert_install_file(&dest_dir, "_meta.json")?;
            }
        }

        let staging_dir = if existing {
            None
        } else {
            let s = target_root.join(format!(".peer-install-{}", Uuid::new_v4()));
            fs::create_dir_all(s.join("skill"))
                .map_err(|_| "skill_install_write_failed".to_owned())?;
            Some(s)
        };
        let output_dir = staging_dir
            .as_ref()
            .map(|s| s.join("skill"))
            .unwrap_or_else(|| dest_dir.clone());

        let write_result = (|| -> Result<(), String> {
            for (rel, data) in &self.files {
                let target_file = output_dir.join(rel);
                if let Some(parent) = target_file.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|_| "skill_install_write_failed".to_owned())?;
                }
                fs::write(&target_file, data)
                    .map_err(|_| "skill_install_write_failed".to_owned())?;
            }
            if has_meta {
                write_skill_meta(&output_dir, &meta_patch)?;
            }
            if staging_dir.is_some() {
                fs::rename(&output_dir, &dest_dir)
                    .map_err(|_| "skill_install_write_failed".to_owned())?;
            }
            Ok(())
        })();

        if let Some(ref s) = staging_dir {
            let _ = fs::remove_dir_all(s);
        }
        write_result?;

        let ws_paths: Option<Vec<PathBuf>> = ws.as_ref().map(|w| vec![w.clone()]);
        let listed = skill_manage::list_skills(data_home, ws.as_deref(), ws_paths.as_deref())
            .map_err(|_| "skill_install_unreadable".to_owned())?;
        let installed = listed
            .as_array()
            .and_then(|arr| {
                arr.iter().find(|s| {
                    s.get("skillId").and_then(Value::as_str) == Some(self.skill_id.as_str())
                        && s.get("scope").and_then(Value::as_str) == Some(install_scope)
                })
            })
            .cloned()
            .ok_or_else(|| "skill_install_unreadable".to_owned())?;

        let mut summary = installed.as_object().cloned().unwrap_or_default();
        summary.insert("ok".into(), Value::Bool(true));
        summary.insert("id".into(), Value::String(self.skill_id.clone()));
        summary.insert(
            "installScope".into(),
            Value::String(install_scope.to_owned()),
        );
        Ok(Value::Object(summary))
    }
}

pub fn install_skill_from_zip(
    data_home: &Path,
    zip_bytes: &[u8],
    options: &SkillInstallOptions,
) -> Result<Value, String> {
    let pkg = prepare_skill_from_zip(zip_bytes, false)?;
    pkg.install_into(data_home, options)
}

// ---------------------------------------------------------------------------
// Builtin Marketplace (`catalog.json` + SHA-256 & size verification)
// ---------------------------------------------------------------------------

fn validate_builtin_catalog(val: &Value) -> Result<(), String> {
    if val.get("schemaVersion").and_then(Value::as_i64) != Some(1)
        || val.get("catalogId").and_then(Value::as_str) != Some("peer-agent")
    {
        return Err("skill_marketplace_catalog_invalid".into());
    }
    let Some(entries) = val.get("entries").and_then(Value::as_array) else {
        return Err("skill_marketplace_catalog_invalid".into());
    };
    let mut ids = HashSet::new();
    for entry in entries {
        let Some(cid) = entry
            .get("catalogId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            return Err("skill_marketplace_entry_invalid".into());
        };
        if !ids.insert(cid) {
            return Err("skill_marketplace_entry_invalid".into());
        }
        if entry.get("reviewStatus").and_then(Value::as_str) != Some("approved") {
            return Err("skill_marketplace_entry_not_approved".into());
        }
        let Some(artifact) = entry.get("artifact").and_then(Value::as_object) else {
            return Err("skill_marketplace_artifact_invalid".into());
        };
        if artifact.get("format").and_then(Value::as_str) != Some("zip") {
            return Err("skill_marketplace_artifact_invalid".into());
        }
        let sha = artifact.get("sha256").and_then(Value::as_str).unwrap_or("");
        if sha.len() != 64 || !sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return Err("skill_marketplace_artifact_invalid".into());
        }
        let size = artifact.get("size").and_then(Value::as_u64).unwrap_or(0);
        if size == 0 || size as usize > MAX_ZIP_BYTES {
            return Err("skill_marketplace_artifact_size_invalid".into());
        }
    }
    Ok(())
}

pub fn read_builtin_catalog(catalog_root: Option<&Path>) -> Result<Value, String> {
    let empty = json!({
        "schemaVersion": 1,
        "catalogId": "peer-agent",
        "generatedAt": "",
        "entries": [],
    });
    let Some(root) = catalog_root else {
        return Ok(empty);
    };
    let catalog_path = root.join("catalog.json");
    if !catalog_path.exists() {
        return Ok(empty);
    }
    let raw = fs::read_to_string(&catalog_path)
        .map_err(|_| "skill_marketplace_catalog_invalid".to_owned())?;
    let parsed: Value =
        serde_json::from_str(&raw).map_err(|_| "skill_marketplace_catalog_invalid".to_owned())?;
    validate_builtin_catalog(&parsed)?;
    Ok(parsed)
}

pub fn get_builtin_detail(catalog_root: Option<&Path>, catalog_id: &str) -> Result<Value, String> {
    if catalog_id.is_empty() {
        return Err("skill_marketplace_catalog_id_required".into());
    }
    let catalog = read_builtin_catalog(catalog_root)?;
    let found = catalog
        .get("entries")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|e| e.get("catalogId").and_then(Value::as_str) == Some(catalog_id))
        })
        .cloned()
        .unwrap_or(Value::Null);
    Ok(found)
}

pub fn install_builtin_skill(
    data_home: &Path,
    catalog_root: Option<&Path>,
    catalog_id: &str,
) -> Result<Value, String> {
    let entry = get_builtin_detail(catalog_root, catalog_id)?;
    if entry.is_null() {
        return Ok(json!({ "ok": false, "error": "skill_marketplace_entry_not_found" }));
    }
    let Some(root) = catalog_root else {
        return Ok(json!({ "ok": false, "error": "skill_marketplace_artifact_not_found" }));
    };
    let download_url = entry["artifact"]["downloadUrl"].as_str().unwrap_or("");
    if !download_url.starts_with("./artifacts/")
        || download_url.contains("..")
        || download_url.contains('\\')
    {
        return Err("skill_marketplace_artifact_path_invalid".into());
    }
    let artifact_path = root.join(download_url.trim_start_matches("./"));
    let Ok(canon_root) = fs::canonicalize(root) else {
        return Ok(json!({ "ok": false, "error": "skill_marketplace_artifact_not_found" }));
    };
    let Ok(canon_art) = fs::canonicalize(&artifact_path) else {
        return Ok(json!({ "ok": false, "error": "skill_marketplace_artifact_not_found" }));
    };
    if !canon_art.starts_with(&canon_root) || !canon_art.is_file() {
        return Err("skill_marketplace_artifact_path_invalid".into());
    }
    let zip_bytes = match fs::read(&canon_art) {
        Ok(b) => b,
        Err(_) => {
            return Ok(json!({ "ok": false, "error": "skill_marketplace_artifact_not_found" }));
        }
    };
    let expected_size = entry["artifact"]["size"].as_u64().unwrap_or(0) as usize;
    if zip_bytes.len() != expected_size {
        return Ok(json!({ "ok": false, "error": "skill_marketplace_artifact_size_mismatch" }));
    }
    let digest = format!("{:x}", Sha256::digest(&zip_bytes));
    let expected_sha = entry["artifact"]["sha256"].as_str().unwrap_or("");
    if digest != expected_sha {
        return Ok(json!({ "ok": false, "error": "skill_marketplace_artifact_checksum_mismatch" }));
    }
    let installed = install_skill_from_zip(data_home, &zip_bytes, &SkillInstallOptions::default())?;
    let installed_id = installed
        .get("skillId")
        .or_else(|| installed.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let expected_skill_id = entry["skillId"].as_str().unwrap_or("");
    if installed_id != expected_skill_id {
        return Ok(json!({ "ok": false, "error": "skill_marketplace_installed_skill_mismatch" }));
    }
    Ok(json!({ "ok": true, "skillId": installed_id }))
}

// ---------------------------------------------------------------------------
// Pure safe-Rust RFC 1321 MD5 (for SkillHub package_md5 integrity verification
// without re-adding the `md-5` crate banned by ADR 136).
// ---------------------------------------------------------------------------

pub fn md5_hex(data: &[u8]) -> String {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
        0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
        0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
        0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
        0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
        0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
        0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    let mut a0: u32 = 0x67452301;
    let mut b0: u32 = 0xefcdab89;
    let mut c0: u32 = 0x98badcfe;
    let mut d0: u32 = 0x10325476;

    for chunk in msg.as_chunks::<64>().0 {
        let mut m = [0u32; 16];
        for (i, word) in m.iter_mut().enumerate() {
            let o = i * 4;
            *word = u32::from_le_bytes([chunk[o], chunk[o + 1], chunk[o + 2], chunk[o + 3]]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | ((!b) & d), i),
                16..=31 => ((d & b) | ((!d) & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | (!d)), (7 * i) % 16),
            };
            let temp = d;
            d = c;
            c = b;
            let sum = a.wrapping_add(f).wrapping_add(K[i]).wrapping_add(m[g]);
            b = b.wrapping_add(sum.rotate_left(S[i]));
            a = temp;
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }

    let mut out = String::with_capacity(32);
    for word in [a0, b0, c0, d0] {
        for byte in word.to_le_bytes() {
            out.push_str(&format!("{byte:02x}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_matches_rfc_1321_vectors() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            md5_hex(b"message digest"),
            "f96b697d7cb7938d525a2f31aaf161d0"
        );
    }
}
