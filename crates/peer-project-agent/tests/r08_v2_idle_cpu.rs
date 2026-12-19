//! ADR 164 Wave D · R08-v2 #3 Standalone Process Idle CPU Gate (< 0.002 over >= 65s).
//!
//! Runs in its own OS process (single test binary) so sibling unit tests never distort
//! process CPU accounting, with ZERO `unsafe` code.

use peer_project_agent::NativeProjectHost;
use peer_store::matter::{MATTER_DATABASE, v10::WorkspaceHeartbeat};
use rusqlite::{Connection, params};
use serde_json::json;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

/// Serialize tests in this standalone binary so sibling tests never overlap the
/// 65s process-level CPU accounting window.
static PROCESS_CPU_LOCK: Mutex<()> = Mutex::const_new(());

fn assert_no_side_effect_roots(home: &Path, workspace_ids: &[String], stage: &str) {
    assert!(
        !home
            .join("project-runtime/memory-governance.sqlite")
            .exists(),
        "{stage}: memory-governance.sqlite must not be initialized on empty memory workspaces"
    );
    assert!(
        !home.join("project-runtime/memory-purge.key").exists(),
        "{stage}: memory-purge.key must not be initialized on empty memory workspaces"
    );
    assert!(
        !home.join("project-runtime/memory-policy").exists(),
        "{stage}: memory-policy/ must not be initialized by run_background_maintenance"
    );
    assert!(
        !home.join("memory").exists(),
        "{stage}: global memory/ root must not be initialized"
    );
    for ws in workspace_ids {
        assert!(
            !home
                .join("projects")
                .join(ws)
                .join("memory/topics")
                .exists(),
            "{stage}: projects/{ws}/memory/topics must not exist"
        );
        assert!(
            !home.join("projects").join(ws).join("memory").exists(),
            "{stage}: projects/{ws}/memory must not exist"
        );
        assert!(
            !home
                .join("project-runtime")
                .join(ws)
                .join("memory-maintenance.json")
                .exists(),
            "{stage}: project-runtime/{ws}/memory-maintenance.json must not exist"
        );
        assert!(
            !home
                .join("project-runtime")
                .join(ws)
                .join("objectives")
                .exists(),
            "{stage}: project-runtime/{ws}/objectives must not exist"
        );
        assert!(
            !home.join("projects").join(ws).join("objectives").exists(),
            "{stage}: projects/{ws}/objectives must not exist"
        );
    }
}

fn process_cpu_seconds() -> f64 {
    let pid = std::process::id().to_string();
    let out = Command::new("ps")
        .args(["-o", "cputime=", "-p", &pid])
        .output()
        .expect("ps -o cputime= must succeed");
    assert!(out.status.success(), "ps exited with {}", out.status);
    let text = String::from_utf8(out.stdout).unwrap();
    let trimmed = text.trim();
    // Formats: "MM:SS.cc" or "HH:MM:SS" or "D-HH:MM:SS"
    let (days, rest) = match trimmed.split_once('-') {
        Some((d, r)) => (d.parse::<f64>().unwrap_or(0.0), r),
        None => (0.0, trimmed),
    };
    let parts: Vec<&str> = rest.split(':').collect();
    let secs = match parts.as_slice() {
        [m, s] => m.parse::<f64>().unwrap() * 60.0 + s.parse::<f64>().unwrap(),
        [h, m, s] => {
            h.parse::<f64>().unwrap() * 3600.0
                + m.parse::<f64>().unwrap() * 60.0
                + s.parse::<f64>().unwrap()
        }
        other => panic!("unexpected ps cputime format: {trimmed:?} ({other:?})"),
    };
    days * 86_400.0 + secs
}

