use super::{importer::*, legacy_archive::*, *};
use std::{fs, io::Write, time::Instant};
fn reg(w: &str) -> Registration {
    Registration {
        logical_conversation_id: id(),
        legacy_scope: None,
        scope: ArchiveScope {
            workspace_id: w.into(),
            bot_id: w.into(),
        },
        chain: vec!["root".into(), "h".into(), "h2".into()],
        siblings: ["a".into(), "b".into()].into(),
        threads: [("m".into(), "M".into())].into(),
    }
}
fn sample(dir: &Path, w: &str, n: usize) -> Result<SnapshotSource> {
    use ArchiveRecordKind::*;
    let r = reg(w);
    let mut files = vec![];
    for (kind, c, parent) in [
        (Root, "root", None),
        (H, "h", Some("root")),
        (H, "h2", Some("h")),
        (Sibling, "b", None),
        (Sibling, "a", None),
        (MatterThread, "M", None),
        (Worker, "worker", None),
        (GroupChat, "group", None),
        (Detached, "detached", None),
    ] {
        let path = dir.join(format!("{w}-{c}"));
        let mut buf = std::io::BufWriter::new(fs::File::create(&path)?);
        for i in 0..if c == "root" { n } else { 1 } {
            writeln!(
                buf,
                "{}",
                json!({"id":if i==0{"shared".to_string()}else{i.to_string()},"message_created_at_utc_ms":100+i,"original_ordinal":i,"text":c})
            )?;
        }
        buf.flush()?;
        files.push(SourceFile {
            ordinal_base: 0,
            scope: r.scope.clone(),
            bound_to: Some(r.scope.clone()),
            kind,
            conversation: c.into(),
            parent: parent.map(String::from),
            physical_id: format!("{w}-{c}"),
            path,
            generation: 1,
            legacy_key: if c == "M" { "m".into() } else { c.into() },
            summary: "citation".into(),
            expected_digest: None,
        });
    }
    let mut alias = files[1].clone();
    alias.legacy_key = "manifest".into();
    files.push(alias);
    Ok(SnapshotSource {
        database: None,
        registrations: vec![r],
        files,
    })
}
fn options() -> ImportOptions {
    ImportOptions {
        max_segment_messages: 1024,
        batch_budget: None,
        now_ms: 100,
    }
}
#[test]
fn r08_migration_and_perf() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("isolated");
    let src = sample(tmp.path(), "w", 66668)?;
    let mut opt = options();
    opt.batch_budget = Some(1);
    assert!(!import_snapshot(&src, &root, &opt)?.complete);
    opt.batch_budget = None;
    assert!(import_snapshot(&src, &root, &opt)?.complete);
    assert_eq!(import_snapshot(&src, &root, &opt)?.segments_written, 0);
    let l = src.registrations[0].logical_conversation_id.clone();
    let k = MatterKernelV10::open_isolated(&root)?;
    let report = k.verify_shadow(&src)?.remove(0);
    assert_eq!(report.business_diff, 0, "{report:?}");
    assert!(!report.quarantined());
    println!(
        "R08 source={} mapped={} alias={} archive={} unknown={} business_diff={}",
        report.source_total,
        report.mapped,
        report.alias,
        report.archive,
        report.unknown,
        report.business_diff
    );
    for cold in [true, false] {
        let mut samples = vec![];
        let mut bytes = 0;
        let mut opened = 0;
        for _ in 0..20 {
            let fresh = if cold {
                Some(MatterKernelV10 {
                    root: root.clone(),
                    _guard: Some(cutover::writer_guard(&root)?),
                    db: upgrade::connect(&root.join("candidate.sqlite"))?,
                    _active: None,
                })
            } else {
                None
            };
            let reader = fresh.as_ref().unwrap_or(&k);
            let start = Instant::now();
            let page = reader.read_logical_timeline_page("w", &l, None, 50)?;
            samples.push(start.elapsed().as_micros());
            assert_eq!(page.messages.len(), 50);
            assert_eq!(page.messages[49]["seq"], 66672);
            assert!(page.segments_opened_count <= 2);
            bytes = page.bytes_read;
            opened = page.segments_opened_count;
        }
        samples.sort();
        println!(
            "R08 count=66672 fresh_connection={cold} p50={}us p95={}us bytes={bytes} opened={opened}",
            samples[9], samples[18]
        );
    }
    Ok(())
}
fn remove_readonly_archived(path: &std::path::Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        #[allow(clippy::permissions_set_readonly_false)]
        {
            let mut perms = fs::metadata(path)?.permissions();
            perms.set_readonly(false);
            fs::set_permissions(path, perms)?;
        }
    }
    fs::remove_file(path)
}

