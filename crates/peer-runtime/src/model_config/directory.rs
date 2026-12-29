//! Raw v2 model directory. No locking, authority, storage or Helper access here.
//! The Core owner resolves opaque references under the transaction before planning.
use super::{
    catalog_data::{
        infer_channel_id, is_local_no_auth_channel, resolve_channel_view, retired_model_config_code,
    },
    crud::valid_group_id,
};
use peer_protocol::directory::{
    Action, Change, Conditions, DirectoryGroup, DirectoryRow, Effects, Reason,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    New,
    Group(String),
    Row { group: String, id: String },
}
impl Target {
    pub fn group(&self) -> Option<&str> {
        match self {
            Self::New => None,
            Self::Group(g) | Self::Row { group: g, .. } => Some(g),
        }
    }
}

fn label(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len() <= max && s.trim() == s && !s.chars().any(char::is_control)
}
fn address(s: &str) -> bool {
    label(s, 2048)
        && reqwest::Url::parse(s).is_ok_and(|url| {
            matches!(url.scheme(), "https" | "http")
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
        })
}
fn id(v: &Value) -> Result<&str, Reason> {
    v.as_str()
        .filter(|s| valid_group_id(s))
        .ok_or(Reason::Incomplete)
}
fn clean(row: &Value) -> Result<(), Reason> {
    if retired_model_config_code(row).is_some() {
        return Err(Reason::Unsupported);
    }
    if [
        "apiKey",
        "oauthTokens",
        "oauthClientSecret",
        "accessToken",
        "refreshToken",
    ]
    .iter()
    .any(|k| row.get(k).is_some())
    {
        return Err(Reason::CredentialsUnproven);
    }
    Ok(())
}

/// One pass over the physical channels and members. No placeholder for an
/// empty channel and no projection of unknown metadata or headers.
pub fn project(doc: &Value) -> Result<Vec<DirectoryGroup>, Reason> {
    if doc["version"] != 2 || doc.get("providers").is_some() {
        return Err(Reason::Incomplete);
    }
    let channels = doc["channels"].as_array().ok_or(Reason::Incomplete)?;
    let models = doc["models"].as_array().ok_or(Reason::Incomplete)?;
    let mut groups = Vec::with_capacity(channels.len());
    let mut index = HashMap::new();
    for ch in channels {
        clean(ch)?;
        let gid = id(&ch["id"])?;
        if ch.get("groupId").is_some_and(|g| g != gid) || index.insert(gid, groups.len()).is_some()
        {
            return Err(Reason::Incomplete);
        }
        let base = ch["baseUrl"].as_str().unwrap_or_default();
        if !base.is_empty() && !address(base) {
            return Err(Reason::Incomplete);
        }
        groups.push(DirectoryGroup {
            id: gid.into(),
            name: ch["name"].as_str().unwrap_or_default().into(),
            channel_id: infer_channel_id(ch),
            base_url: base.into(),
            auth_method: ch["authMethod"].as_str().unwrap_or("api_key").into(),
            conditions: Conditions::default(),
            rows: vec![],
        });
    }
    let mut ids = HashSet::new();
    let mut slugs = HashSet::new();
    let mut default = false;
    for row in models {
        clean(row)?;
        let rid = id(&row["id"])?;
        let gid = id(&row["groupId"])?;
        let i = *index.get(gid).ok_or(Reason::Incomplete)?;
        let model = row["model"]
            .as_str()
            .filter(|s| label(s, 512))
            .ok_or(Reason::Incomplete)?;
        if !ids.insert(rid)
            || !slugs.insert((gid, model))
            || row.get("isDefault").is_some_and(|v| !v.is_boolean())
            || (default && row["isDefault"] == true)
        {
            return Err(Reason::Incomplete);
        }
        // A row override would make a channel edit lie about its children.
        if [
            "name",
            "baseUrl",
            "channelId",
            "authMethod",
            "apiKeyConfigured",
            "oauthAccountId",
            "customHeaders",
            "provider",
            "providerType",
            "oauthConfigured",
            "spendBudget",
        ]
        .iter()
        .any(|k| row.get(k).is_some())
        {
            return Err(Reason::Incomplete);
        }
        default |= row["isDefault"] == true;
        groups[i].rows.push(DirectoryRow {
            id: rid.into(),
            model: model.into(),
            is_default: row["isDefault"] == true,
            conditions: Conditions::default(),
        });
    }
    Ok(groups)
}

