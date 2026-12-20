use super::{
    FENCE_MARKER, MemoryFormat, MigrationPhase, ProjectRegistry, Result, SOURCES, checked_path,
    device_directory, failure, governance_error, has_fence, io_error, json_error, memory_dir,
    metadata, open_memory_source, place_fence, sync_memory_directory, write_format, write_new,
};
use crate::{memory::MemoryItem, parse_iso_ms};
use peer_protocol::memory::{
    MemoryErrorCode as Code, MemoryKind, MemoryMutationStatus, MemoryRef, MemoryRevision,
    MemoryScopeKey, MemoryStatus, MemoryTrust, valid_memory_id,
};
use peer_store::{
    file_stat_token,
    memory_governance::{MemoryGovernance, MigrationProgress},
    memory_markdown::{MarkdownWrite, MemoryFrontmatter, MemoryMarkdown, credential_kind},
    memory_migration_io::{detach_memory_source, memory_sources_distinct, protect_memory_file},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
};
use time::{
    Date, OffsetDateTime, UtcOffset,
    format_description::well_known::{Iso8601, Rfc3339},
};

const ITEMS: &str = "items.jsonl";
const GUIDE: &str = "MEMORY.md";
const MAX_SOURCE_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SafeStatus {
    Active,
    ArchivedExpired,
    ArchivedHistory,
    Conflicted,
    NeedsReverify,
    Forgotten,
    Superseded,
    FoldedVersion,
    Credential,
    BadJson,
    ScopeMismatch,
    Unsupported,
    Empty,
    Purged,
    Revoked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineMapping {
    pub source_key: String,
    pub offset: u64,
    pub size: u64,
    pub legacy_id: Option<String>,
    pub safe_status: SafeStatus,
    pub target_ref: Option<MemoryRef>,
    pub target_filename: Option<String>,
    pub legacy_revision: Option<MemoryRevision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_offset: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceReceipt {
    pub bytes: u64,
    pub present: bool,
    pub source_identity: Option<String>,
    pub lines: Vec<LineMapping>,
    pub guide: Option<MemoryRef>,
}

pub(super) struct Source {
    scope: MemoryScopeKey,
    name: &'static str,
    path: PathBuf,
    bound_project: Option<PathBuf>,
    protected: bool,
    revision: MemoryRevision,
    receipt: SourceReceipt,
}

pub(super) struct Inventory<'a> {
    root: &'a Path,
    governance: &'a MemoryGovernance,
    sources: Vec<Source>,
}

pub(super) struct Observed {
    pub bytes: Vec<u8>,
    identity: String,
}

pub(super) fn read_stable(path: &Path) -> Result<Option<Observed>> {
    let Some(before) = metadata(path)? else {
        return Ok(None);
    };
    if !before.is_file() || before.len() > MAX_SOURCE_BYTES {
        return Err(failure("invalid_legacy_source"));
    }
    let identity = file_stat_token(&before);
    let file = open_memory_source(path).map_err(io_error)?;
    if file_stat_token(&file.metadata().map_err(io_error)?) != identity {
        return Err(failure("legacy_source_drift"));
    }
    let mut bytes = Vec::new();
    (&file)
        .take(MAX_SOURCE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    if bytes.len() as u64 != before.len()
        || file_stat_token(&file.metadata().map_err(io_error)?) != identity
        || metadata(path)?.is_none_or(|meta| file_stat_token(&meta) != identity)
    {
        return Err(failure("legacy_source_drift"));
    }
    Ok(Some(Observed { bytes, identity }))
}

impl Source {
    fn archive_path(&self, root: &Path) -> Result<PathBuf> {
        checked_path(
            root,
            &format!("{}/_legacy/rc46/{}", memory_dir(&self.scope), self.name),
        )
    }

    fn detached_path(&self, root: &Path) -> Result<PathBuf> {
        checked_path(
            root,
            &format!(
                "{}/_legacy/.rc46-detached/{}",
                memory_dir(&self.scope),
                self.name
            ),
        )
    }

    fn verify(&self, observed: Option<&Observed>, require_identity: bool) -> Result<()> {
        if self.receipt.present != observed.is_some()
            || observed.is_some_and(|found| {
                self.receipt.bytes != found.bytes.len() as u64
                    || self.revision != MemoryRevision::from_bytes(&found.bytes)
                    || (require_identity
                        && self.receipt.source_identity.as_ref() != Some(&found.identity))
            })
        {
            return Err(failure("legacy_source_drift"));
        }
        Ok(())
    }

    fn checkpoint(&self, governance: &MemoryGovernance, phase: MigrationPhase) -> Result<()> {
        governance
            .save_migration(
                &MigrationProgress {
                    scope: self.scope.clone(),
                    source_key: self.name.into(),
                    source_sha: self.revision.clone(),
                    next_offset: self.receipt.bytes,
                    phase: phase.name().into(),
                    receipt: Some(serde_json::to_value(&self.receipt).map_err(json_error)?),
                },
                &|| false,
            )
            .map_err(governance_error)
    }

    fn markdown<'a>(
        &self,
        root: &Path,
        governance: &'a MemoryGovernance,
    ) -> Result<MemoryMarkdown<'a>> {
        MemoryMarkdown::open(
            root,
            self.scope.clone(),
            self.bound_project.as_deref(),
            governance,
        )
        .map_err(governance_error)
    }
}

