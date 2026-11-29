use super::inventory::{
    SafeStatus, SourceReceipt, aliases, item_scope_matches, json_has_credential, read_stable,
    safe_id,
};
use super::{
    MemoryRootStatus, ProjectRegistry, Result, checked_path, device_directory, failure,
    governance_error, io_error, json_error, memory_dir, memory_root_status, metadata, private_dir,
    write_new,
};
use crate::memory::{MemoryItem, is_effective_memory, normalize_item};
use peer_protocol::memory::{
    MemoryErrorCode as Code, MemoryRef, MemoryRevision, MemoryScopeKey, MemoryStatus,
};
use peer_store::{
    memory_governance::{CandidateChannel, CandidateRecord, CandidateState, MemoryGovernance},
    memory_markdown::{MemoryDocument, MemoryMarkdown, credential_kind},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path, PathBuf},
};

const REPORT: &str = "memory-compat-report.json";
const ITEMS: &str = "items.jsonl";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompatEntry {
    pub scope: MemoryScopeKey,
    pub id: Option<String>,
    pub reason: String,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompatReport {
    pub exported: Vec<MemoryRef>,
    pub differences: Vec<CompatEntry>,
}

struct Scope {
    key: MemoryScopeKey,
    bound: Option<PathBuf>,
}

fn published(root: &Path, governance: &MemoryGovernance) -> Result<()> {
    if !governance.owns_root(root).map_err(governance_error)? {
        return Err(failure("invalid_memory_scope"));
    }
    let status = memory_root_status(root);
    if status != MemoryRootStatus::Published {
        return Err(failure(status.code()));
    }
    Ok(())
}

fn scopes(root: &Path) -> Result<Vec<Scope>> {
    checked_path(root, "projects/registry.json")?;
    let mut scopes = vec![Scope {
        key: MemoryScopeKey::global(),
        bound: None,
    }];
    for registered in ProjectRegistry::new(root).diagnostic_snapshot()? {
        scopes.push(Scope {
            key: MemoryScopeKey::project(&registered.workspace_id).map_err(governance_error)?,
            bound: Some(PathBuf::from(registered.real_path)),
        });
    }
    Ok(scopes)
}

fn independent_root(source: &Path, destination: &Path, existing: bool) -> Result<PathBuf> {
    if !destination.is_absolute()
        || destination
            .components()
            .any(|part| matches!(part, Component::ParentDir))
    {
        return Err(failure("invalid_memory_compat_target"));
    }
    let source = fs::canonicalize(source).map_err(io_error)?;
    let actor_path = destination
        .file_name()
        .ok_or_else(|| failure("invalid_memory_compat_target"))?;
    let parent = destination
        .parent()
        .ok_or_else(|| failure("invalid_memory_compat_target"))?;
    let parent = fs::canonicalize(parent).map_err(io_error)?;
    let destination = parent.join(actor_path);
    let meta = metadata(&destination)?;
    if meta.is_some() != existing || meta.is_some_and(|meta| !meta.is_dir()) {
        return Err(failure("invalid_memory_compat_target"));
    }
    let comparison = if existing {
        fs::canonicalize(&destination).map_err(io_error)?
    } else {
        destination.clone()
    };
    if comparison.starts_with(&source)
        || source.starts_with(&comparison)
        || parent.starts_with(&source)
    {
        return Err(failure("overlapping_memory_compat_root"));
    }
    Ok(destination)
}

fn receipt(
    governance: &MemoryGovernance,
    scope: &MemoryScopeKey,
    name: &str,
) -> Result<Option<SourceReceipt>> {
    governance
        .migration(scope, name)
        .map_err(governance_error)?
        .and_then(|record| record.receipt)
        .map(|value| serde_json::from_value(value).map_err(json_error))
        .transpose()
}

/// The old format does not carry an authoritative revision or alias mapping.
/// Use only aliases previously observed in this device's trusted migration.
fn blocked_identity(
    governance: &MemoryGovernance,
    scope: &MemoryScopeKey,
    history: Option<&SourceReceipt>,
    id: &str,
    claimed_aliases: &[String],
) -> Result<Option<&'static str>> {
    let mut identities = BTreeSet::from([id]);
    identities.extend(claimed_aliases.iter().map(String::as_str));
    if let Some(history) = history {
        loop {
            let before = identities.len();
            for line in &history.lines {
                let Some(known) = line.legacy_id.as_deref() else {
                    continue;
                };
                if identities.contains(known)
                    || line
                        .aliases
                        .iter()
                        .any(|alias| identities.contains(alias.as_str()))
                {
                    identities.insert(known);
                    identities.extend(line.aliases.iter().map(String::as_str));
                }
            }
            if identities.len() == before {
                break;
            }
        }
    }
    for identity in identities {
        if governance
            .is_purged(scope, identity)
            .map_err(governance_error)?
        {
            return Ok(Some("purged"));
        }
        if governance
            .is_identity_revoked(scope, identity)
            .map_err(governance_error)?
        {
            return Ok(Some("revoked"));
        }
    }
    Ok(None)
}

