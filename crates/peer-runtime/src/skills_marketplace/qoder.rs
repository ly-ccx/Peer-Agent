//! ADR 136 Qoder Skill Marketplace client (`https://qoder.com/apphub/api/v1/marketplace/...`).
//!
//! Preserved intact under ADR 136: Qoder CLI model provider was retired, while Qoder Skill
//! Marketplace remains a first-class skill discovery & installation source.

use crate::skills_marketplace::{PreparedSkillPackage, prepare_skill_from_zip};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');
use serde_json::{Value, json};
use std::time::Duration;

const DEFAULT_BASE_URL: &str = "https://qoder.com";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_PAGE_SIZE: i64 = 50;
const MAX_ZIP_BYTES: usize = 20 * 1024 * 1024;
const USER_AGENT: &str = "PeerAgent/0.0.9 (skill marketplace)";

pub fn resolve_base_url(override_url: Option<&str>) -> String {
    override_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            std::env::var("PEER_QODER_MARKETPLACE_BASE_URL")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| DEFAULT_BASE_URL.to_owned())
        .trim_end_matches('/')
        .to_owned()
}

fn required_string<'a>(v: Option<&'a Value>, label: &str) -> Result<&'a str, String> {
    v.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("qoder_invalid_{label}"))
}

fn optional_positive_int(v: Option<&Value>, label: &str, max: i64) -> Result<Option<i64>, String> {
    let Some(val) = v else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let Some(n) = val.as_i64() else {
        return Err(format!("qoder_invalid_{label}"));
    };
    if n < 1 || n > max {
        return Err(format!("qoder_invalid_{label}"));
    }
    Ok(Some(n))
}

fn normalize_url(v: Option<&Value>) -> Result<Option<String>, String> {
    let Some(s) = v
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    let lower = s.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Err("qoder_invalid_download_url".into());
    }
    Ok(Some(s.to_owned()))
}

fn to_epoch_ms(v: Option<&Value>) -> i64 {
    let Some(val) = v else {
        return 0;
    };
    if let Some(n) = val.as_i64() {
        return n;
    }
    if let Some(n) = val.as_f64()
        && n.is_finite()
    {
        return n as i64;
    }
    if let Some(s) = val.as_str()
        && let Ok(n) = s.trim().parse::<f64>()
        && n.is_finite()
    {
        return n as i64;
    }
    0
}

fn map_entry(item: &Value) -> Result<Value, String> {
    if !item.is_object() {
        return Err("qoder_invalid_entry".into());
    }
    let skill_id = required_string(item.get("skill_id"), "skill_id")?;
    let name = item
        .get("display_name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| item.get("skill_name").and_then(Value::as_str))
        .unwrap_or(skill_id);
    let name_cn = item
        .get("display_name_cn")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| item.get("skill_name_cn").and_then(Value::as_str))
        .or_else(|| item.get("skill_name").and_then(Value::as_str))
        .unwrap_or(skill_id);
    Ok(json!({
        "skillId": skill_id,
        "name": name,
        "nameCn": name_cn,
        "description": item.get("description").and_then(Value::as_str).unwrap_or(""),
        "descriptionCn": item.get("description_cn").and_then(Value::as_str).unwrap_or(""),
        "iconUrl": item.get("icon_url").and_then(Value::as_str).filter(|s| !s.is_empty()),
        "author": item.get("author").and_then(Value::as_str).unwrap_or(""),
        "authorName": item.get("author_name").and_then(Value::as_str).unwrap_or(""),
        "installCount": item.get("install_count").and_then(Value::as_i64).unwrap_or(0),
        "category": item.get("category").and_then(Value::as_str).unwrap_or(""),
        "contentUpdatedAt": to_epoch_ms(item.get("content_updated_at")),
    }))
}

fn map_file_node(node: &Value) -> Value {
    let Some(obj) = node.as_object() else {
        return Value::Null;
    };
    let files: Vec<Value> = obj
        .get("files")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(map_file_node)
                .filter(|v| !v.is_null())
                .collect()
        })
        .unwrap_or_default();
    json!({
        "name": obj.get("name").and_then(Value::as_str).unwrap_or(""),
        "path": obj.get("path").and_then(Value::as_str).unwrap_or("/"),
        "type": if obj.get("type").and_then(Value::as_str) == Some("directory") { "directory" } else { "file" },
        "size": obj.get("size").and_then(Value::as_i64).unwrap_or(0),
        "files": files,
    })
}

fn append_filter_params(
    pairs: &mut Vec<(String, String)>,
    name: &str,
    values: Option<&Value>,
    error_code: &str,
) -> Result<(), String> {
    let Some(val) = values else {
        return Ok(());
    };
    if val.is_null() {
        return Ok(());
    }
    let Some(arr) = val.as_array() else {
        return Err(error_code.to_owned());
    };
    for item in arr {
        let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return Err(error_code.to_owned());
        };
        pairs.push((name.to_owned(), s.to_owned()));
    }
    Ok(())
}