#[test]
fn r08_deterministic_siblings_and_legacy_archive() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut src = sample(tmp.path(), "w", 1)?;
    let scope = reg("w").scope;
    let digest = file_digest(&src.files[3].path)?;
    let mut baseline = None;
    for i in 0..3 {
        src.files.rotate_left(3);
        let root = tmp.path().join(i.to_string());
        let opt = options();
        import_snapshot(&src, &root, &opt)?;
        let mut resumed = src.clone();
        resumed.registrations[0].logical_conversation_id = id();
        assert_eq!(import_snapshot(&resumed, &root, &opt)?.segments_written, 0);
        let k = MatterKernelV10::open_isolated(&root)?;
        assert!(!k.verify_shadow(&resumed)?[0].quarantined());
        let logical = &src.registrations[0].logical_conversation_id;
        for source in ["root", "h", "h2"] {
            assert!(k.proves_legacy_principal("w", "w", logical, source)?);
        }
        for source in ["a", "b", "unregistered"] {
            assert!(!k.proves_legacy_principal("w", "w", logical, source)?);
        }
        assert!(!k.proves_legacy_principal("w", "other", logical, "root")?);
        assert!(!k.proves_legacy_principal("w", "w", "other", "root")?);
        let page = k.read_logical_timeline_page(
            "w",
            &src.registrations[0].logical_conversation_id,
            None,
            10,
        )?;
        assert_eq!(page.messages.len(), 5);
        for (i, c) in ["a", "b", "h", "h2", "root"].iter().enumerate() {
            let msg = &page.messages[i];
            assert_eq!(msg["seq"], i + 1);
            assert_eq!(
                msg["payload"]["source"]["source_legacy_conversation_id"],
                *c
            );
            let LegacyAnchorResolution::Resolved {
                seq,
                deterministic_message_id,
                source_provenance,
                ..
            } = k.resolve_legacy_anchor("w", "w", c, "shared", Some(0))?
            else {
                panic!()
            };
            assert_eq!(seq, i as i64 + 1);
            assert_eq!(deterministic_message_id, msg["id"]);
            assert_eq!(source_provenance, msg["payload"]["source"]);
        }
        assert_eq!(
            baseline.get_or_insert(page.messages.clone()),
            &page.messages
        );
        let dir = root.join("legacy_archive");
        assert!(fs::read_to_string(dir.join("retention.json"))?.contains(&digest));
        let a = open_read_only(&dir).unwrap();
        assert_eq!(
            a.read_legacy_matter_thread(&scope, "m", None, None, 1)
                .unwrap()
                .messages[0]["text"],
            "M"
        );
        assert!(matches!(
            a.read_legacy_matter_thread(&reg("other").scope, "m", None, None, 1),
            Err(ArchiveError::Unauthorized)
        ));
        let entry = a
            .locate_archived_artifact(&scope, ArchiveRecordKind::MatterThread, "m")
            .unwrap();
        remove_readonly_archived(&dir.join(&entry.digest))?;
        assert!(matches!(
            a.read_legacy_matter_thread(&scope, "m", None, None, 1),
            Err(ArchiveError::HistoricalSourceUnavailable { .. })
        ));
    }
    assert_eq!(file_digest(&tmp.path().join("w-b"))?, digest);
    Ok(())
}
#[test]
fn r08_local_quarantine() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("isolated");
    let mut src = sample(tmp.path(), "ok", 1)?;
    let bad = sample(tmp.path(), "bad", 1)?;
    fs::write(&bad.files[3].path, b"{\"id\":\"bad\"}\n")?;
    for i in 0..3 {
        let mut f = bad.files[4].clone();
        f.legacy_key = format!("excluded-{i}");
        f.physical_id = f.legacy_key.clone();
        f.bound_to = match i {
            0 => None,
            1 => Some(reg("foreign").scope),
            _ => Some(ArchiveScope {
                workspace_id: "bad".into(),
                bot_id: "foreign".into(),
            }),
        };
        src.files.push(f);
    }
    src.files.extend(bad.files);
    src.registrations.extend(bad.registrations);
    import_snapshot(&src, &root, &options())?;
    let mut k = MatterKernelV10::open_isolated(&root)?;
    for report in k.verify_and_mark(&src, 200)? {
        let w = &report.workspace_id;
        assert_eq!(report.business_diff, 0, "{report:?}");
        assert_eq!(report.quarantined(), w == "bad");
        if w == "bad" {
            assert_eq!(report.unknown, 2);
            assert!(k.db.prepare("SELECT 1 FROM data_migration_markers WHERE workspace_id=? AND state='quarantined' AND source LIKE '%workspace_id%'")?.exists([w])?);
            let snapshot =
                k.read_bot_projection_snapshot(w, w, src.logical(&reg(w).scope)?, None, 32)?;
            assert_eq!(snapshot.quarantine_reasons, ["legacy_unknown"]);
            assert_eq!(
                k.read_logical_timeline_page(w, src.logical(&reg(w).scope)?, None, 32)?
                    .messages
                    .len(),
                4
            );
            assert_eq!(
                k.resolve_legacy_anchor(w, w, "b", "shared", None)?,
                LegacyAnchorResolution::QuarantinedUnknown
            );
        }
        let s = k.acquire_or_renew_workspace_lease(w, "owner", Some(1), 200, 1000)?;
        assert_eq!(
            k.set_workspace_mode(w, "owner", s.generation, 201, WorkspaceMode::Active)
                .is_ok(),
            w == "ok"
        );
        let snap = k.read_bot_projection_snapshot(w, w, src.logical(&reg(w).scope)?, None, 10)?;
        assert_eq!(snap.writer_mode == WorkspaceMode::Paused, w == "bad");
    }
    fs::write(&src.files[0].path, b"{}\n")?;
    assert!(matches!(
        import_snapshot(&src, &root, &options()),
        Err(Error::DigestConflict)
    ));
    Ok(())
}
#[test]
fn r08_cutover_and_rollback() -> Result<()> {
    use cutover::*;
    for scenario in 0..6 {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let db = crate::matter::MatterStore::new(root)
            .connect(true)
            .unwrap()
            .unwrap();
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
            9
        );
        drop(db);
        let runtime = root.join("project-runtime");
        let root = runtime.as_path();
        let path = root.join("matters.sqlite");
        let mut src = sample(tmp.path(), "source", 1)?;
        src.database = Some(path.clone());
        import_snapshot(&src, root, &options())?;
        let mut k = MatterKernelV10::open_isolated(root)?;
        assert!(!k.verify_and_mark(&src, 90)?[0].quarantined());
        assert!(Cutover::acquire(root).is_err());
        drop(k);
        if scenario == 5 {
            Connection::open(&path)?.execute("INSERT INTO matter_numbers VALUES('late',1)", [])?;
            assert!(matches!(
                Cutover::acquire(root)?.prepare(100),
                Err(Error::DigestConflict)
            ));
            continue;
        }
        let legacy = crate::matter::MatterStore::new(tmp.path());
        let guard = legacy.connect(false).unwrap().unwrap();
        assert!(Cutover::acquire(root).is_err());
        drop(guard);
        let c = Cutover::acquire(root)?;
        assert!(legacy.connect(true).is_err());
        let old = Connection::open(&path)?;
        old.execute_batch("BEGIN IMMEDIATE")?;
        assert!(c.prepare(100).is_err());
        drop(old);
        c.prepare(100)?;
        let old = Connection::open(&path)?;
        old.execute_batch("BEGIN IMMEDIATE")?;
        assert!(c.install().is_err());
        drop(old);
        drop(c);
        let c = Cutover::acquire(root)?;
        assert_eq!(c.recover()?, Phase::Prepared);
        if scenario == 0 {
            assert_eq!(c.rollback(EffectAudit::ProvenEmpty)?, Phase::Restored);
            continue;
        }
        if scenario == 1 {
            fs::rename(root.join("candidate.sqlite"), &path)?;
            assert_eq!(c.recover()?, Phase::Installed)
        } else {
            assert_eq!(c.install()?, Phase::Installed)
        }
        drop(c);
        assert!(matches!(
            legacy.connect(true),
            Err(crate::matter::MatterStoreError::Schema {
                found: 10 | 11,
                supported: 9
            })
        ));
        let c = Cutover::acquire(root)?;
        let live = super::MatterKernelV10::open_live(tmp.path());
        assert!(live.is_err()); // exclusive guard is still held
        let installed =
            Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        assert!(
            installed
                .prepare(
                    "SELECT 1 FROM workspace_writer WHERE workspace_id='source' AND mode='active'"
                )?
                .exists([])?
        );
        drop(installed);
        if scenario == 3 {
            let db = upgrade::connect(&path)?;
            db.execute(
                "INSERT INTO workspace_writer VALUES('w',1,'x',100,'active',1)",
                [],
            )?;
        }
        let phase = c.rollback(if scenario == 4 {
            EffectAudit::ChangedOrUnknown
        } else {
            EffectAudit::ProvenEmpty
        })?;
        if scenario >= 3 {
            assert_eq!(phase, Phase::Frozen);
            assert!(
                !upgrade::connect(&path)?
                    .prepare("SELECT 1 FROM workspace_writer WHERE mode='active'")?
                    .exists([])?
            )
        } else {
            assert_eq!(phase, Phase::Restored);
            assert_eq!(file_digest(&path)?, file_digest(&root.join("v9.backup"))?)
        }
    }
    Ok(())
}
#[test]
fn r02_alias_proof() -> Result<()> {
    use alias_proof::*;
    let x = json!({"workspace":"w","bot":"w","matter":"58","session":"s","epoch":1,"attempt":1,"briefRevision":2,"verificationRevision":3,"verification":"rejected","startedAt":1,"endedAt":10,"updatedAt":18,"resultRevision":18,"taskHead":"abc","base":"base","outcome":"completed","reportDigest":"report","commits":["abc"],"evidence":["proof"]});
    let mut y = x.clone();
    y["updatedAt"] = json!(20);
    y["resultRevision"] = json!(20);
    y["liveIsolationLost"] = json!(true);
    let p = json!({"first":{"execution":x,"seq":18,"outbox":246,"wake":{"activity":18,"matter":"58","outbox":246,"turn":"t"},"reply":{"matter":"58","turn":"t","id":"reply","summary":"failed"},"card":{"matter":"58","outbox":246,"conversation":"h","ordinal":0,"segment":12868,"replyMessageId":"reply","summary":"failed","id":"card"}},"second":{"execution":y,"seq":20,"outbox":247,"validReplies":[],"audit":["MODEL_UNAVAILABLE","MODEL_UNAVAILABLE","MODEL_UNAVAILABLE",{},"unknown","notice.sent"]},"gc":{"kind":"worktree_gc","matter":"58","seq":19,"at":19,"taskHead":"abc","base":"base","codeChanged":false,"discard":false},"completeInterval":true,"between":[{"kind":"foreground_input","executed":false,"changedTask":false}],"gates":[9,11],"qa":[59,60]});
    replay_round_52(&p)?;
    let digest = hash(p.to_string().as_bytes());
    assert_eq!(
        prove_maintenance_alias(&p),
        AliasDecision::Canonical {
            canonical: 246,
            alias: 247
        }
    );
    assert_eq!(digest, hash(p.to_string().as_bytes()));
    for (pointer, value) in [
        ("/gc", Value::Null),
        ("/second/execution/epoch", json!(2)),
        ("/second/execution/reportDigest", json!("other")),
        ("/second/execution/endedAt", json!(11)),
        ("/between/0/changedTask", json!(true)),
        ("/second/execution/commits", json!(["abc", "new"])),
        ("/second/validReplies", json!([{"id":"other"}])),
        ("/first/reply/turn", json!("wrong")),
    ] {
        let mut altered = p.clone();
        *altered.pointer_mut(pointer).unwrap() = value;
        assert_eq!(
            prove_maintenance_alias(&altered),
            AliasDecision::Unknown,
            "{pointer}"
        );
    }
    Ok(())
}