impl<'a> Inventory<'a> {
    pub(super) fn load(
        root: &'a Path,
        governance: &'a MemoryGovernance,
        format: &MemoryFormat,
    ) -> Result<Self> {
        let registry_path = checked_path(root, "projects/registry.json")?;
        let before = read_stable(&registry_path)?;
        let projects = ProjectRegistry::new(root).diagnostic_snapshot()?;
        let after = read_stable(&registry_path)?;
        if before.as_ref().map(|value| &value.identity)
            != after.as_ref().map(|value| &value.identity)
            || before.as_ref().map(|value| &value.bytes) != after.as_ref().map(|value| &value.bytes)
        {
            return Err(failure("legacy_source_drift"));
        }
        let mut paths = vec![(
            MemoryScopeKey::global(),
            None,
            "registry.json",
            registry_path,
            false,
        )];
        for &name in SOURCES {
            paths.push((
                MemoryScopeKey::global(),
                None,
                name,
                checked_path(root, &format!("memory/{name}"))?,
                true,
            ));
        }
        for project in projects {
            if crate::memory::is_global_bot(root, &project.workspace_id) {
                continue;
            }
            let scope = MemoryScopeKey::project(&project.workspace_id).map_err(governance_error)?;
            let bound = Some(PathBuf::from(project.real_path));
            let profile = checked_path(
                root,
                &format!("projects/{}/profile.json", project.workspace_id),
            )?;
            paths.push((scope.clone(), bound.clone(), "profile.json", profile, false));
            for &name in SOURCES {
                let path = checked_path(root, &format!("{}/{name}", memory_dir(&scope)))?;
                paths.push((scope.clone(), bound.clone(), name, path, true));
            }
        }
        let mut sources = Vec::with_capacity(paths.len());
        let mut registry_observation = after;
        for (scope, bound_project, name, path, protected) in paths {
            let stored = governance
                .migration(&scope, name)
                .map_err(governance_error)?;
            let (revision, receipt) = if let Some(saved) = stored {
                let receipt: SourceReceipt = serde_json::from_value(
                    saved
                        .receipt
                        .ok_or_else(|| failure("missing_migration_receipt"))?,
                )
                .map_err(json_error)?;
                if receipt.bytes != saved.next_offset {
                    return Err(failure("invalid_memory_migration_receipt"));
                }
                (saved.source_sha, receipt)
            } else {
                if format.phase != MigrationPhase::Inventory {
                    return Err(failure("missing_migration_receipt"));
                }
                let observed = if name == "registry.json" {
                    registry_observation.take()
                } else {
                    read_stable(&path)?
                };
                let bytes = observed.as_ref().map_or(&[][..], |source| &source.bytes);
                let revision = MemoryRevision::from_bytes(bytes);
                let receipt = SourceReceipt {
                    bytes: bytes.len() as u64,
                    present: observed.is_some(),
                    lines: classify(bytes, name, &scope),
                    source_identity: observed.map(|source| source.identity),
                    guide: None,
                };
                (revision, receipt)
            };
            let source = Source {
                scope,
                name,
                path,
                bound_project,
                protected,
                revision,
                receipt,
            };
            if format.phase == MigrationPhase::Inventory {
                // A partial inventory may be resumed only against the same original.
                source.verify(read_stable(&source.path)?.as_ref(), true)?;
                source.checkpoint(governance, MigrationPhase::Inventory)?;
            }
            sources.push(source);
        }
        Ok(Self {
            root,
            governance,
            sources,
        })
    }

