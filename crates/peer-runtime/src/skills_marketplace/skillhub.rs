//! SkillHub Marketplace API client and Ed25519 + MD5 + content-hash verified installer.

use crate::skills_marketplace::{PreparedSkillPackage, md5_hex, prepare_skill_from_zip};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');
use ring::signature::{ED25519, UnparsedPublicKey};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::time::Duration;

const DEFAULT_BASE_URL: &str = "https://api.skillhub.cn";
const MAX_PAGE_SIZE: i64 = 100;
const USER_AGENT: &str = "Peer-Agent-Marketplace/1.0";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(20);

pub fn resolve_base_url(override_url: Option<&str>) -> String {
    override_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            std::env::var("PEER_SKILLHUB_BASE_URL")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| DEFAULT_BASE_URL.to_owned())
        .trim_end_matches('/')
        .to_owned()
}

pub fn map_remote_sort_by(sort_by: Option<&str>) -> &'static str {
    match sort_by {
        Some("downloads") => "downloads",
        Some("stars") => "stars",
        Some("installs") => "installs",
        Some("updated") => "updated_at",
        _ => "score",
    }
}

pub fn empty_status() -> Value {
    json!({
        "status": "idle",
        "nextPage": 1,
        "total": 0,
        "indexed": 0,
        "updatedAt": Value::Null,
        "error": Value::Null,
        "skipped": 0,
        "skippedReasons": {},
    })
}

fn required_string<'a>(val: Option<&'a Value>, label: &str) -> Result<&'a str, String> {
    val.and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("skillhub_invalid_{label}"))
}

fn required_integer(val: Option<&Value>, label: &str, default_zero: bool) -> Result<i64, String> {
    match val {
        None | Some(Value::Null) if default_zero => Ok(0),
        Some(v) => v
            .as_i64()
            .filter(|&n| n >= 0)
            .ok_or_else(|| format!("skillhub_invalid_{label}")),
        None => Err(format!("skillhub_invalid_{label}")),
    }
}

fn normalize_skill(raw: &Value) -> Result<Value, String> {
    let slug = required_string(raw.get("slug"), "slug")?;
    let namespace_obj = raw.get("namespace");
    let handle = required_string(namespace_obj.and_then(|n| n.get("handle")), "namespace")?;
    let canonical_name = namespace_obj
        .and_then(|n| n.get("canonicalName"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("@{handle}/{slug}"));
    let name = raw
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(slug);
    let desc_orig = raw.get("description").and_then(Value::as_str).unwrap_or("");
    let desc = raw
        .get("description_zh")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(desc_orig);
    let version = required_string(raw.get("version"), "version")?;
    let sub_categories: Vec<Value> = raw
        .get("subCategories")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let key = item.get("key").and_then(Value::as_str)?;
                    let name = item.get("name").and_then(Value::as_str).unwrap_or(key);
                    Some(json!({ "key": key, "name": name }))
                })
                .collect()
        })
        .unwrap_or_default();
    let labels = raw
        .get("labels")
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}));
    let source_url = raw
        .get("upstream_url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| raw.get("homepage").and_then(Value::as_str))
        .map(|s| Value::String(s.to_owned()))
        .unwrap_or(Value::Null);
    let score = raw
        .get("score")
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite())
        .unwrap_or(0.0);

    Ok(json!({
        "catalogId": format!("skillhub:{handle}/{slug}"),
        "namespace": handle,
        "canonicalName": canonical_name,
        "slug": slug,
        "name": name,
        "description": desc,
        "descriptionOriginal": desc_orig,
        "version": version,
        "category": raw.get("category").and_then(Value::as_str).unwrap_or("other"),
        "subCategories": sub_categories,
        "labels": labels,
        "source": raw.get("source").and_then(Value::as_str).unwrap_or("unknown"),
        "sourceUrl": source_url,
        "iconUrl": raw.get("iconUrl").and_then(Value::as_str),
        "ownerName": raw.get("ownerName").and_then(Value::as_str).unwrap_or(handle),
        "score": score,
        "downloads": required_integer(raw.get("downloads"), "downloads", true)?,
        "installs": required_integer(raw.get("installs"), "installs", true)?,
        "stars": required_integer(raw.get("stars"), "stars", true)?,
        "verified": raw.get("verified") == Some(&Value::Bool(true)),
        "createdAt": required_integer(raw.get("created_at"), "created_at", true)?,
        "updatedAt": required_integer(raw.get("updated_at"), "updated_at", true)?,
    }))
}