fn replay_round_52(p: &Value) -> Result<()> {
    use crate::matter::{MATTER_DATABASE, MatterStore, tests::document};
    let home = tempfile::tempdir()?;
    let mut src = sample(home.path(), "w", 1)?;
    let db = MatterStore::new(home.path())
        .connect(true)
        .unwrap()
        .unwrap();
    let mut doc = document("review");
    doc["briefRevision"] = json!(2);
    doc["activeRunId"] = json!("s");
    db.execute("INSERT INTO matters(matter_id,scope,number,document,activity_seq) VALUES('58','w',58,?,20)",[doc.to_string()])?;
    db.execute_batch("INSERT INTO matter_numbers VALUES('w',58);INSERT INTO matter_session_owners VALUES('w','s','58');INSERT INTO matter_contracts VALUES('w','s','{}','digest');")?;
    let run = json!({"role":"worker","state":"completed","executionMode":"write","briefRevision":2,"attemptNo":1,"startedAt":"1970-01-01T00:00:00.001Z","endedAt":"1970-01-01T00:00:00.010Z"});
    db.execute("INSERT INTO matter_runs(matter_id,scope,session_id,follow_up_epoch,document) VALUES('58','w','s',1,?)",[run.to_string()])?;
    for (seq, kind, payload) in [
        (9, "decision_asked", json!({"question":"continue?"})),
        (11, "decision_answered", json!({"answer":"yes"})),
        (18, "run_settled", p["first"]["execution"].clone()),
        (19, "comment", p["gc"].clone()),
        (20, "run_settled", p["second"]["execution"].clone()),
    ] {
        db.execute("INSERT INTO matter_activities VALUES(?,'58',?,?,'host','',?,'op','1970-01-01T00:00:00.020Z',NULL)",params![seq.to_string(),seq,kind,payload.to_string()])?;
    }
    for (id, seq, body) in [
        (246, "18", &p["first"]["wake"]),
        (247, "20", &p["second"]["audit"]),
    ] {
        db.execute(
            "INSERT INTO matter_outbox VALUES(?,'58',?,'wake','settled',?)",
            params![id, seq, body.to_string()],
        )?;
    }
    src.database = Some(home.path().join(MATTER_DATABASE));
    src.registrations[0].threads = [("58".into(), "M".into())].into();
    src.files[5].legacy_key = "58".into();
    fs::write(&src.files[5].path, format!("{}\n", p["first"]["reply"]))?;
    fs::write(
        &src.files[1].path,
        format!(
            "{}\n",
            json!({"id":"card","original_ordinal":0,"message_created_at_utc_ms":100,"card":p["first"]["card"]})
        ),
    )?;
    let mut q = json!({"eventId":"q","workId":"work","session":"s","epoch":1,"attempt":1,"matter":"58","kind":"question","sourceSeq":59,"at":9,"body":"question"});
    let mut journal = format!("{q}\n");
    q["eventId"] = json!("a");
    q["replyTo"] = json!("q");
    q["sourceSeq"] = json!(60);
    q["kind"] = json!("answer");
    q["body"] = json!("answer");
    journal.push_str(&format!("{q}\n"));
    for (kind, key, body) in [
        (ArchiveRecordKind::AliasEvidence, "proof", format!("{p}\n")),
        (ArchiveRecordKind::Journal, "journal", journal),
        (
            ArchiveRecordKind::Queue,
            "queue",
            format!(
                "{}\n",
                json!({"conversationKind":"direct","inputId":"input","inputRef":"ref","at":12,"state":"unexecuted"})
            ),
        ),
    ] {
        let mut f = src.files[0].clone();
        f.kind = kind;
        f.path = home.path().join(key);
        f.legacy_key = key.into();
        f.physical_id = key.into();
        fs::write(&f.path, body)?;
        src.files.push(f)
    }
    let root = home.path().join("candidate");
    import_snapshot(&src, &root, &options())?;
    let k = MatterKernelV10::open_isolated(&root)?;
    let report = k.verify_shadow(&src)?.remove(0);
    assert!(!report.quarantined(), "{report:?}");
    assert_eq!(report.unobserved, 1);
    assert_eq!(report.recoverable_inputs, 1);
    let snap = k.read_bot_projection_snapshot(
        "w",
        "w",
        &src.registrations[0].logical_conversation_id.clone(),
        None,
        10,
    )?;
    assert_eq!(snap.results.len(), 1);
    let result = &snap.results[0];
    assert_eq!(result.execution_outcome, "completed");
    assert_eq!(result.verification_status, "rejected");
    assert_eq!(result.finalization_status, "completed");
    assert_eq!(result.timeline_delivery_status, "acked");
    assert_eq!(snap.activities.len(), 4);
    assert_eq!(snap.mailbox.len(), 2);
    assert_eq!(snap.mailbox[0].reply_to_seq, Some(1));
    let audit:String=k.db.query_row("SELECT proof_json FROM legacy_map WHERE kind='wake' AND old_key='247' AND disposition='alias'",[],|r|r.get(0))?;
    assert_eq!(
        serde_json::from_str::<Value>(&audit)?["payload"],
        p["second"]["audit"]
    );
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
        9
    );
    Ok(())
}

