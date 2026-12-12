//! Offline gates exercise the production admissions and retrieval kernels.
//! Phase-one capture, correction, isolation and two-pool cases live alongside
//! this corpus in phase_one_tests and run in the same default test target.
use super::*;
use peer_protocol::memory::MemoryRef;
use serde_json::json;
use std::time::{Duration, Instant};

#[test]
fn g12_bilingual_recall_at_eight_and_p95_on_500_memories() {
    let _stress = crate::STORAGE_BENCHMARK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let store = MemoryStore::new(dir.path());
    let file = store.project_file("lab").unwrap();
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let mut lines = String::new();
    for i in 0..500 {
        let keyword = format!("component{i}");
        let text = match i {
            0 => "部署之前检查数据库备份".into(),
            1 => "Use envelope encryption for credentials".into(),
            2 => "界面无障碍对比度规则".into(),
            _ => format!("项目模块 {keyword} uses a bounded cache"),
        };
        lines.push_str(&json!({"id":format!("m{i}"),"scope":"project","workspaceId":"lab","kind":"fact","trust":"stated","sourceRefs":["fixture"],"createdAt":"2026-01-01T00:00:00Z","updatedAt":"2026-01-01T00:00:00Z","status":"active","text":text,"applicability":{"paths":[format!("src/{keyword}.rs")]}}).to_string());
        lines.push('\n');
    }
    fs::write(file, lines).unwrap();
    let cases = [
        ("怎么检查数据库的备份", "m0"),
        ("credential encryption envelope", "m1"),
        ("如何确保无障碍对比度", "m2"),
        ("edit src/component421.rs", "m421"),
        ("component302", "m302"),
    ];
    let start = Instant::now();
    let first = store.search(Some("lab"), cases[0].0, 8).unwrap();
    let cold = start.elapsed();
    assert_eq!(first[0].id, "m0");
    let mut samples = Vec::new();
    for _ in 0..10 {
        for (query, id) in cases {
            let start = Instant::now();
            let hits = store.search(Some("lab"), query, 8).unwrap();
            samples.push(start.elapsed());
            assert!(hits.iter().any(|h| h.id == id), "{query} missed {id}");
        }
    }
    samples.sort();
    let p95 = samples[(samples.len() * 95).div_ceil(100) - 1];
    let mut reciprocal_ranks = 0.0;
    let queries = cases
        .iter()
        .take(3)
        .map(|(q, _)| q.to_string())
        .chain((3..500).map(|n| {
            if n % 2 == 0 {
                format!("修改 src/component{n}.rs 时有什么约定")
            } else {
                format!("Find the guidance for component{n}")
            }
        }));
    for (n, query) in queries.enumerate() {
        let hits = store.search(Some("lab"), &query, 8).unwrap();
        let target = format!("m{n}");
        let rank = hits
            .iter()
            .position(|row| row.id == target)
            .unwrap_or_else(|| panic!("{query} missed {target}"))
            + 1;
        if rank <= 5 {
            reciprocal_ranks += 1.0 / rank as f64;
        }
    }
    eprintln!(
        "G12 500 memories cold={cold:?} retrieval_p95={p95:?} recall@8=500/500 MRR@5={:.4}",
        reciprocal_ranks / 500.0
    );
    assert!(cold < Duration::from_secs(3));
    assert!(p95 < Duration::from_millis(50), "p95={p95:?}");
}

