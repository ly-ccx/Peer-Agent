use chrono::{DateTime, TimeDelta, Utc};
use peer_project_agent::{
    BotProfileStore, CreateBotProfile, ProjectRegistry, pages::PageService,
    routine_migration::cutover_legacy, routines::RoutineService, workspace_index::IndexPage,
};
use peer_protocol::routine::{RoutineDefinition, RoutineRunStatus};
use peer_store::{StoreError, routine::RoutineStore};
use serde_json::{Value, json};
use std::{fs, path::Path};
use tempfile::{TempDir, tempdir};

struct Fixture {
    home: TempDir,
    workspace: TempDir,
    bot: String,
    service: RoutineService,
    now: DateTime<Utc>,
}

impl Fixture {
    fn new() -> Self {
        let home = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let project = ProjectRegistry::new(home.path())
            .register(workspace.path().to_str().unwrap(), None)
            .unwrap();
        let bot = project.workspace_id;
        BotProfileStore::new(home.path())
            .create(&CreateBotProfile {
                workspace_id: &bot,
                display_name: "Test bot",
                agent_conversation_id: "conversation",
                managed: false,
                avatar_salt: &bot,
            })
            .unwrap();
        let service = RoutineService::new(home.path());
        let now = "2026-12-03T00:00:00.000Z".parse().unwrap();
        Self {
            home,
            workspace,
            bot,
            service,
            now,
        }
    }

    fn definition(&self) -> RoutineDefinition {
        serde_json::from_value(json!({"name":"v1","prompt":"original prompt",
            "targetKind":"bot","targetId":self.bot,"trigger":{"kind":"manual"},
            "enabled":true,"misfirePolicy":"run_once_coalesced","outputMode":"chat_only"}))
        .unwrap()
    }

    fn start(&self, id: &str, op: &str, now: DateTime<Utc>) -> Value {
        self.service
            .run_now(
                &json!({"routineId":id,"operationId":op,"expectedRevision":1}),
                now,
            )
            .unwrap()
    }

    fn pause(&self, paused: bool, op: &str) -> Value {
        self.service
            .set_runtime_paused(&json!({"paused":paused,"operationId":op}))
            .unwrap()
    }

    fn list(&self) -> Vec<Value> {
        self.service
            .list(&json!({"targetId":self.bot}), &IndexPage::default())
            .unwrap()["items"]
            .as_array()
            .unwrap()
            .clone()
    }
}

#[test]
fn routine_stale_failure_preserves_run_and_leaves_edited_definition_ready() {
    let f = Fixture::new();
    let created = f.service.create("create", f.definition(), f.now).unwrap();
    let id = created["routine"]["id"].as_str().unwrap();
    let mut now = f.now;
    for i in 1..=3 {
        let receipt = f.start(id, &format!("run-{i}"), now);
        let mut run = f.service.claim_queued(now).unwrap().pop().unwrap().run;
        if i == 3 {
            let skipped = f.start(id, "overlap", now);
            let row = &f.list()[0];
            assert_eq!(row["latestRun"]["id"], skipped["runId"]);
            assert_eq!(row["activeRun"]["id"], receipt["runId"]);
            assert_eq!(f.pause(true, "pause")["activeRunIds"], json!([run.id]));
            f.service
                .mutate(
                    "update",
                    &json!({"routineId":id,"operationId":"edit",
                "expectedRevision":1,"patch":{"name":"v2","prompt":"new prompt"}}),
                    now,
                )
                .unwrap();
        }
        run.status = RoutineRunStatus::Failed;
        let current = f.service.transition(&run, now).unwrap();
        if i < 3 {
            assert_eq!(current.consecutive_failures, i);
            now += TimeDelta::minutes(2);
        } else {
            assert_eq!(current.consecutive_failures, 0);
            assert_eq!(current.revision, 2);
            assert!(current.definition.enabled);
            let old = f.service.get_run(&json!({"runId":run.id})).unwrap();
            assert_eq!(old["item"]["status"], "failed");
            assert_eq!(old["item"]["snapshot"]["prompt"], "original prompt");
            assert_eq!(old["item"]["definitionRevision"], 1);
            let next = f
                .service
                .run_now(
                    &json!({"routineId":id,"operationId":"v2-run","expectedRevision":2}),
                    now,
                )
                .unwrap();
            assert_eq!(next["run"]["snapshot"]["prompt"], "new prompt");
        }
    }
}

