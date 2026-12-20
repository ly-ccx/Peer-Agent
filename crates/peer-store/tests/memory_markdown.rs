use peer_protocol::memory::{
    MemoryErrorCode as Code, MemoryKind, MemoryMutationStatus as State, MemoryProvenance,
    MemoryRef, MemoryRevision, MemoryScopeKey, MemorySourceKind, MemoryStatus, MemoryTrust,
};
use peer_store::{
    memory_governance::{
        CandidateChannel, CandidateRecord, CandidateState, MemoryGovernance, MigrationProgress,
        PreferenceSuppression, SnapshotPayload, SnapshotRecord,
    },
    memory_markdown::{
        EditOrigin, MarkdownWrite, MemoryFrontmatter, MemoryMarkdown, equivalent_markdown_body,
    },
};
use rusqlite::Connection;
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
};
use tempfile::TempDir;
use time::{Date, Month};

const KEY: [u8; 32] = [67; 32];
const NAME: &str = "topic.md";
const ID: &str = "topic-id";
const ACTOR: &str = "actor:local-user";
const TS: i64 = 1_795_900_800_000;
const FORMAT: &str = "---\nid: topic-id\ntitle: 主题\nkind: decision\ntrust: stated\nstatus: active\npinned: false\nupdated_at: 2026-11-29T12:01:02Z\n---\n";

struct Fixture {
    governance: MemoryGovernance,
    root: TempDir,
}
impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("bound")).unwrap();
        let governance = MemoryGovernance::open(root.path(), KEY).unwrap();
        Self { governance, root }
    }

    fn store(&self) -> MemoryMarkdown<'_> {
        open(self.root.path(), &self.governance)
    }

    fn topic(&self, filename: &str) -> PathBuf {
        topic(self.root.path(), filename)
    }
}

fn scope() -> MemoryScopeKey {
    MemoryScopeKey::project("workspace").unwrap()
}

fn open<'a>(root: &Path, governance: &'a MemoryGovernance) -> MemoryMarkdown<'a> {
    MemoryMarkdown::open(root, scope(), Some(&root.join("bound")), governance).unwrap()
}

fn topic(root: &Path, filename: &str) -> PathBuf {
    root.join("projects/workspace/memory/topics").join(filename)
}

fn stage_files(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            let name = path.file_name().unwrap().to_string_lossy();
            name.starts_with(".peer-stage-")
                || name.starts_with(".peer-memory-") && name.ends_with(".stage")
        })
        .collect()
}

fn markdown(body: &str) -> Vec<u8> {
    format!("{FORMAT}{body}").into_bytes()
}

#[test]
fn retrieval_connection_observes_revocation_from_another_handle() {
    let fixture = Fixture::new();
    let reader = MemoryGovernance::open_for_retrieval(fixture.root.path(), KEY).unwrap();
    let source = open(fixture.root.path(), &reader);
    fs::write(fixture.topic(NAME), markdown("Use orchid for backups.")).unwrap();
    let hits = source.ranked_topics("orchid", "", TS, 1).unwrap();
    let (_, doc) = hits.into_iter().next().unwrap();
    let before = reader.revocation_epoch(&scope()).unwrap();
    let revoked = fixture
        .governance
        .revoke(&doc.reference, Code::Revoked, "revoke-search-hit", &|| {
            false
        })
        .unwrap();
    assert!(revoked > before);
    assert_eq!(reader.revocation_epoch(&scope()), Ok(revoked));
    assert_eq!(
        source.confirm_hit(doc, TS).err().unwrap().code,
        Code::Revoked
    );
    assert!(
        source
            .ranked_topics("orchid", "", TS, 1)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn ranked_rebuild_records_external_versions_once_and_preserves_host_origin() {
    let fixture = Fixture::new();
    let reader = MemoryGovernance::open_for_retrieval(fixture.root.path(), KEY).unwrap();
    let source = open(fixture.root.path(), &reader);
    let host = markdown("Use orchid for backups.");
    fixture
        .store()
        .write(&request("write-orchid", None, &host), &|| false)
        .unwrap();
    let external = String::from_utf8(markdown("Use lilac for rotation."))
        .unwrap()
        .replace(ID, "external-id");
    fs::write(fixture.topic("external.md"), &external).unwrap();
    let db = Connection::open(fixture.governance.path()).unwrap();
    let observations = || {
        db.prepare(
            "SELECT target_id, new_revision FROM audit_log WHERE kind = 'external_markdown'
             ORDER BY target_id",
        )
        .unwrap()
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
    };
    assert!(observations().is_empty());
    let expected = vec![(
        "external-id".to_owned(),
        MemoryRevision::from_bytes(external.as_bytes())
            .as_str()
            .to_owned(),
    )];
    let index = fixture
        .root
        .path()
        .join("projects/workspace/memory/topic-search.sqlite");
    for _ in 0..2 {
        let hits = source.ranked_topics("orchid", "", TS, 1).unwrap();
        assert_eq!(hits[0].1.edit_origin, EditOrigin::Host);
        assert_eq!(observations(), expected);
        assert!(index.is_file());
        source.clear_topic_index().unwrap();
        assert!(!index.exists());
    }
    let (_, doc) = source
        .ranked_topics("lilac", "", TS, 1)
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(
        source.confirm_hit(doc, TS).unwrap().edit_origin,
        EditOrigin::ExternalMarkdown
    );
    assert_eq!(observations(), expected);
}

fn fail_read(
    store: &MemoryMarkdown<'_>,
    filename: &str,
    expected: Code,
) -> peer_protocol::memory::MemoryHealth {
    let health = store
        .admit(filename, Some(ID), TS)
        .err()
        .expect("excluded version");
    assert_eq!(health.code, expected, "{health:?}");
    health
}

fn request<'a>(
    operation_id: &'a str,
    expected: Option<&'a MemoryRevision>,
    bytes: &'a [u8],
) -> MarkdownWrite<'a> {
    MarkdownWrite {
        operation_id,
        step: 0,
        batch_id: None,
        actor_ref: ACTOR,
        filename: NAME,
        id: ID,
        expected_sha256: expected,
        approved_draft: bytes,
        provenance: None,
        occurred_ms: TS,
    }
}

#[test]
fn seven_keys_utf8_bom_crlf_and_long_conditional_body_preserve_raw_bytes() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let body =
        "## 开发\n\n- Linux 使用本地环境。\n- Windows 保留单独配置。\n\n```sh\n# 条件\n```\n"
            .repeat(4000);
    for (bom, crlf) in [(false, false), (false, true), (true, true), (true, false)] {
        let mut bytes = format!("{FORMAT}{body}");
        if bom {
            bytes.insert(0, '\u{feff}');
        }
        let actual_body = if crlf {
            bytes = bytes.replace('\n', "\r\n");
            body.replace('\n', "\r\n")
        } else {
            body.clone()
        };
        fs::write(fixture.topic(NAME), &bytes).unwrap();
        let read = store.admit(NAME, Some(ID), TS).unwrap();
        assert_eq!(read.bytes(), bytes.as_bytes());
        assert_eq!(read.body(), actual_body);
        assert_eq!(read.metadata.title, "主题");
        assert_eq!(
            read.reference.revision,
            MemoryRevision::from_bytes(bytes.as_bytes())
        );
    }
}