fn build_client(timeout: Duration) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(timeout)
        .user_agent(USER_AGENT)
        .build()
        .map_err(|e| format!("qoder_http_client_error: {e}"))
}

async fn request_json(
    base_url: &str,
    path: &str,
    accept_language: Option<&str>,
) -> Result<Value, String> {
    let client = build_client(DEFAULT_TIMEOUT)?;
    let url = format!("{base_url}{path}");
    let mut req = client.get(&url).header("accept", "application/json");
    if let Some(lang) = accept_language {
        req = req.header("accept-language", lang);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("qoder_api_network_error: {e}"))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("qoder_api_read_error: {e}"))?;
    let parsed: Option<Value> = if text.is_empty() {
        None
    } else {
        serde_json::from_str(&text).ok()
    };
    if !status.is_success() {
        let code = parsed
            .as_ref()
            .and_then(|p| p.get("errorCode"))
            .map(|v| match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .unwrap_or_else(|| status.as_u16().to_string());
        return Err(format!("qoder_api_error_{code}"));
    }
    parsed
        .filter(|v| v.is_object())
        .ok_or_else(|| "qoder_api_invalid_payload".to_owned())
}

pub async fn query_skills(base_url: &str, query: &Value) -> Result<Value, String> {
    let safe_page = optional_positive_int(query.get("page"), "page", 100_000)?.unwrap_or(1);
    let safe_page_size =
        optional_positive_int(query.get("pageSize"), "page_size", MAX_PAGE_SIZE)?.unwrap_or(20);
    let sort_by = query.get("sortBy").and_then(Value::as_str).unwrap_or("hot");

    let mut pairs: Vec<(String, String)> = vec![
        ("extension_types".into(), "skill".into()),
        ("pagination.current_page".into(), safe_page.to_string()),
        ("pagination.page_size".into(), safe_page_size.to_string()),
    ];
    if sort_by == "hot" || sort_by == "latest" {
        pairs.push(("sort_by".into(), sort_by.to_owned()));
    }
    if let Some(kw) = query
        .get("keyword")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        pairs.push(("keyword".into(), kw.to_owned()));
    }
    append_filter_params(
        &mut pairs,
        "category",
        query.get("categories"),
        "qoder_invalid_category",
    )?;
    append_filter_params(
        &mut pairs,
        "output",
        query.get("outputs"),
        "qoder_invalid_output",
    )?;
    append_filter_params(
        &mut pairs,
        "client",
        query.get("clients"),
        "qoder_invalid_client",
    )?;
    append_filter_params(
        &mut pairs,
        "app_ecosystem",
        query.get("appEcosystems"),
        "qoder_invalid_app_ecosystem",
    )?;

    let qs: String = pairs
        .iter()
        .map(|(k, v)| {
            format!(
                "{}={}",
                utf8_percent_encode(k, URI_COMPONENT),
                utf8_percent_encode(v, URI_COMPONENT)
            )
        })
        .collect::<Vec<_>>()
        .join("&");

    let payload = request_json(
        base_url,
        &format!("/apphub/api/v1/marketplace/catalog/extensions?{qs}"),
        None,
    )
    .await?;
    let skills = payload
        .get("skills")
        .filter(|v| v.is_object())
        .ok_or_else(|| "qoder_api_invalid_payload".to_owned())?;
    let raw_items = skills
        .get("items")
        .and_then(Value::as_array)
        .ok_or_else(|| "qoder_api_invalid_payload".to_owned())?;
    let mut items = Vec::with_capacity(raw_items.len());
    for raw in raw_items {
        items.push(map_entry(raw)?);
    }
    let pages = skills.get("pages").cloned().unwrap_or_else(|| json!({}));
    let next_page = pages
        .get("next_page")
        .and_then(Value::as_i64)
        .filter(|&np| np > safe_page);
    Ok(json!({
        "currentPage": pages.get("current_page").and_then(Value::as_i64).unwrap_or(safe_page),
        "nextPage": next_page,
        "lastPage": pages.get("last_page").and_then(Value::as_i64).unwrap_or(safe_page),
        "pageSize": pages.get("page_size").and_then(Value::as_i64).unwrap_or(safe_page_size),
        "totalSize": pages.get("total_size").and_then(Value::as_i64).unwrap_or(items.len() as i64),
        "items": items,
    }))
}

