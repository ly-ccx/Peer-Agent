//! ADR 140 file transactions. Callers resolve the scope, authorize mutations and
//! verify evidence before invoking this store. No production writer uses it yet.
mod erase;
mod format;
mod search;
mod secrets;

pub use format::{
    Applicability, MemoryDetails, MemoryFrontmatter, QuotedSource, equivalent_markdown_body,
};
pub use secrets::{
    CredentialKind, credential_kind, legacy_memory_secret_reason, redact_credential_text,
};

use crate::{
    memory_governance::{
        ExternalObservation, JournalDetails, JournalEntry, MemoryGovernance, safe_id, safe_identity,
    },
    platform::{MemoryDirectory, MemoryFile},
};
use format::{FormatError, MAX_FILE_BYTES, parse, render};
use peer_protocol::memory::{
    MemoryErrorCode as Code, MemoryHealth, MemoryMutationReceipt, MemoryMutationStatus as State,
    MemoryProvenance, MemoryRef, MemoryRevision, MemoryScopeKey, MemoryStatus, MemoryTrust,
};
use std::{io, path::Path, sync::Arc, time::SystemTime};

pub struct MemoryMarkdown<'a> {
    scope: MemoryScopeKey,
    directory: Arc<MemoryDirectory>,
    topics: Arc<MemoryDirectory>,
    bound_project: Option<Arc<MemoryDirectory>>,
    governance: &'a MemoryGovernance,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditOrigin {
    Host,
    ExternalMarkdown,
}

pub struct MemoryDocument {
    filename: String,
    pub reference: MemoryRef,
    pub metadata: MemoryFrontmatter,
    pub modified: Option<SystemTime>,
    pub edit_origin: EditOrigin,
    bytes: Vec<u8>,
    body_start: usize,
}

impl MemoryDocument {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn body(&self) -> &str {
        std::str::from_utf8(&self.bytes[self.body_start..]).expect("validated UTF-8")
    }
}

/// Host-owned request. The actor and approved draft originate in the Core.
/// One batch can reuse an operation ID with distinct steps.
pub struct MarkdownWrite<'a> {
    pub operation_id: &'a str,
    pub step: u32,
    pub batch_id: Option<&'a str>,
    pub actor_ref: &'a str,
    pub filename: &'a str,
    pub id: &'a str,
    pub expected_sha256: Option<&'a MemoryRevision>,
    pub approved_draft: &'a [u8],
    pub provenance: Option<&'a MemoryProvenance>,
    pub occurred_ms: i64,
}

type ReadResult<T> = Result<T, MemoryHealth>;
type WriteResult<T> = Result<T, Code>;

impl<'a> MemoryMarkdown<'a> {
    /// The caller passes an absolute data root and the real registered project
    /// binding. The global scope has no project or project-relative anchors.
    pub fn open(
        data_root: &Path,
        scope: MemoryScopeKey,
        bound_project: Option<&Path>,
        governance: &'a MemoryGovernance,
    ) -> WriteResult<Self> {
        let root = governance.bound_data_root(data_root)?;
        if credential_kind(scope.as_str()).is_some() {
            return Err(Code::InvalidScope);
        }
        let (directory, bound_project) = match (scope.workspace_id(), bound_project) {
            (Some(workspace), Some(bound_project)) => {
                let project = root.child("projects", true)?.child(workspace, true)?;
                (
                    project.child("memory", true)?,
                    Some(MemoryDirectory::root(bound_project)?),
                )
            }
            (None, None) => (root.child("memory", true)?, None),
            _ => return Err(Code::InvalidScope),
        };
        let topics = directory.child("topics", true)?;
        Ok(Self {
            scope,
            directory,
            topics,
            bound_project,
            governance,
        })
    }

    /// Deterministic frontmatter serialization. Body bytes are appended unchanged.
    pub fn encode(metadata: &MemoryFrontmatter, body: &str) -> WriteResult<Vec<u8>> {
        let bytes = render(metadata, body);
        if bytes.len() > MAX_FILE_BYTES {
            return Err(Code::ParseWarning);
        }
        let parsed = parse(&bytes).map_err(format_code)?;
        if parsed.metadata != *metadata || parsed.metadata.id.is_empty() || parsed.body != body {
            return Err(Code::ParseWarning);
        }
        Ok(bytes)
    }

    /// A scheduling hint only. Inspect or admit must rehash the actual bytes
    /// even when no mtime change was observed.
    pub fn modification_time(&self, filename: &str) -> WriteResult<Option<SystemTime>> {
        let directory = self.locate(filename)?;
        if !directory.names()?.iter().any(|name| name == filename) {
            return Ok(None);
        }
        directory.modification_time(filename)
    }