fn difference(report: &mut CompatReport, scope: &MemoryScopeKey, id: Option<&str>, reason: &str) {
    report.differences.push(CompatEntry {
        scope: scope.clone(),
        id: id.map(str::to_owned),
        reason: reason.into(),
    });
}

fn markdown<'a>(
    root: &Path,
    scope: &Scope,
    governance: &'a MemoryGovernance,
) -> Result<MemoryMarkdown<'a>> {
    MemoryMarkdown::open(root, scope.key.clone(), scope.bound.as_deref(), governance)
        .map_err(governance_error)
}

/// Explicit isolated export. The caller supplies the current host policy, and
/// the target's existing parent must be outside the canonical data root.
pub fn export_rc46_compat(
    source_root: &Path,
    export_target_root: &Path,
    governance: &MemoryGovernance,
    at_ms: i64,
    allowed: &dyn Fn(&MemoryRef) -> bool,
) -> Result<CompatReport> {
    published(source_root, governance)?;
    let target = independent_root(source_root, export_target_root, false)?;
    let mut report = CompatReport::default();
    let mut exported = BTreeMap::new();
    for scope in scopes(source_root)? {
        let history = receipt(governance, &scope.key, ITEMS)?;
        let mut source_differences = BTreeSet::new();
        for name in super::SOURCES {
            let Some(source) = receipt(governance, &scope.key, name)? else {
                continue;
            };
            for line in &source.lines {
                let reason = match line.safe_status {
                    SafeStatus::Active => continue,
                    SafeStatus::Credential => "credential",
                    SafeStatus::BadJson => "damaged_json",
                    SafeStatus::Forgotten | SafeStatus::Superseded | SafeStatus::Revoked => {
                        "revoked"
                    }
                    SafeStatus::Purged => "purged",
                    SafeStatus::Empty => continue,
                    _ => "history_only",
                };
                if source_differences.insert((line.legacy_id.clone(), reason)) {
                    difference(&mut report, &scope.key, line.legacy_id.as_deref(), reason);
                }
            }
        }
        let topics = checked_path(source_root, &format!("{}/topics", memory_dir(&scope.key)))?;
        if metadata(&topics)?.is_none() {
            continue;
        }
        let mut filenames = Vec::new();
        for entry in fs::read_dir(&topics).map_err(io_error)? {
            if let Ok(name) = entry.map_err(io_error)?.file_name().into_string()
                && name.ends_with(".md")
            {
                filenames.push(name);
            }
        }
        filenames.sort_unstable();
        let markdown = markdown(source_root, &scope, governance)?;
        let by_filename: BTreeMap<_, _> = history
            .iter()
            .flat_map(|r| &r.lines)
            .filter_map(|line| Some((line.target_filename.as_deref()?, line.legacy_id.as_deref()?)))
            .collect();
        let mut output = Vec::new();
        for filename in filenames {
            let legacy_id = by_filename.get(filename.as_str()).copied();
            let doc = match markdown.inspect(&filename, None, at_ms) {
                Ok(doc) => doc,
                Err(health)
                    if matches!(
                        health.code,
                        Code::ParseWarning
                            | Code::Quarantined
                            | Code::Revoked
                            | Code::Purged
                            | Code::PathEscape
                            | Code::DuplicateId
                            | Code::MissingId
                            | Code::NotFound
                    ) =>
                {
                    difference(&mut report, &scope.key, legacy_id, health.code.as_str());
                    continue;
                }
                Err(health) => return Err(governance_error(health.code)),
            };
            let id = doc.reference.id.as_str();
            if let Some(reason) =
                blocked_identity(governance, &scope.key, history.as_ref(), id, &[])?
            {
                difference(&mut report, &scope.key, Some(id), reason);
            } else if !allowed(&doc.reference) {
                difference(&mut report, &scope.key, Some(id), "policy");
            } else if doc.metadata.status != MemoryStatus::Active {
                difference(
                    &mut report,
                    &scope.key,
                    Some(id),
                    doc.metadata.status.as_str(),
                );
            } else if let Some(item) = representable(&doc, at_ms) {
                serde_json::to_writer(&mut output, &item).map_err(json_error)?;
                output.push(b'\n');
                if !doc.metadata.anchors.is_empty() {
                    difference(&mut report, &scope.key, Some(id), "anchors_omitted");
                }
                report.exported.push(doc.reference);
            } else {
                difference(&mut report, &scope.key, Some(id), "not_representable");
            }
        }
        if !output.is_empty() {
            exported.insert(memory_dir(&scope.key), output);
        }
    }

    // Refuse before creating the root if the source became unsafe during export.
    published(source_root, governance)?;
    for reference in &report.exported {
        let history = receipt(governance, &reference.scope_key, ITEMS)?;
        if blocked_identity(
            governance,
            &reference.scope_key,
            history.as_ref(),
            &reference.id,
            &[],
        )?
        .is_some()
        {
            return Err(failure("memory_compat_source_changed"));
        }
    }
    if metadata(&target)?.is_some() {
        return Err(failure("invalid_memory_compat_target"));
    }
    // A distinct root is never merged with existing files.
    fs::create_dir(&target).map_err(io_error)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&target, fs::Permissions::from_mode(0o700)).map_err(io_error)?;
    }
    for (directory, bytes) in exported {
        let directory = device_directory(&target, &directory)?;
        write_new(&directory.join(ITEMS), &bytes, false)?;
    }
    if let Some(registry) = read_stable(&checked_path(source_root, "projects/registry.json")?)? {
        let value: Value = serde_json::from_slice(&registry.bytes).map_err(json_error)?;
        if !json_has_credential(&value) {
            private_dir(&target.join("projects"))?;
            write_new(
                &target.join("projects/registry.json"),
                &registry.bytes,
                false,
            )?;
        }
    }
    write_new(
        &target.join(REPORT),
        &serde_json::to_vec_pretty(&report).map_err(json_error)?,
        false,
    )?;
    Ok(report)
}

