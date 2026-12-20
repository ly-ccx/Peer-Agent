use peer_core_rpc::{CoreServerConfig, PROTOCOL_VERSION, serve_io};
use peer_project_agent::{
    MemoryStore, ProjectError, ProjectRegistry, WriteMemoryRequest,
    memory::migration::{
        MemoryRootStatus, MigrationPhase, SafeStatus, SourceReceipt, export_rc46_compat,
        import_rc46_compat, memory_root_status, migrate_rc46, migrate_rc46_fixture,
        open_memory_governance, read_memory_format,
    },
    now_iso, parse_iso_ms,
};
use peer_protocol::memory::{
    MemoryErrorCode, MemoryRef, MemoryRevision, MemoryScopeKey, MemoryStatus,
};
use peer_runtime::CancellationToken;
use peer_store::{
    HostIdentity, HostLeaseStore, HostSurface, memory_governance::MemoryGovernance,
    memory_markdown::MemoryMarkdown,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

const AT: &str = "2026-11-20T14:28:00.000Z";
const SECRET: &str = "sk-proj-abcdefghijklmnopqrstuvwxyz1234567890";
const FILES: &[&str] = &[
    "items.jsonl",
    "episodes.jsonl",
    "candidates.jsonl",
    "snapshots.jsonl",
    "curator-clock.json",
];

struct Fixture {
    _temp: TempDir,
    root: PathBuf,
    binding: PathBuf,
    workspace: String,
}

impl Fixture {
    fn new() -> Self {
        let temp = TempDir::new().unwrap();
        let root = temp.path().join("home");
        let binding = temp.path().join("bound-project");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&binding).unwrap();
        fs::write(binding.join("module.rs"), "fn isolated_fixture() {}").unwrap();
        let project = ProjectRegistry::new(&root)
            .register(binding.to_str().unwrap(), None)
            .unwrap();
        let fixture = Self {
            _temp: temp,
            root,
            binding,
            workspace: project.workspace_id,
        };
        fs::create_dir_all(fixture.project()).unwrap();
        fs::create_dir_all(fixture.root.join("memory")).unwrap();
        fixture
    }

    fn project(&self) -> PathBuf {
        self.root
            .join("projects")
            .join(&self.workspace)
            .join("memory")
    }

    fn scope(&self) -> MemoryScopeKey {
        MemoryScopeKey::project(&self.workspace).unwrap()
    }

    fn item(&self, id: &str, status: &str, trust: &str) -> Value {
        json!({
            "id": id, "scope": "project", "workspaceId": self.workspace, "kind": "decision",
            "text": format!("Original text for {id}"), "trust": trust, "sourceRefs": ["user-a"],
            "pinned": false, "status": status, "createdAt": AT, "updatedAt": AT,
        })
    }

    fn minimum(&self) {
        write_lines(
            &self.project().join("items.jsonl"),
            &[self.item("simple", "active", "stated")],
        );
        fs::write(
            self.project().join("curator-clock.json"),
            b"{\"userInputs\":2}\n",
        )
        .unwrap();
    }

    fn full(&self) {
        let mut active = self.item("current", "active", "stated");
        active["pinned"] = true.into();
        active["expiresAt"] = "2099-09-01T08:00:00+08:00".into();
        active["fileAnchors"] =
            json!([{"path":"module.rs","contentHash":"original-anchor-digest"}]);
        active["topicKey"] = "same-topic".into();
        active["topicValue"] = "when feature flag is enabled".into();
        active["extension"] = json!({"unknown": ["preserved", 42]});
        let mut expired = self.item("expired", "expired", "stated");
        expired["expiresAt"] = "2020-09-01".into();
        let mut review = self.item("review", "active", "verified");
        review["topicKey"] = "same-topic".into();
        review["topicValue"] = "when running offline".into();
        review["needsReverify"] = true.into();
        let mut revoked = self.item("lost", "forgotten", "stated");
        revoked["aliases"] = json!(["former-lost"]);
        let mut superseded = self.item("old", "active", "stated");
        superseded["supersededBy"] = "current".into();
        let mut quarantined = self.item("secret", "active", "stated");
        quarantined["extension"] = json!({"raw": SECRET});
        let mut spoof = self.item("spoof", "active", "stated");
        spoof["workspaceId"] = "another-owner".into();
        let mut invalid_expiry = self.item("invalid-expiry", "active", "stated");
        invalid_expiry["expiresAt"] = "2099-09-31".into();
        write_lines(
            &self.project().join("items.jsonl"),
            &[
                self.item("lost", "active", "stated"),
                active,
                expired,
                self.item("conflicted", "conflicted", "stated"),
                revoked,
                superseded,
                review,
                quarantined,
                spoof,
                self.item("no-evidence", "active", "verified"),
                invalid_expiry,
            ],
        );
        let mut items = OpenOptions::new()
            .append(true)
            .open(self.project().join("items.jsonl"))
            .unwrap();
        items.write_all(b"broken-\xFF-json\r\n").unwrap();
        let mut global = self.item("global-pref", "active", "stated");
        global["scope"] = "user".into();
        global["kind"] = "preference".into();
        global.as_object_mut().unwrap().remove("workspaceId");
        global["globalConfirmed"] = true.into();
        let mut inferred = global.clone();
        inferred["id"] = "global-inferred".into();
        inferred["trust"] = "inferred".into();
        inferred["confirmedCount"] = 5.into();
        let mut unconfirmed = global.clone();
        unconfirmed["id"] = "global-unconfirmed".into();
        unconfirmed
            .as_object_mut()
            .unwrap()
            .remove("globalConfirmed");
        write_lines(
            &self.root.join("memory/items.jsonl"),
            &[global, inferred, unconfirmed],
        );
        for file in ["episodes.jsonl", "snapshots.jsonl", "candidates.jsonl"] {
            write_lines(
                &self.project().join(file),
                &[json!({"id":format!("history-{file}"), "text":"history only"})],
            );
        }
        fs::write(
            self.project().join("curator-clock.json"),
            b"{\n \"userInputs\":2\n}\n",
        )
        .unwrap();
        fs::write(
            self.project().parent().unwrap().join("profile.json"),
            b"{\"memoryEnabled\":true}\n",
        )
        .unwrap();
    }

    fn migrate(&self) {
        let format = migrate_rc46(&self.root, &|root| {
            assert_eq!(root, self.root);
            Ok(())
        })
        .unwrap();
        assert_eq!(format.phase, MigrationPhase::Published);
    }
}