#[test]
fn routine_archived_page_disables_with_new_revision_and_blocks_stale_delete() {
    let f = Fixture::new();
    let pages = PageService::new(f.home.path(), None);
    let (page, _) = pages
        .request(
            "create",
            json!({"ownerBotId":f.bot,"operationId":"page",
        "title":"Report","content":"original","format":"markdown"}),
        )
        .unwrap();
    let page_id = &page["record"]["id"];
    let mut definition = json!(f.definition());
    definition["outputMode"] = json!("update_page");
    definition["targetPageId"] = page_id.clone();
    definition["trigger"] = json!({"kind":"interval_secs","seconds":60});
    let created = f
        .service
        .create("create", serde_json::from_value(definition).unwrap(), f.now)
        .unwrap();
    let id = created["routine"]["id"].as_str().unwrap();
    pages
        .request(
            "archive",
            json!({"pageId":page_id,"operationId":"archive","expectedRevision":1}),
        )
        .unwrap();
    let batch = f.service.claim_due(f.now + TimeDelta::minutes(1)).unwrap();
    assert_eq!(batch.changed, [(id.to_owned(), 2)]);
    let row = &f.list()[0];
    assert_eq!(row["enabled"], false);
    assert_eq!(row["latestRun"]["reason"], "ROUTINE_PAGE_UNAVAILABLE");
    assert_eq!(row["latestRun"]["definitionRevision"], 1);
    let error = f
        .service
        .mutate(
            "delete",
            &json!({"routineId":id,"operationId":"delete",
        "expectedRevision":1,"confirmed":true}),
            f.now,
        )
        .unwrap_err();
    assert_eq!(error.code, "REVISION_CONFLICT");
}

#[test]
fn routine_pause_holds_timed_queue_latest_but_accepts_explicit_manual_work() {
    let f = Fixture::new();
    let now = Utc::now();
    let scheduled = now + TimeDelta::minutes(1);
    let path = f.workspace.path().canonicalize().unwrap();
    let legacy = json!({"operationId":"legacy","definition":{"name":"once","prompt":"old prompt",
        "enable":true,"workspacePath":path,"schedule":{"kind":"once","timezone":"UTC","onceAt":scheduled},
        "grant":{"preset":"observe","workspacePath":path,"allowedCapabilityIds":[],"askCapabilityIds":[],"blockedCapabilityIds":[]},
        "budget":{"timeoutMs":20000},"overlapPolicy":"queue_latest","missedRunPolicy":"run_latest"}});
    let receipt = f.service.create_compatibility(&legacy, now).unwrap();
    let id = receipt["routine"]["id"].as_str().unwrap();
    let manual = f.start(id, "manual", now);
    assert!(f.service.claim_due(scheduled).unwrap().jobs.is_empty());
    let row = &f.list()[0];
    assert_eq!(row["latestRun"]["reason"], "QUEUED_LATEST");
    let deferred = row["latestRun"]["id"].clone();
    assert_eq!(
        f.pause(true, "pause")["activeRunIds"],
        json!([manual["runId"]])
    );
    let mut manual_job = f.service.claim_queued(scheduled).unwrap().pop().unwrap();
    assert_eq!(manual_job.run.id, manual["runId"]);
    manual_job.run.status = RoutineRunStatus::Succeeded;
    f.service.transition(&manual_job.run, scheduled).unwrap();
    assert!(f.service.claim_queued(scheduled).unwrap().is_empty());
    assert_eq!(f.list()[0]["activeRun"], Value::Null);
    f.pause(false, "resume");
    let claimed = f.service.claim_queued(scheduled).unwrap();
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].run.id, deferred);
    // A recovered Preparing timed row has a reservation; pause still holds it.
    f.service.recover().unwrap();
    f.pause(true, "pause-again");
    assert!(f.service.claim_queued(scheduled).unwrap().is_empty());
    f.pause(false, "resume-again");
    assert_eq!(
        f.service.claim_queued(scheduled).unwrap()[0].run.id,
        deferred
    );
}

fn write(path: &Path, value: &Value) {
    fs::write(path, value.to_string()).unwrap();
}