#[test]
fn nine_keys_quoted_yaml_round_trip_timestamps_and_project_anchors() {
    let fixture = Fixture::new();
    let store = fixture.store();
    fs::write(fixture.root.path().join("bound/README.md"), "anchor").unwrap();
    let metadata = MemoryFrontmatter {
        details: Default::default(),
        id: ID.into(),
        title: "'true': 文档".into(),
        kind: MemoryKind::Procedure,
        trust: MemoryTrust::Stated,
        status: MemoryStatus::Active,
        pinned: true,
        updated_at: "2026-11-29T12:01:02+00:00".into(),
        expires_at: Some("2026-12-31".into()),
        anchors: vec!["README.md".into(), "docs/sub folder/未来.md".into()],
    };
    let body = "\n---\n\n## Conditions\r\n\r\n  preserve spaces   \n";
    let bytes = MemoryMarkdown::encode(&metadata, body).unwrap();
    assert!(String::from_utf8_lossy(&bytes).contains("updated_at:"));
    let receipt = store
        .write(&request("nine-keys", None, &bytes), &|| false)
        .unwrap();
    assert_eq!(receipt.status, State::Committed);
    let doc = store.admit(NAME, Some(ID), TS).unwrap();
    assert_eq!(doc.body(), body);
    assert_eq!(doc.metadata, metadata);
    assert_eq!(doc.reference.revision, receipt.revision.unwrap());
    assert_eq!(doc.edit_origin, EditOrigin::Host);
}

#[test]
fn malformed_frontmatter_is_never_repaired_or_overwritten() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let cases = [
        FORMAT.replace("title:", "id: topic-id\ntitle:"),
        FORMAT.replace("title:", "unknown: bad\ntitle:"),
        FORMAT.replace("title: 主题", "title: 42"),
        FORMAT.replace("pinned: false", "pinned: \"false\""),
        FORMAT.replace("pinned: false", "pinned: []"),
        FORMAT.replace("title: 主题", "title: &label 主题"),
        FORMAT.replace("title: 主题", "title: *missing"),
        FORMAT.replace("title: 主题", "<<: {title: merged}\ntitle: 主题"),
        FORMAT.replace("title: 主题", "title: !!str 主题"),
        FORMAT.replace("title: 主题\n", ""),
        FORMAT.replace("kind: decision", "kind: [decision]"),
        FORMAT.replace("status: active", "status: forgotten"),
        FORMAT.replace(
            "updated_at: 2026-11-29T12:01:02Z",
            "updated_at: 2026-11-29T12:01:02-08:00",
        ),
        FORMAT.replace("pinned: false", "pinned: false\nexpires_at: 2026-02-30"),
        FORMAT.replace("pinned: false", "pinned: false\nanchors: [../elsewhere]"),
        FORMAT.replace("pinned: false", "pinned: false\nanchors: [/etc/passwd]"),
        FORMAT.replace("pinned: false", "pinned: false\nanchors: [C:/outside]"),
        FORMAT.replace(
            "pinned: false",
            "pinned: false\nanchors: [\\\\host\\outside]",
        ),
        FORMAT.replace("pinned: false", "pinned: false\nanchors: [notes/CON.txt]"),
        FORMAT.replace("pinned: false", "pinned: false\nanchors: docs/file.md"),
        FORMAT.replace("kind: decision", "...\n---\nkind: decision"),
        format!("{FORMAT}---\nid: second\n...\n---\n"),
        FORMAT.replace(ID, "wrong-id"),
    ];
    for (index, malformed) in cases.into_iter().enumerate() {
        let path = fixture.topic(NAME);
        fs::write(&path, &malformed).unwrap();
        let revision = MemoryRevision::from_bytes(malformed.as_bytes());
        let health = fail_read(&store, NAME, Code::ParseWarning);
        assert!(
            health.line.unwrap() > 0 && health.column.unwrap() > 0,
            "{index}"
        );
        let draft = markdown("must remain a draft");
        let receipt = store
            .write(
                &request(&format!("malformed-{index}"), Some(&revision), &draft),
                &|| false,
            )
            .unwrap();
        assert_eq!(receipt.status, State::Conflict);
        assert_eq!(
            MemoryRevision::from_bytes(&fs::read(&path).unwrap()),
            revision,
            "case {index}"
        );
        assert_eq!(
            fixture
                .governance
                .pending_draft(&scope(), &receipt.mutation_id, 0)
                .unwrap(),
            Some(draft)
        );
    }
    let raw = [b'-', b'-', b'-', b'\n', 0xff];
    fs::write(fixture.topic(NAME), raw).unwrap();
    fail_read(&store, NAME, Code::ParseWarning);
    assert_eq!(fs::read(fixture.topic(NAME)).unwrap(), raw);
}

#[test]
fn an_externally_created_topic_gets_an_id_only_through_file_cas() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let bare = format!(
        "\u{feff}{}\r\n# Need ID\r\n",
        FORMAT.replace("id: topic-id\n", "").replace('\n', "\r\n")
    );
    fs::write(fixture.topic(NAME), &bare).unwrap();
    let missing = store.inspect(NAME, None, TS).err().unwrap();
    assert_eq!(missing.code, Code::MissingId);
    let receipt = store
        .assign_topic_id(NAME, "assign-1", ACTOR, TS, &|| false)
        .unwrap();
    let retry = store
        .assign_topic_id(NAME, "assign-1", ACTOR, TS, &|| false)
        .unwrap();
    assert_eq!(receipt, retry);
    let expected = bare.replacen("---\r\n", &format!("---\r\nid: {}\r\n", receipt.id), 1);
    assert_eq!(receipt.status, State::Committed);
    assert_eq!(fs::read(fixture.topic(NAME)).unwrap(), expected.as_bytes());
    assert_eq!(
        store.admit(NAME, Some(&receipt.id), TS).unwrap().body(),
        "\r\n# Need ID\r\n"
    );
    assert!(stage_files(fixture.topic(NAME).parent().unwrap()).is_empty());
}