#[test]
fn g13_purge_removes_managed_bytes_and_blocks_replayed_event() {
    let text = "Use copper orchid verification before publishing";
    for published in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let path = tempfile::tempdir().unwrap();
        if published {
            migration::migrate_rc46(home.path(), &|_| Ok(())).unwrap();
        }
        let policy = policy::effective_memory_policy(home.path(), "lab");
        let args = json!({"kind":"project_preference","text":text});
        let add = || {
            proposal::propose(
                home.path(),
                path.path(),
                &policy,
                "input-orchid",
                text,
                &args,
            )
        };
        let r: MemoryRef = serde_json::from_value(add().unwrap()["learned"].clone()).unwrap();
        let search = || {
            if published {
                search::published(
                    home.path(),
                    path.path(),
                    &policy,
                    "orchid verification",
                    8,
                    false,
                )
                .unwrap()
                .len()
            } else {
                MemoryStore::new(home.path())
                    .search(Some("lab"), "orchid verification", 8)
                    .unwrap()
                    .len()
            }
        };
        assert_eq!(search(), 1);
        use peer_store::memory_governance::{
            CandidateChannel, CandidateRecord, CandidateState, SnapshotPayload, SnapshotRecord,
        };
        let db = migration::open_memory_governance(home.path()).unwrap();
        let candidate = CandidateRecord {
            id: "candidate-orchid".into(),
            scope: r.scope_key.clone(),
            revision: 1,
            user_key: "local-user".into(),
            preference_key: None,
            channel: CandidateChannel::Verification,
            state: CandidateState::Queued,
            payload: Some(json!({"text":text})),
            refs: vec![r.clone()],
            created_ms: 1,
            updated_ms: 1,
        };
        let snapshot = SnapshotRecord {
            id: "snapshot-orchid".into(),
            workspace: r.scope_key.clone(),
            session_id: "session-orchid".into(),
            plan_id: "plan-orchid".into(),
            revocation_epoch: db.revocation_epoch(&r.scope_key).unwrap(),
            payload: SnapshotPayload {
                refs: vec![r.clone()],
                data: json!({"text":text}),
            },
            created_ms: 1,
        };
        db.save_candidate(&candidate, &|| false).unwrap();
        db.freeze_snapshot(&snapshot, &|| false).unwrap();
        let params = json!({"id":r.id,"expectedRevision":r.revision,"confirmed":true});
        let run = |p: &Value| purge::run(home.path(), path.path(), &policy, p);
        assert!(run(&json!({"id":r.id})).is_err());
        assert_eq!(search(), 1);
        assert_eq!(run(&params).unwrap()["status"], "purged");
        assert_eq!(run(&params).unwrap()["status"], "purged");
        assert_eq!(search(), 0);
        assert!(
            proposal::read_topic(
                home.path(),
                path.path(),
                &policy,
                &r.id,
                Some(r.revision.as_str()),
                0
            )
            .is_err()
        );
        assert!(add().is_err());
        assert!(db.snapshot(&r.scope_key, &snapshot.id).unwrap().is_none());
        assert!(db.candidate(&r.scope_key, &candidate.id).unwrap().is_none());
        assert!(db.save_candidate(&candidate, &|| false).is_err());
        assert!(db.freeze_snapshot(&snapshot, &|| false).is_err());
        fn scan(dir: &Path, needle: &[u8]) {
            for entry in fs::read_dir(dir).unwrap() {
                let p = entry.unwrap().path();
                if p.is_dir() {
                    scan(&p, needle);
                } else {
                    assert!(
                        !fs::read(&p)
                            .unwrap()
                            .windows(needle.len())
                            .any(|w| w == needle),
                        "residual in {p:?}"
                    );
                }
            }
        }
        scan(home.path(), text.as_bytes());
    }
}

#[test]
fn g11_direct_language_and_admission_golden_cases() {
    let home = tempfile::tempdir().unwrap();
    let path = tempfile::tempdir().unwrap();
    let policy = policy::effective_memory_policy(home.path(), "project");
    for (id, input, accepted) in [
        ("cn", "记住架构评审需要附上证据", true),
        ("en", "Remember that reviews include evidence", true),
        ("progress", "Remember PR #327 is merged", false),
        ("tmp", "记住临时路径 /tmp/worktrees/task", false),
    ] {
        let clause = proposal::explicit_clause(input).unwrap();
        let result = proposal::propose(
            home.path(),
            path.path(),
            &policy,
            id,
            input,
            &json!({"kind":"project_preference","text":clause}),
        );
        assert_eq!(result.is_ok(), accepted, "{id}");
        if let Ok(result) = result {
            assert_eq!(result["learned"]["scopeKey"], "project:project");
        }
    }
}

