use super::*;

pub struct InactiveTopic {
    pub reference: MemoryRef,
    pub kind: peer_protocol::memory::MemoryKind,
    pub trust: MemoryTrust,
    pub status: &'static str,
}

impl MemoryMarkdown<'_> {
    /// A settings-only locator. Never return denied body, title or evidence.
    pub fn inactive_locator(
        &self,
        filename: &str,
        reason: Code,
    ) -> WriteResult<Option<InactiveTopic>> {
        if !matches!(reason, Code::Revoked | Code::NotEligible) {
            return Ok(None);
        }
        self.governance.check_recovered(&self.scope)?;
        let dir = self.locate(filename)?;
        let Some(file) = self.read_file(dir, filename)? else {
            return Ok(None);
        };
        let metadata = parse(&file.bytes).map_err(format_code)?.metadata;
        if !self.matches_scope(&metadata) || self.governance.is_purged(&self.scope, &metadata.id)? {
            return Ok(None);
        }
        self.check_unique(filename, &metadata.id)?;
        let reference = self.reference(&metadata.id, &file.bytes);
        let status = if self.governance.is_revoked(&reference)? {
            "forgotten"
        } else if reason == Code::NotEligible && metadata.status == MemoryStatus::Conflicted {
            "conflicted"
        } else if reason == Code::NotEligible
            && (metadata.expires_at.is_some() || metadata.status == MemoryStatus::Archived)
        {
            "expired"
        } else {
            return Ok(None);
        };
        self.check_current_file(dir, filename, &file)?;
        Ok(Some(InactiveTopic {
            reference,
            kind: metadata.kind,
            trust: metadata.trust,
            status,
        }))
    }

    /// Resolve revoked/expired identities for explicit local governance only.
    pub fn stored_identity(&self, id: &str) -> WriteResult<Option<(MemoryRevision, Vec<String>)>> {
        for name in self.topic_filenames()? {
            let Some(f) = self.topics.read(&name, MAX_FILE_BYTES)? else {
                continue;
            };
            if let Ok(p) = parse(&f.bytes)
                && p.metadata.id == id
            {
                return Ok(Some((
                    MemoryRevision::from_bytes(&f.bytes),
                    p.metadata
                        .details
                        .sources
                        .into_iter()
                        .map(|s| s.reference)
                        .collect(),
                )));
            }
        }
        Ok(None)
    }

    pub fn erase_topic(&self, id: &str, now: i64) -> WriteResult<()> {
        if !self.governance.is_purged(&self.scope, id)? {
            return Err(Code::NotEligible);
        }
        self.prune_guide(id, now)?;
        let _writer = self.governance.lock_file_transaction()?;
        let _index = crate::platform::DirectoryGuard::lock_nonblocking(self.directory.path())
            .map_err(|_| Code::StorageUnavailable)?;
        let mut dirs = vec![self.topics.clone()];
        if self.directory.names()?.iter().any(|s| s == "_archive") {
            dirs.push(self.directory.child("_archive", false)?);
        }
        for dir in dirs {
            for name in dir.names()? {
                if !name.ends_with(".md") && !name.starts_with(".peer-") {
                    continue;
                }
                let Some(f) = dir.read(&name, MAX_FILE_BYTES)? else {
                    continue;
                };
                if parse(&f.bytes).is_ok_and(|p| p.metadata.id == id) {
                    dir.unlink_stage(&name, &f.key)?;
                }
            }
        }
        self.clear_topic_index()
    }

    fn prune_guide(&self, id: &str, now: i64) -> WriteResult<()> {
        let Some(f) = self.directory.read("MEMORY.md", MAX_FILE_BYTES)? else {
            return Ok(());
        };
        let parsed = parse(&f.bytes).map_err(format_code)?;
        let marker = format!("· `{id}`");
        let body: String = parsed
            .body
            .split_inclusive('\n')
            .filter(|line| !line.contains(&marker))
            .collect();
        if body == parsed.body {
            return Ok(());
        }
        let revision = MemoryRevision::from_bytes(&f.bytes);
        let op = MemoryRevision::from_bytes(
            format!("prune-guide:{}:{id}", revision.as_str()).as_bytes(),
        );
        let draft = Self::encode(&parsed.metadata, &body)?;
        let receipt = self.write(
            &MarkdownWrite {
                operation_id: op.as_str(),
                step: 0,
                batch_id: None,
                actor_ref: "local-user",
                filename: "MEMORY.md",
                id: &parsed.metadata.id,
                expected_sha256: Some(&revision),
                approved_draft: &draft,
                provenance: None,
                occurred_ms: now,
            },
            &|| false,
        )?;
        if receipt.status != State::Committed {
            return Err(Code::RevisionConflict);
        }
        Ok(())
    }
}