    /// Rehash actual bytes on every inspection, including when the mtime matches
    /// a previous observation. Archive and legacy directories are outside this API.
    pub fn inspect(
        &self,
        filename: &str,
        known_id: Option<&str>,
        occurred_ms: i64,
    ) -> ReadResult<MemoryDocument> {
        self.inspect_unique(filename, known_id, occurred_ms, false, |id, _| {
            self.check_unique(filename, id)
        })
    }
    fn inspect_unique(
        &self,
        filename: &str,
        known_id: Option<&str>,
        occurred_ms: i64,
        filename_in_manifest: bool,
        unique: impl Fn(&str, &MemoryRevision) -> WriteResult<()>,
    ) -> ReadResult<MemoryDocument> {
        let read = |dir: &MemoryDirectory| {
            if filename_in_manifest {
                // Ranked retrieval verifies the exact name in the manifest
                // before reading and confirms the directory set after admission.
                dir.read(filename, MAX_FILE_BYTES)
            } else {
                self.read_file(dir, filename)
            }
        };
        let run = || -> ReadResult<MemoryDocument> {
            let dir = self.locate(filename).map_err(|code| self.health(code))?;
            self.governance
                .check_recovered(&self.scope)
                .map_err(|code| self.health(code))?;
            let file = read(dir)
                .map_err(|code| self.health(code))?
                .ok_or_else(|| self.health(Code::NotFound))?;
            let parsed = parse(&file.bytes).map_err(|error| self.format_health(error))?;
            if !self.matches_scope(&parsed.metadata) {
                return Err(self.health(Code::InvalidScope));
            }
            if parsed.metadata.id.is_empty() {
                return Err(self.health(Code::MissingId));
            }
            if known_id.is_some_and(|id| id != parsed.metadata.id) {
                return Err(self.format_health(FormatError::Invalid {
                    line: 2,
                    column: 1,
                    reason: "identity_mismatch",
                }));
            }
            self.check_anchors(&parsed.metadata)
                .map_err(|code| self.health(code))?;
            let reference = self.reference(&parsed.metadata.id, &file.bytes);
            unique(&parsed.metadata.id, &reference.revision).map_err(|code| self.health(code))?;
            self.governance
                .check_admission(&reference)
                .map_err(|code| self.health(code))?;
            let host_write = self
                .governance
                .committed_write(&reference, filename)
                .map_err(|code| self.health(code))?;
            let mut metadata = parsed.metadata;
            let origin = if host_write.is_some() {
                EditOrigin::Host
            } else {
                EditOrigin::ExternalMarkdown
            };
            self.assess_trust(
                &reference,
                &file.bytes,
                parsed.body,
                &mut metadata,
                occurred_ms,
            )
            .map_err(|code| self.health(code))?;
            let body_start = file.bytes.len() - parsed.body.len();
            if self.scope.workspace_id().is_none()
                && (!metadata.kind.is_global() || origin != EditOrigin::Host)
            {
                metadata.status = MemoryStatus::NeedsReverify;
            }
            if origin == EditOrigin::ExternalMarkdown {
                self.governance
                    .record_external(&reference, occurred_ms)
                    .map_err(|code| self.health(code))?;
            }
            // Recheck after duplicate scans and audit updates. A late change has
            // its own revision; this observation must not issue a current ref.
            let current = read(dir)
                .map_err(|code| self.health(code))?
                .ok_or_else(|| self.health(Code::RevisionConflict))?;
            if current.key != file.key || current.bytes != file.bytes {
                return Err(self.health(Code::RevisionConflict));
            }
            self.governance
                .check_recovered(&self.scope)
                .map_err(|code| self.health(code))?;
            self.governance
                .check_admission(&reference)
                .map_err(|code| self.health(code))?;
            Ok(MemoryDocument {
                filename: filename.to_owned(),
                reference,
                metadata,
                modified: file.modified,
                edit_origin: origin,
                bytes: file.bytes,
                body_start,
            })
        };
        let result = run();
        // A malformed or quarantined current file must also stop an already
        // verified version, when the caller can provide its registered identity.
        if let (Some(id), Err(health)) = (known_id, &result)
            && matches!(
                health.code,
                Code::ParseWarning
                    | Code::Quarantined
                    | Code::DuplicateId
                    | Code::MissingId
                    | Code::NotFound
                    | Code::PathEscape
            )
        {
            self.governance
                .invalidate_verification(&self.scope, id, health.code)
                .map_err(|code| self.health(code))?;
        }
        result
    }

    fn matches_scope(&self, metadata: &MemoryFrontmatter) -> bool {
        metadata.details.scope.as_ref().is_none_or(|scope| {
            scope == self.scope.as_str()
                || (scope == "global:user" && self.scope.workspace_id().is_none())
        })
    }