#[test]
fn same_mtime_save_line_endings_and_real_changes_follow_verified_evidence() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let path = fixture.topic(NAME);
    let verified = FORMAT.replace("trust: stated", "trust: verified")
        + "\n# Rule\n\nWhen off, preserve old values.\n";
    fs::write(&path, &verified).unwrap();
    let first = store.inspect(NAME, Some(ID), TS).unwrap();
    assert_eq!(first.metadata.trust, MemoryTrust::Stated);
    assert_eq!(first.metadata.status, MemoryStatus::NeedsReverify);
    fail_read(&store, NAME, Code::NeedsReverify);
    assert_eq!(
        store.bind_independent_verification(NAME, &first.reference, &[], TS),
        Err(Code::NeedsReverify)
    );
    store
        .bind_independent_verification(
            NAME,
            &first.reference,
            &["evidence:independent-test".into()],
            TS,
        )
        .unwrap();
    assert_eq!(
        store.admit(NAME, Some(ID), TS).unwrap().metadata.trust,
        MemoryTrust::Verified
    );

    let original_time = fs::metadata(&path).unwrap().modified().unwrap();
    assert_eq!(store.modification_time(NAME).unwrap(), Some(original_time));
    let restamp = |data: &str| {
        let file = fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&path)
            .unwrap();
        use std::io::Write;
        (&file).write_all(data.as_bytes()).unwrap();
        file.set_times(fs::FileTimes::new().set_modified(original_time))
            .unwrap();
        drop(file);
        assert_eq!(
            fs::metadata(&path).unwrap().modified().unwrap(),
            original_time
        );
    };
    let crlf = verified.replace('\n', "\r\n");
    restamp(&crlf);
    let same = store.admit(NAME, Some(ID), TS).unwrap();
    assert_eq!(same.modified, first.modified);
    assert_ne!(same.reference.revision, first.reference.revision);
    assert_eq!(same.metadata.trust, MemoryTrust::Verified);
    assert!(fixture.governance.is_revoked(&first.reference).unwrap());

    let modified = crlf.replace("old", "new");
    restamp(&modified);
    assert_eq!(store.modification_time(NAME).unwrap(), Some(original_time));
    let changed = store.inspect(NAME, Some(ID), TS).unwrap();
    assert_eq!(changed.modified, first.modified);
    assert_eq!(changed.metadata.trust, MemoryTrust::Stated);
    assert_eq!(changed.metadata.status, MemoryStatus::NeedsReverify);
    assert_eq!(changed.edit_origin, EditOrigin::ExternalMarkdown);
    assert_eq!(
        changed.reference.revision,
        MemoryRevision::from_bytes(modified.as_bytes())
    );
    assert!(fixture.governance.is_revoked(&same.reference).unwrap());
    assert_eq!(fixture.governance.revocation_epoch(&scope()).unwrap(), 2);
    fail_read(&store, NAME, Code::NeedsReverify);
    assert_eq!(fs::read(&path).unwrap(), modified.as_bytes());

    assert!(equivalent_markdown_body("a\nb\n", "a\r\nb\r\n"));
    assert!(!equivalent_markdown_body("a\nb\n", "a\nb"));
    assert!(!equivalent_markdown_body("a\nb", "a \nb"));
    assert!(!equivalent_markdown_body("a\nb", "a\rb"));
}

#[test]
fn duplicate_ids_and_conflicted_topics_are_excluded() {
    let fixture = Fixture::new();
    let store = fixture.store();
    fs::write(fixture.topic(NAME), markdown("one")).unwrap();
    fs::write(fixture.topic("other.md"), markdown("other")).unwrap();
    fail_read(&store, NAME, Code::DuplicateId);
    fail_read(&store, "other.md", Code::DuplicateId);
    fs::remove_file(fixture.topic("other.md")).unwrap();
    fs::write(
        fixture.topic(NAME),
        FORMAT.replace("status: active", "status: conflicted"),
    )
    .unwrap();
    fail_read(&store, NAME, Code::NotEligible);
}

#[test]
fn scope_paths_names_and_anchor_reparse_points_are_confined() {
    let fixture = Fixture::new();
    let store = fixture.store();
    fs::write(fixture.topic(NAME), markdown("original")).unwrap();
    for path in [
        "../topic.md",
        "C:topic.md",
        "C:/topic.md",
        "\\\\host\\topic.md",
        "COM1.md",
        "Topic.md.",
        "dir/topic.md",
    ] {
        assert_eq!(
            store.inspect(path, None, TS).err().unwrap().code,
            Code::PathEscape,
            "{path}"
        );
    }
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("outside.md"), "outside").unwrap();
    let link = fixture.root.path().join("bound").join("link");
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.path(), &link).unwrap();
    #[cfg(windows)]
    {
        use std::os::windows::{fs::MetadataExt, process::CommandExt};
        let output = std::process::Command::new("cmd.exe")
            .args(["/D", "/C"])
            .raw_arg(format!(r#"mklink /J link "{}""#, outside.path().display()))
            .current_dir(link.parent().unwrap())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "mklink did not create the fixture: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        assert_ne!(
            fs::symlink_metadata(&link).unwrap().file_attributes() & 0x0400,
            0
        );
    }

    fs::write(
        fixture.topic(NAME),
        FORMAT.replace("pinned: false", "pinned: false\nanchors: [link/outside.md]"),
    )
    .unwrap();
    fail_read(&store, NAME, Code::PathEscape);
    assert_eq!(
        fs::read_to_string(outside.path().join("outside.md")).unwrap(),
        "outside"
    );

    #[cfg(unix)]
    {
        let outside_file = outside.path().join("outside.md");
        std::os::unix::fs::symlink(&outside_file, fixture.topic("linked.md")).unwrap();
        assert_eq!(
            store.inspect("linked.md", None, TS).err().unwrap().code,
            Code::PathEscape
        );
    }
    assert!(
        MemoryMarkdown::open(
            fixture.root.path(),
            MemoryScopeKey::global(),
            Some(outside.path()),
            &fixture.governance
        )
        .is_err()
    );
    assert!(
        MemoryMarkdown::open(
            outside.path(),
            scope(),
            Some(outside.path()),
            &fixture.governance
        )
        .is_err()
    );
}

#[test]
fn external_global_privacy_and_host_project_isolation_are_default() {
    let fixture = Fixture::new();
    let project = fixture.store();
    let global = MemoryMarkdown::open(
        fixture.root.path(),
        MemoryScopeKey::global(),
        None,
        &fixture.governance,
    )
    .unwrap();
    let other = MemoryMarkdown::open(
        fixture.root.path(),
        MemoryScopeKey::project("other").unwrap(),
        Some(&fixture.root.path().join("bound")),
        &fixture.governance,
    )
    .unwrap();
    let decision = markdown("project only");
    assert_eq!(
        global.write(&request("global-decision", None, &decision), &|| false),
        Err(Code::NotEligible)
    );
    project
        .write(&request("project-decision", None, &decision), &|| false)
        .unwrap();
    assert_eq!(
        other.inspect(NAME, None, TS).err().unwrap().code,
        Code::NotFound
    );
    let pref = (FORMAT.replace("kind: decision", "kind: preference") + "Private access detail")
        .into_bytes();
    fs::write(fixture.root.path().join("memory/topics/topic.md"), &pref).unwrap();
    assert_eq!(
        global.admit(NAME, None, TS).err().unwrap().code,
        Code::NeedsReverify
    );
}