pub async fn list_taxonomies(base_url: &str) -> Result<Value, String> {
    let payload = request_json(
        base_url,
        "/apphub/api/v1/marketplace/extensions/taxonomies?extension_type=skill",
        Some("zh-CN,zh;q=0.9"),
    )
    .await?;
    let raw = payload
        .get("taxonomies")
        .and_then(Value::as_array)
        .ok_or_else(|| "qoder_api_invalid_payload".to_owned())?;

    let mut items: Vec<(i64, String, Value)> = Vec::new();
    for item in raw {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(dim) = obj.get("dimension").and_then(Value::as_str) else {
            continue;
        };
        if !matches!(dim, "category" | "output" | "client" | "app_ecosystem") {
            continue;
        }
        let code = obj
            .get("code")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if code.is_empty() {
            continue;
        }
        let label = obj
            .get("label")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(code);
        let description = obj.get("description").and_then(Value::as_str).unwrap_or("");
        let sort_order = obj.get("sort_order").and_then(Value::as_i64).unwrap_or(0);
        items.push((
            sort_order,
            code.to_owned(),
            json!({
                "dimension": dim,
                "code": code,
                "label": label,
                "description": description,
                "sortOrder": sort_order,
            }),
        ));
    }
    items.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mapped: Vec<Value> = items.into_iter().map(|(_, _, v)| v).collect();
    Ok(json!({
        "count": mapped.len(),
        "items": mapped,
    }))
}

pub async fn get_skill_detail(base_url: &str, skill_id: &str) -> Result<Value, String> {
    let id = skill_id.trim();
    if id.is_empty() {
        return Err("qoder_invalid_skill_id".into());
    }
    let encoded = utf8_percent_encode(id, URI_COMPONENT);
    let payload = request_json(
        base_url,
        &format!("/apphub/api/v1/marketplace/skills/{encoded}/detail"),
        None,
    )
    .await?;
    let raw = payload.get("skill").unwrap_or(&payload);
    let download_url = normalize_url(raw.get("download_url"))?
        .ok_or_else(|| "qoder_invalid_download_url".to_owned())?;
    let name = raw.get("skill_name").and_then(Value::as_str).unwrap_or(id);
    let name_cn = raw
        .get("skill_name_cn")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| raw.get("skill_name").and_then(Value::as_str))
        .unwrap_or(id);
    Ok(json!({
        "skillId": id,
        "name": name,
        "nameCn": name_cn,
        "description": raw.get("description").and_then(Value::as_str).unwrap_or(""),
        "descriptionCn": raw.get("description_cn").and_then(Value::as_str).unwrap_or(""),
        "iconUrl": raw.get("icon_url").and_then(Value::as_str).filter(|s| !s.is_empty()),
        "author": raw.get("author").and_then(Value::as_str).unwrap_or(""),
        "authorName": raw.get("author_name").and_then(Value::as_str).unwrap_or(""),
        "installCount": raw.get("install_count").and_then(Value::as_i64).unwrap_or(0),
        "category": raw.get("category").and_then(Value::as_str).unwrap_or(""),
        "version": raw.get("version").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or("unknown"),
        "downloadUrl": download_url,
        "githubPath": raw.get("github_path").and_then(Value::as_str).filter(|s| !s.is_empty()),
        "skillMd": Value::Null,
        "fileTree": raw.get("file_tree").map(map_file_node).unwrap_or(Value::Null),
    }))
}

pub async fn get_skill_detail_with_readme(base_url: &str, skill_id: &str) -> Result<Value, String> {
    let mut detail = get_skill_detail(base_url, skill_id).await?;
    let encoded_id = utf8_percent_encode(skill_id.trim(), URI_COMPONENT);
    let encoded_path = utf8_percent_encode("/SKILL.md", URI_COMPONENT);
    let readme = request_json(
        base_url,
        &format!("/api/v1/marketplace/skills/{encoded_id}/files?path={encoded_path}"),
        None,
    )
    .await
    .ok()
    .and_then(|p| p.get("content").and_then(Value::as_str).map(str::to_owned));
    if let Some(md) = readme {
        detail["skillMd"] = Value::String(md);
    }
    Ok(detail)
}

pub async fn download_and_prepare(
    base_url: &str,
    skill_id: &str,
) -> Result<(Value, PreparedSkillPackage), String> {
    let detail = get_skill_detail(base_url, skill_id).await?;
    let download_url = detail["downloadUrl"]
        .as_str()
        .ok_or_else(|| "qoder_invalid_download_url".to_owned())?;
    let client = build_client(DEFAULT_TIMEOUT * 3)?;
    let resp = client
        .get(download_url)
        .send()
        .await
        .map_err(|e| format!("qoder_download_network_error: {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("qoder_download_error_{}", status.as_u16()));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| format!("qoder_download_read_error: {e}"))?;
    if bytes.is_empty() || bytes.len() > MAX_ZIP_BYTES {
        return Err("qoder_zip_size_invalid".into());
    }
    let pkg = prepare_skill_from_zip(&bytes, true)?;
    Ok((detail, pkg))
}