fn representable(document: &MemoryDocument, at_ms: i64) -> Option<MemoryItem> {
    let metadata = &document.metadata;
    let scope = &document.reference.scope_key;
    let workspace_id = scope.workspace_id();
    let text = document.body();
    if text.trim_end_matches('\n') != text.trim()
        || text.trim().is_empty()
        || credential_kind(text).is_some()
    {
        return None;
    }
    let item = MemoryItem {
        id: document.reference.id.clone(),
        scope: if workspace_id.is_some() {
            "project"
        } else {
            "user"
        }
        .into(),
        kind: metadata.kind.as_str().into(),
        text: text.trim_end_matches('\n').into(),
        // RC.46 cannot consume the v16 verification receipt. Never transfer
        // the verified label without its independently bound Evidence.
        trust: "stated".into(),
        source_refs: vec![format!("compat:{}", document.reference.revision.as_str())],
        pinned: metadata.pinned,
        status: "active".into(),
        confirmed_count: 1,
        created_at: metadata.updated_at.clone(),
        updated_at: metadata.updated_at.clone(),
        last_used_at: None,
        workspace_id: workspace_id.map(str::to_owned),
        anchor_message_id: None,
        forget_reason: None,
        expires_at: metadata.expires_at.clone(),
        topic_key: None,
        topic_value: None,
        file_anchors: None,
        needs_reverify: None,
        conflict_id: None,
        superseded_by: None,
        maintenance_reason: None,
        conflicts_with: None,
        extra: Map::new(),
    };
    if metadata.trust != peer_protocol::memory::MemoryTrust::Stated
        || metadata.expires_at.as_deref().is_some_and(|expiry| {
            crate::parse_iso_ms(expiry).is_none_or(|expires| expires <= at_ms)
        })
        || !is_effective_memory(&item, at_ms)
    {
        return None;
    }
    normalize_item(item)
}