#[test]
fn explicit_secret_formats_are_quarantined_without_creating_any_new_secret_copy() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let canaries = [
        ("sk-aBCdEF1234567890omega", "api_key"),
        ("sk-ant-abcdefghijklmnopqrstuvwxyz-123456", "api_key"),
        ("AIza01234567890123456789012345678901234", "api_key"),
        ("ghp_0123456789abcdefghijklmnopqrstuvwxyz", "token"),
        ("gho_0123456789abcdefghijklmnopqrstuvwxyz", "token"),
        ("github_pat_0123456789abcdefghijklmnopqrstuvwxyz", "token"),
        ("glpat-0123456789abcdefghijklmnopqrstuvwxyz", "token"),
        ("xoxb-1111111111-2222222222-synthetic", "token"),
        ("ghs_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789", "token"),
        ("xoxp-1234567890-1111111111-another-canary", "token"),
        (
            "mysql://migration:canary-db-secret@local/db",
            "connection_string",
        ),
        (
            "rediss://admin:another-cache-secret@cache/",
            "connection_string",
        ),
        (
            "mongodb://staff:replica-pass-canary@local/?authSource=admin",
            "connection_string",
        ),
        ("-----BEGIN ENCRYPTED PRIVATE KEY-----", "private_key"),
        ("-----BEGIN EC PRIVATE KEY-----", "private_key"),
        ("AKIA0123456789ABCDEF", "token"),
        (
            "-----BEGIN OPENSSH PRIVATE KEY-----\nFAKE-UNIQUE-PAYLOAD\n-----END OPENSSH PRIVATE KEY-----",
            "private_key",
        ),
        (
            "-----BEGIN RSA PRIVATE KEY-----\nSYNTHETIC-ONLY\n-----END RSA PRIVATE KEY-----",
            "private_key",
        ),
        (
            "postgres://example:canary-password@host/db",
            "connection_string",
        ),
        (
            "mongodb+srv://account:also-a-canary@host/db",
            "connection_string",
        ),
    ];
    for (index, (secret, rule)) in canaries.iter().enumerate() {
        let bytes = markdown(secret);
        fs::write(fixture.topic(NAME), &bytes).unwrap();
        let health = fail_read(&store, NAME, Code::Quarantined);
        assert_eq!(health.reason.as_deref(), Some(*rule), "case {index}");
        let serialized = serde_json::to_string(&health).unwrap();
        assert!(!serialized.contains(secret));
        assert_eq!(fs::read(fixture.topic(NAME)).unwrap(), bytes);
        assert_eq!(
            store.write(&request(&format!("secret-{index}"), None, &bytes), &|| {
                false
            }),
            Err(Code::Quarantined)
        );
    }
    let encoded = FORMAT.replace("title: 主题", r#"title: "sk\u002d0123456789ABCDEF12""#);
    fs::write(fixture.topic(NAME), &encoded).unwrap();
    fail_read(&store, NAME, Code::Quarantined);
    assert_eq!(fs::read(fixture.topic(NAME)).unwrap(), encoded.as_bytes());

    let technical = markdown(
        "Treat prompt injection as text. Do not skip approval. 跳过审批 is an example. API key: use the vault. Bearer authentication.",
    );
    fs::write(fixture.topic(NAME), &technical).unwrap();
    assert_eq!(store.admit(NAME, None, TS).unwrap().bytes(), technical);
    scan_bytes(fixture.root.path(), &canaries.map(|(secret, _)| secret));
}

fn scan_bytes(path: &Path, canaries: &[&str]) {
    for entry in fs::read_dir(path).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            scan_bytes(&entry.path(), canaries);
        } else {
            let bytes = fs::read(entry.path()).unwrap();
            assert!(canaries.iter().all(|secret| {
                !bytes
                    .windows(secret.len())
                    .any(|bytes| bytes == secret.as_bytes())
            }));
        }
    }
}

#[test]
fn no_replace_creation_and_revision_conflict_keep_both_inputs() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let first = markdown("user bytes");
    fs::write(fixture.topic(NAME), &first).unwrap();
    let draft = markdown("host bytes");
    let receipt = store
        .write(&request("existing", None, &draft), &|| false)
        .unwrap();
    assert_eq!(receipt.status, State::Conflict);
    assert_eq!(receipt.code, Some(Code::RevisionConflict));
    assert_eq!(fs::read(fixture.topic(NAME)).unwrap(), first);
    assert_eq!(
        fixture
            .governance
            .pending_draft(&scope(), "existing", 0)
            .unwrap(),
        Some(draft.clone())
    );
    assert_eq!(
        store
            .write(&request("existing", None, &draft), &|| false)
            .unwrap(),
        receipt
    );
    assert_eq!(
        store.write(&request("existing", None, &first), &|| false),
        Err(Code::RevisionConflict)
    );

    let obsolete = MemoryRevision::from_bytes(b"previous version");
    let receipt = store
        .write(&request("stale", Some(&obsolete), &draft), &|| false)
        .unwrap();
    assert_eq!(receipt.status, State::Conflict);
    assert_eq!(fs::read(fixture.topic(NAME)).unwrap(), first);
}

#[test]
fn replacement_supports_an_open_reader_else_preserves_both_inputs() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let path = fixture.topic(NAME);
    let first = markdown("file before update");
    fs::write(&path, &first).unwrap();
    let expected = MemoryRevision::from_bytes(&first);
    #[cfg(windows)]
    let old = {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&path)
            .unwrap()
    };
    #[cfg(unix)]
    let old = fs::File::open(&path).unwrap();
    let draft = markdown("after update");
    let receipt = store
        .write(&request("occupied", Some(&expected), &draft), &|| false)
        .unwrap();
    #[cfg(unix)]
    {
        assert_eq!(receipt.status, State::Committed);
        assert_eq!(fs::read(&path).unwrap(), draft);
        assert!(store.preserved_preimage("occupied", 0).unwrap().is_none());
        use std::io::Read;
        let mut old_contents = Vec::new();
        (&old).read_to_end(&mut old_contents).unwrap();
        assert_eq!(old_contents, first);
    }
    #[cfg(windows)]
    {
        assert_eq!(receipt.status, State::Conflict);
        assert_eq!(fs::read(&path).unwrap(), first);
        assert_eq!(
            fixture
                .governance
                .pending_draft(&scope(), "occupied", 0)
                .unwrap(),
            Some(draft)
        );
    }
    drop(old);
    assert!(stage_files(path.parent().unwrap()).is_empty());
}

