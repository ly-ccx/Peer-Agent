#![forbid(unsafe_code)]
use chrono::Utc;
use peer_project_agent::routines::RoutineService;
use rusqlite::Connection;
use serde_json::{Value, json};

fn reordered(value: Value) -> Value {
    Value::Object(
        value
            .as_object()
            .unwrap()
            .iter()
            .rev()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    )
}

#[test]
fn semantic_routine_compatibility_replay_preserves_original_and_revision() {
    let home = tempfile::tempdir().unwrap();
    let service = || RoutineService::new(home.path());
    let now = Utc::now();
    let request = json!({"operationId":"o","definition":{"name":"demo","prompt":"demo","workspacePath":home.path(),"schedule":{"kind":"once","at":"2035-01-01T00:00:00Z"},"extra":[{"a":1,"b":2},3]}});
    let submit = |q: &Value| service().create_compatibility(q, now);
    let first = submit(&request).unwrap();
    let db = Connection::open(home.path().join("routines/routines.sqlite")).unwrap();
    let raw = || {
        db.query_row("SELECT data FROM operation", [], |r| r.get::<_, String>(0))
            .unwrap()
    };
    let original = raw();
    let mut nested = request.clone();
    nested["definition"]["schedule"] = reordered(nested["definition"]["schedule"].clone());
    let mut inside = request.clone();
    inside["definition"]["extra"][0] = reordered(inside["definition"]["extra"][0].clone());
    for q in [request.clone(), reordered(request.clone()), nested, inside] {
        assert_eq!(submit(&q).unwrap(), first);
    }
    for extra in [
        json!([3,{"a":1,"b":2}]),
        json!([{"a":1.0,"b":2},3]),
        json!([{"a":1,"b":2,"c":null},3]),
        json!([{"a":1,"b":9},3]),
    ] {
        let mut q = request.clone();
        q["definition"]["extra"] = extra;
        assert_eq!(submit(&q).unwrap_err().code, "OPERATION_ID_CONFLICT");
    }
    assert_eq!(raw(), original);
    let id = &first["routine"]["id"];
    let update = json!({"operationId":"u","routineId":id,"expectedRevision":1,"patch":{"name":"changed","prompt":"new"}});
    let r = service().update_compatibility(&update, now).unwrap();
    assert_eq!(
        r,
        service()
            .update_compatibility(&reordered(update), now)
            .unwrap()
    );
    let toggle = json!({"operationId":"t","routineId":id,"enabled":false,"expectedRevision":2});
    let receipt = service().mutate("toggle", &toggle, now).unwrap();
    assert_eq!(receipt["routine"]["revision"], 3);
    assert_eq!(
        service()
            .mutate("toggle", &reordered(toggle.clone()), now)
            .unwrap(),
        receipt
    );
    let mut changed = toggle.clone();
    changed["enabled"] = json!(true);
    assert_eq!(
        service().mutate("toggle", &changed, now).unwrap_err().code,
        "OPERATION_ID_CONFLICT"
    );
    let mut other = toggle;
    other["routineId"] = json!("other");
    assert_ne!(
        service().mutate("toggle", &other, now).unwrap_err().code,
        "OPERATION_ID_CONFLICT"
    );
    let counts=db.query_row("SELECT (SELECT count(*) FROM routine),(SELECT count(*) FROM operation),(SELECT count(*) FROM run)",[],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?))).unwrap();
    assert_eq!(counts, (1, 3, 0));
}