fn compatible(ch: &Value, next: &str) -> Result<(), Reason> {
    if !address(next) {
        return Err(Reason::Invalid);
    }
    let before = resolve_channel_view(ch, "").map_err(|_| Reason::Unsupported)?;
    let mut new = ch.clone();
    new["baseUrl"] = json!(next);
    let after = resolve_channel_view(&new, "").map_err(|_| Reason::Invalid)?;
    let local = |v: &Value| is_local_no_auth_channel(&before.channel_id, v["baseUrl"].as_str());
    if before.channel_id != after.channel_id
        || before.wire != after.wire
        || before.auth_method != after.auth_method
        || local(ch) != local(&new)
        || before.headers != after.headers
    {
        return Err(Reason::Unsupported);
    }
    Ok(())
}

pub fn credential_free(doc: &Value) -> bool {
    doc["channels"].as_array().is_some_and(|channels| {
        channels.iter().all(|c| {
            c.get("authMethod").is_none_or(|v| v == "api_key")
                && ["apiKeyConfigured", "oauthConfigured"]
                    .iter()
                    .all(|k| c.get(k).is_none_or(|v| v == false))
                && [
                    "apiKeyMasked",
                    "oauthAccountId",
                    "accountId",
                    "oauthExpires",
                    "credentialRef",
                ]
                .iter()
                .all(|k| c.get(k).is_none_or(Value::is_null))
        })
    })
}

fn new_id(doc: &Value) -> Result<String, Reason> {
    let key = Uuid::new_v4().to_string();
    if ["channels", "models"].iter().any(|k| {
        doc[*k]
            .as_array()
            .is_none_or(|a| a.iter().any(|v| v["id"] == key))
    }) {
        return Err(Reason::Stale);
    }
    Ok(key)
}

fn add_row(doc: &mut Value, gid: &str, model: &str) -> Result<String, Reason> {
    if !label(model, 512) {
        return Err(Reason::Invalid);
    }
    let key = new_id(doc)?;
    let rows = doc["models"].as_array_mut().ok_or(Reason::Incomplete)?;
    if rows
        .iter()
        .any(|r| r["groupId"] == gid && r["model"] == model)
    {
        return Err(Reason::Stale);
    }
    rows.push(
        json!({"id":key,"groupId":gid,"model":model,"isDefault":rows.is_empty(),"enabled":true}),
    );
    Ok(key)
}
fn create(
    doc: &mut Value,
    name: &str,
    channel: &str,
    base: &str,
    model: &str,
) -> Result<(String, String), Reason> {
    if !label(name, 256) || !matches!(channel, "openai-compatible" | "ollama") || !address(base) {
        return Err(Reason::Invalid);
    }
    let gid = new_id(doc)?;
    let mut ch = json!({"id":gid,"groupId":gid,"channelId":channel,"baseUrl":base,"name":name,"authMethod":"api_key","apiKeyConfigured":false,"enabled":true});
    let resolved = resolve_channel_view(&ch, "").map_err(|_| Reason::Unsupported)?;
    ch["provider"] = json!(resolved.legacy_provider);
    doc["channels"]
        .as_array_mut()
        .ok_or(Reason::Incomplete)?
        .push(ch);
    let added = add_row(doc, &gid, model)?;
    Ok((gid, added))
}

pub struct Plan {
    pub document: Value,
    pub effects: Effects,
}
/// Requires a separately established empty credential namespace. An absent
/// apiKeyConfigured flag alone never supplies that evidence.
pub fn plan(
    current: &Value,
    target: &Target,
    destination: Option<&Target>,
    change: &Change,
) -> Result<Option<Plan>, Reason> {
    if !credential_free(current) {
        return Err(Reason::CredentialsUnproven);
    }
    plan_change(current, target, destination, change)
}

/// ADR 182 §5: existing channel metadata only. This planner never resolves a
/// credential or changes an endpoint, secret slot, binding or default.
#[cfg(all(
    feature = "local-daily",
    target_os = "macos",
    not(feature = "local-acceptance")
))]
pub fn plan_existing(
    current: &Value,
    target: &Target,
    change: &Change,
) -> Result<Option<Plan>, Reason> {
    match (target, change) {
        (Target::Group(_), Change::AddModel { .. })
        | (Target::Group(_) | Target::Row { .. }, Change::Rename { .. }) => {}
        (Target::Row { group, id }, Change::RemoveRow {}) => {
            if !current["models"].as_array().is_some_and(|rows| {
                rows.iter()
                    .any(|r| r["id"] == *id && r["groupId"] == *group && r["isDefault"] != true)
            }) {
                return Err(Reason::Stale);
            }
        }
        _ => return Err(Reason::Unsupported),
    }
    plan_change(current, target, None, change)
}