    pub(super) fn advance(
        &self,
        format: &mut MemoryFormat,
        phase: MigrationPhase,
        after_phase: &mut dyn FnMut(MigrationPhase) -> Result<()>,
    ) -> Result<()> {
        for source in &self.sources {
            source.checkpoint(self.governance, phase)?;
        }
        format.phase = phase;
        format.updated_at = crate::now_iso();
        write_format(self.root, format)?;
        after_phase(phase)
    }

    pub(super) fn check_sources(&self, fencing: bool) -> Result<()> {
        for source in &self.sources {
            let meta = metadata(&source.path)?;
            if fencing && source.protected && meta.as_ref().is_none_or(|value| value.is_dir()) {
                let archive = read_stable(&source.archive_path(self.root)?)?;
                source.verify(archive.as_ref(), false)?;
                if meta.is_some() && !has_fence(&source.path)? {
                    // A crash can leave only our empty directory before marker publication.
                    let mut contents = fs::read_dir(&source.path).map_err(io_error)?;
                    let leftover = contents.next().transpose().map_err(io_error)?;
                    if leftover.is_some() {
                        return Err(failure("legacy_fence_conflict"));
                    }
                }
            } else {
                source.verify(read_stable(&source.path)?.as_ref(), true)?;
            }
        }
        Ok(())
    }