    /// Count existing sources without creating a topic directory or opening a writer.
    pub fn existing_topic_count(root: &Path, scope: &MemoryScopeKey) -> WriteResult<usize> {
        let mut dir = MemoryDirectory::root(root)?;
        let project = ["projects", scope.workspace_id().unwrap_or_default()];
        let components = if scope.workspace_id().is_some() {
            &project[..]
        } else {
            &[]
        };
        for name in components.iter().chain(["memory", "topics"].iter()) {
            if !dir
                .path()
                .join(name)
                .try_exists()
                .map_err(|_| Code::PathEscape)?
            {
                return Ok(0);
            }
            dir = dir.child(name, false)?;
        }
        Ok(dir
            .names()?
            .iter()
            .filter(|n| valid_topic_filename(n))
            .count())
    }

    pub fn topic_filenames(&self) -> WriteResult<Vec<String>> {
        Ok(self
            .topics
            .names()?
            .into_iter()
            .filter(|name| valid_topic_filename(name))
            .collect())
    }

    /// Resolve by identity inside a bound scope. File names need not match IDs.
    pub fn read_topic(
        &self,
        id: &str,
        revision: Option<&MemoryRevision>,
        now_ms: i64,
    ) -> ReadResult<MemoryDocument> {
        if !peer_protocol::memory::valid_memory_id(id) {
            return Err(self.health(Code::InvalidId));
        }
        for name in self
            .topics
            .names()
            .map_err(|_| self.health(Code::StorageUnavailable))?
        {
            if !valid_topic_filename(&name) {
                continue;
            }
            let file = self
                .read_file(&self.topics, &name)
                .map_err(|e| self.health(e))?;
            if !file.is_some_and(|file| parse(&file.bytes).is_ok_and(|p| p.metadata.id == id)) {
                continue;
            }
            let document = self.admit(&name, Some(id), now_ms)?;
            if revision.is_some_and(|r| r != &document.reference.revision) {
                return Err(self.health(Code::RevisionConflict));
            }
            return Ok(document);
        }
        Err(self.health(Code::NotFound))
    }

    pub fn admit(
        &self,
        filename: &str,
        known_id: Option<&str>,
        occurred_ms: i64,
    ) -> ReadResult<MemoryDocument> {
        let document = self.inspect(filename, known_id, occurred_ms)?;
        self.eligible(document, occurred_ms)
    }
    fn eligible(&self, document: MemoryDocument, occurred_ms: i64) -> ReadResult<MemoryDocument> {
        if let Some(expiry) = &document.metadata.expires_at {
            use time::{
                Date, OffsetDateTime,
                format_description::well_known::{Iso8601, Rfc3339},
            };
            let at = OffsetDateTime::parse(expiry, &Rfc3339).ok().or_else(|| {
                Date::parse(expiry, &Iso8601::DATE)
                    .ok()
                    .map(|d| d.midnight().assume_utc())
            });
            if at.is_none_or(|t| t.unix_timestamp_nanos() / 1_000_000 <= i128::from(occurred_ms)) {
                return Err(self.health(Code::NotEligible));
            }
        }
        let code = match document.metadata.status {
            MemoryStatus::Active => return Ok(document),
            MemoryStatus::NeedsReverify => Code::NeedsReverify,
            MemoryStatus::Quarantined => Code::Quarantined,
            MemoryStatus::Conflicted | MemoryStatus::Archived => Code::NotEligible,
        };
        Err(self.health(code))
    }

    /// Record independent evidence that Core has resolved for these exact bytes.
    /// The evidence must refer to a real independent observation of the claim.
    pub fn bind_independent_verification(
        &self,
        filename: &str,
        reference: &MemoryRef,
        resolved_evidence_refs: &[String],
        occurred_ms: i64,
    ) -> WriteResult<()> {
        if reference.scope_key != self.scope {
            return Err(Code::InvalidScope);
        }
        let document = self
            .inspect(filename, Some(&reference.id), occurred_ms)
            .map_err(|health| health.code)?;
        if &document.reference != reference {
            return Err(Code::RevisionConflict);
        }
        let raw = parse(document.bytes()).map_err(format_code)?;
        if raw.metadata.trust != MemoryTrust::Verified
            || raw.metadata.status != MemoryStatus::Active
        {
            return Err(Code::NeedsReverify);
        }
        self.governance.bind_verification(
            reference,
            document.bytes(),
            resolved_evidence_refs,
            occurred_ms,
        )
    }