#[test]
fn routine_cutover_retry_matches_entire_import_and_recovers_both_fence_writes() {
    let home = tempdir().unwrap();
    let root = home.path().join("automations");
    fs::create_dir_all(root.join("runs")).unwrap();
    let defs = json!({"schemaVersion":1,"definitions":[]});
    let runtime = json!({"schemaVersion":1,"runtime":{"globallyPaused":false,"activeRunIds":[]}});
    let orphan = json!({"runId":"orphan","automationId":"removed","snapshot":{"definitionVersion":1},
        "scheduledAt":"2026-01-01T00:00:00Z","status":"succeeded"});
    let defs_file = root.join("definitions.json");
    let runtime_file = root.join("runtime.json");
    let run_file = root.join("runs/orphan.json");
    write(&defs_file, &defs);
    write(&runtime_file, &runtime);
    write(&run_file, &orphan);
    let complete = cutover_legacy(home.path(), "offline").unwrap();
    let fenced_defs = fs::read(&defs_file).unwrap();
    let paused_runtime = fs::read(&runtime_file).unwrap();
    let store = RoutineStore::new(home.path());
    let rewind = || {
        store
            .transaction(|tx| {
                let mut marker = tx.setting("legacy_cutover")?.unwrap();
                marker["state"] = json!("imported");
                tx.set_setting("legacy_cutover", &marker)
            })
            .unwrap()
    };
    for source in [&defs_file, &runtime_file, &run_file] {
        rewind();
        write(&defs_file, &defs);
        write(&runtime_file, &runtime);
        write(&run_file, &orphan);
        let mut changed: Value = serde_json::from_slice(&fs::read(source).unwrap()).unwrap();
        if source == &runtime_file {
            changed["runtime"]["globallyPaused"] = json!(true);
        } else {
            changed["modified"] = json!(true);
        }
        write(source, &changed);
        assert_eq!(
            cutover_legacy(home.path(), "offline").unwrap_err().code,
            "LEGACY_CUTOVER_SOURCE_CHANGED"
        );
        assert_eq!(fs::read(source).unwrap(), changed.to_string().as_bytes());
        let marker = store
            .transaction(|tx| tx.setting("legacy_cutover"))
            .unwrap()
            .unwrap();
        assert_eq!(marker["state"], "imported");
    }
    write(&run_file, &orphan);
    for stage in 0..3 {
        rewind();
        if stage == 2 {
            fs::write(&defs_file, &fenced_defs).unwrap();
        } else {
            write(&defs_file, &defs);
        }
        if stage >= 1 {
            fs::write(&runtime_file, &paused_runtime).unwrap();
        } else {
            write(&runtime_file, &runtime);
        }
        assert_eq!(cutover_legacy(home.path(), "offline").unwrap(), complete);
    }
    store
        .transaction(|tx| {
            let mut marker = tx.setting("legacy_cutover")?.unwrap();
            marker["state"] = json!("imported");
            marker.as_object_mut().unwrap().remove("snapshot");
            tx.set_setting("legacy_cutover", &marker)?;
            Ok::<_, StoreError>(())
        })
        .unwrap();
    assert_eq!(
        cutover_legacy(home.path(), "offline").unwrap_err().code,
        "LEGACY_CUTOVER_SNAPSHOT_UNAVAILABLE"
    );
}

#[test]
fn routine_due_window_preserves_ties_next_wake_and_invalid_time_errors() {
    let f = Fixture::new();
    let mut definition = json!(f.definition());
    let anchor = f.now + TimeDelta::seconds(5);
    definition["trigger"] = json!({"kind":"interval_secs","seconds":60,"anchorAt":anchor});
    let mut ids = vec![];
    for op in ["a", "b"] {
        let row = f
            .service
            .create(
                op,
                serde_json::from_value(definition.clone()).unwrap(),
                f.now,
            )
            .unwrap();
        ids.push(row["routine"]["id"].as_str().unwrap().to_owned());
    }
    ids.sort();
    let idle = f.service.claim_due(f.now).unwrap();
    assert!(idle.jobs.is_empty());
    assert_eq!(idle.next_check, Some(std::time::Duration::from_secs(5)));
    let first = f.service.claim_due(anchor).unwrap();
    assert_eq!(first.jobs.len(), 1);
    assert_eq!(first.jobs[0].routine.id, ids[0]);
    assert_eq!(first.changed, [(ids[1].clone(), 1)]);
    let idle = f
        .service
        .claim_due(anchor + TimeDelta::seconds(57))
        .unwrap();
    assert_eq!(idle.next_check, Some(std::time::Duration::from_secs(3)));

    let store = RoutineStore::new(f.home.path());
    for bad in ["!invalid-due", "zzz-invalid-future"] {
        store
            .transaction(|tx| {
                for id in &ids {
                    let mut entry = tx.get(id)?.unwrap();
                    entry.routine.next_run_at = Some(bad.into());
                    tx.put(&entry)?;
                }
                Ok::<_, StoreError>(())
            })
            .unwrap();
        assert_eq!(
            f.service.claim_due(anchor).err().unwrap().code,
            "INVALID_ROUTINE_TIME"
        );
    }
}