    pub(super) fn stage(&mut self, format: &MemoryFormat) -> Result<()> {
        let occurred_ms =
            parse_iso_ms(&format.updated_at).ok_or_else(|| failure("invalid_memory_format"))?;
        for source in self
            .sources
            .iter_mut()
            .filter(|source| source.name == ITEMS)
        {
            let observed = read_stable(&source.path)?;
            source.verify(observed.as_ref(), true)?;
            let bytes = observed.as_ref().map_or(&[][..], |found| &found.bytes);
            let markdown = source.markdown(self.root, self.governance)?;
            markdown.recover().map_err(governance_error)?;
            self.governance
                .check_recovered(&source.scope)
                .map_err(governance_error)?;
            let scope = source.scope.clone();
            let operation = operation_id(&format.migration_id, &scope);
            let mut nav = Vec::new();
            for (index, mapping) in source.receipt.lines.iter_mut().enumerate() {
                let (Some(id), Some(revision)) = (&mapping.legacy_id, &mapping.legacy_revision)
                else {
                    continue;
                };
                let old = MemoryRef {
                    scope_key: scope.clone(),
                    id: id.clone(),
                    revision: revision.clone(),
                };
                if matches!(
                    mapping.safe_status,
                    SafeStatus::Forgotten | SafeStatus::Superseded
                ) {
                    self.governance
                        .revoke(&old, Code::Revoked, &operation, &|| false)
                        .map_err(governance_error)?;
                    continue;
                }
                if !expandable(mapping.safe_status) {
                    continue;
                }
                if self
                    .governance
                    .is_purged(&scope, id)
                    .map_err(governance_error)?
                {
                    mapping.safe_status = SafeStatus::Purged;
                    continue;
                }
                if self
                    .governance
                    .is_identity_revoked(&scope, id)
                    .map_err(governance_error)?
                {
                    mapping.safe_status = SafeStatus::Revoked;
                    continue;
                }
                let row = row_at(bytes, mapping)?;
                let item: MemoryItem = serde_json::from_slice(row).map_err(json_error)?;
                let Some((filename, mut frontmatter, body)) = topic(&item, mapping.safe_status)
                else {
                    mapping.safe_status = SafeStatus::Unsupported;
                    continue;
                };
                let step =
                    u32::try_from(index + 1).map_err(|_| failure("legacy_inventory_too_large"))?;
                let write = |frontmatter: &MemoryFrontmatter| {
                    let draft =
                        MemoryMarkdown::encode(frontmatter, &body).map_err(governance_error)?;
                    commit(
                        &markdown,
                        &operation,
                        step,
                        &filename,
                        id,
                        &draft,
                        occurred_ms,
                    )
                };
                let approved = match write(&frontmatter) {
                    // Unsafe or unavailable legacy anchors stay in the original.
                    Err(error)
                        if error.code == Code::PathEscape.as_str()
                            && !frontmatter.anchors.is_empty() =>
                    {
                        frontmatter.anchors.clear();
                        if frontmatter.status == MemoryStatus::Active {
                            frontmatter.status = MemoryStatus::NeedsReverify;
                            mapping.safe_status = SafeStatus::NeedsReverify;
                        }
                        write(&frontmatter)?
                    }
                    Err(error)
                        if error.code == Code::ParseWarning.as_str()
                            || error.code == Code::NotEligible.as_str() =>
                    {
                        mapping.safe_status = SafeStatus::Unsupported;
                        continue;
                    }
                    result => result?,
                };
                if frontmatter.status == MemoryStatus::Active {
                    let pin = if frontmatter.pinned { " (pinned)" } else { "" };
                    nav.push(format!(
                        "- [{}](topics/{filename}) · `{id}`{pin}",
                        frontmatter.title
                    ));
                }
                mapping.target_ref = Some(MemoryRef {
                    revision: approved,
                    ..old
                });
                mapping.target_filename = Some(filename);
            }
            let guide = MemoryFrontmatter {
                details: Default::default(),
                id: format!(
                    "guide-{}",
                    &MemoryRevision::from_bytes(operation.as_bytes()).as_str()[..24]
                ),
                title: "Memory".into(),
                kind: if scope.workspace_id().is_some() {
                    MemoryKind::Responsibility
                } else {
                    MemoryKind::Preference
                },
                trust: MemoryTrust::Stated,
                status: MemoryStatus::Active,
                pinned: false,
                updated_at: format.updated_at.clone(),
                expires_at: None,
                anchors: Vec::new(),
            };
            let body = format!("# Memory\n\n{}\n", nav.join("\n"));
            let draft = MemoryMarkdown::encode(&guide, &body).map_err(governance_error)?;
            let revision = commit(
                &markdown,
                &operation,
                0,
                GUIDE,
                &guide.id,
                &draft,
                occurred_ms,
            )?;
            source.receipt.guide = Some(MemoryRef {
                scope_key: scope,
                id: guide.id,
                revision,
            });
        }
        Ok(())
    }