#[test]
fn r08_registered_workspace_and_bot_scopes() -> Result<()> {
    use crate::matter::{MATTER_DATABASE, MatterStore, tests::document};
    for mode in ["shared", "bot", "explicit", "single", "ambiguous"] {
        let home = tempfile::tempdir()?;
        let dir = home.path();
        let root = dir.join("candidate");
        let db = MatterStore::new(dir).connect(true).unwrap().unwrap();
        let mut src = SnapshotSource {
            database: Some(dir.join(MATTER_DATABASE)),
            registrations: vec![],
            files: vec![],
        };
        let w = "ws-real";
        for (i, bot) in ["bot-alpha", "bot-beta"].iter().copied().enumerate() {
            if mode == "single" && i == 1 {
                break;
            }
            let mut data = sample(dir, bot, 1)?;
            let mut reg = data.registrations.remove(0);
            reg.scope.workspace_id = w.into();
            let key = match mode {
                "bot" => bot,
                "explicit" => {
                    reg.legacy_scope = Some(format!("key-{i}"));
                    reg.legacy_scope.as_deref().unwrap()
                }
                _ => w,
            };
            let mut doc = document(bot);
            if mode == "shared" {
                doc["ownerBotId"] = json!(bot)
            }
            db.execute(
                "INSERT INTO matters(matter_id,scope,number,document) VALUES(?,?,?,?)",
                params![bot, key, i + 1, doc.to_string()],
            )?;
            db.execute("INSERT INTO matter_numbers VALUES(?,?) ON CONFLICT(scope) DO UPDATE SET last_number=excluded.last_number",params![key,i+1])?;
            for mut f in data.files {
                f.scope = reg.scope.clone();
                f.bound_to = Some(f.scope.clone());
                src.files.push(f)
            }
            src.registrations.push(reg);
        }
        import_snapshot(&src, &root, &options())?;
        let mut k = MatterKernelV10::open_isolated(&root)?;
        let reports = k.verify_and_mark(&src, 120)?;
        assert_eq!(reports.len(), 1);
        let report = &reports[0];
        assert_eq!(report.workspace_id, w);
        assert!(
            !k.db
                .prepare("SELECT 1 FROM logical_conversations WHERE bot_id=workspace_id")?
                .exists([])?
        );
        if mode == "ambiguous" {
            assert!(report.quarantined());
            assert_eq!(report.unknown, 2);
            assert!(report.matters.is_empty());
            assert_eq!(
                k.workspace_writer_state(w)?.unwrap().mode,
                WorkspaceMode::Paused
            );
            assert!(
                k.db.prepare("SELECT 1 FROM data_migration_markers WHERE state='quarantined'")?
                    .exists([])?
            );
            continue;
        }
        assert_eq!(report.business_diff, 0, "{mode} {report:?}");
        assert!(!report.quarantined());
        let mut anchors = std::collections::HashSet::new();
        for reg in &src.registrations {
            let bot = &reg.scope.bot_id;
            let l = reg.logical_conversation_id.clone();
            let snap = k.read_bot_projection_snapshot(w, bot, &l, None, 10)?;
            assert_eq!(snap.matters.len(), 1);
            assert_eq!(&snap.matters[0].matter_id, bot);
            assert_eq!(&snap.matters[0].owner_bot_id, bot);
            assert_eq!(
                k.read_logical_timeline_page(w, &l, None, 10)?
                    .messages
                    .len(),
                5
            );
            let LegacyAnchorResolution::Resolved {
                logical_conversation_id,
                deterministic_message_id,
                ..
            } = k.resolve_legacy_anchor(w, bot, "a", "shared", Some(0))?
            else {
                panic!()
            };
            assert_eq!(logical_conversation_id, l);
            assert!(anchors.insert(deterministic_message_id));
        }
    }
    Ok(())
}
#[test]
fn r08_retryable_failure_and_epoch_local_journal() -> Result<()> {
    use crate::matter::{MATTER_DATABASE, MatterStore, tests::document};
    let home = tempfile::tempdir()?;
    let dir = home.path();
    let mut src = sample(dir, "w", 1)?;
    let db = MatterStore::new(dir).connect(true).unwrap().unwrap();
    src.database = Some(dir.join(MATTER_DATABASE));
    db.execute(
        "INSERT INTO matters(matter_id,scope,number,document) VALUES('m','w',1,?)",
        [document("work").to_string()],
    )?;
    db.execute_batch("INSERT INTO matter_numbers VALUES('w',1);INSERT INTO matter_session_owners VALUES('w','s','m');INSERT INTO matter_contracts VALUES('w','s','{}','digest');")?;
    let mut journal = String::new();
    for epoch in [1, 2] {
        db.execute("INSERT INTO matter_runs(matter_id,scope,session_id,follow_up_epoch,document) VALUES('m','w','s',?,?)",params![epoch,json!({"role":"worker","state":"running","executionMode":"write"}).to_string()])?;
        for seq in [1, 2] {
            journal.push_str(&format!("{}\n",json!({"eventId":seq.to_string(),"workId":"work","session":"s","epoch":epoch,"attempt":1,"matter":"m","kind":"notice","sourceSeq":seq,"at":9})));
        }
    }
    let mut queue = String::new();
    for state in ["failed", "unknown"] {
        queue.push_str(&format!("{}\n",json!({"conversationKind":"direct","inputId":state,"inputRef":"ref","at":12,"state":state,"retryable":true})));
    }
    for (kind, key, body) in [
        (ArchiveRecordKind::Journal, "journal", journal),
        (ArchiveRecordKind::Queue, "queue", queue),
    ] {
        let mut f = src.files[0].clone();
        f.kind = kind;
        f.path = dir.join(key);
        f.legacy_key = key.into();
        f.physical_id = key.into();
        fs::write(&f.path, body)?;
        src.files.push(f)
    }
    let root = dir.join("candidate");
    import_snapshot(&src, &root, &options())?;
    let k = MatterKernelV10::open_isolated(&root)?;
    let snap = k.read_bot_projection_snapshot(
        "w",
        "w",
        &src.registrations[0].logical_conversation_id.clone(),
        None,
        10,
    )?;
    assert_eq!(snap.attempts.len(), 2);
    for a in snap.attempts {
        assert_eq!(a.retryable, i64::from(a.input_id == "failed"));
    }
    let mut mail = snap
        .mailbox
        .iter()
        .map(|m| (m.epoch, m.seq))
        .collect::<Vec<_>>();
    mail.sort();
    assert_eq!(mail, [(1, 1), (1, 2), (2, 1), (2, 2)]);
    Ok(())
}