#[test]
fn semantic_pause_rejects_incomplete_or_wrong_generation_receipts() {
    let home = tempfile::tempdir().unwrap();
    let service = RoutineService::new(home.path());
    let q = json!({"operationId":"op","paused":true,"extra":u64::MAX});
    let first = service.set_runtime_paused(&q).unwrap();
    let db = Connection::open(home.path().join("routines/routines.sqlite")).unwrap();
    let raw: String = db
        .query_row("SELECT data FROM operation", [], |r| r.get(0))
        .unwrap();
    let original: Value = serde_json::from_str(&raw).unwrap();
    let fp = &original["fingerprint"];
    for bad in [
        json!({"fingerprint":fp}),
        json!({"fingerprint":fp,"receipt":{"ok":true}}),
        json!({"fingerprint":fp,"receipt":null}),
        json!({"fingerprint":fp.as_str().unwrap().replace(":1:",":2:"),"receipt":first}),
        json!({"fingerprint":fp.as_str().unwrap().replace("routine","vault-approval"),"receipt":first}),
    ] {
        db.execute("UPDATE operation SET data=?", [bad.to_string()])
            .unwrap();
        assert_eq!(
            service.set_runtime_paused(&q).unwrap_err().code,
            "OPERATION_ID_CONFLICT"
        );
    }
    for bad in [raw.replacen('{', "{\"receipt\":null,", 1), "{".to_owned()] {
        db.execute("UPDATE operation SET data=?", [&bad]).unwrap();
        assert!(service.set_runtime_paused(&q).is_err());
        assert_eq!(
            db.query_row("SELECT data FROM operation", [], |r| r.get::<_, String>(0))
                .unwrap(),
            bad
        );
    }
    // Large integers used the fallback only for this existing legacy record.
    use sha2::{Digest, Sha256};
    let old = json!({"fingerprint":format!("{:x}",Sha256::digest(q.to_string())),"receipt":first});
    db.execute("UPDATE operation SET data=?", [old.to_string()])
        .unwrap();
    assert_eq!(service.set_runtime_paused(&q).unwrap(), first);
    assert_eq!(
        service.set_runtime_paused(&reordered(q)).unwrap_err().code,
        "OPERATION_ID_CONFLICT"
    );
}

#[test]
fn semantic_manual_run_and_live_cancel_are_not_reissued_after_restart() {
    use peer_protocol::routine::RoutineRunStatus;
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let host = peer_project_agent::NativeProjectHost::new(home.path(), "test", None).unwrap();
    let (bot, _) = host
        .bind_workspace(workspace.path(), Some("Owner"))
        .unwrap();
    let def = json!({"name":"Check","prompt":"Check status","targetKind":"bot","targetId":bot.workspace_id,
        "trigger":{"kind":"manual"},"enabled":true,"outputMode":"chat_only","misfirePolicy":"run_once_coalesced"});
    let service = || RoutineService::new(home.path());
    let now = Utc::now();
    let create = |v| {
        service()
            .create("new", serde_json::from_value(v).unwrap(), now)
            .unwrap()
    };
    let created = create(def.clone());
    assert_eq!(create(reordered(def)), created);
    let id = &created["routine"]["id"];
    let update = json!({"routineId":id,"operationId":"u","expectedRevision":1,"patch":{"name":"Edited","trigger":{"kind":"manual"}}});
    let mut reordered_update = reordered(update.clone());
    reordered_update["patch"] = reordered(update["patch"].clone());
    assert_eq!(
        service().mutate("update", &update, now).unwrap(),
        service().mutate("update", &reordered_update, now).unwrap()
    );
    let run = json!({"routineId":id,"operationId":"run","expectedRevision":2});
    let queued = service().run_now(&run, now).unwrap();
    assert_eq!(queued, service().run_now(&reordered(run), now).unwrap());
    let mut claimed = service().claim_queued(now).unwrap();
    assert_eq!(claimed.len(), 1);
    let mut run = claimed.pop().unwrap().run;
    run.status = RoutineRunStatus::Running;
    service().transition(&run, now).unwrap();
    let cancel = json!({"operationId":"cancel","runId":run.id});
    let mut notifications = 0;
    let first = service()
        .request_cancel_and_notify(&cancel, |id| {
            assert_eq!(id, run.id);
            notifications += 1;
        })
        .unwrap();
    let second = service()
        .request_cancel_and_notify(&reordered(cancel), |_| notifications += 1)
        .unwrap();
    assert_eq!(first, second);
    assert_eq!(notifications, 1);
    // Commit past the SQLite boundary, lose the live notification, then
    // restart. The receipt only describes the request, never its delivery.
    let lost = json!({"operationId":"interrupted","runId":run.id});
    let committed = service().request_cancel(&lost).unwrap();
    assert_eq!(committed["cancelLive"], true);
    service().recover().unwrap();
    assert_eq!(
        service()
            .request_cancel_and_notify(&lost, |_| notifications += 1)
            .unwrap(),
        committed
    );
    assert_eq!(notifications, 1);
    let recovered = service().get_run(&lost).unwrap();
    assert_eq!(recovered["item"]["status"], "blocked");
    assert_eq!(
        recovered["item"]["reason"],
        "ROUTINE_EXECUTION_REQUIRES_RECONCILIATION"
    );
    let delete =
        json!({"routineId":id,"operationId":"delete","expectedRevision":2,"confirmed":true});
    let deleted = service().mutate("delete", &delete, now).unwrap();
    assert_eq!(
        deleted,
        service().mutate("delete", &reordered(delete), now).unwrap()
    );
    let db = Connection::open(home.path().join("routines/routines.sqlite")).unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM run", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
}