    /// Assign an ID while preserving the BOM, line endings, comments and full
    /// body. The same file CAS rules apply as for an ordinary host mutation.
    pub fn assign_topic_id(
        &self,
        filename: &str,
        operation_id: &str,
        actor_ref: &str,
        occurred_ms: i64,
        cancelled: &dyn Fn() -> bool,
    ) -> WriteResult<MemoryMutationReceipt> {
        if filename == "MEMORY.md" {
            return Err(Code::InvalidId);
        }
        if let Some(entry) = self.governance.audit_mutation(operation_id, 0)? {
            if entry.scope != self.scope
                || entry.actor != actor_ref
                || entry.details.name != filename
            {
                return Err(Code::RevisionConflict);
            }
            return Ok(entry.receipt());
        }
        let dir = self.locate(filename)?;
        let file = self.read_file(dir, filename)?.ok_or(Code::NotFound)?;
        let parsed = parse(&file.bytes).map_err(format_code)?;
        if !parsed.metadata.id.is_empty() {
            return Err(Code::InvalidId);
        }
        let id = peer_protocol::memory::new_memory_id();
        let mut draft = file.bytes.clone();
        draft.splice(
            parsed.id_insert..parsed.id_insert,
            format!("id: {id}{}", parsed.line_end).bytes(),
        );
        let expected = MemoryRevision::from_bytes(&file.bytes);
        self.mutate(
            &MarkdownWrite {
                operation_id,
                step: 0,
                batch_id: None,
                actor_ref,
                filename,
                id: &id,
                expected_sha256: Some(&expected),
                approved_draft: &draft,
                provenance: None,
                occurred_ms,
            },
            true,
            cancelled,
            &mut |_| Ok(()),
        )
    }

    pub fn write(
        &self,
        request: &MarkdownWrite<'_>,
        cancelled: &dyn Fn() -> bool,
    ) -> WriteResult<MemoryMutationReceipt> {
        self.mutate(request, false, cancelled, &mut |_| Ok(()))
    }

    /// Deterministic fault injection at actual filesystem boundaries.
    #[cfg(feature = "test-fixtures")]
    pub fn write_with_fault(
        &self,
        request: &MarkdownWrite<'_>,
        cancelled: &dyn Fn() -> bool,
        mut fault: impl FnMut(WriteBoundary) -> WriteResult<()>,
    ) -> WriteResult<MemoryMutationReceipt> {
        self.mutate(request, false, cancelled, &mut fault)
    }