#[test]
fn live_database_guard_and_maintenance() -> Result<()> {
    let home = tempfile::tempdir()?;
    let k = MatterKernelV10::open_live(home.path())?;
    let root = home.path().join("project-runtime");
    assert!(!root.join("candidate.sqlite").exists());
    assert!(cutover::Cutover::acquire(&root).is_err());
    let maintenance = MaintenanceWriter::open_live(home.path())?;
    drop(k);
    assert!(cutover::Cutover::acquire(&root).is_err());
    drop(maintenance);
    let exclusive = cutover::Cutover::acquire(&root)?;
    assert!(MatterKernelV10::open_live(home.path()).is_err());
    drop(exclusive);
    let k = MatterKernelV10::open_live(home.path())?;
    version(&k.db)?;
    assert!(matches!(
        crate::matter::MatterStore::new(home.path()).connect(true),
        Err(crate::matter::MatterStoreError::Schema {
            found: 10 | 11,
            supported: 9
        })
    ));
    Ok(())
}

#[test]
fn unknown_outbox_kind_blocks_candidate_publication() -> Result<()> {
    use crate::matter::{MATTER_DATABASE, MatterStore, tests::document};
    let home = tempfile::tempdir()?;
    let db = MatterStore::new(home.path())
        .connect(true)
        .unwrap()
        .unwrap();
    db.execute(
        "INSERT INTO matters(matter_id,scope,number,document,activity_seq) VALUES('58','w',58,?,1)",
        [document("review").to_string()],
    )?;
    db.execute_batch("INSERT INTO matter_activities VALUES('a','58',1,'comment','host','','{}','op','1970-01-01T00:00:00.020Z',NULL);
        INSERT INTO matter_outbox VALUES(1,'58','a','other_effect','settled','{}')")?;
    // The ordinary opener reads only the main-file header. Seal this fixture at v9.
    db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")?;
    drop(db);
    let source = home.path().join(MATTER_DATABASE);
    let candidate = home.path().join("candidate.sqlite");
    assert!(
        matches!(upgrade_v9_to_v10_candidate(Some(&source), &candidate), Err(Error::UnknownOutboxKind(kind)) if kind == "other_effect")
    );
    assert!(!candidate.exists());
    assert!(matches!(
        MatterKernelV10::open_live(home.path()),
        Err(Error::Version(9))
    ));
    Ok(())
}

#[test]
fn legacy_effects_separate_memory_control_and_timeline() -> Result<()> {
    use crate::matter::{MATTER_DATABASE, MatterStore, tests::document};
    let home = tempfile::tempdir()?;
    let mut src = sample(home.path(), "w", 1)?;
    let db = MatterStore::new(home.path())
        .connect(true)
        .unwrap()
        .unwrap();
    db.execute(
        "INSERT INTO matters(matter_id,scope,number,document,activity_seq) VALUES('m','w',1,?,1)",
        [document("review").to_string()],
    )?;
    db.execute_batch("INSERT INTO matter_activities VALUES('a','m',1,'comment','host','','{}','op','1970-01-01T00:00:00.020Z',NULL);
      INSERT INTO matter_outbox VALUES(1,'m','a','memory_delivery_candidate','pending','{}'),
      (2,'m','a','dispatch_run','dispatched','{}'),(3,'m','a','stop_run','pending','{}'),
      (4,'m','a','emit_delivery_light_card','pending','{}')")?;
    drop(db);
    src.database = Some(home.path().join(MATTER_DATABASE));
    let root = home.path().join("candidate");
    for _ in 0..2 {
        import_snapshot(&src, &root, &options())?;
        let k = MatterKernelV10::open_isolated(&root)?;
        for (sql, n) in [
            (
                "SELECT count(*) FROM memory_delivery_candidates WHERE activity_id='a' AND state='pending'",
                1,
            ),
            (
                "SELECT count(*) FROM control_operations WHERE principal='legacy-migration' AND state IN ('pending','unknown')",
                2,
            ),
            (
                "SELECT count(*) FROM timeline_outbox WHERE entity_kind='legacy_receipt' AND state='pending'",
                1,
            ),
            ("SELECT count(*) FROM legacy_map WHERE kind='wake'", 0),
            ("SELECT count(*) FROM worker_mailbox", 0),
        ] {
            assert_eq!(k.db.query_row(sql, [], |r| r.get::<_, i64>(0))?, n, "{sql}");
        }
        let report = k.verify_shadow(&src)?.remove(0);
        assert!(report.quarantined());
        assert_eq!(report.unknown, 2);
        assert_eq!(report.business_diff, 0, "{report:?}");
    }
    Ok(())
}

#[test]
fn real_rotated_history_preserves_ordinals_and_archive_paging() -> Result<()> {
    use crate::{files, segments};
    let home = tempfile::tempdir()?;
    let dir = home.path().join("conversations");
    fs::create_dir(&dir)?;
    let mut r = reg("w");
    r.chain.truncate(1);
    r.siblings.clear();
    let mut sources = vec![];
    for (c, kind, key) in [
        ("root", ArchiveRecordKind::Root, "root"),
        ("M", ArchiveRecordKind::MatterThread, "m"),
    ] {
        let base = dir.join(format!("{c}.jsonl"));
        let mut log = fs::File::create(&base)?;
        for i in 0..2000 {
            writeln!(
                log,
                "{}",
                json!({"id":i.to_string(),"message_created_at_utc_ms":100})
            )?;
        }
        drop(log);
        let digest = file_digest(&base)?;
        segments::append(
            &base,
            2000,
            &files::identity(&base).unwrap(),
            b"{\"id\":\"last\",\"message_created_at_utc_ms\":100}\n",
            None,
        )
        .unwrap();
        sources.extend(conversation_sources(home.path(), &r, c, kind, None, key)?);
        assert_eq!(digest, file_digest(&base)?);
    }
    sources.reverse();
    let root = home.path().join("candidate");
    let src = SnapshotSource {
        database: None,
        registrations: vec![r.clone()],
        files: sources,
    };
    assert!(import_snapshot(&src, &root, &options())?.complete);
    let k = MatterKernelV10::open_isolated(&root)?;
    let report = k.verify_shadow(&src)?.remove(0);
    assert!(!report.quarantined(), "{report:?}");
    assert_eq!(report.alias, 1);
    let page = k.read_logical_timeline_page("w", &r.logical_conversation_id, None, 2)?;
    assert_eq!(page.messages.last().unwrap()["seq"], 2001);
    let archive = root.join("legacy_archive");
    let reader = open_read_only(&archive).unwrap();
    let page = reader
        .read_legacy_matter_thread(&r.scope, "m", None, Some(1999), 1)
        .unwrap();
    assert_eq!(page.messages[0]["id"], "1999");
    assert_eq!(page.next_cursor, Some(2000));
    let tail = reader
        .read_legacy_matter_thread(&r.scope, "m", None, page.next_cursor, 1)
        .unwrap();
    assert_eq!(tail.messages[0]["id"], "last");
    assert_eq!(tail.next_cursor, None);
    remove_readonly_archived(&archive.join(file_digest(&dir.join("M/active.jsonl"))?))?;
    assert!(matches!(
        reader.read_legacy_matter_thread(&r.scope, "m", None, None, 1),
        Err(ArchiveError::HistoricalSourceUnavailable { .. })
    ));
    Ok(())
}

#[test]
fn offline_isolation_is_required_and_held_through_verification() -> Result<()> {
    use crate::matter::{MATTER_DATABASE, MatterStore};
    use cutover::*;
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let root = home.join("project-runtime");
    let legacy = MatterStore::new(&home);
    drop(legacy.connect(true).unwrap());
    let live = home.join(MATTER_DATABASE);
    let snapshot = || -> Result<std::collections::BTreeMap<_, _>> {
        fs::read_dir(&root)?
            .map(|item| {
                let e = item?;
                Ok((e.file_name(), fs::read(e.path())?))
            })
            .collect()
    };
    let bytes = snapshot()?;
    assert!(matches!(
        MatterKernelV10::service_guard(&home),
        Err(Error::Version(0..=9))
    ));
    assert!(matches!(
        MaintenanceWriter::open_live(&home),
        Err(Error::Version(0..=9))
    ));
    for (d, c, l) in [
        (false, true, true),
        (true, false, true),
        (true, true, false),
    ] {
        assert!(matches!(
            OfflineIsolation::acquire(&home, d, c, l),
            Err(Error::Fenced)
        ));
    }
    assert_eq!(bytes, snapshot()?);
    let running = lock_daemon_lifetime(&home)?;
    assert!(OfflineIsolation::acquire(&home, true, true, true).is_err());
    drop(running);
    let read = legacy.connect(false).unwrap();
    assert!(OfflineIsolation::acquire(&home, true, true, true).is_err());
    drop(read);
    let offline = OfflineIsolation::acquire(&home, true, true, true)?;
    assert!(lock_daemon_lifetime(&home).is_err());
    assert!(legacy.connect(false).is_err());
    let mut src = sample(&home, "w", 3)?;
    src.database = Some(live);
    assert_eq!(offline.migrate(&src, 100)?, Phase::Installed);
    assert!(MatterKernelV10::service_guard(&home).is_err());
    assert!(root.join("v9.backup").metadata()?.permissions().readonly());
    assert!(root.join("cutover-manifest.json").is_file());
    assert!(root.join("legacy_archive/catalog.json").is_file());
    drop(offline);
    let service = MatterKernelV10::service_guard(&home)?;
    assert!(Cutover::acquire(&root).is_err());
    let kernel = MatterKernelV10::open_live(&home)?;
    assert_eq!(
        kernel.db.query_row(
            "SELECT mode FROM workspace_writer WHERE workspace_id='w'",
            [],
            |r| r.get::<_, String>(0)
        )?,
        "active"
    );
    drop(kernel);
    drop(service);
    Cutover::acquire(&root)?;
    Ok(())
}

/// On POSIX an unguarded binary can retain the old inode even after an
/// atomic replacement. Demonstrate why clean() alone cannot grant isolation.
#[cfg(unix)]
#[test]
fn late_legacy_opener_can_commit_after_last_clean_check() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let live = tmp.path().join("matters.sqlite");
    let candidate = tmp.path().join("candidate.sqlite");
    for (path, version) in [(&live, 9), (&candidate, 10)] {
        let db = Connection::open(path)?;
        db.execute_batch(&format!("PRAGMA journal_mode=WAL;PRAGMA user_version={version};CREATE TABLE data_{version}(i INTEGER);"))?;
        assert_eq!(
            db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r
                .get::<_, i64>(0))?,
            0
        );
    }
    let digest = file_digest(&live)?;
    cutover::clean(&live)?;
    assert_eq!(file_digest(&live)?, digest);
    let old = Connection::open(&live)?;
    assert_eq!(
        old.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
        9
    );
    fs::rename(candidate, &live)?;
    assert_eq!(old.execute("INSERT INTO data_9 VALUES(7)", [])?, 1);
    assert!(live.with_extension("sqlite-wal").is_file());
    Ok(())
}