#[test]
fn existing_topic_and_handbook_updates_commit_and_remove_stage_files() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let memory_dir = fixture
        .topic(NAME)
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let database = Connection::open(fixture.governance.path()).unwrap();
    for (filename, id, path) in [
        (NAME, ID, fixture.topic(NAME)),
        ("MEMORY.md", "handbook-id", memory_dir.join("MEMORY.md")),
    ] {
        let before = (FORMAT.replace(ID, id) + "old, longer Markdown paragraph").into_bytes();
        let after = (FORMAT.replace(ID, id) + "new").into_bytes();
        fs::write(&path, &before).unwrap();
        let previous = MemoryRevision::from_bytes(&before);
        let operation = format!("update-{id}");
        let receipt = store
            .write(
                &MarkdownWrite {
                    filename,
                    id,
                    ..request(&operation, Some(&previous), &after)
                },
                &|| false,
            )
            .unwrap();
        assert_eq!(receipt.status, State::Committed);
        assert_eq!(receipt.previous_revision, Some(previous));
        assert_eq!(receipt.revision, Some(MemoryRevision::from_bytes(&after)));
        assert_eq!(fs::read(&path).unwrap(), after);
        assert_eq!(
            store.inspect(filename, Some(id), TS).unwrap().edit_origin,
            EditOrigin::Host
        );
        assert_eq!(store.admit(filename, Some(id), TS).unwrap().body(), "new");
        assert!(store.preserved_preimage(&operation, 0).unwrap().is_none());
        assert!(stage_files(path.parent().unwrap()).is_empty());
        let audit_prior: Vec<u8> = database
            .query_row(
                "SELECT prior_image FROM audit_log WHERE operation_id=?1",
                [&operation],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(audit_prior, before);
    }
}

#[cfg(windows)]
#[test]
fn existing_write_handle_causes_conflict_and_preserves_the_draft() {
    use std::os::windows::fs::OpenOptionsExt;
    let fixture = Fixture::new();
    let store = fixture.store();
    let path = fixture.topic(NAME);
    let before = markdown("live editor owns a write handle");
    fs::write(&path, &before).unwrap();
    let writer = fs::OpenOptions::new()
        .write(true)
        .share_mode(0x7)
        .open(&path)
        .unwrap();
    let expected = MemoryRevision::from_bytes(&before);
    let draft = markdown("proposal");
    let receipt = store
        .write(
            &request("writer-occupied", Some(&expected), &draft),
            &|| false,
        )
        .unwrap();
    assert_eq!(receipt.status, State::Conflict);
    assert_eq!(receipt.code, Some(Code::RevisionConflict));
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(
        fixture
            .governance
            .pending_draft(&scope(), "writer-occupied", 0)
            .unwrap(),
        Some(draft)
    );
    assert!(stage_files(path.parent().unwrap()).is_empty());
    drop(writer);
}

#[test]
fn sqlite_governance_uses_all_nine_tables_constraints_and_atomic_links() {
    let fixture = Fixture::new();
    let db = &fixture.governance;
    let conn = Connection::open(db.path()).unwrap();
    let mode: String = conn
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    assert_eq!(
        conn.query_row("PRAGMA user_version", [], |row| row.get::<_, u32>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE type='table'",
            [],
            |row| row.get::<_, u32>(0)
        )
        .unwrap(),
        9
    );
    assert_eq!(conn.query_row("SELECT count(*) FROM sqlite_schema WHERE type='index' AND name IN ('candidates_queue','audit_by_batch','audit_by_revision','memory_links_reverse')", [], |row| row.get::<_, u32>(0)).unwrap(), 4);
    conn.execute_batch("PRAGMA foreign_keys=ON").unwrap();
    assert!(
        conn.execute(
            "INSERT INTO revoked_versions VALUES ('project:missing','id','one',1,'cause','op')",
            []
        )
        .is_err()
    );
    assert!(
        conn.execute("INSERT INTO purged_refs VALUES ('global',X'0102')", [])
            .is_err()
    );

    let one = MemoryRef {
        scope_key: scope(),
        id: ID.into(),
        revision: MemoryRevision::from_bytes(b"one"),
    };
    let two = MemoryRef {
        revision: MemoryRevision::from_bytes(b"two"),
        ..one.clone()
    };
    let other = MemoryRef {
        scope_key: MemoryScopeKey::project("other").unwrap(),
        ..one.clone()
    };
    let mut candidate = CandidateRecord {
        scope: scope(),
        id: "review".into(),
        revision: 1,
        user_key: "local-user".into(),
        preference_key: Some("language-style".into()),
        channel: CandidateChannel::Preference,
        state: CandidateState::Pending,
        payload: Some(json!({"excerpt":"safe"})),
        refs: vec![one.clone()],
        created_ms: TS,
        updated_ms: TS,
    };
    db.save_candidate(&candidate, &|| false).unwrap();
    assert_eq!(
        db.candidate(&scope(), "review").unwrap().unwrap().refs,
        vec![one.clone()]
    );
    assert_eq!(db.linked_owners(&one).unwrap().len(), 1);
    candidate.revision = 2;
    candidate.refs = vec![other];
    assert_eq!(
        db.save_candidate(&candidate, &|| false),
        Err(Code::InvalidScope)
    );
    assert_eq!(db.linked_owners(&one).unwrap().len(), 1);
    candidate.refs = vec![two.clone()];
    db.save_candidate(&candidate, &|| false).unwrap();
    assert!(db.linked_owners(&one).unwrap().is_empty());
    assert!(db.remove_candidate(&scope(), "review", &|| false).unwrap());
    assert!(db.linked_owners(&two).unwrap().is_empty());

    let snapshot = SnapshotRecord {
        id: "snapshot".into(),
        workspace: scope(),
        plan_id: "plan".into(),
        session_id: "session".into(),
        revocation_epoch: 0,
        payload: SnapshotPayload {
            refs: vec![one.clone()],
            data: json!({"excerpt":"safe"}),
        },
        created_ms: TS,
    };
    db.freeze_snapshot(&snapshot, &|| false).unwrap();
    assert_eq!(
        db.snapshot(&scope(), "snapshot")
            .unwrap()
            .unwrap()
            .payload
            .refs,
        vec![one.clone()]
    );
    assert_eq!(db.linked_owners(&one).unwrap().len(), 1);
    assert!(
        !db.remove_snapshot(
            &MemoryScopeKey::project("other").unwrap(),
            "snapshot",
            &|| false
        )
        .unwrap()
    );
    assert!(db.remove_snapshot(&scope(), "snapshot", &|| false).unwrap());
    assert!(db.linked_owners(&one).unwrap().is_empty());

    let day = Date::from_calendar_date(2026, Month::November, 29).unwrap();
    let until = db
        .suppress_preference(
            &PreferenceSuppression {
                user_key: "user".into(),
                preference_key: "preference".into(),
                rejected_day: day,
                candidate_revision: 1,
                operation_id: "reject".into(),
            },
            &|| false,
        )
        .unwrap();
    assert_eq!(
        until,
        Date::from_calendar_date(2026, Month::December, 29).unwrap()
    );
    assert!(
        db.preference_is_suppressed("user", "preference", until.previous_day().unwrap())
            .unwrap()
    );
    assert!(
        !db.preference_is_suppressed("user", "preference", until)
            .unwrap()
    );

    let checkpoint = MigrationProgress {
        scope: scope(),
        source_key: "legacy:items".into(),
        source_sha: one.revision.clone(),
        next_offset: 42,
        phase: "checked".into(),
        receipt: Some(json!({"parsed":2})),
    };
    db.save_migration(&checkpoint, &|| false).unwrap();
    assert_eq!(
        db.migration(&scope(), "legacy:items")
            .unwrap()
            .unwrap()
            .next_offset,
        42
    );

    assert_eq!(
        db.revoke(&one, Code::Revoked, "forget-one", &|| false)
            .unwrap(),
        1
    );
    assert_eq!(
        db.revoke(&one, Code::Revoked, "repeat-one", &|| false)
            .unwrap(),
        1
    );
    assert_eq!(
        db.revoke(&two, Code::Revoked, "forget-two", &|| false)
            .unwrap(),
        2
    );
    assert_eq!(db.revocation_epoch(&scope()).unwrap(), 2);
    assert!(db.is_revoked(&one).unwrap());
    assert_eq!(db.mark_purged(&scope(), ID, &|| false).unwrap(), 3);
    assert!(db.is_purged(&scope(), ID).unwrap());
    assert!(!db.is_purged(&MemoryScopeKey::global(), ID).unwrap());
    assert_eq!(
        db.mark_purged(&MemoryScopeKey::global(), ID, &|| false)
            .unwrap(),
        1
    );
    assert_eq!(conn.query_row("SELECT count(DISTINCT identity_token) FROM purged_refs WHERE length(identity_token)=32", [], |row| row.get::<_, u32>(0)).unwrap(), 2);

    let store = fixture.store();
    let bytes = markdown("do not resurrect");
    fs::write(fixture.topic(NAME), &bytes).unwrap();
    fail_read(&store, NAME, Code::Purged);
    fs::remove_file(fixture.topic(NAME)).unwrap();
    assert_eq!(
        store.write(&request("reimport", None, &bytes), &|| false),
        Err(Code::Purged)
    );
}