    fn mutate(
        &self,
        request: &MarkdownWrite<'_>,
        assigning_id: bool,
        cancelled: &dyn Fn() -> bool,
        fault: &mut dyn FnMut(WriteBoundary) -> WriteResult<()>,
    ) -> WriteResult<MemoryMutationReceipt> {
        safe_id(request.operation_id)?;
        safe_id(request.id)?;
        safe_identity(request.actor_ref)?;
        if let Some(batch) = request.batch_id {
            safe_id(batch)?;
        }
        let dir = self.locate(request.filename)?;
        if request.approved_draft.len() > MAX_FILE_BYTES {
            return Err(Code::ParseWarning);
        }
        let draft = parse(request.approved_draft).map_err(format_code)?;
        if draft.metadata.id != request.id {
            return Err(Code::ParseWarning);
        }
        if !self.matches_scope(&draft.metadata)
            || self.scope.workspace_id().is_none() != draft.metadata.kind.is_global()
        {
            return Err(Code::NotEligible);
        }
        self.check_anchors(&draft.metadata)?;
        let revision = MemoryRevision::from_bytes(request.approved_draft);
        let provenance = request.provenance.cloned().unwrap_or_default();
        let _transaction = self.governance.lock_file_transaction()?;
        if let Some(entry) = self
            .governance
            .audit_mutation(request.operation_id, request.step)?
        {
            if entry.scope != self.scope
                || entry.actor != request.actor_ref
                || entry.id != request.id
                || entry.details.name != request.filename
                || entry.revision != revision
                || entry.batch.as_deref() != request.batch_id
                || entry.provenance != provenance
            {
                return Err(Code::RevisionConflict);
            }
            self.cleanup_stage(dir, &entry, entry.state);
            return Ok(entry.receipt());
        }
        self.governance.check_recovered(&self.scope)?;
        self.check_unique(request.filename, request.id)?;
        let current = self.read_file(dir, request.filename);
        let mut conflict = match current {
            Ok(ref file) => {
                file.as_ref()
                    .map(|f| MemoryRevision::from_bytes(&f.bytes))
                    .as_ref()
                    != request.expected_sha256
            }
            Err(Code::RevisionConflict | Code::StorageUnavailable)
                if request.expected_sha256.is_some() =>
            {
                true
            }
            Err(code) => return Err(code),
        };
        let current = current.unwrap_or_default();
        let mut prior = None;
        if let Some(file) = &current {
            match parse(&file.bytes) {
                Ok(previous)
                    if (assigning_id && previous.metadata.id.is_empty())
                        || previous.metadata.id == request.id =>
                {
                    if !conflict {
                        prior = Some(file);
                    }
                }
                Ok(_) | Err(_) => conflict = true,
            }
        }
        if prior.is_some() && request.expected_sha256 == Some(&revision) {
            return Err(Code::RevisionConflict);
        }
        let mut entry = JournalEntry {
            operation: request.operation_id.to_owned(),
            step: request.step,
            scope: self.scope.clone(),
            actor: request.actor_ref.to_owned(),
            id: request.id.to_owned(),
            batch: request.batch_id.map(str::to_owned),
            previous: prior.and_then(|_| request.expected_sha256.cloned()),
            revision,
            state: State::Prepared,
            code: None,
            details: JournalDetails {
                name: request.filename.to_owned(),
                stage: stage_name(request.operation_id, request.step),
                prior_identity: prior.and_then(|file| file.key.persistent_exchange_key()),
                staged_identity: None,
                windows_write_started: false,
                stage_cleaned: false,
            },
            provenance,
            occurred_ms: request.occurred_ms,
        };
        self.governance.prepare(
            &entry,
            prior.map(|file| file.bytes.as_slice()),
            request.approved_draft,
            cancelled,
        )?;
        fault(WriteBoundary::Prepared)?;
        if conflict || cancelled() {
            return self.finish_conflict(
                dir,
                &entry,
                if conflict {
                    Code::RevisionConflict
                } else {
                    Code::Cancelled
                },
            );
        }
        let stage = &entry.details.stage;
        let staging_bytes = if cfg!(windows) {
            prior.map_or(request.approved_draft, |file| file.bytes.as_slice())
        } else {
            request.approved_draft
        };
        if dir.stage(stage, staging_bytes).is_err() {
            return self.finish_conflict(dir, &entry, Code::StorageUnavailable);
        }
        let staged = dir
            .read(stage, MAX_FILE_BYTES)?
            .ok_or(Code::CommitUnknown)?;
        if staged.bytes != staging_bytes {
            return self.finish_conflict(dir, &entry, Code::RevisionConflict);
        }
        entry.details.staged_identity = staged.key.persistent_exchange_key();
        self.governance.record_stage(&entry)?;
        fault(WriteBoundary::Staged)?;
        if cancelled() {
            return self.finish_conflict(dir, &entry, Code::Cancelled);
        }
        #[cfg(windows)]
        if let Some(prior) = prior {
            return self.write_windows_update(
                dir,
                &mut entry,
                prior,
                request.approved_draft,
                fault,
            );
        }
        let current_matches = match prior {
            Some(prior) => self
                .check_current_file(dir, request.filename, prior)
                .is_ok(),
            None => matches!(self.read_file(dir, request.filename), Ok(None)),
        };
        if !current_matches {
            return self.finish_conflict(dir, &entry, Code::RevisionConflict);
        }
        dir.check_current()?;
        self.governance.check_admission(&entry.new_reference())?;
        fault(WriteBoundary::BeforePublication)?;
        #[cfg(windows)]
        let publication = dir.publish_absent(stage, request.filename);
        #[cfg(unix)]
        let publication = if prior.is_some() {
            dir.exchange(stage, request.filename)
        } else {
            dir.publish_absent(stage, request.filename)
        };
        if let Err(error) = publication {
            let code = if matches!(
                error.kind(),
                io::ErrorKind::AlreadyExists
                    | io::ErrorKind::PermissionDenied
                    | io::ErrorKind::NotFound
                    | io::ErrorKind::Unsupported
            ) {
                Code::RevisionConflict
            } else {
                Code::StorageUnavailable
            };
            return self.finish_conflict(dir, &entry, code);
        }
        fault(WriteBoundary::Published)?;
        fault(WriteBoundary::BeforeReceipt)?;
        let verified = (|| -> WriteResult<()> {
            dir.sync().map_err(|_| Code::CommitUnknown)?;
            self.check_current_file(dir, request.filename, &staged)?;
            self.check_preserved_preimage(dir, &entry)?;
            self.check_unique(request.filename, request.id)?;
            Ok(())
        })();
        if verified.is_err() {
            return self
                .governance
                .finish(&entry, State::Blocked, Some(Code::CommitUnknown));
        }
        self.commit_write(dir, &entry, fault)
    }