fn encode_qs(pairs: &[(&str, String)]) -> String {
    pairs
        .iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(k, v)| {
            format!(
                "{}={}",
                utf8_percent_encode(k, URI_COMPONENT),
                utf8_percent_encode(v, URI_COMPONENT)
            )
        })
        .collect::<Vec<_>>()
        .join("&")
}

fn build_client(timeout: Duration) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(timeout)
        .user_agent(USER_AGENT)
        .build()
        .map_err(|e| format!("skillhub_http_client_error: {e}"))
}

async fn request_json(base_url: &str, path: &str) -> Result<Value, String> {
    let client = build_client(DEFAULT_TIMEOUT)?;
    let resp = client
        .get(format!("{base_url}{path}"))
        .header("accept", "application/json")
        .send()
        .await
        .map_err(|e| format!("skillhub_network_error: {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("skillhub_http_{}", status.as_u16()));
    }
    resp.json::<Value>()
        .await
        .map_err(|e| format!("skillhub_invalid_json: {e}"))
}

async fn request_binary(base_url: &str, path: &str) -> Result<Vec<u8>, String> {
    let client = build_client(DEFAULT_TIMEOUT * 3)?;
    let resp = client
        .get(format!("{base_url}{path}"))
        .header("accept", "application/zip")
        .send()
        .await
        .map_err(|e| format!("skillhub_network_error: {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("skillhub_http_{}", status.as_u16()));
    }
    resp.bytes()
        .await
        .map(|b| b.to_vec())
        .map_err(|e| format!("skillhub_read_error: {e}"))
}

pub async fn query_skills(base_url: &str, query: &Value) -> Result<Value, String> {
    let page = query.get("page").and_then(Value::as_i64).unwrap_or(1);
    let page_size = query.get("pageSize").and_then(Value::as_i64).unwrap_or(24);
    if page < 1 {
        return Err("skillhub_invalid_page".into());
    }
    if !(1..=MAX_PAGE_SIZE).contains(&page_size) {
        return Err("skillhub_invalid_page_size".into());
    }
    let sort_by = map_remote_sort_by(query.get("sortBy").and_then(Value::as_str));
    let keyword = query
        .get("keyword")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    let category = query
        .get("category")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();

    let qs = encode_qs(&[
        ("page", page.to_string()),
        ("pageSize", page_size.to_string()),
        ("sortBy", sort_by.to_owned()),
        ("keyword", keyword),
        ("category", category),
    ]);
    let result = request_json(base_url, &format!("/api/skills?{qs}")).await?;
    let data = result
        .get("data")
        .filter(|v| v.is_object())
        .ok_or_else(|| "skillhub_invalid_list_response".to_owned())?;
    let raw_skills = data
        .get("skills")
        .and_then(Value::as_array)
        .ok_or_else(|| "skillhub_invalid_list_response".to_owned())?;
    let total = required_integer(data.get("total"), "total", false)?;

    let mut items = Vec::with_capacity(raw_skills.len());
    let mut skipped_reasons: Map<String, Value> = Map::new();
    for raw in raw_skills {
        match normalize_skill(raw) {
            Ok(item) => items.push(item),
            Err(reason) => {
                let count = skipped_reasons
                    .get(&reason)
                    .and_then(Value::as_i64)
                    .unwrap_or(0)
                    + 1;
                skipped_reasons.insert(reason, json!(count));
            }
        }
    }
    let skipped = raw_skills.len().saturating_sub(items.len());
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let sync = json!({
        "status": "idle",
        "nextPage": 1,
        "total": total,
        "indexed": items.len(),
        "updatedAt": now_ms,
        "error": Value::Null,
        "skipped": skipped,
        "skippedReasons": Value::Object(skipped_reasons),
    });
    Ok(json!({
        "page": page,
        "pageSize": page_size,
        "total": total,
        "items": items,
        "sync": sync,
    }))
}

pub async fn get_skill_detail(
    base_url: &str,
    namespace: &str,
    slug: &str,
) -> Result<Value, String> {
    let ns = namespace.trim();
    let sl = slug.trim();
    if ns.is_empty() {
        return Err("skillhub_invalid_namespace".into());
    }
    if sl.is_empty() {
        return Err("skillhub_invalid_slug".into());
    }
    let enc_slug = utf8_percent_encode(sl, URI_COMPONENT);
    let qs = encode_qs(&[("namespace", ns.to_owned())]);
    request_json(base_url, &format!("/api/v1/skills/{enc_slug}?{qs}")).await
}

pub async fn list_categories(base_url: &str) -> Result<Value, String> {
    let result = request_json(base_url, "/api/v1/categories").await?;
    let raw_items = result
        .get("items")
        .or_else(|| result.get("data").and_then(|d| d.get("items")))
        .and_then(Value::as_array)
        .ok_or_else(|| "skillhub_invalid_categories_response".to_owned())?;

    let mut items: Vec<(i64, String, Value)> = Vec::new();
    for item in raw_items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(key) = obj
            .get("key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if obj.get("active") == Some(&Value::Bool(false)) {
            continue;
        }
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(key);
        let sort_order = obj.get("sortOrder").and_then(Value::as_i64).unwrap_or(0);
        items.push((
            sort_order,
            key.to_owned(),
            json!({
                "key": key,
                "name": name,
                "nameEn": obj.get("nameEn").and_then(Value::as_str).unwrap_or(""),
                "sortOrder": sort_order,
                "active": true,
                "level": obj.get("level").and_then(Value::as_i64).unwrap_or(1),
                "version": obj.get("version").and_then(Value::as_i64).unwrap_or(0),
            }),
        ));
    }
    items.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let out: Vec<Value> = items.into_iter().map(|(_, _, v)| v).collect();
    Ok(Value::Array(out))
}

fn ignored_hash_path(name: &str) -> bool {
    let normalized = name.replace('\\', "/");
    let base = normalized
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    normalized.contains("__MACOSX/")
        || base == "_meta.json"
        || base == ".ds_store"
        || base == "thumbs.db"
        || base.starts_with("._")
}

pub fn compute_content_hash(pkg: &PreparedSkillPackage) -> (String, usize) {
    let mut lines: Vec<String> = pkg
        .raw_files
        .iter()
        .filter(|(name, _)| !ignored_hash_path(name))
        .map(|(name, data)| {
            let norm = name.replace('\\', "/");
            let hash = format!("{:x}", Sha256::digest(data));
            format!("{norm}:{hash}")
        })
        .collect();
    lines.sort();
    let count = lines.len();
    let joined = format!("{}\n", lines.join("\n"));
    let digest = format!("{:x}", Sha256::digest(joined.as_bytes()));
    (digest, count)
}

fn unwrap_data(v: &Value) -> &Value {
    v.get("data").unwrap_or(v)
}

fn select_platform_key(response: &Value, key_id: &str) -> Result<Vec<u8>, String> {
    let unwrapped = unwrap_data(response);
    let keys = unwrapped
        .as_array()
        .or_else(|| unwrapped.get("keys").and_then(Value::as_array))
        .ok_or_else(|| "skillhub_signature_key_unknown".to_owned())?;
    let key = keys
        .iter()
        .find(|k| k.get("key_id").and_then(Value::as_str) == Some(key_id))
        .ok_or_else(|| "skillhub_signature_key_unknown".to_owned())?;
    if key.get("algorithm").and_then(Value::as_str) != Some("Ed25519")
        || key.get("status").and_then(Value::as_str) != Some("active")
        || key.get("issuer").and_then(Value::as_str) != Some("skillhub.cn")
    {
        return Err("skillhub_signature_key_untrusted".into());
    }
    let raw_b64 = key
        .get("public_key_raw_b64")
        .and_then(Value::as_str)
        .unwrap_or("");
    let raw = BASE64
        .decode(raw_b64)
        .map_err(|_| "skillhub_signature_key_invalid".to_owned())?;
    if raw.len() != 32 {
        return Err("skillhub_signature_key_invalid".into());
    }
    Ok(raw)
}

pub async fn download_and_verify(
    base_url: &str,
    namespace: &str,
    slug: &str,
    version: &str,
) -> Result<(String, PreparedSkillPackage), String> {
    let ns = namespace.trim();
    let sl = slug.trim();
    let ver = version.trim();
    if ns.is_empty() {
        return Err("skillhub_invalid_namespace".into());
    }
    if sl.is_empty() {
        return Err("skillhub_invalid_slug".into());
    }
    if ver.is_empty() {
        return Err("skillhub_invalid_version".into());
    }

    let enc_slug = utf8_percent_encode(sl, URI_COMPONENT);
    let enc_ver = utf8_percent_encode(ver, URI_COMPONENT);
    let ns_qs = encode_qs(&[("namespace", ns.to_owned())]);
    let dl_qs = encode_qs(&[
        ("slug", sl.to_owned()),
        ("version", ver.to_owned()),
        ("namespace", ns.to_owned()),
    ]);

    let sig_path = format!("/api/v1/open/skills/{enc_slug}/versions/{enc_ver}/signature?{ns_qs}");
    let dl_path = format!("/api/download?{dl_qs}");
    let (detail_res, sig_res, keys_res, zip_res) = tokio::join!(
        get_skill_detail(base_url, ns, sl),
        request_json(base_url, &sig_path),
        request_json(base_url, "/api/v1/open/platform/keys"),
        request_binary(base_url, &dl_path),
    );
    let detail = detail_res?;
    let sig_resp = sig_res?;
    let keys_resp = keys_res?;
    let zip_bytes = zip_res?;

    let detail_ns = required_string(
        detail.get("namespace").and_then(|n| n.get("handle")),
        "detail_namespace",
    )?;
    let detail_slug = required_string(detail.get("slug"), "detail_slug")?;
    let detail_publisher = required_string(
        detail.get("owner").and_then(|o| o.get("handle")),
        "detail_owner",
    )?;
    if detail_ns != ns || detail_slug != sl {
        return Err("skillhub_detail_identity_mismatch".into());
    }

    let sig = unwrap_data(&sig_resp);
    if sig.get("signed") != Some(&Value::Bool(true)) {
        return Err("skillhub_signature_required".into());
    }
    let payload_str = sig
        .get("payload")
        .and_then(Value::as_str)
        .ok_or_else(|| "skillhub_signature_required".to_owned())?;
    let key_id = sig.get("key_id").and_then(Value::as_str).unwrap_or("");
    let pub_key_raw = select_platform_key(&keys_resp, key_id)?;
    let sig_b64 = sig
        .get("signature_b64")
        .or_else(|| sig.get("signature"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let sig_bytes = BASE64
        .decode(sig_b64)
        .map_err(|_| "skillhub_signature_invalid".to_owned())?;
    UnparsedPublicKey::new(&ED25519, &pub_key_raw)
        .verify(payload_str.as_bytes(), &sig_bytes)
        .map_err(|_| "skillhub_signature_invalid".to_owned())?;

    let payload: Value = serde_json::from_str(payload_str)
        .map_err(|_| "skillhub_signature_payload_invalid".to_owned())?;
    if sig.get("hash_version").and_then(Value::as_i64) != Some(1)
        || payload.get("v").and_then(Value::as_i64) != Some(1)
    {
        return Err("skillhub_hash_version_unsupported".into());
    }
    if payload.get("issuer").and_then(Value::as_str) != Some("skillhub.cn") {
        return Err("skillhub_signature_issuer_invalid".into());
    }
    if payload.get("publisher_user_name").and_then(Value::as_str) != Some(detail_publisher) {
        return Err("skillhub_signature_publisher_mismatch".into());
    }
    if payload.get("skill_slug").and_then(Value::as_str) != Some(sl)
        || payload.get("skill_version").and_then(Value::as_str) != Some(ver)
    {
        return Err("skillhub_signature_coordinate_mismatch".into());
    }
    if let Some(sig_hash) = sig.get("content_hash").and_then(Value::as_str)
        && payload.get("content_hash").and_then(Value::as_str) != Some(sig_hash)
    {
        return Err("skillhub_signature_content_hash_mismatch".into());
    }

    let pkg = prepare_skill_from_zip(&zip_bytes, true).map_err(|e| match e.as_str() {
        "zip_size_invalid" => "skillhub_zip_size_invalid".to_owned(),
        "zip_invalid" => "skillhub_zip_invalid".to_owned(),
        "zip_path_escape" => "skillhub_zip_path_unsafe".to_owned(),
        "zip_duplicate_path" => "skillhub_zip_duplicate_path".to_owned(),
        "zip_symlink_rejected" => "skillhub_zip_symlink_rejected".to_owned(),
        "zip_expansion_limit" => "skillhub_zip_expansion_limit".to_owned(),
        "zip must contain SKILL.md at the root" => "skillhub_zip_missing_skill".to_owned(),
        other => other.to_owned(),
    })?;

    let expected_md5 = payload
        .get("package_md5")
        .and_then(Value::as_str)
        .unwrap_or("");
    if md5_hex(&zip_bytes) != expected_md5 {
        return Err("skillhub_package_md5_mismatch".into());
    }
    let (content_hash, file_count) = compute_content_hash(&pkg);
    if payload.get("file_count").and_then(Value::as_u64) != Some(file_count as u64) {
        return Err("skillhub_file_count_mismatch".into());
    }
    if payload.get("content_hash").and_then(Value::as_str) != Some(content_hash.as_str()) {
        return Err("skillhub_content_hash_mismatch".into());
    }
    Ok((key_id.to_owned(), pkg))
}