/// Explicit compatibility re-import. Untrusted compatibility content may only
/// enter the pending candidate queue under a new, deterministic review ID.
pub fn import_rc46_compat(
    data_root: &Path,
    compat_root: &Path,
    governance: &MemoryGovernance,
    at_ms: i64,
    allowed: &dyn Fn(&MemoryScopeKey) -> bool,
) -> Result<CompatReport> {
    published(data_root, governance)?;
    let source = independent_root(data_root, compat_root, true)?;
    if super::read_memory_format(&source)?.is_some() {
        return Err(failure("invalid_memory_compat_target"));
    }
    let bundle_report = super::read_small(&checked_path(&source, REPORT)?, 16 * 1024 * 1024)?
        .ok_or_else(|| failure("invalid_memory_compat_target"))?;
    let manifest: CompatReport = serde_json::from_slice(&bundle_report).map_err(json_error)?;
    let mut report = CompatReport::default();
    for scope in scopes(data_root)? {
        let path = checked_path(&source, &format!("{}/{ITEMS}", memory_dir(&scope.key)))?;
        let Some(observed) = read_stable(&path)? else {
            continue;
        };
        let history = receipt(governance, &scope.key, ITEMS)?;
        let mut seen = BTreeSet::new();
        for row in observed.bytes.split_inclusive(|byte| *byte == b'\n').rev() {
            if row.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let Ok(value) = serde_json::from_slice::<Value>(row) else {
                difference(&mut report, &scope.key, None, "damaged_json");
                continue;
            };
            let id = value["id"].as_str().filter(|id| safe_id(id));
            if credential_kind(&String::from_utf8_lossy(row)).is_some()
                || json_has_credential(&value)
            {
                if let Some(id) = id {
                    seen.insert(id.to_owned());
                }
                difference(&mut report, &scope.key, None, "credential");
                continue;
            }
            let Some(id) = id else {
                difference(&mut report, &scope.key, None, "invalid_identity");
                continue;
            };
            if !seen.insert(id.to_owned()) {
                continue;
            }
            let claimed_aliases = aliases(&value);
            if let Some(reason) = blocked_identity(
                governance,
                &scope.key,
                history.as_ref(),
                id,
                &claimed_aliases,
            )? {
                difference(&mut report, &scope.key, Some(id), reason);
                continue;
            }
            let item = serde_json::from_slice::<MemoryItem>(row)
                .ok()
                .and_then(normalize_item);
            let Some(item) = item.filter(|item| {
                item_scope_matches(item, &scope.key)
                    && item.superseded_by.is_none()
                    && is_effective_memory(item, at_ms)
            }) else {
                difference(&mut report, &scope.key, Some(id), "not_representable");
                continue;
            };
            if !allowed(&scope.key) {
                difference(&mut report, &scope.key, Some(id), "policy");
                continue;
            }
            if manifest
                .exported
                .iter()
                .any(|old| old.scope_key == scope.key && old.id == id)
                || history.as_ref().is_some_and(|history| {
                    history
                        .lines
                        .iter()
                        .any(|entry| entry.legacy_id.as_deref() == Some(id))
                })
                || item
                    .source_refs
                    .iter()
                    .any(|source| source.starts_with("compat:"))
            {
                difference(&mut report, &scope.key, Some(id), "existing_identity");
                continue;
            }
            let review_id = format!("rc46-review-{}", MemoryRevision::from_bytes(row).as_str());
            if governance
                .candidate(&scope.key, &review_id)
                .map_err(governance_error)?
                .is_none()
            {
                governance
                    .save_candidate(
                        &CandidateRecord {
                            scope: scope.key.clone(),
                            id: review_id,
                            revision: 1,
                            user_key: "local".into(),
                            preference_key: None,
                            channel: CandidateChannel::Explicit,
                            state: CandidateState::Pending,
                            payload: Some(json!({
                                "origin": "rc46_compat",
                                "legacyId": id,
                                "aliases": claimed_aliases,
                                "kind": item.kind,
                                "text": item.text,
                                "workspaceId": scope.key.workspace_id(),
                            })),
                            refs: Vec::new(),
                            created_ms: at_ms,
                            updated_ms: at_ms,
                        },
                        &|| false,
                    )
                    .map_err(governance_error)?;
            }
            difference(&mut report, &scope.key, Some(id), "pending_review");
        }
    }
    Ok(report)
}