fn write_lines(path: &Path, lines: &[Value]) {
    let mut bytes = Vec::new();
    for row in lines {
        serde_json::to_writer(&mut bytes, row).unwrap();
        bytes.push(b'\n');
    }
    fs::write(path, bytes).unwrap();
}

fn receipt(governance: &MemoryGovernance, scope: &MemoryScopeKey, source: &str) -> SourceReceipt {
    let progress = governance.migration(scope, source).unwrap().unwrap();
    assert_eq!(progress.phase, "published");
    serde_json::from_value(progress.receipt.unwrap()).unwrap()
}

fn file_bytes(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn visit(root: &Path, directory: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(directory).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                visit(root, &path, files);
            } else {
                files.insert(
                    path.strip_prefix(root).unwrap().to_path_buf(),
                    fs::read(path).unwrap(),
                );
            }
        }
    }
    let mut files = BTreeMap::new();
    visit(root, root, &mut files);
    files
}

#[test]
fn adr140_g08_full_project_and_global_byte_accounting() {
    let fixture = Fixture::new();
    fixture.full();
    let before = file_bytes(&fixture.root);
    fixture.migrate();
    let governance = open_memory_governance(&fixture.root).unwrap();
    let project = fixture.scope();
    let markdown = MemoryMarkdown::open(
        &fixture.root,
        project.clone(),
        Some(&fixture.binding),
        &governance,
    )
    .unwrap();
    for file in FILES {
        let path = fixture
            .project()
            .strip_prefix(&fixture.root)
            .unwrap()
            .join(file);
        let old = &before[&path];
        let progress = governance.migration(&project, file).unwrap().unwrap();
        assert_eq!(progress.source_sha, MemoryRevision::from_bytes(old));
        assert_eq!(progress.next_offset, old.len() as u64);
        let archived = fixture.project().join("_legacy/rc46").join(file);
        assert_eq!(fs::read(&archived).unwrap(), *old);
        assert!(fs::metadata(archived).unwrap().permissions().readonly());
        let map = receipt(&governance, &project, file);
        let mut offset = 0;
        for (line, bytes) in map
            .lines
            .iter()
            .zip(old.split_inclusive(|byte| *byte == b'\n'))
        {
            assert_eq!((line.offset, line.size), (offset, bytes.len() as u64));
            offset += line.size;
        }
        assert_eq!(offset, old.len() as u64);
        assert_eq!(
            map.lines.len(),
            old.split_inclusive(|byte| *byte == b'\n').count()
        );
        if *file != "items.jsonl" {
            assert!(map.lines.iter().all(|line| line.target_ref.is_none()));
        }
    }
    let items = receipt(&governance, &project, "items.jsonl");
    assert_eq!(
        items
            .lines
            .iter()
            .map(|line| line.safe_status)
            .collect::<Vec<_>>(),
        vec![
            SafeStatus::FoldedVersion,
            SafeStatus::Active,
            SafeStatus::ArchivedExpired,
            SafeStatus::Conflicted,
            SafeStatus::Forgotten,
            SafeStatus::Superseded,
            SafeStatus::NeedsReverify,
            SafeStatus::Credential,
            SafeStatus::ScopeMismatch,
            SafeStatus::NeedsReverify,
            SafeStatus::Unsupported,
            SafeStatus::BadJson,
        ]
    );
    let doc = |index: usize| {
        markdown
            .inspect(
                items.lines[index].target_filename.as_deref().unwrap(),
                items.lines[index].legacy_id.as_deref(),
                0,
            )
            .unwrap()
    };
    assert_ne!(
        items.lines[1].target_filename,
        items.lines[6].target_filename
    );
    assert_eq!(doc(1).reference, items.lines[1].target_ref.clone().unwrap());
    assert!(doc(1).metadata.pinned);
    assert_eq!(doc(1).metadata.anchors, ["module.rs"]);
    assert_eq!(doc(1).metadata.status, MemoryStatus::Active);
    assert_eq!(
        doc(1).metadata.expires_at.as_deref(),
        Some("2099-09-01T00:00:00Z")
    );
    assert!(doc(1).body().contains("when feature flag is enabled"));
    assert_eq!(doc(2).metadata.status, MemoryStatus::Archived);
    assert_eq!(doc(2).metadata.expires_at.as_deref(), Some("2020-09-01"));
    assert_eq!(doc(3).metadata.status, MemoryStatus::Conflicted);
    assert_eq!(doc(6).metadata.status, MemoryStatus::NeedsReverify);
    assert_eq!(doc(9).metadata.status, MemoryStatus::NeedsReverify);
    assert!(items.lines[10].target_ref.is_none());
    let global = receipt(&governance, &MemoryScopeKey::global(), "items.jsonl");
    assert_eq!(global.lines[0].safe_status, SafeStatus::Active);
    assert_eq!(global.lines[1].safe_status, SafeStatus::NeedsReverify);
    assert_eq!(global.lines[2].safe_status, SafeStatus::NeedsReverify);
    assert_eq!(receipt(&governance, &project, "profile.json").bytes, 23);
    assert!(governance.is_identity_revoked(&project, "lost").unwrap());
    assert!(governance.is_identity_revoked(&project, "old").unwrap());
    for (path, bytes) in file_bytes(&fixture.root) {
        if !path.components().any(|part| part.as_os_str() == "_legacy") {
            assert!(
                !bytes
                    .windows(SECRET.len())
                    .any(|window| window == SECRET.as_bytes()),
                "credential in {path:?}"
            );
        }
    }
}