    pub(super) fn check_targets(&self) -> Result<()> {
        for source in &self.sources {
            let mut offset = 0;
            for line in &source.receipt.lines {
                if line.offset != offset || line.size == 0 || line.source_key != source.name {
                    return Err(failure("migration_coverage_incomplete"));
                }
                offset = offset
                    .checked_add(line.size)
                    .ok_or_else(|| failure("migration_coverage_incomplete"))?;
            }
            if offset != source.receipt.bytes {
                return Err(failure("migration_coverage_incomplete"));
            }
            if source.name != ITEMS {
                continue;
            }
            self.governance
                .check_recovered(&source.scope)
                .map_err(governance_error)?;
            let markdown = source.markdown(self.root, self.governance)?;
            let guide = source
                .receipt
                .guide
                .as_ref()
                .ok_or_else(|| failure("migration_coverage_incomplete"))?;
            verify_target(&markdown, GUIDE, guide)?;
            for line in &source.receipt.lines {
                match (&line.target_filename, &line.target_ref) {
                    (Some(filename), Some(reference)) if expandable(line.safe_status) => {
                        verify_target(&markdown, filename, reference)?;
                    }
                    (None, None)
                        if matches!(
                            line.safe_status,
                            SafeStatus::Forgotten | SafeStatus::Superseded
                        ) =>
                    {
                        let reference = MemoryRef {
                            scope_key: source.scope.clone(),
                            id: line
                                .legacy_id
                                .clone()
                                .ok_or_else(|| failure("migration_coverage_incomplete"))?,
                            revision: line
                                .legacy_revision
                                .clone()
                                .ok_or_else(|| failure("migration_coverage_incomplete"))?,
                        };
                        if !self
                            .governance
                            .is_revoked(&reference)
                            .map_err(governance_error)?
                        {
                            return Err(failure("migration_coverage_incomplete"));
                        }
                    }
                    (None, None) if !expandable(line.safe_status) => (),
                    _ => return Err(failure("migration_coverage_incomplete")),
                }
            }
        }
        Ok(())
    }

    pub(super) fn fence(&self) -> Result<()> {
        for source in self.sources.iter().filter(|source| source.protected) {
            let archive = source.archive_path(self.root)?;
            let detached = source.detached_path(self.root)?;
            if metadata(&source.path)?.is_some_and(|entry| entry.is_file()) {
                let original = read_stable(&source.path)?;
                source.verify(original.as_ref(), true)?;
                let original = original.ok_or_else(|| failure("legacy_source_drift"))?;
                device_directory(
                    self.root,
                    &format!("{}/_legacy/rc46", memory_dir(&source.scope)),
                )?;
                write_new(&archive, &original.bytes)?;
                source.verify(read_stable(&archive)?.as_ref(), false)?;
                source.verify(read_stable(&source.path)?.as_ref(), true)?;
                if !memory_sources_distinct(&source.path, &archive).map_err(io_error)? {
                    return Err(failure("legacy_archive_identity_conflict"));
                }
                protect_memory_file(&archive).map_err(io_error)?;
                device_directory(
                    self.root,
                    &format!("{}/_legacy/.rc46-detached", memory_dir(&source.scope)),
                )?;
                // First detach the original name, then verify the exact bytes
                // removed from it. A write racing the detach stays recoverable
                // under the private pending name and blocks publication.
                detach_memory_source(&source.path, &detached)
                    .map_err(|_| failure("memory_migration_io"))?;
                sync_memory_directory(detached.parent().expect("detached parent"))
                    .map_err(io_error)?;
                sync_memory_directory(source.path.parent().expect("source parent"))
                    .map_err(io_error)?;
            }
            source.verify(read_stable(&archive)?.as_ref(), false)?;
            if let Some(original) = read_stable(&detached)? {
                source.verify(Some(&original), false)?;
                if !memory_sources_distinct(&detached, &archive).map_err(io_error)? {
                    return Err(failure("legacy_archive_identity_conflict"));
                }
                protect_memory_file(&archive).map_err(io_error)?;
                // The verified archive is a new inode. A lingering handle can
                // only write to the detached inode after this unlink.
                fs::remove_file(&detached).map_err(io_error)?;
                sync_memory_directory(detached.parent().expect("detached parent"))
                    .map_err(io_error)?;
            }
            place_fence(&source.path)?;
        }
        self.check_archives()
    }

    pub(super) fn check_archives(&self) -> Result<()> {
        for source in &self.sources {
            if source.protected {
                let archive_path = source.archive_path(self.root)?;
                source.verify(read_stable(&archive_path)?.as_ref(), false)?;
                if metadata(&source.detached_path(self.root)?)?.is_some()
                    || metadata(&archive_path)?.is_some_and(|meta| !private_readonly(&meta))
                    || !has_fence(&source.path)?
                    || metadata(&source.path.join(FENCE_MARKER))?.is_none()
                {
                    return Err(failure("legacy_fence_conflict"));
                }
            } else {
                source.verify(read_stable(&source.path)?.as_ref(), true)?;
            }
        }
        Ok(())
    }
}