#[test]
fn worker_uses_only_matching_project_versions_and_rechecks_revocation() {
    for published in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let path = tempfile::tempdir().unwrap();
        if published {
            migration::migrate_rc46(home.path(), &|_| Ok(())).unwrap();
        }
        let policy = policy::effective_memory_policy(home.path(), "ws");
        let mut refs = Vec::new();
        for (i, text) in [
            "验证设备密钥轮换流程",
            "Use a release checklist",
            "验证设备密钥的备份位置",
        ]
        .into_iter()
        .enumerate()
        {
            let res = proposal::propose(
                home.path(),
                path.path(),
                &policy,
                &format!("input{i}"),
                text,
                &json!({"kind":"procedure","text":text}),
            )
            .unwrap();
            refs.push(serde_json::from_value::<MemoryRef>(res["learned"].clone()).unwrap());
        }
        let other = policy::effective_memory_policy(home.path(), "elsewhere");
        proposal::propose(
            home.path(),
            path.path(),
            &other,
            "otherinput",
            "验证设备密钥 private",
            &json!({"kind":"procedure","text":"验证设备密钥 private"}),
        )
        .unwrap();
        let (id, _) = worker::freeze(
            home.path(),
            "ws",
            path.path(),
            "设备密钥",
            "plan",
            "session",
        )
        .unwrap()
        .unwrap();
        let load = || worker::resolve(home.path(), "ws", path.path(), "plan", "session", &id);
        let (_, wire) = load().unwrap();
        assert!(wire.contains("验证设备密钥"));
        assert!(wire.len() <= 800);
        assert!(!wire.contains("release") && !wire.contains("private"));
        assert!(
            worker::resolve(home.path(), "ws", path.path(), "another", "session", &id).is_err()
        );
        let db = migration::open_memory_governance(home.path()).unwrap();
        db.revoke(
            &refs[0],
            peer_protocol::memory::MemoryErrorCode::Revoked,
            "manual",
            &|| false,
        )
        .unwrap();
        assert!(load().is_err());
    }
}

#[test]
fn consolidation_preserves_sources_marks_low_value_and_retries_without_duplicate_proposals() {
    let home = tempfile::tempdir().unwrap();
    let path = tempfile::tempdir().unwrap();
    let policy = policy::effective_memory_policy(home.path(), "ws");
    let store = MemoryStore::new(home.path());
    let file = store.project_file("ws").unwrap();
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let mut lines = String::new();
    for (id, expiry, pinned) in [
        ("duplicate1", None, false),
        ("duplicate2", None, true),
        ("expired", Some("2026-01-02"), false),
    ] {
        let v = json!({"id":id,"scope":"project","workspaceId":"ws","kind":"fact","trust":"stated","sourceRefs":[format!("source-{id}")],"createdAt":"2026-01-01T00:00:00Z","updatedAt":"2026-01-01T00:00:00Z","status":"active","topicKey":"release.checks","topicValue":"backup","text":"Release checks require a backup","useCount":0,"importance":1,"pinned":pinned,"expiresAt":expiry});
        lines.push_str(&v.to_string());
        lines.push('\n');
    }
    fs::write(file, lines).unwrap();
    let now = parse_iso_ms("2026-12-01T00:00:00Z").unwrap();
    let run = || consolidate::run(home.path(), path.path(), &policy, now, true).unwrap();
    let first = run();
    assert_eq!(first["expired"], 1);
    assert_eq!(first["proposed"], 2);
    assert_eq!(run()["proposed"], 0);
    assert_eq!(store.get(Some("ws"), "expired").unwrap().status, "expired");
    assert_eq!(
        store.get(Some("ws"), "duplicate2").unwrap().status,
        "active"
    );
    let db = migration::open_memory_governance(home.path()).unwrap();
    let scope = MemoryScopeKey::project("ws").unwrap();
    let proposals = db
        .candidate_ids(
            &scope,
            peer_store::memory_governance::CandidateState::Pending,
            10,
        )
        .unwrap();
    let merged = proposals
        .iter()
        .map(|id| db.candidate(&scope, id).unwrap().unwrap())
        .find(|p| p.refs.len() == 2)
        .unwrap();
    assert_eq!(
        merged.payload.unwrap()["sources"],
        json!([["source-duplicate1"], ["source-duplicate2"]])
    );
}