#[test]
fn adr140_g08_migrated_handbooks_are_admitted() {
    let fixture = Fixture::new();
    fixture.minimum();
    fixture.migrate();
    let governance = open_memory_governance(&fixture.root).unwrap();
    for (scope, binding) in [
        (fixture.scope(), Some(fixture.binding.as_path())),
        (MemoryScopeKey::global(), None),
    ] {
        let reference = receipt(&governance, &scope, "items.jsonl").guide.unwrap();
        let markdown = MemoryMarkdown::open(&fixture.root, scope, binding, &governance).unwrap();
        let document = markdown.admit("MEMORY.md", Some(&reference.id), 0).unwrap();
        assert_eq!(document.metadata.status, MemoryStatus::Active);
        assert_eq!(document.reference, reference);
    }
}

#[test]
fn adr140_g08_phase_worker() {
    let Ok(stage) = std::env::var("ADR140_STOP_PHASE") else {
        return;
    };
    let root = PathBuf::from(std::env::var_os("PEER_AGENT_HOME").unwrap());
    migrate_rc46_fixture(&root, &|_| Ok(()), &mut |phase| {
        if format!("{phase:?}") == stage {
            std::process::exit(86);
        }
        Ok(())
    })
    .unwrap();
}

#[test]
fn adr140_g08_interrupt_every_phase_and_replay_identical_tree() {
    for phase in [
        MigrationPhase::Inventory,
        MigrationPhase::Quiesced,
        MigrationPhase::Staged,
        MigrationPhase::Checked,
        MigrationPhase::Fenced,
    ] {
        let fixture = Fixture::new();
        fixture.minimum();
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "adr140_g08_phase_worker", "--nocapture"])
            .env("PEER_AGENT_HOME", &fixture.root)
            .env("ADR140_STOP_PHASE", format!("{phase:?}"))
            .output()
            .unwrap();
        assert_eq!(
            child.status.code(),
            Some(86),
            "{phase:?}: {}",
            String::from_utf8_lossy(&child.stderr)
        );
        let before = read_memory_format(&fixture.root).unwrap().unwrap();
        assert_eq!(before.phase, phase);
        assert_eq!(
            memory_root_status(&fixture.root),
            MemoryRootStatus::MigrationIncomplete
        );
        fixture.migrate();
        let after = read_memory_format(&fixture.root).unwrap().unwrap();
        assert_eq!(before.migration_id, after.migration_id);
        let governance = open_memory_governance(&fixture.root).unwrap();
        let mapping = receipt(&governance, &fixture.scope(), "items.jsonl");
        assert_eq!(mapping.lines.len(), 1);
        assert_eq!(mapping.lines[0].target_ref.as_ref().unwrap().id, "simple");
        let files = file_bytes(&fixture.root);
        fixture.migrate();
        assert_eq!(
            file_bytes(&fixture.root),
            files,
            "second run changed bytes after {phase:?}"
        );
    }
}