fn private_readonly(metadata: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o777 == 0o400
    }
    #[cfg(windows)]
    {
        metadata.permissions().readonly()
    }
}

fn commit(
    markdown: &MemoryMarkdown<'_>,
    operation: &str,
    step: u32,
    filename: &str,
    id: &str,
    draft: &[u8],
    occurred_ms: i64,
) -> Result<MemoryRevision> {
    let receipt = markdown
        .write(
            &MarkdownWrite {
                operation_id: operation,
                step,
                batch_id: Some(operation),
                actor_ref: "rc46_migration",
                filename,
                id,
                expected_sha256: None,
                approved_draft: draft,
                provenance: None,
                occurred_ms,
            },
            &|| false,
        )
        .map_err(governance_error)?;
    if receipt.status != MemoryMutationStatus::Committed {
        return Err(failure("migration_target_conflict"));
    }
    receipt
        .revision
        .ok_or_else(|| failure("migration_coverage_incomplete"))
}

fn verify_target(
    markdown: &MemoryMarkdown<'_>,
    filename: &str,
    reference: &MemoryRef,
) -> Result<()> {
    let doc = markdown
        .inspect(filename, Some(&reference.id), 0)
        .map_err(|health| governance_error(health.code))?;
    if &doc.reference != reference {
        return Err(failure("migration_target_drift"));
    }
    Ok(())
}

fn operation_id(migration: &str, scope: &MemoryScopeKey) -> String {
    format!(
        "rc46-{}",
        MemoryRevision::from_bytes(format!("{migration}/{}", scope.as_str()).as_bytes()).as_str()
    )
}

fn expandable(status: SafeStatus) -> bool {
    matches!(
        status,
        SafeStatus::Active
            | SafeStatus::ArchivedExpired
            | SafeStatus::Conflicted
            | SafeStatus::NeedsReverify
    )
}

pub(super) fn json_has_credential(value: &Value) -> bool {
    match value {
        Value::String(text) => credential_kind(text).is_some(),
        Value::Array(values) => values.iter().any(json_has_credential),
        Value::Object(values) => values
            .iter()
            .any(|(key, value)| credential_kind(key).is_some() || json_has_credential(value)),
        _ => false,
    }
}

pub(super) fn safe_id(value: &str) -> bool {
    valid_memory_id(value) && credential_kind(value).is_none()
}

pub(super) fn aliases(value: &Value) -> Vec<String> {
    let mut ids = BTreeSet::new();
    for key in [
        "legacyId",
        "sourceId",
        "aliases",
        "sourceAliases",
        "previousIds",
    ] {
        if let Some(one) = value[key].as_str().filter(|id| safe_id(id)) {
            ids.insert(one.to_owned());
        }
        if let Some(many) = value[key].as_array() {
            ids.extend(
                many.iter()
                    .filter_map(Value::as_str)
                    .filter(|id| safe_id(id))
                    .map(str::to_owned),
            );
        }
    }
    ids.into_iter().collect()
}

pub(super) fn row_at<'a>(bytes: &'a [u8], row: &LineMapping) -> Result<&'a [u8]> {
    let start =
        usize::try_from(row.offset).map_err(|_| failure("migration_coverage_incomplete"))?;
    let size = usize::try_from(row.size).map_err(|_| failure("migration_coverage_incomplete"))?;
    start
        .checked_add(size)
        .and_then(|end| bytes.get(start..end))
        .ok_or_else(|| failure("migration_coverage_incomplete"))
}