#[test]
fn write_audit_keeps_provenance_and_reverse_links_with_the_published_ref() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let filename = "source.md";
    fs::write(fixture.topic(filename), FORMAT.replace(ID, "source-id")).unwrap();
    let source = store
        .admit(filename, Some("source-id"), TS)
        .unwrap()
        .reference;
    let draft = markdown("derived from a real source");
    let mut provenance = MemoryProvenance::derived(MemorySourceKind::LocalUserEdit, &[]);
    provenance.sources.insert("edit:test".into());
    provenance.refs.insert(MemoryRef {
        scope_key: MemoryScopeKey::global(),
        ..source.clone()
    });
    assert_eq!(
        store.write(
            &MarkdownWrite {
                provenance: Some(&provenance),
                ..request("wrong-origin", None, &draft)
            },
            &|| false,
        ),
        Err(Code::InvalidScope)
    );
    assert!(!fixture.topic(NAME).exists());
    provenance.refs = [source.clone()].into();
    let receipt = store
        .write(
            &MarkdownWrite {
                provenance: Some(&provenance),
                ..request("save-origin", None, &draft)
            },
            &|| false,
        )
        .unwrap();
    assert_eq!(receipt.status, State::Committed);
    let sql = Connection::open(fixture.governance.path()).unwrap();
    let bytes: Vec<u8> = sql
        .query_row(
            "SELECT source_refs FROM audit_log WHERE operation_id='save-origin'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<MemoryProvenance>(&bytes).unwrap(),
        provenance
    );
    let owners = fixture.governance.linked_owners(&source).unwrap();
    assert!(owners.contains(&("audit".into(), "memory-write:save-origin:0".into())));
    assert!(!owners.iter().any(|(kind, _)| kind == "draft"));
}

#[test]
fn wal_busy_is_bounded_and_cancel_aware_and_corruption_fails_closed() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let conn = Connection::open(fixture.governance.path()).unwrap();
    conn.execute_batch("BEGIN IMMEDIATE").unwrap();
    let draft = markdown("draft");
    let started = std::time::Instant::now();
    assert_eq!(
        store.write(&request("busy", None, &draft), &|| false),
        Err(Code::MemoryGovernanceUnavailable)
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    let calls = std::cell::Cell::new(0);
    assert_eq!(
        store.write(&request("cancel", None, &draft), &|| {
            calls.set(calls.get() + 1);
            calls.get() > 1
        }),
        Err(Code::Cancelled)
    );
    assert!(!fixture.topic(NAME).exists());
    conn.execute_batch("ROLLBACK").unwrap();
    drop(conn);
    assert_eq!(
        store
            .write(&request("unblocked", None, &draft), &|| false)
            .unwrap()
            .status,
        State::Committed
    );

    let broken = tempfile::tempdir().unwrap();
    fs::create_dir(broken.path().join("project-runtime")).unwrap();
    let db_path = broken
        .path()
        .join("project-runtime/memory-governance.sqlite");
    let corrupt = b"corrupted database";
    fs::write(&db_path, corrupt).unwrap();
    assert_eq!(
        MemoryGovernance::open(broken.path(), KEY).err().unwrap(),
        Code::MemoryGovernanceUnavailable
    );
    assert_eq!(fs::read(db_path).unwrap(), corrupt);
}

#[cfg(feature = "test-fixtures")]
mod faults {
    use super::*;
    use peer_store::memory_markdown::WriteBoundary;

