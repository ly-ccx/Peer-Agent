//! ADR 164 Wave D · R08-v2 #3 Standalone Process Idle CPU Gate (< 0.002 over >= 65s).
//!
//! Runs in its own OS process (single test binary) so sibling unit tests never distort
//! process CPU accounting, with ZERO `unsafe` code.

use peer_project_agent::NativeProjectHost;
use peer_store::matter::{MATTER_DATABASE, v10::WorkspaceHeartbeat};
use rusqlite::{Connection, params};
use serde_json::json;
use std::fs;
use std::process::Command;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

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
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let ws = temp.path().join("workspace");
    fs::create_dir_all(&ws).unwrap();

    let host = NativeProjectHost::new(&home, "wave-d-idle-cpu", Some(1)).unwrap();
    let (entry, profile) = host.bind_workspace(&ws, Some("IdleCpu180MB")).unwrap();
    host.ensure_lease(&entry.workspace_id).unwrap();
    let logical = host.logical_main(&profile).unwrap();
    let bot_id = profile.registration_id.as_deref().unwrap().to_owned();
    let scope = entry.workspace_id.as_str();

    // Build a realistic >= 180 MB migrated DB with 155 Matters and migrated
    // worktree_cleanup_state = 'unknown' rows (mix of isolation='none' and absent managed worktrees).
    let db_path = home.join(MATTER_DATABASE);
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch("PRAGMA synchronous = OFF; PRAGMA journal_mode = WAL;")
            .unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        let brief_pad = "P".repeat(780_000);
        let res_pad = "X".repeat(420_000);
        for i in 1..=155_i64 {
            let mid = format!("m-idle-{i:04}");
            let rid = format!("r-idle-{i:04}");
            let sid = format!("s-idle-{i:04}");
            let ts = 1_700_000_000_000 + i * 1000;
            let brief = json!({
                "matterId": mid,
                "number": i,
                "title": format!("Migrated #{i}"),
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
                    .join(format!("plan-gone-{i}"))
                    .join(format!("plan-gone-{i}"));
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
        tx.commit().unwrap();
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .unwrap();
    }

    let db_bytes = fs::metadata(&db_path).unwrap().len();
    assert!(
        db_bytes >= 180_000_000,
        "expected >= 180 MB DB, got {db_bytes} bytes"
    );

    // Run ONE background maintenance pass -> self-heals all 155 migrated 'unknown' rows!
    let cancel = CancellationToken::new();
    let t0_iso = "2026-12-17T12:00:00.000Z";
    assert!(host.maintenance_preflight(scope, t0_iso, None).needs_run);
    let first = host
        .run_background_maintenance(scope, t0_iso, None, &cancel)
        .await
        .unwrap();
    assert_eq!(first.self_healed_worktrees, 155);

    // Ensure active writer lease right before entering the quiescent daemon loop
    // (the initial ensure_lease before logical_main ran before matters.sqlite existed).
    host.ensure_lease(&entry.workspace_id).unwrap();

    // Open long-lived WorkspaceHeartbeat (identical to daemon idle loop) and verify quiet window >= 65s.
    let mut heartbeat = WorkspaceHeartbeat::open(&home).unwrap();
    let owner = host.host_id().to_owned();
    assert!(
        heartbeat
            .renew_idle(
                &home,
                scope,
                &bot_id,
                &owner,
                chrono::Utc::now().timestamp_millis()
            )
            .unwrap(),
        "initial idle heartbeat renewal must succeed"
    );
    assert!(
        !heartbeat.needs_matter_maintenance(scope, &bot_id).unwrap(),
        "needs_matter_maintenance must be false after self-heal"
    );

    let base_epoch_ms = chrono::DateTime::parse_from_rfc3339(t0_iso)
        .unwrap()
        .timestamp_millis();

    let cpu_start = process_cpu_seconds();
    let wall_start = Instant::now();
    let mut maintenance_runs = 0usize;
    let mut preflight_checks = 0usize;
    let mut ticks = 0usize;

    // Mirror the real daemon idle loop in `crates/peer-core-rpc/src/project_host.rs`:
    // - HEARTBEAT_INTERVAL = 5s (`renew_idle` every tick)
    // - MAINTENANCE_TICKS = 12 (`maintenance_preflight` every 60s, plus tick 1 to verify
    //   immediate post-heal quiescence)
    // Run >= 65s so we strictly cross a full 60s maintenance cycle.
    const MAINTENANCE_TICKS: usize = 12;
    while wall_start.elapsed() < Duration::from_secs(65) {
        tokio::time::sleep(Duration::from_secs(5)).await;
        ticks += 1;
        let elapsed_ms = wall_start.elapsed().as_millis() as i64;
        let now_ms = chrono::Utc::now().timestamp_millis();
        assert!(
            heartbeat
                .renew_idle(&home, scope, &bot_id, &owner, now_ms)
                .unwrap(),
            "idle heartbeat renewal must stay on fast path at tick {ticks}"
        );
        if ticks == 1 || ticks.is_multiple_of(MAINTENANCE_TICKS) {
            preflight_checks += 1;
            let tick_iso = chrono::DateTime::from_timestamp_millis(base_epoch_ms + elapsed_ms)
                .unwrap()
                .to_rfc3339();
            let need = host.maintenance_preflight(scope, &tick_iso, Some(&mut heartbeat));
            if need.needs_run {
                maintenance_runs += 1;
                let _ = host
                    .run_background_maintenance(scope, &tick_iso, None, &cancel)
                    .await
                    .unwrap();
            }
        }
    }

    let wall_secs = wall_start.elapsed().as_secs_f64();
    let cpu_end = process_cpu_seconds();
    let cpu_delta = (cpu_end - cpu_start).max(0.0);
    let cpu_ratio = cpu_delta / wall_secs;

    println!(
        "R08_V2_IDLE_CPU db_bytes={db_bytes} healed=155 wall_secs={wall_secs:.2} ticks={ticks} preflight_checks={preflight_checks} maintenance_runs={maintenance_runs} cpu_start={cpu_start:.2} cpu_end={cpu_end:.2} cpu_delta={cpu_delta:.2} cpu_ratio={cpu_ratio:.6}"
    );

    assert!(
        preflight_checks >= 2,
        "must cross at least one full 60s maintenance cycle (got {preflight_checks} checks)"
    );
    assert_eq!(
        maintenance_runs, 0,
        "zero maintenance executions must occur during 65s idle window after self-heal"
    );
    assert!(
        cpu_ratio < 0.002,
        "idle single-core CPU ratio must be < 0.002 over >= 65s, got {cpu_ratio:.6} (cpu_delta={cpu_delta:.2}s / wall={wall_secs:.2}s)"
    );
    // `temp` drops here and immediately removes the ~180 MB SQLite DB.
}