#[test]
fn semantic_pause_concurrent_retries_only_commit_one_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let q = json!({"operationId":"retry","paused":true,"x":{"a":[1,2],"b":null}});
    let retry = reordered(q.clone());
    let (a, b) = std::thread::scope(|s| {
        let first = s.spawn(|| RoutineService::new(home).set_runtime_paused(&q));
        let second = s.spawn(|| RoutineService::new(home).set_runtime_paused(&retry));
        (
            first.join().unwrap().unwrap(),
            second.join().unwrap().unwrap(),
        )
    });
    assert_eq!(a, b);
    let db = Connection::open(home.join("routines/routines.sqlite")).unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM operation", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
}

#[test]
fn semantic_contradictions_in_well_shaped_legacy_receipts_are_not_success() {
    use sha2::{Digest, Sha256};
    let home = tempfile::tempdir().unwrap();
    let service = RoutineService::new(home.path());
    let now = Utc::now();
    let q = json!({"operationId":"legacy","definition":{"name":"Task","prompt":"Do","schedule":{"kind":"once","at":"2035-01-01T00:00:00Z"},"workspacePath":home.path()}});
    let first = service.create_compatibility(&q, now).unwrap();
    let db = Connection::open(home.path().join("routines/routines.sqlite")).unwrap();
    let fp = format!(
        "{:x}",
        Sha256::digest(peer_protocol::javascript_json_string(&q).unwrap())
    );
    let mut record = json!({"fingerprint":fp,"receipt":first});
    db.execute("UPDATE operation SET data=?", [record.to_string()])
        .unwrap();
    assert_eq!(service.create_compatibility(&q, now).unwrap(), first);
    for path in [
        "/definition/name",
        "/definition/prompt",
        "/routine/name",
        "/definition/schedule/at",
    ] {
        record["receipt"] = first.clone();
        *record["receipt"].pointer_mut(path).unwrap() = json!("corrupt");
        let raw = record.to_string();
        db.execute("UPDATE operation SET data=?", [&raw]).unwrap();
        assert_eq!(
            service.create_compatibility(&q, now).unwrap_err().code,
            "OPERATION_ID_CONFLICT"
        );
        assert_eq!(
            db.query_row("SELECT data FROM operation", [], |r| r.get::<_, String>(0))
                .unwrap(),
            raw
        );
    }
    let pause = json!({"operationId":"p","paused":false});
    let mut receipt = service.set_runtime_paused(&pause).unwrap();
    receipt["unknown"] = json!(true);
    db.execute("UPDATE operation SET data=json_set(data,'$.receipt',json(?)) WHERE json_type(data,'$.receipt.globallyPaused') IS NOT NULL",[receipt.to_string()]).unwrap();
    assert_eq!(
        service.set_runtime_paused(&pause).unwrap_err().code,
        "OPERATION_ID_CONFLICT"
    );
}