#[test]
fn adr140_g08_refuses_active_leases_source_drift_and_modified_stage() {
    let fixture = Fixture::new();
    fixture.minimum();
    let store = HostLeaseStore::new(&fixture.root);
    let owner = HostIdentity::new(
        "legacy-fixture",
        HostSurface::Tui,
        std::process::id(),
        "0.1.0-rc.46",
    )
    .unwrap();
    let acquired = store
        .acquire(
            &fixture.workspace,
            &owner,
            parse_iso_ms(&now_iso()).unwrap(),
        )
        .unwrap();
    assert_eq!(
        migrate_rc46(&fixture.root, &|_| Ok(())).unwrap_err().code,
        "legacy_writer_active"
    );
    assert_eq!(
        memory_root_status(&fixture.root),
        MemoryRootStatus::MigrationIncomplete
    );
    let peer_store::AcquireLease::Acquired { token, .. } = acquired else {
        panic!("lease unavailable")
    };
    token.release().unwrap();
    let source = fixture.project().join("items.jsonl");
    let error = migrate_rc46_fixture(&fixture.root, &|_| Ok(()), &mut |phase| {
        if phase == MigrationPhase::Staged {
            let mut writer = OpenOptions::new().append(true).open(&source).unwrap();
            writer.write_all(b"{\"newLegacyWrite\":true}\n").unwrap();
        }
        Ok(())
    })
    .unwrap_err();
    assert_eq!(error.code, "legacy_source_drift");
    assert!(
        fs::read(&source)
            .unwrap()
            .ends_with(b"{\"newLegacyWrite\":true}\n")
    );
    assert!(!fixture.project().join("_legacy/rc46/items.jsonl").exists());

    let fixture = Fixture::new();
    fixture.minimum();
    let error = migrate_rc46_fixture(&fixture.root, &|_| Ok(()), &mut |phase| {
        if phase == MigrationPhase::Staged {
            let file = fs::read_dir(fixture.project().join("topics"))
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            let mut writer = OpenOptions::new().append(true).open(file).unwrap();
            writer.write_all(b"\neditor changes\n").unwrap();
        }
        Ok(())
    })
    .unwrap_err();
    assert_eq!(error.code, "migration_target_drift");
    assert!(fixture.project().join("items.jsonl").is_file());
}