#[test]
fn r08_indexed_question_survives_long_history_and_queued_answer() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("isolated");
    let src = sample(tmp.path(), "w", 1)?;
    let l = &src.registrations[0].logical_conversation_id;
    let mut file = fs::File::create(&src.files[0].path)?;
    for n in 0..125 {
        let mut m = json!({"id":format!("msg-{n}"),"message_created_at_utc_ms":200+n,"original_ordinal":n,"kind":"system_card","role":"assistant","content":"background"});
        if n == 0 {
            m["kind"] = json!("agent_reply");
            m["question"] = json!({"text":"Confirm?"});
        }
        writeln!(file, "{m}")?;
    }
    drop(file);
    let mut opt = options();
    opt.max_segment_messages = 20;
    import_snapshot(&src, &root, &opt)?;
    let mut k = MatterKernelV10::open_isolated(&root)?;
    let page = k.read_directory_window("w", "w", l)?;
    assert_eq!(page.messages.len(), 101);
    assert_eq!(
        page.messages[0]["payload"]["message"]["question"]["text"],
        "Confirm?"
    );
    assert!(page.segments_opened_count <= 6);
    let q = page.messages[0]["id"].as_str().unwrap();
    assert!(k.read_directory_window("w", "other", l).is_err());
    k.db.execute(
        "UPDATE workspace_writer SET mode='active' WHERE workspace_id='w'",
        [],
    )?;
    k.admit_foreground(ForegroundSubmission {
        workspace: "w",
        bot: "w",
        logical: l,
        generation: 0,
        input: "answer",
        text: "yes",
        question: Some(q),
        admission: None,
        now: 1000,
    })?;
    assert_eq!(k.read_directory_window("w", "w", l)?.messages.len(), 100);
    k.db.execute(
        "UPDATE timeline_outbox SET payload_digest='bad' WHERE deterministic_message_id=?",
        [q],
    )?;
    assert!(matches!(
        k.read_directory_window("w", "w", l),
        Err(Error::DigestConflict)
    ));
    Ok(())
}