#[tokio::test]
async fn r08_v2_3_idle_cpu_under_0_002_after_180mb_self_heal() {
    let _serial = PROCESS_CPU_LOCK.lock().await;
    const WORKSPACE_COUNT: usize = 8;
    const MATTERS_PER_WS: i64 = 20;
    const TOTAL_MATTERS: usize = WORKSPACE_COUNT * (MATTERS_PER_WS as usize);

    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let host = NativeProjectHost::new(&home, "wave-d-idle-cpu", Some(1)).unwrap();

    let mut workspaces: Vec<(String, String, String)> = Vec::with_capacity(WORKSPACE_COUNT);
    for w_idx in 0..WORKSPACE_COUNT {
        let ws_dir = temp.path().join(format!("workspace-{w_idx}"));
        fs::create_dir_all(&ws_dir).unwrap();
        let (entry, profile) = host
            .bind_workspace(&ws_dir, Some(&format!("IdleCpuBot{w_idx}")))
            .unwrap();
        host.ensure_lease(&entry.workspace_id).unwrap();
        let logical = host.logical_main(&profile).unwrap();
        let bot_id = profile.registration_id.as_deref().unwrap().to_owned();
        workspaces.push((entry.workspace_id, bot_id, logical));
    }
    let workspace_ids: Vec<String> = workspaces.iter().map(|(ws, _, _)| ws.clone()).collect();

    // Build a realistic >= 180 MB migrated DB across 8 workspaces (160 Matters total, 20 per workspace)
    // with migrated worktree_cleanup_state = 'unknown' rows (80 isolation='none' + 80 absent managed worktrees).
    let db_path = home.join(MATTER_DATABASE);
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch("PRAGMA synchronous = OFF; PRAGMA journal_mode = WAL;")
            .unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        let brief_pad = "P".repeat(780_000);
        let res_pad = "X".repeat(420_000);
        let mut global_idx = 0_i64;
        for (w_idx, (scope, bot_id, logical)) in workspaces.iter().enumerate() {
            for i in 1..=MATTERS_PER_WS {
                global_idx += 1;
                let mid = format!("m-idle-{w_idx}-{i:04}");
                let rid = format!("r-idle-{w_idx}-{i:04}");
                let sid = format!("s-idle-{w_idx}-{i:04}");
                let ts = 1_700_000_000_000 + global_idx * 1000;
                let brief = json!({
                    "matterId": mid,
                    "number": i,
                    "title": format!("Migrated W{w_idx} #{i}"),
                    "status": "delivered",
                    "revision": 1,
                    "briefRevision": 1,
                    "lastEffectiveChangeAt": "2026-12-10T00:00:00.000Z",
                    "pad": brief_pad,
                })
                .to_string();
                tx.execute(
                    "INSERT INTO matters(matter_id,scope,owner_bot_id,logical_conversation_id,number,brief_revision,brief_json,status,delivery_contract,changed_at,created_at,delivery_json)
                     VALUES(?1,?2,?3,?4,?5,1,?6,'delivered','conditional_fix',?7,?7,'{\"summary\":\"ok\"}')",
                    params![mid, scope, bot_id, logical, i, brief, ts],
                )
                .unwrap();
                tx.execute(
                    "INSERT INTO matter_session_owners VALUES(?1,?2,?3)",
                    params![scope, sid, mid],
                )
                .unwrap();
                let (isolation, res_json) = if i % 2 == 0 {
                    let absent_path = home
                        .join("goal-plans")
                        .join("worktrees")
                        .join(format!("plan-gone-{w_idx}-{i}"))
                        .join(format!("plan-gone-{w_idx}-{i}"));
                    (
                        "worktree",
                        json!({
                            "deliveryBinding": { "worktreePath": absent_path },
                            "pad": res_pad,
                        })
                        .to_string(),
                    )
                } else {
                    ("none", json!({ "pad": res_pad }).to_string())
                };
                tx.execute(
                    "INSERT INTO matter_runs(run_id,scope,matter_id,brief_revision,session_id,epoch,attempt_no,execution_mode,isolation,delivery_contract,contract_json,contract_digest,state,started_at,ended_at)
                     VALUES(?1,?2,?3,1,?4,0,1,'read_only',?5,'research_report','{}','d','settled',?6,?7)",
                    params![rid, scope, mid, sid, isolation, ts - 1000, ts],
                )
                .unwrap();
                tx.execute(
                    "INSERT INTO run_resources VALUES(?1,1,'unknown',NULL,?2)",
                    params![rid, res_json],
                )
                .unwrap();
            }
        }
        tx.commit().unwrap();
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .unwrap();
    }

    let db_bytes = fs::metadata(&db_path).unwrap().len();
    assert!(
        db_bytes >= 180_000_000,
        "expected >= 180 MB DB, got {db_bytes} bytes"
    );

    // Refresh writer leases right after building the DB (fast path while lease is already held),
    // then clear the initial ADR 140 lease-acquisition `memory-policy/` directory so we prove
    // `run_background_maintenance` + `maintenance_preflight` create ZERO memory/watch roots.
    for ws in &workspace_ids {
        host.ensure_lease(ws).unwrap();
    }
    let _ = fs::remove_dir_all(home.join("project-runtime/memory-policy"));
    assert_no_side_effect_roots(&home, &workspace_ids, "before-maintenance");

    // Mirror the daemon's shared WorkspaceHeartbeat across all 8 workspaces on the self-heal tick.
    let cancel = CancellationToken::new();
    let t0_iso = "2026-12-17T12:00:00.000Z";
    let owner = host.host_id().to_owned();
    let candidates: Vec<(&str, &str)> = workspaces
        .iter()
        .map(|(ws, bot, _)| (ws.as_str(), bot.as_str()))
        .collect();
    let expected_ws_set: BTreeSet<String> = workspace_ids.iter().cloned().collect();

    let mut heal_heartbeat = WorkspaceHeartbeat::open(&home).unwrap();
    assert_eq!(
        heal_heartbeat
            .renew_idle_batch(
                &home,
                &candidates,
                &owner,
                chrono::Utc::now().timestamp_millis()
            )
            .unwrap(),
        expected_ws_set
    );

    let mut total_healed = 0usize;
    for ws in &workspace_ids {
        assert!(
            host.maintenance_preflight(ws, t0_iso, Some(&mut heal_heartbeat))
                .needs_run,
            "workspace {ws} must need self-heal preflight"
        );
        let rep = host
            .run_background_maintenance(ws, t0_iso, None, &cancel)
            .await
            .unwrap();
        assert_eq!(rep.self_healed_worktrees, MATTERS_PER_WS as usize);
        total_healed += rep.self_healed_worktrees;
    }
    assert_eq!(total_healed, TOTAL_MATTERS);

    // Verify all 160 migrated unknown rows converged to 80 'none' + 80 'cleaned' (0 'unknown').
    {
        let conn = Connection::open(&db_path).unwrap();
        let none_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM run_resources WHERE worktree_cleanup_state='none'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let cleaned_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM run_resources WHERE worktree_cleanup_state='cleaned'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let unknown_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM run_resources WHERE worktree_cleanup_state='unknown'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(none_count, 80);
        assert_eq!(cleaned_count, 80);
        assert_eq!(unknown_count, 0);
    }

    // Hard-assert zero side-effect initialization across all 8 blank workspaces after self-heal!
    assert_no_side_effect_roots(&home, &workspace_ids, "after-8ws-self-heal");

    // The pre-heal heartbeat must still see all 8 workspaces quiescent (rebuilding detail_version
    // cache across MaintenanceWriter commits) AND still strictly fence renew_idle_batch!
    for ws in &workspace_ids {
        assert!(
            !host
                .maintenance_preflight(ws, "2026-12-17T12:01:00.000Z", Some(&mut heal_heartbeat))
                .needs_run,
            "workspace {ws} must be quiescent immediately after self-heal"
        );
    }
    assert!(matches!(
        heal_heartbeat.renew_idle_batch(
            &home,
            &candidates,
            &owner,
            chrono::Utc::now().timestamp_millis()
        ),
        Err(peer_store::matter::v10::Error::Fenced)
    ));
    drop(heal_heartbeat);

    // Refresh writer leases via fast path (no memory-policy creation) and enter the 65s daemon idle loop.
    for ws in &workspace_ids {
        host.ensure_lease(ws).unwrap();
    }
    assert_no_side_effect_roots(&home, &workspace_ids, "before-65s-idle-loop");

    let mut heartbeat = WorkspaceHeartbeat::open(&home).unwrap();
    assert_eq!(
        heartbeat
            .renew_idle_batch(
                &home,
                &candidates,
                &owner,
                chrono::Utc::now().timestamp_millis()
            )
            .unwrap(),
        expected_ws_set,
        "initial 8-workspace idle heartbeat batch renewal must succeed"
    );
    for (ws, bot, _) in &workspaces {
        assert!(
            !heartbeat.needs_matter_maintenance(ws, bot).unwrap(),
            "needs_matter_maintenance must be false after self-heal for {ws}"
        );
    }

    let base_epoch_ms = chrono::DateTime::parse_from_rfc3339(t0_iso)
        .unwrap()
        .timestamp_millis();

    let cpu_start = process_cpu_seconds();
    let wall_start = Instant::now();
    let mut maintenance_runs = 0usize;
    let mut preflight_cycles = 0usize;
    let mut ticks = 0usize;

    // Mirror the real daemon idle loop in `crates/peer-core-rpc/src/project_host.rs`:
    // - HEARTBEAT_INTERVAL = 5s (`renew_idle_batch` across all 8 workspaces every tick)
    // - MAINTENANCE_TICKS = 12 (`maintenance_preflight` across all 8 workspaces every 60s,
    //   plus tick 1 to verify immediate post-heal quiescence)
    // Run >= 65s so we strictly cross a full 60s maintenance cycle.
    const MAINTENANCE_TICKS: usize = 12;
    while wall_start.elapsed() < Duration::from_secs(65) {
        tokio::time::sleep(Duration::from_secs(5)).await;
        ticks += 1;
        let elapsed_ms = wall_start.elapsed().as_millis() as i64;
        let now_ms = chrono::Utc::now().timestamp_millis();
        assert_eq!(
            heartbeat
                .renew_idle_batch(&home, &candidates, &owner, now_ms)
                .unwrap(),
            expected_ws_set,
            "8-workspace idle heartbeat renewal must stay on fast path at tick {ticks}"
        );
        if ticks == 1 || ticks.is_multiple_of(MAINTENANCE_TICKS) {
            preflight_cycles += 1;
            let tick_iso = chrono::DateTime::from_timestamp_millis(base_epoch_ms + elapsed_ms)
                .unwrap()
                .to_rfc3339();
            for ws in &workspace_ids {
                let need = host.maintenance_preflight(ws, &tick_iso, Some(&mut heartbeat));
                if need.needs_run {
                    maintenance_runs += 1;
                    let _ = host
                        .run_background_maintenance(ws, &tick_iso, None, &cancel)
                        .await
                        .unwrap();
                }
            }
        }
    }

    let wall_secs = wall_start.elapsed().as_secs_f64();
    let cpu_end = process_cpu_seconds();
    let cpu_delta = (cpu_end - cpu_start).max(0.0);
    let cpu_ratio = cpu_delta / wall_secs;

    println!(
        "R08_V2_IDLE_CPU workspaces={WORKSPACE_COUNT} db_bytes={db_bytes} healed={total_healed} wall_secs={wall_secs:.2} ticks={ticks} preflight_cycles={preflight_cycles} maintenance_runs={maintenance_runs} cpu_start={cpu_start:.2} cpu_end={cpu_end:.2} cpu_delta={cpu_delta:.2} cpu_ratio={cpu_ratio:.6}"
    );

    assert!(
        preflight_cycles >= 2,
        "must cross at least one full 60s maintenance cycle (got {preflight_cycles} cycles)"
    );
    assert_eq!(
        maintenance_runs, 0,
        "zero maintenance executions must occur during 65s idle window across 8 workspaces after self-heal"
    );
    assert_no_side_effect_roots(&home, &workspace_ids, "after-65s-idle-loop");
    assert!(
        cpu_ratio < 0.002,
        "idle single-core CPU ratio must be < 0.002 over >= 65s across 8 workspaces, got {cpu_ratio:.6} (cpu_delta={cpu_delta:.2}s / wall={wall_secs:.2}s)"
    );
    // `temp` drops here and immediately removes the ~180 MB SQLite DB.
}