fn probe_legacy_paths(fixture: &Fixture) {
    for root in [fixture.root.join("memory"), fixture.project()] {
        for file in FILES {
            let destination = root.join(file);
            assert!(destination.join(".peer-migrated-v16").is_file());
            let append = OpenOptions::new()
                .append(true)
                .create(true)
                .open(&destination);
            assert!(
                append.is_err(),
                "old append unexpectedly opened {destination:?}"
            );
            let pending = root.join(".rc46-clock-attempt.tmp");
            fs::write(&pending, "legacy-clock").unwrap();
            assert!(fs::rename(&pending, &destination).is_err());
            fs::remove_file(pending).unwrap();
            assert!(destination.join(".peer-migrated-v16").is_file());
        }
    }
}

#[test]
fn adr140_g08_physical_fence_and_new_inode_archive_survive_old_handle() {
    let fixture = Fixture::new();
    fixture.minimum();
    let old_file = fixture.project().join("items.jsonl");
    let original = fs::read(&old_file).unwrap();
    let mut old = Some(OpenOptions::new().append(true).open(&old_file).unwrap());
    let result = migrate_rc46_fixture(&fixture.root, &|_| Ok(()), &mut |phase| {
        if phase == MigrationPhase::Fenced {
            probe_legacy_paths(&fixture);
            if let Some(handle) = old.as_mut() {
                handle.write_all(b"late old write\n").unwrap();
                handle.sync_all().unwrap();
            }
        }
        Ok(())
    });
    #[cfg(windows)]
    if let Err(error) = &result {
        // Some Windows filesystems defer unlink until the delete-sharing
        // handle closes. The marker must remain read-only until then.
        assert_eq!(error.code, "memory_migration_io");
        assert_eq!(
            memory_root_status(&fixture.root),
            MemoryRootStatus::MigrationIncomplete
        );
        old.take();
        fixture.migrate();
    } else {
        assert!(result.is_ok());
    }
    #[cfg(not(windows))]
    result.unwrap();
    drop(old);
    let archive = fixture.project().join("_legacy/rc46/items.jsonl");
    assert_eq!(fs::read(archive).unwrap(), original);
    probe_legacy_paths(&fixture);
    let old_api = MemoryStore::new(&fixture.root)
        .write(&WriteMemoryRequest {
            scope: "project",
            workspace_id: Some(&fixture.workspace),
            kind: "fact",
            text: "old API attempt",
            trust: "stated",
            source_refs: vec!["user".into()],
            pinned: false,
            anchor_message_id: None,
            expires_at: None,
            topic_key: None,
            topic_value: None,
            file_anchors: None,
        })
        .unwrap_err();
    assert_eq!(old_api.code, "legacy_memory_writer_fenced");
}

#[test]
fn adr140_g08_detects_legacy_workspace_created_after_publication() {
    let fixture = Fixture::new();
    fixture.minimum();
    fixture.migrate();
    let unknown = fixture._temp.path().join("new-legacy-binding");
    fs::create_dir(&unknown).unwrap();
    let project = ProjectRegistry::new(&fixture.root)
        .register(unknown.to_str().unwrap(), None)
        .unwrap();
    let memory = fixture
        .root
        .join("projects")
        .join(project.workspace_id)
        .join("memory");
    fs::create_dir_all(&memory).unwrap();
    fs::write(memory.join("items.jsonl"), b"{\"legacy\":true}\n").unwrap();
    assert_eq!(
        memory_root_status(&fixture.root),
        MemoryRootStatus::LegacyDriftDetected
    );
    assert_eq!(
        migrate_rc46(&fixture.root, &|_| Ok(())).unwrap_err().code,
        "legacy_drift_detected"
    );
    assert_eq!(
        fs::read(memory.join("items.jsonl")).unwrap(),
        b"{\"legacy\":true}\n"
    );
}