fn plan_change(
    current: &Value,
    target: &Target,
    destination: Option<&Target>,
    change: &Change,
) -> Result<Option<Plan>, Reason> {
    let groups = project(current)?;
    let mut doc = current.clone();
    let mut gid = target.group().unwrap_or_default().to_owned();
    let mut added = vec![];
    let mut removed = vec![];
    let mut changed = vec![];
    let rows = current["models"].as_array().ok_or(Reason::Incomplete)?;
    let channels = current["channels"].as_array().ok_or(Reason::Incomplete)?;
    let channel = || {
        channels
            .iter()
            .position(|c| c["id"] == target.group().unwrap_or_default())
            .ok_or(Reason::Stale)
    };
    let row = |id: &str| {
        rows.iter()
            .position(|r| r["id"] == id && r["groupId"] == target.group().unwrap_or_default())
            .ok_or(Reason::Stale)
    };
    if let Target::Row { id, .. } = target {
        row(id)?;
    }
    if target != &Target::New {
        channel()?;
    }
    match (target, change) {
        (
            Target::New,
            Change::Create {
                name,
                channel_id,
                base_url,
                model,
            },
        ) => {
            let (id, rid) = create(&mut doc, name, channel_id, base_url, model)?;
            gid = id;
            added.push(rid);
        }
        (
            Target::Group(_) | Target::Row { .. },
            Change::Rename { .. } | Change::Address { .. } | Change::EditChannel { .. },
        ) => {
            let ch = &mut doc["channels"][channel()?];
            if let Change::Rename { name } | Change::EditChannel { name, .. } = change {
                if !label(name, 256) {
                    return Err(Reason::Invalid);
                }
                ch["name"] = json!(name);
            }
            if let Change::Address { base_url } | Change::EditChannel { base_url, .. } = change {
                compatible(ch, base_url)?;
                ch["baseUrl"] = json!(base_url);
            }
            changed.extend(
                rows.iter()
                    .filter(|r| r["groupId"] == gid)
                    .map(|r| r["id"].as_str().unwrap().to_owned()),
            );
        }
        (Target::Row { id, .. }, Change::ChangeModel { model }) => {
            if !label(model, 512) {
                return Err(Reason::Invalid);
            }
            let i = row(id)?;
            if rows
                .iter()
                .any(|r| r["groupId"] == gid && r["id"] != *id && r["model"] == *model)
            {
                return Err(Reason::Stale);
            }
            doc["models"][i]["model"] = json!(model);
            changed.push(id.clone());
        }
        (Target::Group(_), Change::AddModel { model }) => {
            added.push(add_row(&mut doc, &gid, model)?)
        }
        (Target::Row { id, .. }, Change::CopyRow { destination: _ }) => {
            let Some(Target::Group(dest)) = destination else {
                return Err(Reason::Stale);
            };
            if !groups.iter().any(|g| g.id == *dest) {
                return Err(Reason::Stale);
            }
            gid = dest.clone();
            added.push(add_row(
                &mut doc,
                &gid,
                rows[row(id)?]["model"].as_str().ok_or(Reason::Incomplete)?,
            )?);
        }
        (Target::Row { id, .. }, Change::CopyNew { name }) => {
            let g = &groups[channel()?];
            let (id, rid) = create(
                &mut doc,
                name,
                &g.channel_id,
                &g.base_url,
                rows[row(id)?]["model"].as_str().ok_or(Reason::Incomplete)?,
            )?;
            gid = id;
            added.push(rid);
        }
        (Target::Group(_), Change::RemoveGroup {}) | (Target::Row { .. }, Change::RemoveRow {}) => {
            let group = matches!(change, Change::RemoveGroup {});
            if group {
                doc["channels"].as_array_mut().unwrap().remove(channel()?);
            }
            let entries = doc["models"].as_array_mut().unwrap();
            let mut transfer = false;
            entries.retain(|r| {
                let drop = r["groupId"] == gid
                    && (group || matches!(target,Target::Row{id,..} if r["id"]==*id));
                if drop {
                    removed.push(r["id"].as_str().unwrap().to_owned());
                    transfer |= r["isDefault"] == true;
                }
                !drop
            });
            if transfer && let Some(first) = entries.first_mut() {
                if first["enabled"] == false
                    || !channels
                        .iter()
                        .any(|c| c["id"] == first["groupId"] && c["enabled"] != false)
                {
                    return Err(Reason::Stale);
                }
                first["isDefault"] = json!(true);
                changed.push(first["id"].as_str().unwrap().to_owned());
            }
        }
        _ => return Err(Reason::Unsupported),
    }
    if doc == *current {
        return Ok(None);
    }
    let projected = project(&doc)?;
    let defaults = projected
        .iter()
        .flat_map(|g| &g.rows)
        .filter(|r| r.is_default)
        .map(|r| r.id.clone())
        .collect();
    let group = projected.into_iter().find(|g| g.id == gid);
    if group.is_none() != (change.action() == Action::RemoveGroup) {
        return Err(Reason::Incomplete);
    }
    Ok(Some(Plan {
        document: doc,
        effects: Effects {
            group_id: gid,
            added,
            removed,
            changed,
            defaults,
            group,
            compensation: None,
        },
    }))
}