#[test]
fn published_index_rebuilds_after_corruption_and_rehashes_changed_files() {
    let home = tempfile::tempdir().unwrap();
    let path = tempfile::tempdir().unwrap();
    migration::migrate_rc46(home.path(), &|_| Ok(())).unwrap();
    let p = policy::effective_memory_policy(home.path(), "ws");
    let text = "Review the application logs before any rotation";
    let result=proposal::propose(home.path(),path.path(),&p,"anchor",text,&json!({"kind":"procedure","text":text,"tags":["maintainer"],"applicability":{"paths":["crates/worker"]}})).unwrap();
    let reference: MemoryRef = serde_json::from_value(result["learned"].clone()).unwrap();
    let search = |q: &str| search::published(home.path(), path.path(), &p, q, 8, false).unwrap();
    let current = || {
        proposal::refs_current(
            home.path(),
            "ws",
            path.path(),
            std::slice::from_ref(&reference),
        )
    };
    {
        #[cfg(unix)]
        let initializer = fs::File::open(home.path().join("project-runtime")).unwrap();
        #[cfg(unix)]
        fs2::FileExt::try_lock_exclusive(&initializer).unwrap();
        assert!(
            current(),
            "a published reference must survive initializer contention"
        );
    }
    assert_eq!(search("maintainer")[0]["reference"], json!(reference));
    assert_eq!(search("crates/worker/task.rs")[0]["id"], reference.id);
    let root = home.path().join("projects/ws/memory");
    let file = root.join("topics").join(format!("{}.md", reference.id));
    let previous_mtime = topic_mtime_for_same_tick_edit(&file);
    fs::write(root.join("topic-search.sqlite"), b"broken index").unwrap();
    assert_eq!(search("rotation")[0]["reference"], json!(reference));
    let edited = fs::read_to_string(&file)
        .unwrap()
        .replace("rotation", "revision");
    fs::write(&file, edited).unwrap();
    fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(previous_mtime)
        .unwrap();
    assert!(search("rotation").is_empty());
    assert!(
        !current(),
        "same-tick edits must still revoke the old reference"
    );
    assert_ne!(
        search("revision")[0]["revision"],
        reference.revision.as_str()
    );
}

fn topic_mtime_for_same_tick_edit(path: &Path) -> std::time::SystemTime {
    #[cfg(windows)]
    {
        // Keep the fixture inside the racy window independent of runner speed.
        // Windows does not expose ctime through stable standard-library metadata.
        let mtime = std::time::SystemTime::now() + Duration::from_secs(30);
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
    }
    fs::metadata(path).unwrap().modified().unwrap()
}