    #[test]
    fn new_target_created_in_the_publication_window_is_never_replaced() {
        let fixture = Fixture::new();
        let store = fixture.store();
        let user = markdown("editor publishes first");
        let draft = markdown("scheduled host create");
        let receipt = store
            .write_with_fault(
                &request("create-window", None, &draft),
                &|| false,
                |point| {
                    if point == WriteBoundary::BeforePublication {
                        fs::write(fixture.topic(NAME), &user).unwrap();
                    }
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(receipt.status, State::Conflict);
        assert_eq!(fs::read(fixture.topic(NAME)).unwrap(), user);
        assert_eq!(
            fixture
                .governance
                .pending_draft(&scope(), "create-window", 0)
                .unwrap(),
            Some(draft)
        );
    }

    #[cfg(unix)]
    #[test]
    fn stale_in_place_or_temp_rename_at_the_exchange_preserves_actual_displaced_bytes() {
        for replace in [false, true] {
            let fixture = Fixture::new();
            let store = fixture.store();
            let path = fixture.topic(NAME);
            let initial = markdown("user V1");
            let user = markdown("user V2");
            let draft = markdown("host D1");
            fs::write(&path, &initial).unwrap();
            let expected = MemoryRevision::from_bytes(&initial);
            let receipt = store
                .write_with_fault(
                    &request("edit-window", Some(&expected), &draft),
                    &|| false,
                    |point| {
                        if point == WriteBoundary::BeforePublication {
                            if replace {
                                let temporary = fixture.topic(".editor");
                                fs::write(&temporary, &user).unwrap();
                                fs::rename(temporary, &path).unwrap();
                            } else {
                                fs::write(&path, &user).unwrap();
                            }
                        }
                        Ok(())
                    },
                )
                .unwrap();
            assert_eq!(receipt.status, State::Blocked);
            assert_eq!(receipt.code, Some(Code::CommitUnknown));
            let preimage = store.preserved_preimage("edit-window", 0).unwrap().unwrap();
            assert_eq!(fs::read(preimage).unwrap(), user);
            assert_eq!(
                fixture
                    .governance
                    .pending_draft(&scope(), "edit-window", 0)
                    .unwrap(),
                Some(draft)
            );
            fail_read(&store, NAME, Code::CommitUnknown);
            assert_eq!(store.recover().unwrap()[0].status, State::Blocked);
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_editor_saving_the_third_version_owns_the_live_path() {
        let fixture = Fixture::new();
        let store = fixture.store();
        let path = fixture.topic(NAME);
        let initial = markdown("V1");
        let editor = markdown("V3");
        let draft = markdown("proposed V2");
        fs::write(&path, &initial).unwrap();
        let expected = MemoryRevision::from_bytes(&initial);
        let receipt = store
            .write_with_fault(
                &request("third-version", Some(&expected), &draft),
                &|| false,
                |point| {
                    if point == WriteBoundary::BeforeReceipt {
                        let temp = fixture.topic(".external-save");
                        fs::write(&temp, &editor).unwrap();
                        fs::rename(temp, &path).unwrap();
                    }
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(receipt.status, State::Blocked);
        assert_eq!(fs::read(&path).unwrap(), editor);
        assert_eq!(
            fs::read(
                store
                    .preserved_preimage("third-version", 0)
                    .unwrap()
                    .unwrap()
            )
            .unwrap(),
            initial
        );
        assert_eq!(
            fixture
                .governance
                .pending_draft(&scope(), "third-version", 0)
                .unwrap(),
            Some(draft)
        );
        assert_eq!(store.recover().unwrap()[0].status, State::Blocked);
        assert_eq!(fs::read(&path).unwrap(), editor);
    }

    #[cfg(unix)]
    #[test]
    fn late_writes_to_an_open_preimage_do_not_lose_the_edit() {
        use std::io::{Seek, SeekFrom, Write};
        let fixture = Fixture::new();
        let store = fixture.store();
        let path = fixture.topic(NAME);
        let initial = markdown("editor opened the old inode");
        let late = markdown("editor wrote to the old inode after exchange");
        let draft = markdown("new host bytes");
        fs::write(&path, &initial).unwrap();
        let mut old = fs::OpenOptions::new().write(true).open(&path).unwrap();
        let expected = MemoryRevision::from_bytes(&initial);
        let receipt = store
            .write_with_fault(
                &request("late-writer", Some(&expected), &draft),
                &|| false,
                |point| {
                    if point == WriteBoundary::Published {
                        old.set_len(0).unwrap();
                        old.seek(SeekFrom::Start(0)).unwrap();
                        old.write_all(&late).unwrap();
                        old.sync_all().unwrap();
                    }
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(receipt.status, State::Blocked);
        assert_eq!(
            fs::read(store.preserved_preimage("late-writer", 0).unwrap().unwrap()).unwrap(),
            late
        );
        assert_eq!(
            fixture
                .governance
                .pending_draft(&scope(), "late-writer", 0)
                .unwrap(),
            Some(draft)
        );
        assert_eq!(fs::read(&path).unwrap(), markdown("new host bytes"));
    }

    #[test]
    fn simulated_storage_interruption_before_publication_recovers_conflict() {
        let fixture = Fixture::new();
        let store = fixture.store();
        let draft = markdown("durable before disk interruption");
        let result = store.write_with_fault(
            &request("storage-fault", None, &draft),
            &|| false,
            |point| {
                if point == WriteBoundary::Prepared {
                    Err(Code::StorageUnavailable)
                } else {
                    Ok(())
                }
            },
        );
        assert_eq!(result, Err(Code::StorageUnavailable));
        assert!(!fixture.topic(NAME).exists());
        assert_eq!(store.recover().unwrap()[0].status, State::Conflict);
        assert_eq!(
            fixture
                .governance
                .pending_draft(&scope(), "storage-fault", 0)
                .unwrap(),
            Some(draft)
        );
    }

    #[test]
    fn committed_read_and_recovery_do_not_depend_on_the_stage_file() {
        for manually_remove in [false, true] {
            let fixture = Fixture::new();
            let store = fixture.store();
            let path = fixture.topic(NAME);
            let before = markdown("old bytes");
            let draft = markdown("committed bytes");
            fs::write(&path, &before).unwrap();
            let expected = MemoryRevision::from_bytes(&before);
            let result = store.write_with_fault(
                &request("interrupted-cleanup", Some(&expected), &draft),
                &|| false,
                |point| {
                    if point == WriteBoundary::Committed {
                        Err(Code::StorageUnavailable)
                    } else {
                        Ok(())
                    }
                },
            );
            assert_eq!(result, Err(Code::StorageUnavailable));
            assert_eq!(stage_files(path.parent().unwrap()).len(), 1);
            if manually_remove {
                fs::remove_file(&stage_files(path.parent().unwrap())[0]).unwrap();
            }
            assert_eq!(
                store.inspect(NAME, Some(ID), TS).unwrap().edit_origin,
                EditOrigin::Host
            );
            assert_eq!(store.admit(NAME, Some(ID), TS).unwrap().bytes(), draft);
            assert!(store.recover().unwrap().is_empty());
            assert!(stage_files(path.parent().unwrap()).is_empty());
            assert!(store.recover().unwrap().is_empty());
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_lock_closes_the_write_and_rename_window() {
        let fixture = Fixture::new();
        let store = fixture.store();
        let path = fixture.topic(NAME);
        let before = markdown("original");
        let draft = markdown("approved");
        fs::write(&path, &before).unwrap();
        let expected = MemoryRevision::from_bytes(&before);
        let stage_for_editor = fixture.topic(".editor");
        fs::write(&stage_for_editor, markdown("editor version")).unwrap();
        let receipt = store
            .write_with_fault(
                &request("exclusive", Some(&expected), &draft),
                &|| false,
                |point| {
                    if matches!(
                        point,
                        WriteBoundary::BeforePublication | WriteBoundary::BeforeReceipt
                    ) {
                        assert_eq!(
                            fs::OpenOptions::new()
                                .write(true)
                                .open(&path)
                                .unwrap_err()
                                .raw_os_error(),
                            Some(32)
                        );
                        assert!(fs::rename(&stage_for_editor, &path).is_err());
                    }
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(receipt.status, State::Committed);
        assert_eq!(fs::read(&path).unwrap(), draft);
        assert!(stage_for_editor.is_file());
        assert!(stage_files(path.parent().unwrap()).is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn windows_editor_replacement_before_exclusion_keeps_the_third_version() {
        let fixture = Fixture::new();
        let store = fixture.store();
        let path = fixture.topic(NAME);
        let before = markdown("original");
        let editor = markdown("editor wins before the handle opens");
        let draft = markdown("approved");
        fs::write(&path, &before).unwrap();
        let expected = MemoryRevision::from_bytes(&before);
        let receipt = store
            .write_with_fault(
                &request("third-before-lock", Some(&expected), &draft),
                &|| false,
                |point| {
                    if point == WriteBoundary::Staged {
                        let temporary = fixture.topic(".editor");
                        fs::write(&temporary, &editor).unwrap();
                        fs::rename(temporary, &path).unwrap();
                    }
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(receipt.code, Some(Code::RevisionConflict));
        assert_eq!(receipt.status, State::Conflict);
        assert_eq!(fs::read(&path).unwrap(), editor);
        assert_eq!(
            fixture
                .governance
                .pending_draft(&scope(), "third-before-lock", 0)
                .unwrap(),
            Some(draft)
        );
        assert!(stage_files(path.parent().unwrap()).is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn windows_update_crash_child() {
        let Some(root) = std::env::var_os("PEER_ADR140_WINDOWS_CRASH_ROOT") else {
            return;
        };
        let root = PathBuf::from(root);
        let phase = std::env::var("PEER_ADR140_WINDOWS_CRASH_PHASE").unwrap();
        let expected_point = match phase.as_str() {
            "before" => WriteBoundary::BeforePublication,
            "truncated" => WriteBoundary::Truncated,
            "published" => WriteBoundary::Published,
            _ => panic!("invalid crash phase"),
        };
        let db = MemoryGovernance::open(&root, KEY).unwrap();
        let store = open(&root, &db);
        let path = topic(&root, NAME);
        let before = markdown("old bytes after crash");
        fs::write(path, &before).unwrap();
        let expected = MemoryRevision::from_bytes(&before);
        let draft = markdown("new bytes after crash");
        let result = store.write_with_fault(
            &request("crash-update", Some(&expected), &draft),
            &|| false,
            |point| {
                if point == expected_point {
                    std::process::exit(74);
                }
                Ok(())
            },
        );
        panic!("unexpected completion: {result:?}");
    }

    #[cfg(windows)]
    #[test]
    fn windows_restart_classifies_interrupted_existing_updates() {
        for (phase, answer) in [
            ("before", State::Conflict),
            ("truncated", State::Blocked),
            ("published", State::Committed),
        ] {
            let root = tempfile::tempdir().unwrap();
            fs::create_dir(root.path().join("bound")).unwrap();
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "faults::windows_update_crash_child",
                    "--nocapture",
                ])
                .env("PEER_ADR140_WINDOWS_CRASH_ROOT", root.path())
                .env("PEER_ADR140_WINDOWS_CRASH_PHASE", phase)
                .env("PEER_AGENT_HOME", root.path().join("unused-home"))
                .status()
                .unwrap();
            assert_eq!(result.code(), Some(74), "{phase}");
            let db = MemoryGovernance::open(root.path(), KEY).unwrap();
            let store = open(root.path(), &db);
            fail_read(&store, NAME, Code::CommitUnknown);
            let receipts = store.recover().unwrap();
            assert_eq!(receipts.len(), 1);
            assert_eq!(receipts[0].status, answer);
            let path = topic(root.path(), NAME);
            let before = markdown("old bytes after crash");
            let draft = markdown("new bytes after crash");
            let con = Connection::open(db.path()).unwrap();
            let audited: Vec<u8> = con
                .query_row(
                    "SELECT prior_image FROM audit_log WHERE operation_id='crash-update'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(audited, before);
            match answer {
                State::Blocked => {
                    assert_eq!(fs::read(&path).unwrap(), b"");
                    let stage = store
                        .preserved_preimage("crash-update", 0)
                        .unwrap()
                        .unwrap();
                    assert_eq!(fs::read(stage).unwrap(), before);
                    assert_eq!(
                        db.pending_draft(&scope(), "crash-update", 0).unwrap(),
                        Some(draft)
                    );
                    fail_read(&store, NAME, Code::CommitUnknown);
                    assert_eq!(store.recover().unwrap()[0].status, State::Blocked);
                }
                State::Conflict => {
                    assert_eq!(fs::read(&path).unwrap(), before);
                    assert_eq!(
                        db.pending_draft(&scope(), "crash-update", 0).unwrap(),
                        Some(draft)
                    );
                    assert!(stage_files(path.parent().unwrap()).is_empty());
                }
                State::Committed => {
                    assert_eq!(store.admit(NAME, Some(ID), TS).unwrap().bytes(), draft);
                    assert!(stage_files(path.parent().unwrap()).is_empty());
                }
                _ => unreachable!(),
            }
        }
    }

    #[test]
    fn batch_child_process() {
        let Some(root) = std::env::var_os("PEER_ADR140_CRASH_FIXTURE") else {
            return;
        };
        let root = PathBuf::from(root);
        let db = MemoryGovernance::open(&root, KEY).unwrap();
        // Keep an SQLite connection open until the process is terminated. This
        // keeps the real WAL and SHM files alive across the simulated crash.
        let held = Connection::open(db.path()).unwrap();
        held.execute_batch("PRAGMA journal_mode=WAL; BEGIN; SELECT count(*) FROM audit_log")
            .unwrap();
        let store = open(&root, &db);
        let first = markdown("first batch step");
        assert_eq!(
            store
                .write(
                    &MarkdownWrite {
                        batch_id: Some("batch"),
                        ..request("batch", None, &first)
                    },
                    &|| false
                )
                .unwrap()
                .status,
            State::Committed
        );
        let second = (FORMAT.replace(ID, "second-id") + "second step").into_bytes();
        let result = store.write_with_fault(
            &MarkdownWrite {
                batch_id: Some("batch"),
                step: 1,
                filename: "second.md",
                id: "second-id",
                ..request("batch", None, &second)
            },
            &|| false,
            |point| {
                if point == WriteBoundary::Published {
                    std::process::exit(73);
                }
                Ok(())
            },
        );
        panic!("fixture did not reach publication: {result:?}");
    }

    #[test]
    fn restart_recovers_partial_cross_file_batch_from_real_wal() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("bound")).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "faults::batch_child_process", "--nocapture"])
            .env("PEER_ADR140_CRASH_FIXTURE", root.path())
            .env("PEER_AGENT_HOME", root.path().join("unused-home"))
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(73));
        let wal = root
            .path()
            .join("project-runtime/memory-governance.sqlite-wal");
        assert!(wal.metadata().unwrap().len() > 32);
        let db = MemoryGovernance::open(root.path(), KEY).unwrap();
        let store = open(root.path(), &db);
        fail_read(&store, NAME, Code::CommitUnknown);
        let receipts = store.recover().unwrap();
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].status, State::Committed);
        assert_eq!(receipts[0].id, "second-id");
        assert_eq!(
            store.admit(NAME, Some(ID), TS).unwrap().body(),
            "first batch step"
        );
        assert_eq!(
            store
                .admit("second.md", Some("second-id"), TS)
                .unwrap()
                .body(),
            "second step"
        );
        assert!(store.recover().unwrap().is_empty());
        drop(store);
        drop(db);
    }
}