    #[cfg(windows)]
    fn write_windows_update(
        &self,
        dir: &MemoryDirectory,
        entry: &mut JournalEntry,
        prior: &MemoryFile,
        draft: &[u8],
        fault: &mut dyn FnMut(WriteBoundary) -> WriteResult<()>,
    ) -> WriteResult<MemoryMutationReceipt> {
        let name = &entry.details.name;
        let mut locked = match dir.lock_update(name, &prior.key) {
            Ok(file) => file,
            Err(Code::RevisionConflict | Code::NotFound | Code::PathEscape) => {
                return self.finish_conflict(dir, entry, Code::RevisionConflict);
            }
            Err(code) => return self.finish_conflict(dir, entry, code),
        };
        match locked.read(MAX_FILE_BYTES) {
            Ok(bytes) if entry.previous.as_ref() == Some(&MemoryRevision::from_bytes(&bytes)) => (),
            Ok(_) | Err(Code::RevisionConflict) => {
                return self.finish_conflict(dir, entry, Code::RevisionConflict);
            }
            Err(code) => return self.finish_conflict(dir, entry, code),
        }
        if self.check_preserved_preimage(dir, entry).is_err() {
            return self
                .governance
                .finish(entry, State::Blocked, Some(Code::CommitUnknown));
        }
        self.governance.check_admission(&entry.new_reference())?;
        entry.details.windows_write_started = true;
        self.governance.record_stage(entry)?;
        fault(WriteBoundary::BeforePublication)?;
        if locked
            .rewrite(draft, || fault(WriteBoundary::Truncated))
            .is_err()
        {
            return self
                .governance
                .finish(entry, State::Blocked, Some(Code::CommitUnknown));
        }
        fault(WriteBoundary::Published)?;
        fault(WriteBoundary::BeforeReceipt)?;
        let verified = locked
            .read(MAX_FILE_BYTES)
            .is_ok_and(|bytes| MemoryRevision::from_bytes(&bytes) == entry.revision)
            && self.check_preserved_preimage(dir, entry).is_ok()
            && self.check_unique(&entry.details.name, &entry.id).is_ok();
        if !verified {
            return self
                .governance
                .finish(entry, State::Blocked, Some(Code::CommitUnknown));
        }
        // Keep the protected target handle through the durable commit receipt.
        let result = self.commit_write(dir, entry, fault);
        drop(locked);
        result
    }

    fn finish_conflict(
        &self,
        dir: &MemoryDirectory,
        entry: &JournalEntry,
        code: Code,
    ) -> WriteResult<MemoryMutationReceipt> {
        let receipt = self.governance.finish(entry, State::Conflict, Some(code))?;
        self.cleanup_stage(dir, entry, receipt.status);
        Ok(receipt)
    }

    fn commit_write(
        &self,
        dir: &MemoryDirectory,
        entry: &JournalEntry,
        fault: &mut dyn FnMut(WriteBoundary) -> WriteResult<()>,
    ) -> WriteResult<MemoryMutationReceipt> {
        let receipt = self
            .governance
            .finish(entry, State::Committed, None)
            .map_err(|_| Code::CommitUnknown)?;
        fault(WriteBoundary::Committed)?;
        self.cleanup_stage(dir, entry, receipt.status);
        Ok(receipt)
    }

    fn cleanup_stage(&self, dir: &MemoryDirectory, entry: &JournalEntry, state: State) {
        if !matches!(state, State::Committed | State::Conflict)
            || entry.details.stage_cleaned
            || entry.details.stage != stage_name(&entry.operation, entry.step)
        {
            return;
        }
        let stage = &entry.details.stage;
        match dir.read(stage, MAX_FILE_BYTES) {
            Ok(None) if dir.sync().is_ok() => (),
            Ok(Some(file)) => {
                let is_preimage = state == State::Committed || cfg!(windows);
                let (revision, identity) = match (&entry.previous, is_preimage) {
                    (Some(prior), true) => (prior, &entry.details.prior_identity),
                    _ => (&entry.revision, &entry.details.staged_identity),
                };
                if file.key.persistent_exchange_key() != *identity
                    || MemoryRevision::from_bytes(&file.bytes) != *revision
                    || dir.unlink_stage(stage, &file.key).is_err()
                {
                    return;
                }
            }
            _ => return,
        }
        // Cleanup can be retried after an interruption without reapplying the write.
        let _ = self.governance.mark_stage_cleaned(entry);
    }

    /// Locate a retained same-volume preimage for authorized recovery.
    pub fn preserved_preimage(
        &self,
        operation: &str,
        step: u32,
    ) -> WriteResult<Option<std::path::PathBuf>> {
        let Some(entry) = self.governance.audit_mutation(operation, step)? else {
            return Ok(None);
        };
        if entry.scope != self.scope
            || entry.previous.is_none()
            || !matches!(entry.state, State::Prepared | State::Blocked)
        {
            return Ok(None);
        }
        let directory = self.locate(&entry.details.name)?;
        let stage = stage_name(operation, step);
        let Some(key) = directory.file_key(&stage)? else {
            return Ok(None);
        };
        #[cfg(unix)]
        if key.persistent_exchange_key() == entry.details.staged_identity {
            return Ok(None);
        }
        #[cfg(windows)]
        drop(key);
        Ok(Some(directory.path().join(stage)))
    }