#[test]
fn r08_real_queue_cursor_never_proves_delivery_or_authorizes_hidden_input() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut src = sample(dir.path(), "w", 1)?;
    let mut body = String::new();
    for id in ["executed", "retry", "hidden", "abandoned", "pending"] {
        let mut v = json!({"workspaceId":"w","inputId":id,"surface":"desktop","text":"private-fixture-body","createdAt":"2026-12-02T00:00:00Z"});
        if id == "hidden" {
            v["threadTarget"] = json!({"kind":"matter","matterId":"m"});
        }
        body.push_str(&format!("{v}\n"));
    }
    let cursor = json!({"inputId":"executed","executedInputId":"executed","abandonedInputIds":["abandoned"],"explicitRetries":{"retry":"explicit"}});
    for (kind, key, data) in [
        (ArchiveRecordKind::Queue, "input-queue.jsonl", body),
        (
            ArchiveRecordKind::Cursor,
            "input-cursor.json",
            cursor.to_string(),
        ),
    ] {
        let mut f = src.files[0].clone();
        f.kind = kind;
        f.path = dir.path().join(key);
        f.legacy_key = key.into();
        f.physical_id = key.into();
        fs::write(&f.path, data)?;
        src.files.push(f);
    }
    let root = dir.path().join("candidate");
    import_snapshot(&src, &root, &options())?;
    let k = MatterKernelV10::open_isolated(&root)?;
    let report = k.verify_shadow(&src)?;
    assert!(report[0].quarantined());
    assert_eq!(report[0].unknown, 3);
    let count = |sql: &str| k.db.query_row(sql, [], |r| r.get::<_, i64>(0));
    assert_eq!(count("SELECT count(*) FROM turn_attempts")?, 2);
    assert_eq!(
        count(
            "SELECT count(*) FROM turn_attempts WHERE input_id='abandoned' AND state='cancelled'"
        )?,
        1
    );
    assert_eq!(
        count(
            "SELECT count(*) FROM turn_attempts WHERE input_id='pending' AND state='failed' AND retryable=1"
        )?,
        1
    );
    assert_eq!(
        count("SELECT count(*) FROM legacy_map WHERE proof_json LIKE '%private-fixture-body%'")?,
        0
    );
    Ok(())
}