#[test]
fn memory_management_reads_share_the_policy_generation_without_admitting_stale_settings() {
    use policy::PolicyGate;

    let home = tempfile::tempdir().unwrap();
    let settings = home.path().join("settings.json");
    fs::write(&settings, br#"{"memory":{"enabled":true}}"#).unwrap();
    let (first, before) = PolicyGate::open_read(home.path(), "ws").unwrap();
    let (second, parallel) = PolicyGate::open_read(home.path(), "ws").unwrap();
    assert!(before.use_memory);
    assert_eq!(parallel.policy_epoch, before.policy_epoch);
    assert!(matches!(
        peer_store::memory_migration_io::MemoryMigrationLock::acquire(
            &home.path().join("project-runtime/memory-policy")
        ),
        Err(peer_store::StoreError::LockBusy)
    ));
    drop((first, second));

    fs::write(&settings, br#"{"memory":{"enabled":false}}"#).unwrap();
    let (_read, after) = PolicyGate::open_read(home.path(), "ws").unwrap();
    assert!(!after.use_memory);
    assert!(after.policy_epoch > before.policy_epoch);
}

#[test]
fn published_500_topics_cold_rebuild_and_hot_lookup() {
    let _stress = crate::STORAGE_BENCHMARK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    use peer_protocol::memory::{MemoryKind, MemoryStatus, MemoryTrust};
    use peer_store::memory_markdown::{MemoryFrontmatter, MemoryMarkdown};
    let home = tempfile::tempdir().unwrap();
    let path = tempfile::tempdir().unwrap();
    migration::migrate_rc46(home.path(), &|_| Ok(())).unwrap();
    let policy = policy::effective_memory_policy(home.path(), "ws");
    let topics = home.path().join("projects/ws/memory/topics");
    fs::create_dir_all(&topics).unwrap();
    #[cfg(windows)]
    // Sample a historical corpus outside the coarse timestamp window, even
    // when the runner assigned the same timestamp to the bulk fixture writes.
    // The same-tick test below explicitly exercises the opposite edge.
    let historical_mtime = std::time::SystemTime::now() - Duration::from_secs(60);
    for n in 0..500 {
        let m = MemoryFrontmatter {
            id: format!("topic{n}"),
            title: format!("运行手册 component{n}"),
            kind: MemoryKind::Procedure,
            trust: MemoryTrust::Stated,
            status: MemoryStatus::Active,
            pinned: false,
            updated_at: "2026-01-01T00:00:00Z".into(),
            expires_at: None,
            anchors: vec![],
            details: Default::default(),
        };
        let file = topics.join(format!("{n}.md"));
        fs::write(
            &file,
            MemoryMarkdown::encode(&m, &format!("组件 component{n} should use bounded retries"))
                .unwrap(),
        )
        .unwrap();
        #[cfg(windows)]
        fs::File::options()
            .write(true)
            .open(file)
            .unwrap()
            .set_modified(historical_mtime)
            .unwrap();
    }
    let find = |n| {
        search::published(
            home.path(),
            path.path(),
            &policy,
            &format!("component{n}"),
            8,
            false,
        )
        .unwrap()
    };
    let start = Instant::now();
    assert_eq!(find(42)[0]["id"], "topic42");
    let cold = start.elapsed();
    let mut times = vec![];
    for n in (0..20).map(|n| n * 17) {
        let start = Instant::now();
        assert_eq!(find(n)[0]["id"], format!("topic{n}"));
        times.push(start.elapsed());
    }
    times.sort();
    let p95 = times[18];
    eprintln!(
        "G12 Published N=500 cold={cold:?} hot p95={p95:?} min={:?} median={:?} max={:?}",
        times[0], times[10], times[19]
    );
    assert!(
        p95 < Duration::from_millis(50),
        "Published warm p95={p95:?}"
    );
    assert!(cold < Duration::from_secs(10), "Published cold={cold:?}");

    // Editing a non-hit to duplicate a hit's ID must invalidate the warm
    // manifest even if filename, size and last-write time are preserved.
    let other = topics.join("43.md");
    let modified = topic_mtime_for_same_tick_edit(&other);
    assert_eq!(find(42)[0]["id"], "topic42");
    let original = fs::read_to_string(&other).unwrap();
    fs::write(&other, original.replace("topic43", "topic42")).unwrap();
    fs::File::options()
        .write(true)
        .open(&other)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    assert!(find(42).is_empty());
    fs::write(&other, &original).unwrap();
    assert_eq!(find(42)[0]["id"], "topic42");
    let duplicate = topics.join("another-topic.md");
    fs::write(&duplicate, original.replace("topic43", "topic42")).unwrap();
    assert!(find(42).is_empty());
    fs::remove_file(duplicate).unwrap();
    assert_eq!(find(42)[0]["id"], "topic42");
}

#[test]
fn g13_migrated_archive_guide_and_revoked_setting_are_erased() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let ws = crate::ProjectRegistry::new(home.path())
        .register(project.path().to_str().unwrap(), None)
        .unwrap()
        .workspace_id;
    let legacy = policy::effective_memory_policy(home.path(), &ws);
    let text = "Inspect orchid backup manifests before migration";
    let saved = proposal::propose(
        home.path(),
        project.path(),
        &legacy,
        "source-orchid",
        text,
        &json!({"kind":"procedure","text":text}),
    )
    .unwrap();
    let original: MemoryRef = serde_json::from_value(saved["learned"].clone()).unwrap();
    migration::migrate_rc46(home.path(), &|_| Ok(())).unwrap();
    let archive = home
        .path()
        .join(format!("projects/{ws}/memory/_legacy/rc46/items.jsonl"));
    assert!(fs::metadata(&archive).unwrap().permissions().readonly());
    assert!(fs::read_to_string(&archive).unwrap().contains(text));
    let policy = policy::effective_memory_policy(home.path(), &ws);
    let db = migration::open_memory_governance(home.path()).unwrap();
    let source = peer_store::memory_markdown::MemoryMarkdown::open(
        home.path(),
        original.scope_key.clone(),
        Some(project.path()),
        &db,
    )
    .unwrap();
    let doc = source.read_topic(&original.id, None, 0).unwrap();
    let reference = doc.reference;
    db.revoke(
        &reference,
        peer_protocol::memory::MemoryErrorCode::Revoked,
        "manual-revoke",
        &|| false,
    )
    .unwrap();
    let rows = managed::records(
        home.path(),
        project.path(),
        &policy,
        &json!({"includeInactive":true}),
    )
    .unwrap();
    assert!(rows.iter().any(|row| row["id"] == reference.id
        && row["status"] == "forgotten"
        && row["text"] != text));
    purge::run(
        home.path(),
        project.path(),
        &policy,
        &json!({"id":reference.id,"expectedRevision":reference.revision,"confirmed":true}),
    )
    .unwrap();
    assert!(source.stored_identity(&reference.id).unwrap().is_none());
    assert!(fs::metadata(&archive).unwrap().permissions().readonly());
    fn scan(dir: &Path, needles: &[&str]) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                scan(&path, needles);
            } else {
                let bytes = fs::read(&path).unwrap();
                for needle in needles {
                    assert!(
                        !bytes.windows(needle.len()).any(|w| w == needle.as_bytes()),
                        "residue {needle} at {path:?}"
                    );
                }
            }
        }
    }
    scan(home.path(), &[text, &reference.id]);
    assert_eq!(
        migration::memory_root_status(home.path()),
        migration::MemoryRootStatus::Published
    );
}