    /// Reconcile persisted file intents before allowing ordinary reads or writes.
    /// A mismatch is kept blocked with both recoverable inputs available.
    pub fn recover(&self) -> WriteResult<Vec<MemoryMutationReceipt>> {
        let _transaction = self.governance.lock_file_transaction()?;
        let mut receipts = Vec::new();
        for entry in self.governance.pending(&self.scope)? {
            if entry.details.stage != stage_name(&entry.operation, entry.step) {
                return Err(Code::MemoryGovernanceUnavailable);
            }
            let dir = self.locate(&entry.details.name)?;
            let target = self.read_file(dir, &entry.details.name);
            #[cfg(windows)]
            let protected = (|| -> WriteResult<_> {
                if entry.previous.is_none() {
                    return Ok(None);
                }
                let observed = target
                    .as_ref()
                    .map_err(|code| *code)?
                    .as_ref()
                    .ok_or(Code::NotFound)?;
                let mut locked = dir.lock_update(&entry.details.name, &observed.key)?;
                if locked.read(MAX_FILE_BYTES)? != observed.bytes {
                    return Err(Code::RevisionConflict);
                }
                locked.sync()?;
                Ok(Some(locked))
            })();
            #[cfg(windows)]
            let target = match &protected {
                Ok(_) => target,
                Err(code) => Err(*code),
            };
            let staged = dir.read(&entry.details.stage, MAX_FILE_BYTES);
            let (state, code) = match (target, staged) {
                (Ok(Some(target)), Ok(staged)) => {
                    let actual = MemoryRevision::from_bytes(&target.bytes);
                    let published_identity =
                        entry.details.staged_identity.as_ref().is_some_and(|key| {
                            target.key.persistent_exchange_key().as_ref() == Some(key)
                        }) || cfg!(windows)
                            && (entry.details.windows_write_started
                                || entry.previous.is_none()
                                    && staged
                                        .as_ref()
                                        .is_some_and(|stage| stage.key == target.key));
                    if actual == entry.revision
                        && published_identity
                        && self.check_preserved_preimage(dir, &entry).is_ok()
                        && self.check_unique(&entry.details.name, &entry.id).is_ok()
                        && dir.sync().is_ok()
                    {
                        (State::Committed, None)
                    } else if entry.previous.as_ref() == Some(&actual)
                        && entry.details.prior_identity == target.key.persistent_exchange_key()
                    {
                        (State::Conflict, Some(Code::RevisionConflict))
                    } else {
                        (State::Blocked, Some(Code::CommitUnknown))
                    }
                }
                (Ok(None), Ok(_)) if entry.previous.is_none() => {
                    (State::Conflict, Some(Code::RevisionConflict))
                }
                _ => (State::Blocked, Some(Code::CommitUnknown)),
            };
            let receipt = match self.governance.finish(&entry, state, code) {
                Err(Code::Purged | Code::Revoked) => {
                    self.governance
                        .finish(&entry, State::Blocked, Some(Code::CommitUnknown))?
                }
                result => result?,
            };
            self.cleanup_stage(dir, &entry, receipt.status);
            #[cfg(windows)]
            drop(protected);
            receipts.push(receipt);
        }
        for entry in self.governance.stage_cleanup_pending(&self.scope)? {
            if let Ok(dir) = self.locate(&entry.details.name) {
                self.cleanup_stage(dir, &entry, entry.state);
            }
        }
        Ok(receipts)
    }

    fn assess_trust(
        &self,
        reference: &MemoryRef,
        bytes: &[u8],
        body: &str,
        metadata: &mut MemoryFrontmatter,
        occurred_ms: i64,
    ) -> WriteResult<()> {
        let mut reverify = self.governance.external_recheck(reference)?;
        let mut verified = false;
        if let Some(previous) = self.governance.verification(&self.scope, &reference.id)? {
            if previous.revision == reference.revision {
                verified = true;
            } else {
                let previous_parsed =
                    parse(&previous.bytes).map_err(|_| Code::MemoryGovernanceUnavailable)?;
                let equivalent = metadata.trust == MemoryTrust::Verified
                    && metadata.status == MemoryStatus::Active
                    && previous_parsed.metadata.kind == metadata.kind
                    && previous_parsed.metadata.details == metadata.details
                    && previous_parsed.metadata.title == metadata.title
                    && previous_parsed.metadata.anchors == metadata.anchors
                    && previous_parsed.metadata.expires_at == metadata.expires_at
                    && equivalent_markdown_body(previous_parsed.body, body);
                self.governance.observe_external(&ExternalObservation {
                    reference,
                    previous: &MemoryRef {
                        revision: previous.revision,
                        ..reference.clone()
                    },
                    carry_evidence: equivalent.then_some(previous.evidence.as_slice()),
                    bytes,
                    occurred_ms,
                })?;
                verified = equivalent;
                reverify = !equivalent;
            }
        }
        if metadata.trust == MemoryTrust::Verified && !verified || reverify && !verified {
            metadata.trust = MemoryTrust::Stated;
            if metadata.status == MemoryStatus::Active {
                metadata.status = MemoryStatus::NeedsReverify;
            }
        }
        Ok(())
    }