fn classify(bytes: &[u8], name: &str, scope: &MemoryScopeKey) -> Vec<LineMapping> {
    let document = (!name.ends_with(".jsonl"))
        .then(|| serde_json::from_slice::<Value>(bytes).ok())
        .flatten();
    let document_secret = document.as_ref().is_some_and(json_has_credential);
    let mut lines: Vec<LineMapping> = Vec::new();
    let mut latest = BTreeMap::new();
    let mut offset = 0;
    for (index, row) in bytes.split_inclusive(|byte| *byte == b'\n').enumerate() {
        let value = serde_json::from_slice::<Value>(row).ok();
        let candidate_id = value
            .as_ref()
            .and_then(|v| v["id"].as_str())
            .filter(|id| safe_id(id));
        let secret = document_secret
            || credential_kind(&String::from_utf8_lossy(row)).is_some()
            || value.as_ref().is_some_and(json_has_credential);
        let size = row.len() as u64;
        let status = if secret {
            SafeStatus::Credential
        } else if row.iter().all(u8::is_ascii_whitespace) {
            SafeStatus::Empty
        } else if value.is_none() && document.is_none() {
            SafeStatus::BadJson
        } else if name != ITEMS {
            SafeStatus::ArchivedHistory
        } else if let Ok(item) = serde_json::from_slice::<MemoryItem>(row) {
            classify_item(&item, scope)
        } else {
            SafeStatus::Unsupported
        };
        let mut previous_offset = None;
        if name == ITEMS
            && status != SafeStatus::ScopeMismatch
            && let Some(id) = candidate_id
            && let Some(prior) = latest.insert(id.to_owned(), index)
        {
            let previous: &mut LineMapping = &mut lines[prior];
            if !secret {
                previous_offset = Some(previous.offset);
            }
            if expandable(previous.safe_status)
                || matches!(
                    previous.safe_status,
                    SafeStatus::Forgotten | SafeStatus::Superseded
                )
            {
                previous.safe_status = SafeStatus::FoldedVersion;
            }
        }
        // Do not persist data-derived strings from a credential-bearing row.
        lines.push(LineMapping {
            source_key: name.into(),
            offset,
            size,
            legacy_id: if secret {
                None
            } else {
                candidate_id.map(str::to_owned)
            },
            safe_status: status,
            target_ref: None,
            target_filename: None,
            legacy_revision: (name == ITEMS && !secret && candidate_id.is_some())
                .then(|| MemoryRevision::from_bytes(row)),
            legacy_status: if secret || name != ITEMS {
                None
            } else {
                value
                    .as_ref()
                    .and_then(|value| value["status"].as_str())
                    .filter(|status| {
                        matches!(*status, "active" | "expired" | "conflicted" | "forgotten")
                    })
                    .map(str::to_owned)
            },
            previous_offset,
            aliases: if secret {
                Vec::new()
            } else {
                value.as_ref().map_or_else(Vec::new, aliases)
            },
        });
        offset += size;
    }
    lines
}

pub(super) fn item_scope_matches(item: &MemoryItem, scope: &MemoryScopeKey) -> bool {
    if let Some(workspace) = scope.workspace_id() {
        item.scope == "project" && item.workspace_id.as_deref() == Some(workspace)
    } else {
        item.scope == "user"
            && item.workspace_id.is_none()
            && matches!(
                item.kind.as_str(),
                "preference" | "user_profile" | "user_preference" | "cross_project_rule"
            )
    }
}

fn classify_item(item: &MemoryItem, scope: &MemoryScopeKey) -> SafeStatus {
    if !item_scope_matches(item, scope) {
        return SafeStatus::ScopeMismatch;
    }
    if !safe_id(&item.id) {
        return SafeStatus::Unsupported;
    }
    if item.superseded_by.is_some() {
        return SafeStatus::Superseded;
    }
    match item.status.as_str() {
        "forgotten" => SafeStatus::Forgotten,
        "expired" => SafeStatus::ArchivedExpired,
        "conflicted" => SafeStatus::Conflicted,
        "active"
            if item.needs_reverify == Some(true)
                || (item.scope == "user"
                    && item.kind == "preference"
                    && item.extra.get("globalConfirmed")
                        != Some(&serde_json::Value::Bool(true)))
                || item.trust != "stated"
                || item.source_refs.is_empty() =>
        {
            SafeStatus::NeedsReverify
        }
        "active" => SafeStatus::Active,
        _ => SafeStatus::Unsupported,
    }
}