#[test]
fn semantic_compatibility_creation_rechecks_archival_target_and_diagnostic_after_reopen() {
    let home = tempfile::tempdir().unwrap();
    let now = Utc::now();
    let q = json!({"operationId":"t","definition":{"name":"sample","prompt":"test","workspacePath":home.path(),"extra":[1,2]}});
    let fresh = || RoutineService::new(home.path());
    let original = fresh().create_compatibility(&q, now).unwrap();
    assert_eq!(
        original["definition"]["diagnostic"],
        "LEGACY_TARGET_UNBOUND"
    );
    let db = Connection::open(home.path().join("routines/routines.sqlite")).unwrap();
    let stored = || {
        db.query_row("SELECT data FROM operation", [], |r| r.get::<_, String>(0))
            .unwrap()
    };
    let pristine = stored();
    let mut accepted = Vec::new();
    for (path, value) in [
        ("/routine/archived", json!(true)),
        ("/routine/targetId", json!("other")),
        (
            "/definition/diagnostic",
            json!("LEGACY_GRANT_REVIEW_REQUIRED"),
        ),
        ("/routine/enabled", json!(true)),
        ("/definition/status", json!("draft")),
        ("/definition/nextRunAt", json!("2030-01-01T00:00:00Z")),
        ("/routine/lastRunSummary", json!("invented")),
        ("/routine/revision", json!(2)),
        ("/definition/automationId", json!("other")),
        ("/definition/extra", Value::Null),
    ] {
        let mut record: Value = serde_json::from_str(&pristine).unwrap();
        *record["receipt"].pointer_mut(path).unwrap() = value;
        let changed = record.to_string();
        db.execute("UPDATE operation SET data=?", [&changed])
            .unwrap();
        match fresh().create_compatibility(&q, now) {
            Ok(_) => accepted.push(path),
            Err(err) => assert_eq!(err.code, "OPERATION_ID_CONFLICT"),
        }
        assert_eq!(stored(), changed);
    }
    db.execute("UPDATE operation SET data=?", [&pristine])
        .unwrap();
    assert_eq!(
        fresh().create_compatibility(&reordered(q), now).unwrap(),
        original
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM routine", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert!(accepted.is_empty(), "unexpected replay of {accepted:?}");
}

#[test]
fn semantic_compatibility_bound_projections_preserve_drafts_active_and_review_cases() {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let host = peer_project_agent::NativeProjectHost::new(home.path(), "test", None).unwrap();
    let (bot, _) = host
        .bind_workspace(workspace.path(), Some("Owner"))
        .unwrap();
    let path = workspace.path().canonicalize().unwrap();
    let now = Utc::now();
    for (op, diag) in [
        ("active", None),
        ("draft", None),
        ("grant", Some("LEGACY_GRANT_REVIEW_REQUIRED")),
        ("trigger", Some("LEGACY_TRIGGER_REVIEW_REQUIRED")),
    ] {
        let mut q = json!({"operationId":op,"definition":{"name":"demo","prompt":"task","enable":op!="draft","workspacePath":path,"schedule":{"kind":"once","timezone":"UTC","onceAt":"2035-01-01T00:00:00Z"},"grant":{"preset":"observe","workspacePath":path,"allowedCapabilityIds":[],"askCapabilityIds":[],"blockedCapabilityIds":[]},"budget":{"timeoutMs":20000},"extra":[{"x":1,"y":null}]}});
        if op == "trigger" {
            q["definition"]["schedule"] = Value::Null;
        }
        if op == "grant" {
            q["definition"]["grant"] = Value::Null;
        }
        let create = |req: &Value| {
            RoutineService::new(home.path())
                .create_compatibility(req, now)
                .unwrap()
        };
        let first = create(&q);
        assert_eq!(first["routine"]["targetId"], bot.workspace_id);
        assert_eq!(first["definition"]["diagnostic"].as_str(), diag);
        assert_eq!(first["routine"]["enabled"], op == "active");
        let update = json!({"operationId":format!("u-{op}"),"routineId":first["routine"]["id"],"expectedRevision":1,"patch":{"name":"edited","prompt":"do"}});
        let change = |req: &Value| {
            RoutineService::new(home.path())
                .update_compatibility(req, now)
                .unwrap()
        };
        let second = change(&update);
        assert_eq!(change(&reordered(update)), second);
        q["definition"]["extra"][0] = json!({"y":null,"x":1});
        assert_eq!(create(&q), first);
    }
}

// Each observation closes its connection before replay. Compare raw stored
// strings as well as the actual service reply, including on a second retry.
fn history(path: &std::path::Path) -> (Vec<(String, String)>, String, i64, i64) {
    let db = Connection::open(path).unwrap();
    let operations = db
        .prepare("SELECT operation_key,data FROM operation ORDER BY operation_key")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    db.query_row(
        "SELECT data,(SELECT count(*) FROM run),(SELECT count(*) FROM settings)
         FROM routine WHERE (SELECT count(*) FROM routine)=1",
        [],
        |r| Ok((operations, r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .unwrap()
}

fn check_replay(
    path: &std::path::Path,
    key: &str,
    record: &Value,
    accepted: bool,
    replay: impl Fn() -> Result<Value, peer_project_agent::ProjectError>,
) {
    let raw = record.to_string();
    assert_eq!(
        Connection::open(path)
            .unwrap()
            .execute(
                "UPDATE operation SET data=? WHERE operation_key=?",
                [&raw, key]
            )
            .unwrap(),
        1
    );
    let before = history(path);
    assert_eq!((before.2, before.3), (0, 0));
    for _ in 0..2 {
        let reply = replay();
        assert_eq!(history(path), before);
        if accepted {
            assert_eq!(reply.unwrap(), record["receipt"]);
        } else {
            assert_eq!(reply.unwrap_err().code, "OPERATION_ID_CONFLICT", "{record}");
        }
    }
}

#[test]
fn compatibility_result_domains_survive_archive_and_cold_retries() {
    use sha2::{Digest, Sha256};
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let path = workspace.path().canonicalize().unwrap();
    let project = peer_project_agent::ProjectRegistry::new(home.path())
        .register(path.to_str().unwrap(), None)
        .unwrap();
    let service = || RoutineService::new(home.path());
    let now = "2026-01-01T00:00:00Z".parse().unwrap();
    let q = json!({"operationId":"create","definition":{"name":"before","prompt":"check","enable":true,
        "workspacePath":path,"schedule":{"kind":"once","timezone":"Asia/Shanghai","onceAt":"2035-01-01T08:00:00+08:00"},
        "grant":{"preset":"observe","workspacePath":path,"allowedCapabilityIds":[],"askCapabilityIds":[],"blockedCapabilityIds":[]},
        "budget":{"timeoutMs":20000},"diagnostic":"original-note","extra":[{"x":1,"y":null},2]}});
    let first = service().create_compatibility(&q, now).unwrap();
    assert_eq!(first["routine"]["targetId"], project.workspace_id);
    assert_eq!(first["routine"]["enabled"], true);
    assert_eq!(first["definition"]["diagnostic"], "original-note");
    let id = &first["routine"]["id"];
    let u = json!({"operationId":"update","routineId":id,"expectedRevision":1,
        "patch":{"name":"after","notifications":[{"a":true,"b":null},2]}});
    let second = service().update_compatibility(&u, now).unwrap();
    let archive = json!({"operationId":"archive","routineId":id,"expectedRevision":2,"patch":{"status":"archived"}});
    let archived = service().update_compatibility(&archive, now).unwrap();
    assert_eq!(archived["routine"]["archived"], true);
    let db = home.path().join("routines/routines.sqlite");
    let (operations, _, _, _) = history(&db);
    assert_eq!(operations.len(), 3);
    for (request, receipt) in [(&q, &first), (&u, &second), (&archive, &archived)] {
        let (key, raw) = operations
            .iter()
            .find(|(_, s)| serde_json::from_str::<Value>(s).unwrap()["receipt"] == *receipt)
            .unwrap();
        let pristine: Value = serde_json::from_str(raw).unwrap();
        let create = request == &q;
        let submit = |req: &Value| {
            if create {
                service().create_compatibility(req, now)
            } else {
                service().update_compatibility(req, now)
            }
        };
        let mut retry = reordered(request.clone());
        if request == &u {
            retry["patch"]["notifications"][0] = json!({"b":null,"a":true});
        }
        check_replay(&db, key, &pristine, true, || submit(&retry));
        for legacy in [false, true] {
            let mut record = pristine.clone();
            if legacy {
                record["fingerprint"] = json!(format!(
                    "{:x}",
                    Sha256::digest(peer_protocol::javascript_json_string(request).unwrap())
                ));
                check_replay(&db, key, &record, true, || submit(request));
                check_replay(&db, key, &record, false, || submit(&retry));
            }
            for (pointer, bad) in [
                ("/routine/targetId", json!("!bad id")),
                ("/routine/targetId", json!("x".repeat(129))),
                ("/routine/targetId", json!("")),
                ("/routine/targetKind", json!("group_chat")),
                ("/definition/createdAt", json!("invalid")),
                ("/definition/updatedAt", json!("2025-02-30T00:00:00Z")),
                ("/definition/version", json!(0)),
                ("/routine/lastRunSummary", json!("without a run")),
            ] {
                let mut changed = record.clone();
                *changed["receipt"].pointer_mut(pointer).unwrap() = bad;
                check_replay(&db, key, &changed, false, || submit(request));
            }
            for (part, field) in [
                ("routine", "targetId"),
                ("definition", "createdAt"),
                ("definition", "updatedAt"),
                ("definition", "nextRunAt"),
            ] {
                let mut changed = record.clone();
                changed["receipt"][part][field] = Value::Null;
                check_replay(&db, key, &changed, false, || submit(request));
                changed["receipt"][part]
                    .as_object_mut()
                    .unwrap()
                    .shift_remove(field);
                check_replay(&db, key, &changed, false, || submit(request));
            }
            let mut wrong_slot = record.clone();
            for part in ["routine", "definition"] {
                wrong_slot["receipt"][part]["nextRunAt"] = json!("2036-01-01T00:00:00.000Z");
            }
            check_replay(&db, key, &wrong_slot, false, || submit(request));
            let mut alternate = record.clone();
            alternate["receipt"]["routine"]["targetId"] = json!("old.bot:west_1-2");
            if !create {
                alternate["receipt"]["definition"]["createdAt"] =
                    json!("2024-07-01T12:01:02.123456+05:30");
                alternate["receipt"]["definition"]["oldExtension"] = json!([{"x":null}]);
            }
            check_replay(&db, key, &alternate, true, || submit(request));
            if request == &u {
                let mut changed = record.clone();
                changed["receipt"]["definition"]["notifications"] = json!([{"a":true},2]);
                check_replay(&db, key, &changed, false, || submit(request));
                let mut old = record.clone();
                old["receipt"]["definition"]
                    .as_object_mut()
                    .unwrap()
                    .shift_remove("consecutiveFailures");
                check_replay(&db, key, &old, legacy, || submit(request));
            }
        }
        check_replay(&db, key, &pristine, true, || submit(request));
    }
    let due = service()
        .claim_due("2036-01-01T00:00:00Z".parse().unwrap())
        .unwrap();
    assert!(due.changed.is_empty() && due.jobs.is_empty());
    assert_eq!(history(&db).0, operations);
}

#[test]
fn typed_update_checks_unpatched_target_and_time_without_live_lookup() {
    let home = tempfile::tempdir().unwrap();
    let bot = "legacy.bot:01";
    peer_project_agent::BotProfileStore::new(home.path())
        .create(&peer_project_agent::CreateBotProfile {
            workspace_id: bot,
            display_name: "Sample",
            agent_conversation_id: "conversation",
            managed: false,
            avatar_salt: bot,
        })
        .unwrap();
    let now = Utc::now();
    let service = || RoutineService::new(home.path());
    let def = json!({"name":"Check","prompt":"Work","targetKind":"bot","targetId":bot,
        "trigger":{"kind":"manual"},"enabled":true,"outputMode":"chat_only","misfirePolicy":"skip_to_next"});
    let first = service()
        .create("new", serde_json::from_value(def).unwrap(), now)
        .unwrap();
    let q = json!({"operationId":"update","routineId":first["routine"]["id"],"expectedRevision":1,"patch":{"name":"edited"}});
    let replay = || service().mutate("update", &q, now);
    let result = replay().unwrap();
    let db = home.path().join("routines/routines.sqlite");
    let (key, raw) = history(&db)
        .0
        .into_iter()
        .find(|(_, s)| serde_json::from_str::<Value>(s).unwrap()["receipt"] == result)
        .unwrap();
    let original: Value = serde_json::from_str(&raw).unwrap();
    check_replay(&db, &key, &original, true, replay);
    for (field, bad) in [
        ("targetId", json!("bad id")),
        ("targetId", json!("")),
        ("targetKind", json!("group_chat")),
        ("nextRunAt", json!("invalid")),
        ("prompt", json!(" ")),
        ("trigger", json!({"kind":"event"})),
        ("outputMode", json!("update_page")),
    ] {
        let mut changed = original.clone();
        changed["receipt"]["routine"][field] = bad;
        check_replay(&db, &key, &changed, false, replay);
    }
    let mut group = original.clone();
    group["receipt"]["routine"]["targetKind"] = json!("group_chat");
    group["receipt"]["routine"]["targetId"] = json!("246deef1-e60b-4199-b47e-f9669d2785e7");
    check_replay(&db, &key, &group, true, replay);
}

#[test]
fn invalid_inherited_creation_time_cannot_be_saved_as_a_new_success() {
    let home = tempfile::tempdir().unwrap();
    let service = || RoutineService::new(home.path());
    let now = Utc::now();
    let q = json!({"operationId":"create","definition":{"name":"demo","prompt":"test","workspacePath":home.path()}});
    let first = service().create_compatibility(&q, now).unwrap();
    let u = json!({"operationId":"edit","routineId":first["routine"]["id"],"expectedRevision":1,"patch":{"name":"new"}});
    let db = home.path().join("routines/routines.sqlite");
    let set_time = |time: &str| {
        Connection::open(&db)
            .unwrap()
            .execute(
                "UPDATE routine SET data=json_replace(data,'$.legacy.createdAt',?,'$.createdAt',?)",
                [time, time],
            )
            .unwrap();
    };
    set_time("invalid");
    let before = history(&db);
    assert_eq!(
        service().update_compatibility(&u, now).unwrap_err().code,
        "INVALID_ROUTINE_TIME"
    );
    assert_eq!(history(&db), before);
    let offset = "2025-01-02T12:34:56.123456+05:30";
    set_time(offset);
    let edited = service().update_compatibility(&u, now).unwrap();
    assert_eq!(edited["definition"]["createdAt"], offset);
    assert_eq!(service().update_compatibility(&u, now).unwrap(), edited);
}

#[test]
fn compatibility_preserves_supplied_slots_and_rechecks_generated_slots() {
    let now = "2025-02-01T00:00:00Z".parse().unwrap();
    for supplied in [json!("2025-03-01T15:23:01+01:00"), json!("legacy hint")] {
        let home = tempfile::tempdir().unwrap();
        let db = home.path().join("routines/routines.sqlite");
        let service = || RoutineService::new(home.path());
        let q = json!({"operationId":"create","definition":{"name":"daily","prompt":"check",
            "workspacePath":home.path(),"nextRunAt":supplied,
            "schedule":{"kind":"daily","timezone":"Asia/Shanghai","hour":10,"minute":30}}});
        let created = service().create_compatibility(&q, now).unwrap();
        assert_eq!(created["definition"]["diagnostic"], "LEGACY_TARGET_UNBOUND");
        if supplied != "legacy hint" {
            assert_eq!(created["routine"]["nextRunAt"], "2025-03-01T14:23:01.000Z");
        }
        let u = json!({"operationId":"update","routineId":created["routine"]["id"],
            "expectedRevision":1,"patch":{"name":"renamed"}});
        let replay = || service().update_compatibility(&u, now);
        let updated = replay().unwrap();
        assert!(
            updated["routine"]["nextRunAt"]
                .as_str()
                .unwrap()
                .ends_with("T02:30:00.000Z")
        );
        assert_eq!(service().create_compatibility(&q, now).unwrap(), created);
        assert_eq!(replay().unwrap(), updated);
        let (key, raw) = history(&db)
            .0
            .into_iter()
            .find(|(_, s)| serde_json::from_str::<Value>(s).unwrap()["receipt"] == updated)
            .unwrap();
        let mut changed: Value = serde_json::from_str(&raw).unwrap();
        for part in ["routine", "definition"] {
            changed["receipt"][part]["nextRunAt"] = json!("2035-01-01T02:31:00.000Z");
        }
        check_replay(&db, &key, &changed, false, replay);
    }
}

#[test]
fn compatibility_status_only_keeps_a_consumed_backoff_slot_empty() {
    let home = tempfile::tempdir().unwrap();
    let service = || RoutineService::new(home.path());
    let now = "2025-01-01T00:00:00Z".parse().unwrap();
    let q = json!({"operationId":"new","definition":{"name":"demo","prompt":"check",
        "workspacePath":home.path(),"schedule":{"kind":"once","timezone":"UTC","onceAt":"2025-01-01T00:01:00Z"}}});
    let created = service().create_compatibility(&q, now).unwrap();
    let db = home.path().join("routines/routines.sqlite");
    Connection::open(&db)
        .unwrap()
        .execute(
            "UPDATE routine SET data=json_replace(data,'$.backoffUntil','2025-01-01T00:02:00Z')",
            [],
        )
        .unwrap();
    let u = json!({"operationId":"pause","routineId":created["routine"]["id"],
        "expectedRevision":1,"patch":{"status":"paused"}});
    let replay = || service().update_compatibility(&u, now);
    let updated = replay().unwrap();
    assert_eq!(updated["definition"].get("nextRunAt"), Some(&Value::Null));
    assert_eq!(updated["routine"].get("nextRunAt"), Some(&Value::Null));
    let before = history(&db);
    assert_eq!(replay().unwrap(), updated);
    assert_eq!(history(&db), before);
}