    fn check_preserved_preimage(
        &self,
        directory: &MemoryDirectory,
        entry: &JournalEntry,
    ) -> WriteResult<()> {
        if entry.details.stage != stage_name(&entry.operation, entry.step) {
            return Err(Code::MemoryGovernanceUnavailable);
        }
        if let Some(previous) = &entry.previous {
            let displaced = directory
                .read(&entry.details.stage, MAX_FILE_BYTES)?
                .ok_or(Code::CommitUnknown)?;
            if entry.details.prior_identity != displaced.key.persistent_exchange_key()
                || MemoryRevision::from_bytes(&displaced.bytes) != *previous
            {
                return Err(Code::CommitUnknown);
            }
        }
        Ok(())
    }

    fn check_current_file(
        &self,
        directory: &MemoryDirectory,
        name: &str,
        prior: &MemoryFile,
    ) -> WriteResult<()> {
        let file = self
            .read_file(directory, name)?
            .ok_or(Code::RevisionConflict)?;
        if file.key != prior.key || file.bytes != prior.bytes {
            return Err(Code::RevisionConflict);
        }
        Ok(())
    }

    fn read_file(&self, dir: &MemoryDirectory, filename: &str) -> WriteResult<Option<MemoryFile>> {
        let file = dir.read(filename, MAX_FILE_BYTES)?;
        if file.is_some() && !dir.names()?.iter().any(|name| name == filename) {
            return Err(Code::PathEscape);
        }
        Ok(file)
    }

    fn locate(&self, filename: &str) -> WriteResult<&MemoryDirectory> {
        if credential_kind(filename).is_some() {
            return Err(Code::Quarantined);
        }
        if filename == "MEMORY.md" {
            return Ok(&self.directory);
        }
        if valid_topic_filename(filename) {
            return Ok(&self.topics);
        }
        Err(Code::PathEscape)
    }

    fn check_unique(&self, filename: &str, id: &str) -> WriteResult<()> {
        let topics = self.topics.names()?;
        for (dir, name) in topics
            .iter()
            .filter(|name| valid_topic_filename(name))
            .map(|name| (&self.topics, name.as_str()))
            .chain(std::iter::once((&self.directory, "MEMORY.md")))
        {
            if name == filename {
                continue;
            }
            let file = match dir.read(name, MAX_FILE_BYTES) {
                Ok(Some(file)) => file,
                Ok(None) | Err(Code::PathEscape | Code::ParseWarning) => continue,
                Err(error) => return Err(error),
            };
            if parse(&file.bytes).is_ok_and(|parsed| parsed.metadata.id == id) {
                return Err(Code::DuplicateId);
            }
        }
        Ok(())
    }

    fn check_anchors(&self, metadata: &MemoryFrontmatter) -> WriteResult<()> {
        if metadata.anchors.is_empty() {
            return Ok(());
        }
        self.bound_project
            .as_ref()
            .ok_or(Code::PathEscape)?
            .check_anchors(&metadata.anchors)
    }

    fn reference(&self, id: &str, bytes: &[u8]) -> MemoryRef {
        MemoryRef {
            scope_key: self.scope.clone(),
            id: id.into(),
            revision: MemoryRevision::from_bytes(bytes),
        }
    }

    fn health(&self, code: Code) -> MemoryHealth {
        MemoryHealth {
            scope_key: self.scope.clone(),
            code,
            line: None,
            column: None,
            reason: None,
        }
    }

    fn format_health(&self, error: FormatError) -> MemoryHealth {
        match error {
            FormatError::Invalid {
                line,
                column,
                reason,
            } => MemoryHealth {
                line: Some(line),
                column: Some(column),
                reason: Some(reason.into()),
                ..self.health(Code::ParseWarning)
            },
            FormatError::Secret(kind) => MemoryHealth {
                reason: Some(kind.code().into()),
                ..self.health(Code::Quarantined)
            },
        }
    }
}

fn stage_name(operation: &str, step: u32) -> String {
    let seed = format!("{operation}:{step}");
    format!(
        ".peer-memory-{}.stage",
        MemoryRevision::from_bytes(seed.as_bytes()).as_str()
    )
}

fn format_code(error: FormatError) -> Code {
    match error {
        FormatError::Invalid { .. } => Code::ParseWarning,
        FormatError::Secret(_) => Code::Quarantined,
    }
}

fn valid_topic_filename(name: &str) -> bool {
    format::portable_component(name)
        && name
            .strip_suffix(".md")
            .is_some_and(peer_protocol::memory::valid_memory_id)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteBoundary {
    Prepared,
    Staged,
    BeforePublication,
    Truncated,
    Published,
    BeforeReceipt,
    Committed,
}