fn normalized_timestamp(value: &str) -> Option<String> {
    OffsetDateTime::parse(value, &Rfc3339)
        .ok()?
        .checked_to_offset(UtcOffset::UTC)?
        .format(&Rfc3339)
        .ok()
}

fn topic(item: &MemoryItem, status: SafeStatus) -> Option<(String, MemoryFrontmatter, String)> {
    let kind: MemoryKind = serde_json::from_value(Value::String(item.kind.clone())).ok()?;
    let trust: MemoryTrust = serde_json::from_value(Value::String(item.trust.clone())).ok()?;
    let status = match status {
        SafeStatus::Active => MemoryStatus::Active,
        SafeStatus::ArchivedExpired => MemoryStatus::Archived,
        SafeStatus::Conflicted => MemoryStatus::Conflicted,
        SafeStatus::NeedsReverify => MemoryStatus::NeedsReverify,
        _ => return None,
    };
    let updated_at = normalized_timestamp(&item.updated_at)?;
    let expires_at = match item.expires_at.as_deref() {
        // Civil dates preserve their date-only expiration semantics.
        Some(value) if value.len() == 10 && Date::parse(value, &Iso8601::DATE).is_ok() => {
            Some(value.to_owned())
        }
        Some(value) => Some(normalized_timestamp(value)?),
        None => None,
    };
    let topic = item.topic_key.as_deref().unwrap_or(kind.as_str());
    let slug: String = topic
        .chars()
        .take(40)
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let title = slug.trim_matches('-');
    let title = if title.is_empty() {
        kind.as_str()
    } else {
        title
    };
    let suffix = MemoryRevision::from_bytes(item.id.as_bytes());
    let filename = format!("{title}-{}.md", &suffix.as_str()[..16]);
    let mut anchors: Vec<_> = item
        .file_anchors
        .iter()
        .flatten()
        .map(|anchor| anchor.path.clone())
        .collect();
    anchors.sort();
    anchors.dedup();
    let metadata = MemoryFrontmatter {
        details: peer_store::memory_markdown::MemoryDetails {
            topic_key: item.topic_key.clone(),
            topic_value: item.topic_value.clone(),
            tags: item
                .extra
                .get("tags")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|s| {
                    !s.is_empty() && s.chars().count() <= 64 && !s.chars().any(char::is_whitespace)
                })
                .take(16)
                .map(str::to_owned)
                .collect(),
            importance: item
                .extra
                .get("importance")
                .and_then(Value::as_u64)
                .and_then(|n| u8::try_from(n).ok())
                .filter(|n| (1..=5).contains(n)),
            applicability: item
                .extra
                .get("applicability")
                .and_then(|v| serde_json::from_value(v.clone()).ok()),
            created_at: normalized_timestamp(&item.created_at),
            last_used_at: item.last_used_at.as_deref().and_then(normalized_timestamp),
            use_count: item.extra.get("useCount").and_then(Value::as_u64),
            correction_count: item.extra.get("correctionCount").and_then(Value::as_u64),
            supersedes: item
                .extra
                .get("supersedes")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default(),
            sources: item
                .extra
                .get("sources")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default(),
            ..Default::default()
        },
        id: item.id.clone(),
        title: title.into(),
        kind,
        trust,
        status,
        pinned: item.pinned,
        updated_at,
        expires_at,
        anchors,
    };
    // The exact original conditions, version ancestry and extension data are
    // recoverable through the row mapping. Keep the reliable topic value visible.
    let body = match &item.topic_value {
        Some(condition) => format!("{}\n\nRC.46 topic value: {}\n", item.text, condition),
        None => item.text.clone(),
    };
    Some((filename, metadata, body))
}