#[test]
fn purge_matches_typed_identity_and_preserves_unrelated_active_rows() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let store = MemoryStore::new(home.path());
    let file = store.project_file("ws").unwrap();
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let mut rows = String::new();
    for (id, text) in [("active", "Erase this rule"), ("other", "Keep this rule")] {
        let row = json!({"id":id,"scope":"project","workspaceId":"ws","kind":"procedure",
            "text":text,"trust":"stated","status":"active","sourceRefs":[format!("source-{id}")],
            "createdAt":"2026-01-01T00:00:00Z","updatedAt":"2026-01-01T00:00:00Z"});
        rows.push_str(&row.to_string());
        rows.push('\n');
    }
    fs::write(file, rows).unwrap();
    let policy = policy::effective_memory_policy(home.path(), "ws");
    let target = store.get(Some("ws"), "active").unwrap();
    let reference = crate::matter::memory::legacy_ref(&target).unwrap();
    purge::run(
        home.path(),
        project.path(),
        &policy,
        &json!({"id":"active",
        "expectedRevision":reference.revision,"confirmed":true}),
    )
    .unwrap();
    assert!(store.get(Some("ws"), "active").is_none());
    assert_eq!(
        store.get(Some("ws"), "other").unwrap().text,
        "Keep this rule"
    );
}

#[test]
fn legacy_drawer_reads_ten_thousand_rows_with_governance_already_initialized() {
    let _stress = crate::STORAGE_BENCHMARK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let home = tempfile::tempdir().unwrap();
    let db = migration::open_memory_governance(home.path()).unwrap();
    let rows = (0..10_000).map(|n| serde_json::from_value::<MemoryItem>(json!({
        "id":format!("rc-memory-{n}"),"workspaceId":"ws","scope":"project","kind":"fact",
        "text":format!("Synthetic memory {n}"),"status":"active","trust":"verified",
        "sourceRefs":[format!("fixture-{n}")],"createdAt":"2026-01-01T00:00:00Z","updatedAt":"2026-01-01T00:00:00Z"
    })).unwrap()).collect::<Vec<_>>();
    let reference = crate::matter::memory::legacy_ref(&rows[0]).unwrap();
    db.record_attribution(&reference, "turn-one", "auto_injected", 100)
        .unwrap();
    db.record_attribution(&reference, "turn-one", "cited", 101)
        .unwrap();
    db.record_attribution(&reference, "turn-two", "user_corrected", 102)
        .unwrap();
    let (_gate, policy) = policy::PolicyGate::open_read(home.path(), "ws").unwrap();
    let runtime = home.path().join("project-runtime");
    let _initialization =
        peer_store::memory_migration_io::MemoryMigrationLock::acquire(&runtime).unwrap();
    let start = Instant::now();
    let page = managed::legacy_reply_rows(home.path(), rows, &json!({})).unwrap();
    let elapsed = start.elapsed();
    assert_eq!(page.len(), 10_000);
    assert_eq!(page[0]["useCount"], 1);
    assert_eq!(page[0]["correctionCount"], 1);
    assert_eq!(
        review::list(home.path(), &policy).unwrap()["pendingCount"],
        0
    );
    eprintln!("Initialized Legacy drawer N=10000 elapsed={elapsed:?}");
    assert!(elapsed < Duration::from_secs(3), "drawer took {elapsed:?}");
}