#[test]
fn w4_readonly_upgrade_idempotence_and_rejection() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let db = crate::matter::MatterStore::new(tmp.path())
        .connect(true)
        .unwrap()
        .unwrap();
    db.execute("INSERT INTO matter_numbers VALUES('fixture',42)", [])?;
    db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")?;
    drop(db);
    let source = tmp.path().join("project-runtime/matters.sqlite");
    let original = fs::read(&source)?;
    let permissions = fs::metadata(&source)?.permissions();
    let mut locked = permissions.clone();
    locked.set_readonly(true);
    fs::set_permissions(&source, locked)?;
    let target = tmp.path().join("candidate");
    upgrade_v9_to_v10_candidate(Some(&source), &target)?;
    let candidate = fs::read(&target)?;
    assert!(upgrade_v9_to_v10_candidate(Some(&source), &target).is_err());
    assert_eq!(candidate, fs::read(&target)?);
    let retry = tmp.path().join("retry");
    upgrade_v9_to_v10_candidate(Some(&source), &retry)?;
    for path in [target, retry] {
        let db = upgrade::connect(&path)?;
        upgrade::validate_full(&db)?;
        assert_eq!(
            db.query_row("SELECT * FROM matter_numbers", [], |r| r.get::<_, i64>(1))?,
            42
        );
        assert_eq!(
            db.query_row("SELECT COUNT(*) FROM schema_migrations", [], |r| r
                .get::<_, i64>(0))?,
            1
        );
    }
    assert_eq!(original, fs::read(&source)?);
    fs::set_permissions(&source, permissions)?;
    for version in [0, 12] {
        let bad = tmp.path().join(format!("bad-{version}"));
        if version == 0 {
            fs::write(&bad, b"not sqlite")?;
        } else {
            Connection::open(&bad)?.execute_batch("PRAGMA user_version=12")?;
        }
        let before = fs::read(&bad)?;
        let output = tmp.path().join("rejected");
        assert!(upgrade_v9_to_v10_candidate(Some(&bad), &output).is_err());
        assert!(!output.exists());
        assert_eq!(before, fs::read(&bad)?);
        assert_eq!(original, fs::read(&source)?);
    }
    Ok(())
}

#[test]
fn w4_cutover_process_exit_replay() -> Result<()> {
    use cutover::*;
    const KEY: &str = "PEER_W4_EXIT_AFTER_RENAME";
    if let Some(path) = std::env::var_os(KEY) {
        let root = Path::new(&path);
        let guard = Cutover::acquire(root)?;
        guard.prepare(100)?;
        fs::rename(root.join("candidate.sqlite"), root.join("matters.sqlite"))?;
        // No destructors, no manifest update. Parent reopens the actual files.
        std::process::exit(73);
    }
    let tmp = tempfile::tempdir()?;
    drop(
        crate::matter::MatterStore::new(tmp.path())
            .connect(true)
            .unwrap()
            .unwrap(),
    );
    let root = tmp.path().join("project-runtime");
    let path = root.join("matters.sqlite");
    let mut src = sample(tmp.path(), "source", 1)?;
    src.database = Some(path.clone());
    import_snapshot(&src, &root, &options())?;
    let mut k = MatterKernelV10::open_isolated(&root)?;
    assert!(!k.verify_and_mark(&src, 90)?[0].quarantined());
    drop(k);
    let status = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            concat!(module_path!(), "::w4_cutover_process_exit_replay")
                .split_once("::")
                .unwrap()
                .1,
        ])
        .env(KEY, &root)
        .status()?;
    assert_eq!(status.code(), Some(73));
    let backup = fs::read(root.join("v9.backup"))?;
    for _ in 0..2 {
        let c = Cutover::acquire(&root)?;
        assert_eq!(c.recover()?, Phase::Installed);
        assert_eq!(fs::read(root.join("v9.backup"))?, backup);
        assert!(c.install().is_err());
    }
    let c = Cutover::acquire(&root)?;
    assert_eq!(c.rollback(EffectAudit::ProvenEmpty)?, Phase::Restored);
    assert_eq!(fs::read(path)?, backup);
    Ok(())
}