#[test]
fn adr140_g08_compatibility_roundtrip_filters_sensitive_and_blocked_identities() {
    let fixture = Fixture::new();
    fixture.full();
    fixture.migrate();
    let governance = open_memory_governance(&fixture.root).unwrap();
    let scope = fixture.scope();
    governance
        .mark_purged(&scope, "purged-identity", &|| false)
        .unwrap();
    let global_scope = MemoryScopeKey::global();
    let global = receipt(&governance, &global_scope, "items.jsonl");
    let reference: &MemoryRef = global.lines[0].target_ref.as_ref().unwrap();
    governance
        .revoke(
            reference,
            MemoryErrorCode::Revoked,
            "explicit-revocation",
            &|| false,
        )
        .unwrap();
    let at = parse_iso_ms(AT).unwrap();
    assert!(export_rc46_compat(&fixture.root, &fixture.root, &governance, at, &|_| true).is_err());
    assert!(
        export_rc46_compat(
            &fixture.root,
            &fixture.root.join("nested"),
            &governance,
            at,
            &|_| true
        )
        .is_err()
    );
    let export = fixture._temp.path().join("export");
    let report = export_rc46_compat(&fixture.root, &export, &governance, at, &|_| true).unwrap();
    assert!(report.exported.iter().any(|item| item.id == "current"));
    assert!(
        !report
            .exported
            .iter()
            .any(|item| ["global-pref", "lost", "secret", "old"].contains(&item.id.as_str()))
    );
    for expected in ["credential", "history_only", "revoked", "damaged_json"] {
        assert!(
            report
                .differences
                .iter()
                .any(|line| line.reason == expected)
        );
    }
    assert!(!export.join("project-runtime").exists());
    for bytes in file_bytes(&export).values() {
        assert!(
            !bytes
                .windows(SECRET.len())
                .any(|window| window == SECRET.as_bytes())
        );
    }
    let rows = export
        .join("projects")
        .join(&fixture.workspace)
        .join("memory/items.jsonl");
    let mut revived = fixture.item("fake-alias", "active", "stated");
    revived["sourceAliases"] = json!(["purged-identity"]);
    write_lines(
        &rows,
        &[
            fixture.item("former-lost", "active", "stated"),
            fixture.item("purged-identity", "active", "stated"),
            fixture.item("pending-new", "active", "stated"),
            revived,
        ],
    );
    let report = import_rc46_compat(&fixture.root, &export, &governance, at, &|_| true).unwrap();
    for (id, reason) in [
        ("former-lost", "revoked"),
        ("purged-identity", "purged"),
        ("fake-alias", "purged"),
        ("pending-new", "pending_review"),
    ] {
        assert!(
            report
                .differences
                .iter()
                .any(|entry| entry.id.as_deref() == Some(id) && entry.reason == reason)
        );
    }
    let bytes = fs::read(&rows).unwrap();
    let pending = bytes
        .split_inclusive(|byte| *byte == b'\n')
        .find(|line| line.windows(11).any(|window| window == b"pending-new"))
        .unwrap();
    let id = format!(
        "rc46-review-{}",
        MemoryRevision::from_bytes(pending).as_str()
    );
    assert_eq!(
        governance.candidate(&scope, &id).unwrap().unwrap().state,
        peer_store::memory_governance::CandidateState::Pending
    );
    assert_eq!(
        report,
        import_rc46_compat(&fixture.root, &export, &governance, at, &|_| true).unwrap()
    );
}

#[tokio::test]
async fn adr140_g08_native_server_returns_structured_read_only_state() {
    let fixture = Fixture::new();
    fixture.minimum();
    let runtime = fixture.root.join("project-runtime");
    fs::create_dir_all(&runtime).unwrap();
    fs::write(runtime.join("memory-format.json"), b"{\"writerFloor\":17}").unwrap();
    let (client, server) = tokio::io::duplex(4096);
    let (reader, writer) = tokio::io::split(server);
    let shutdown = CancellationToken::new();
    let stop = shutdown.clone();
    let serve = tokio::spawn(serve_io(
        reader,
        writer,
        CoreServerConfig::new("fixture", fixture.root.clone()),
        shutdown,
    ));
    let (reader, mut writer) = tokio::io::split(client);
    let mut reader = tokio::io::BufReader::new(reader);
    let init = json!({"jsonrpc":"2.0","id":1,"method":"core.initialize","params":{"protocolVersion":PROTOCOL_VERSION,"client":{"name":"fixture","version":"0.0.0"}}});
    writer
        .write_all(format!("{init}\n").as_bytes())
        .await
        .unwrap();
    let mut raw = String::new();
    reader.read_line(&mut raw).await.unwrap();
    let result: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(
        result["result"]["memoryWriterGuard"]["status"],
        "memory_writer_floor_unsupported"
    );
    assert_eq!(result["result"]["memoryWriterGuard"]["readOnly"], true);
    let edit = json!({"jsonrpc":"2.0","id":2,"method":"project.memory.pin","params":{"workspaceId":fixture.workspace,"id":"simple","pinned":true}});
    writer
        .write_all(format!("{edit}\n").as_bytes())
        .await
        .unwrap();
    raw.clear();
    reader.read_line(&mut raw).await.unwrap();
    let result: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(
        result["error"]["data"]["code"],
        "memory_writer_floor_unsupported"
    );
    stop.cancel();
    serve.await.unwrap().unwrap();
}