#[test]
fn candidate_listing_does_not_initialize_a_legacy_governance_store() {
    let home = tempfile::tempdir().unwrap();
    let (_gate, policy) = policy::PolicyGate::open_read(home.path(), "ws").unwrap();
    let runtime = home.path().join("project-runtime");
    assert_eq!(
        review::list(home.path(), &policy).unwrap(),
        json!({"ok":true,"pendingCount":0,"candidates":[]})
    );
    assert!(!runtime.join("memory-governance.sqlite").exists());
    let key = runtime.join("memory-purge.key");
    assert!(!key.exists());
    fs::write(&key, [1; 32]).unwrap();
    assert_eq!(
        review::list(home.path(), &policy).unwrap_err().code,
        "memory_governance_unavailable"
    );
}

#[test]
fn health_count_includes_reviewable_candidates_beyond_the_first_page() {
    let _stress = crate::STORAGE_BENCHMARK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    use peer_store::memory_governance::{CandidateChannel, CandidateRecord, CandidateState};
    let home = tempfile::tempdir().unwrap();
    let db = migration::open_memory_governance(home.path()).unwrap();
    let scope = MemoryScopeKey::project("ws").unwrap();
    for n in 0..131 {
        let record = CandidateRecord {
            scope: scope.clone(),
            id: format!("proposal-{n}"),
            revision: 1,
            user_key: "local-user".into(),
            preference_key: Some(format!("pref-{n}")),
            channel: CandidateChannel::Preference,
            state: if n == 130 {
                CandidateState::Paused
            } else {
                CandidateState::Pending
            },
            payload: Some(json!({"sourceKind":"explicit_promotion","text":"Use short examples"})),
            refs: vec![],
            created_ms: n,
            updated_ms: n,
        };
        db.save_candidate(&record, &|| false).unwrap();
    }
    let policy = policy::effective_memory_policy(home.path(), "ws");
    let result = review::list(home.path(), &policy).unwrap();
    assert_eq!(result["pendingCount"], 130);
    assert_eq!(result["candidates"].as_array().unwrap().len(), 128);
}

#[test]
fn published_proposals_supersede_only_the_matching_topic() {
    let home = tempfile::tempdir().unwrap();
    let path = tempfile::tempdir().unwrap();
    migration::migrate_rc46(home.path(), &|_| Ok(())).unwrap();
    let policy = policy::effective_memory_policy(home.path(), "lab");
    let add = |key: &str, value: &str, text: &str| {
        proposal::propose(
            home.path(),
            path.path(),
            &policy,
            &format!("input-{value}"),
            text,
            &json!({"kind":"fact","text":text,"topicKey":key,"topicValue":value}),
        )
        .unwrap()
    };
    let first = add("qa-build", "arm64", "QA build target is arm64.");
    let color = add("qa-color", "blue", "QA color is blue.");
    let next = add("qa-build", "x86", "QA build target is x86.");
    assert_eq!(
        add("qa-build", "x86", "QA build target is x86.")["noop"],
        true
    );
    let active = |result: &Value| {
        proposal::refs_current(
            home.path(),
            "lab",
            path.path(),
            &[serde_json::from_value(result["learned"].clone()).unwrap()],
        )
    };
    assert!(!active(&first));
    assert!(active(&color));
    assert!(active(&next));
    let narrow = "QA build target is s390.";
    let pending = proposal::propose(home.path(),path.path(),&policy,"input-s390",narrow,
        &json!({"kind":"fact","text":narrow,"topicKey":"qa-build","topicValue":"s390","applicability":{"paths":["src"]}})).unwrap();
    assert_eq!(pending["state"], "pending", "{pending}");
    assert_eq!(
        review::list(home.path(), &policy).unwrap()["candidates"][0]["id"],
        pending["candidateId"]
    );
    assert!(active(&next));
}