#[test]
fn adr140_g08_exact_rc46_release_probe() {
    let Some(binary) = std::env::var_os("ADR140_RC46_BINARY") else {
        eprintln!(
            "Exact release probe requires ADR140_RC46_BINARY; physical filesystem probes run independently"
        );
        return;
    };
    let fixture = Fixture::new();
    fixture.minimum();
    let pin = |pinned| {
        let mut child = Command::new(&binary)
            .args(["core", "--stdio"])
            .env("PEER_AGENT_HOME", &fixture.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let request = |id, method, params| json!({"jsonrpc":"2.0", "id":id, "method":method, "params":params});
        writeln!(
            input,
            "{}",
            request(
                1,
                "core.initialize",
                json!({"protocolVersion":1,"client":{"name":"adr140_rc46","version":"0.1.0"}})
            )
        )
        .unwrap();
        writeln!(
            input,
            "{}",
            request(
                2,
                "project.memory.pin",
                json!({"workspaceId":fixture.workspace,"id":"simple","pinned":pinned})
            )
        )
        .unwrap();
        let result = (&mut output)
            .lines()
            .map(|line| serde_json::from_str::<Value>(&line.unwrap()).unwrap())
            .find(|line| line["id"] == 2)
            .unwrap();
        drop(input);
        assert!(child.wait().unwrap().success());
        result
    };
    assert_eq!(pin(true)["result"]["ok"], true);
    fixture.migrate();
    assert_eq!(pin(false)["result"]["ok"], false);
    probe_legacy_paths(&fixture);
}

#[test]
fn adr140_g08_missing_quiescence_proof_keeps_marker_read_only() {
    let fixture = Fixture::new();
    fixture.minimum();
    assert_eq!(
        migrate_rc46(&fixture.root, &|_| Err(ProjectError::code(
            "quiescence_unverified"
        )))
        .unwrap_err()
        .code,
        "quiescence_unverified"
    );
    assert_eq!(
        memory_root_status(&fixture.root),
        MemoryRootStatus::MigrationIncomplete
    );
    assert!(fixture.project().join("items.jsonl").is_file());
}

#[test]
fn adr140_g08_archive_conflict_preserves_source_and_resumes() {
    let fixture = Fixture::new();
    fixture.minimum();
    let source = fixture.project().join("items.jsonl");
    let original = fs::read(&source).unwrap();
    let conflict = fixture.project().join("_legacy/rc46/items.jsonl");
    let error = migrate_rc46_fixture(&fixture.root, &|_| Ok(()), &mut |phase| {
        if phase == MigrationPhase::Checked {
            fs::create_dir_all(&conflict).unwrap();
        }
        Ok(())
    })
    .unwrap_err();
    assert!(matches!(
        error.code,
        "invalid_legacy_source" | "memory_migration_io"
    ));
    assert_eq!(fs::read(source).unwrap(), original);
    assert_eq!(
        read_memory_format(&fixture.root).unwrap().unwrap().phase,
        MigrationPhase::Checked
    );
    fs::remove_dir(&conflict).unwrap();
    fixture.migrate();
    assert_eq!(fs::read(conflict).unwrap(), original);
}

#[test]
fn adr140_g08_device_key_survives_reopen_and_missing_key_fails_closed() {
    let fixture = Fixture::new();
    fixture.minimum();
    fixture.migrate();
    let path = fixture.root.join("project-runtime/memory-purge.key");
    let bytes = fs::read(&path).unwrap();
    assert_eq!(bytes.len(), 32);
    assert!(bytes.iter().any(|byte| *byte != 0));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let scope = fixture.scope();
    {
        let governance = open_memory_governance(&fixture.root).unwrap();
        governance.mark_purged(&scope, "erased", &|| false).unwrap();
    }
    assert!(
        open_memory_governance(&fixture.root)
            .unwrap()
            .is_purged(&scope, "erased")
            .unwrap()
    );
    assert_eq!(fs::read(&path).unwrap(), bytes);
    fs::remove_file(&path).unwrap();
    let error = open_memory_governance(&fixture.root).err().unwrap();
    assert_eq!(error.code, "invalid_memory_device_key");
    assert!(!path.exists());
}

#[test]
fn adr140_g08_detached_drift_stays_recoverable_without_publication() {
    let fixture = Fixture::new();
    fixture.minimum();
    let old = fixture.project().join("items.jsonl");
    let original = fs::read(&old).unwrap();
    let archive = fixture.project().join("_legacy/rc46/items.jsonl");
    let detached = fixture.project().join("_legacy/.rc46-detached/items.jsonl");
    let error = migrate_rc46_fixture(&fixture.root, &|_| Ok(()), &mut |phase| {
        if phase == MigrationPhase::Checked {
            fs::create_dir_all(archive.parent().unwrap()).unwrap();
            fs::copy(&old, &archive).unwrap();
            fs::create_dir_all(detached.parent().unwrap()).unwrap();
            fs::rename(&old, &detached).unwrap();
            let mut handle = OpenOptions::new().append(true).open(&detached).unwrap();
            handle.write_all(b"late change before unlink\n").unwrap();
        }
        Ok(())
    })
    .unwrap_err();
    assert_eq!(error.code, "legacy_source_drift");
    assert_eq!(fs::read(&archive).unwrap(), original);
    assert!(
        fs::read(&detached)
            .unwrap()
            .ends_with(b"late change before unlink\n")
    );
    assert_eq!(
        memory_root_status(&fixture.root),
        MemoryRootStatus::MigrationIncomplete
    );
}

#[test]
fn adr140_g08_revocation_before_compatibility_publication_leaves_no_export() {
    let fixture = Fixture::new();
    fixture.minimum();
    fixture.migrate();
    let governance = open_memory_governance(&fixture.root).unwrap();
    let checked = std::cell::Cell::new(false);
    let target = fixture._temp.path().join("rejected-export");
    let error = export_rc46_compat(
        &fixture.root,
        &target,
        &governance,
        parse_iso_ms(AT).unwrap(),
        &|reference| {
            if checked.replace(true) {
                governance
                    .revoke(reference, MemoryErrorCode::Revoked, "export-race", &|| {
                        false
                    })
                    .unwrap();
            }
            true
        },
    )
    .unwrap_err();
    assert_eq!(error.code, "revoked");
    assert!(!target.exists());
    assert!(fs::read_dir(fixture._temp.path()).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".peer-rc46-export-")
    }));
}

#[test]
fn adr140_g08_archive_with_same_file_identity_cannot_publish() {
    let fixture = Fixture::new();
    fixture.minimum();
    let source = fixture.project().join("items.jsonl");
    let original = fs::read(&source).unwrap();
    let archive = fixture.project().join("_legacy/rc46/items.jsonl");
    let error = migrate_rc46_fixture(&fixture.root, &|_| Ok(()), &mut |phase| {
        if phase == MigrationPhase::Checked {
            fs::create_dir_all(archive.parent().unwrap()).unwrap();
            fs::hard_link(&source, &archive).unwrap();
        }
        Ok(())
    })
    .unwrap_err();
    #[cfg(unix)]
    assert_eq!(error.code, "memory_migration_io");
    #[cfg(windows)]
    assert_eq!(error.code, "legacy_archive_identity_conflict");
    assert_eq!(
        memory_root_status(&fixture.root),
        MemoryRootStatus::MigrationIncomplete
    );
    assert_eq!(fs::read(source).unwrap(), original);
    assert_eq!(fs::read(archive).unwrap(), original);
}
