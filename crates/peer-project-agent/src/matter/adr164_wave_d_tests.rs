//! ADR 164 Wave D · R08-v2 Gate Test Matrix (Heavy Legacy User Scale, 4-Condition
//! Worktree Self-Heal, 6-Class Legacy Incomplete Data Zero-Remigration UX & Quarantine Guard).
//!
//! Real 65s+ idle CPU measurement on a 180 MB migrated DB runs in its own isolated OS
//! process in `tests/r08_v2_idle_cpu.rs` so sibling test threads never contaminate CPU accounting.

use super::*;
use crate::vnext::projection::{Main, read as read_projection_v1, read_archived_matters_page};
use peer_protocol::{
    LocalAccessLevel,
    projection::{
        DeliveryContract, MatterPresentationPhase as Phase, MatterPresentationTone as Tone,
        PresentationActionKind as AvailableActionKind, ReadProjectionV1Request, WorkspaceBinding,
    },
};
use peer_store::PolicyStore;
use peer_store::matter::{
    MATTER_DATABASE,
    v10::{
        DEFAULT_CLOSED_MATTER_WINDOW, Error as KernelError, Fence, MatterKernelV10,
        ProjectionSnapshotOptions, upgrade_v9_to_v10_candidate,
    },
};
use rusqlite::{Connection, params};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::time::Instant;
use tokio_util::sync::CancellationToken;

fn set_access(home: &Path, scope: &str, _conv_id: &str, level: LocalAccessLevel) {
    let policy = PolicyStore::new(home);
    let _ = policy.initialize(level, &now_iso(), None);
    let current = policy.read_or_register(scope, &now_iso()).unwrap();
    if current.access_level != level {
        policy
            .update_existing(scope, current.revision, level, &now_iso())
            .unwrap();
    }
}

fn empty_brief_json(id: &str, num: i64, status: &str, ts_iso: &str, padding: &str) -> String {
    json!({
        "matterId": id,
        "number": num,
        "title": format!("Legacy Matter #{num}"),
        "goal": format!("Historical work item #{num}"),
        "status": status,
        "revision": 1,
        "briefRevision": 1,
        "lastEffectiveChangeAt": ts_iso,
        "needsYou": false,
        "cancelSettling": false,
        "doneMeans": [],
        "origin": { "kind": "bot_chat" },
        "deliveryHistory": [],
        "legacyPayloadPadding": padding,
    })
    .to_string()
}

#[allow(clippy::too_many_arguments)]
fn seed_closed_matter(
    conn: &Connection,
    scope: &str,
    bot_id: &str,
    logical: &str,
    num: i64,
    changed_at_ms: i64,
    status: &str,
    brief_padding: &str,
    resource_padding: &str,
    worktree_state: &str,
) {
    let mid = format!("m-closed-{num:04}");
    let rid = format!("r-closed-{num:04}");
    let sid = format!("s-closed-{num:04}");
    let res_id = format!("res-closed-{num:04}");
    let ts_iso = format!("2026-12-10T00:{:02}:{:02}.000Z", (num / 60) % 60, num % 60);
    let brief = empty_brief_json(&mid, num, status, &ts_iso, brief_padding);
    let delivery_json = if status == "delivered" {
        Some(json!({ "summary": format!("Done #{num}"), "deliveredAt": ts_iso }).to_string())
    } else {
        None
    };
    let cancel_json = if status == "cancelled" {
        json!({ "reason": "closed", "settling": false }).to_string()
    } else {
        "{}".to_owned()
    };
    conn.execute(
        "INSERT INTO matters(
            matter_id,scope,owner_bot_id,logical_conversation_id,number,brief_revision,
            brief_json,status,delivery_contract,changed_at,created_at,delivery_json,cancel_json
        ) VALUES(?1,?2,?3,?4,?5,1,?6,?7,'conditional_fix',?8,?8,?9,?10)",
        params![
            mid,
            scope,
            bot_id,
            logical,
            num,
            brief,
            status,
            changed_at_ms,
            delivery_json,
            cancel_json
        ],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO matter_session_owners(scope,session_id,matter_id) VALUES(?1,?2,?3)",
        params![scope, sid, mid],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO matter_runs(
            run_id,scope,matter_id,brief_revision,session_id,epoch,attempt_no,
            execution_mode,isolation,delivery_contract,contract_json,contract_digest,
            state,started_at,ended_at
        ) VALUES(?1,?2,?3,1,?4,0,1,'read_only','none','research_report','{}','legacy-digest','settled',?5,?6)",
        params![rid, scope, mid, sid, changed_at_ms - 1000, changed_at_ms],
    )
    .unwrap();
    let resource_json = json!({ "legacyResourceBlob": resource_padding }).to_string();
    conn.execute(
        "INSERT INTO run_resources(run_id,resource_revision,worktree_cleanup_state,receipt_ref,resource_json)
         VALUES(?1,1,?2,NULL,?3)",
        params![rid, worktree_state, resource_json],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO matter_results(
            result_id,workspace_id,matter_id,brief_revision,run_id,session_id,epoch,attempt_no,
            evidence_digest,ended_at,execution_outcome,verification_status,verification_json,
            finalization_status,finalization_reply_message_id,finalization_summary,
            timeline_delivery_status,timeline_message_id,needs_user_action_kind,needs_user_action_json
        ) VALUES(?1,?2,?3,1,?4,?5,0,1,'ev-digest',?6,'completed','passed','{}',
                 'completed',?7,?8,'acked',?9,NULL,NULL)",
        params![
            res_id,
            scope,
            mid,
            rid,
            sid,
            changed_at_ms,
            format!("reply-{num}"),
            format!("Completed #{num}"),
            format!("msg-{num}"),
        ],
    )
    .unwrap();
}

#[test]
fn r08_v2_1_two_partition_bounded_projection_no_invisibility_and_cursor_pagination() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let ws = temp.path().join("workspace");
    fs::create_dir_all(&ws).unwrap();

    let host = crate::NativeProjectHost::new(&home, "wave-d-r08-1", Some(2)).unwrap();
    let (entry, profile) = host.bind_workspace(&ws, Some("HeavyBot")).unwrap();
    host.ensure_lease(&entry.workspace_id).unwrap();
    let logical = host.logical_main(&profile).unwrap();
    let bot_id = profile.registration_id.as_deref().unwrap().to_owned();
    let scope = entry.workspace_id.as_str();

    {
        let conn = Connection::open(home.join(MATTER_DATABASE)).unwrap();
        let tx = conn.unchecked_transaction().unwrap();

        // 165 closed terminal Matters with NEWER timestamps (1_700_000_010_000 .. +165s).
        for i in 1..=165_i64 {
            let status = if i % 5 == 0 { "cancelled" } else { "delivered" };
            seed_closed_matter(
                &tx,
                scope,
                &bot_id,
                &logical,
                100 + i,
                1_700_000_000_000 + i * 1000,
                status,
                "pad",
                "res",
                "none",
            );
        }

        // 7 active / unclosed Matters and 1 archived historical unknown with DELIBERATELY OLDER timestamps (1_600_000_001_000 .. +8s)
        // — far older than ALL 165 closed Matters! None of them may EVER be hidden/truncated.
        let old_base = 1_600_000_000_000_i64;

        // 1. pending
        tx.execute(
            "INSERT INTO matters(matter_id,scope,owner_bot_id,logical_conversation_id,number,brief_revision,brief_json,status,delivery_contract,changed_at,created_at)
             VALUES('m-act-1',?1,?2,?3,1,1,?4,'pending','conditional_fix',?5,?5)",
            params![scope, bot_id, logical, empty_brief_json("m-act-1", 1, "pending", "2025-01-01T00:00:01Z", ""), old_base + 1],
        )
        .unwrap();

        // 2. in_progress
        tx.execute(
            "INSERT INTO matters(matter_id,scope,owner_bot_id,logical_conversation_id,number,brief_revision,brief_json,status,delivery_contract,changed_at,created_at)
             VALUES('m-act-2',?1,?2,?3,2,1,?4,'in_progress','conditional_fix',?5,?5)",
            params![scope, bot_id, logical, empty_brief_json("m-act-2", 2, "in_progress", "2025-01-01T00:00:02Z", ""), old_base + 2],
        )
        .unwrap();

        // 3. waiting
        tx.execute(
            "INSERT INTO matters(matter_id,scope,owner_bot_id,logical_conversation_id,number,brief_revision,brief_json,status,delivery_contract,changed_at,created_at,waiting_json)
             VALUES('m-act-3',?1,?2,?3,3,1,?4,'waiting','conditional_fix',?5,?5,'{\"reason\":\"waiting legacy\"}')",
            params![scope, bot_id, logical, empty_brief_json("m-act-3", 3, "waiting", "2025-01-01T00:00:03Z", ""), old_base + 3],
        )
        .unwrap();

        // 4. Delivered matter with a historical unknown. Its run stays auditable in the archive.
        tx.execute(
            "INSERT INTO matters(matter_id,scope,owner_bot_id,logical_conversation_id,number,brief_revision,brief_json,status,delivery_contract,changed_at,created_at,delivery_json)
             VALUES('m-closed-history',?1,?2,?3,4,1,?4,'delivered','code_patch',?5,?5,'{\"summary\":\"partial\"}')",
            params![scope, bot_id, logical, empty_brief_json("m-closed-history", 4, "delivered", "2025-01-01T00:00:04Z", ""), old_base + 4],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO matter_session_owners VALUES(?1,'s-act-4','m-closed-history')",
            [scope],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO matter_runs(run_id,scope,matter_id,brief_revision,session_id,epoch,attempt_no,execution_mode,isolation,delivery_contract,contract_json,contract_digest,state,started_at)
             VALUES('r-act-4',?1,'m-closed-history',1,'s-act-4',0,1,'write','none','code_patch','{}','d4','effect_unknown',?2)",
            params![scope, old_base + 4],
        )
        .unwrap();

        // 5. delivered matter with unfinalized result (finalization_status = 'pending')
        tx.execute(
            "INSERT INTO matters(matter_id,scope,owner_bot_id,logical_conversation_id,number,brief_revision,brief_json,status,delivery_contract,changed_at,created_at,delivery_json)
             VALUES('m-act-5',?1,?2,?3,5,1,?4,'delivered','conditional_fix',?5,?5,'{\"summary\":\"unfin\"}')",
            params![scope, bot_id, logical, empty_brief_json("m-act-5", 5, "delivered", "2025-01-01T00:00:05Z", ""), old_base + 5],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO matter_session_owners VALUES(?1,'s-act-5','m-act-5')",
            [scope],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO matter_runs(run_id,scope,matter_id,brief_revision,session_id,epoch,attempt_no,execution_mode,isolation,delivery_contract,contract_json,contract_digest,state,started_at,ended_at)
             VALUES('r-act-5',?1,'m-act-5',1,'s-act-5',0,1,'read_only','none','research_report','{}','d5','settled',?2,?2)",
            params![scope, old_base + 5],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO matter_results(result_id,workspace_id,matter_id,brief_revision,run_id,session_id,epoch,attempt_no,evidence_digest,ended_at,execution_outcome,verification_status,verification_json,finalization_status,timeline_delivery_status)
             VALUES('res-act-5',?1,'m-act-5',1,'r-act-5','s-act-5',0,1,'ev5',?2,'completed','passed','{}','pending','none')",
            params![scope, old_base + 5],
        )
        .unwrap();

        // 6. delivered matter with unacked timeline delivery
        tx.execute(
            "INSERT INTO matters(matter_id,scope,owner_bot_id,logical_conversation_id,number,brief_revision,brief_json,status,delivery_contract,changed_at,created_at,delivery_json)
             VALUES('m-act-6',?1,?2,?3,6,1,?4,'delivered','conditional_fix',?5,?5,'{\"summary\":\"unacked\"}')",
            params![scope, bot_id, logical, empty_brief_json("m-act-6", 6, "delivered", "2025-01-01T00:00:06Z", ""), old_base + 6],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO matter_session_owners VALUES(?1,'s-act-6','m-act-6')",
            [scope],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO matter_runs(run_id,scope,matter_id,brief_revision,session_id,epoch,attempt_no,execution_mode,isolation,delivery_contract,contract_json,contract_digest,state,started_at,ended_at)
             VALUES('r-act-6',?1,'m-act-6',1,'s-act-6',0,1,'read_only','none','research_report','{}','d6','settled',?2,?2)",
            params![scope, old_base + 6],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO matter_results(result_id,workspace_id,matter_id,brief_revision,run_id,session_id,epoch,attempt_no,evidence_digest,ended_at,execution_outcome,verification_status,verification_json,finalization_status,finalization_reply_message_id,timeline_delivery_status)
             VALUES('res-act-6',?1,'m-act-6',1,'r-act-6','s-act-6',0,1,'ev6',?2,'completed','passed','{}','completed','reply-act-6','pending')",
            params![scope, old_base + 6],
        )
        .unwrap();

        // 7. delivered matter with open decision_gate
        tx.execute(
            "INSERT INTO matters(matter_id,scope,owner_bot_id,logical_conversation_id,number,brief_revision,brief_json,status,delivery_contract,changed_at,created_at,delivery_json)
             VALUES('m-act-7',?1,?2,?3,7,1,?4,'delivered','conditional_fix',?5,?5,'{\"summary\":\"gate\"}')",
            params![scope, bot_id, logical, empty_brief_json("m-act-7", 7, "delivered", "2025-01-01T00:00:07Z", ""), old_base + 7],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO decision_gates(gate_id,scope,matter_id,expected_matter_version,context_md,questions_json,status,created_at,updated_at,version)
             VALUES('gate-act-7',?1,'m-act-7',1,'Need decision','[{\"id\":\"q1\",\"prompt\":\"Proceed?\"}]','open','2025-01-01T00:00:07Z','2025-01-01T00:00:07Z',1)",
            [scope],
        )
        .unwrap();

        // 8. delivered matter with active managed git_worktree having uncommitted dirty changes
        tx.execute(
            "INSERT INTO matters(matter_id,scope,owner_bot_id,logical_conversation_id,number,brief_revision,brief_json,status,delivery_contract,changed_at,created_at,delivery_json)
             VALUES('m-act-8',?1,?2,?3,8,1,?4,'delivered','code_patch',?5,?5,'{\"summary\":\"dirty wt\"}')",
            params![scope, bot_id, logical, empty_brief_json("m-act-8", 8, "delivered", "2025-01-01T00:00:08Z", ""), old_base + 8],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO matter_session_owners VALUES(?1,'s-act-8','m-act-8')",
            [scope],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO matter_runs(run_id,scope,matter_id,brief_revision,session_id,epoch,attempt_no,execution_mode,isolation,delivery_contract,contract_json,contract_digest,state,started_at,ended_at)
             VALUES('r-act-8',?1,'m-act-8',1,'s-act-8',0,1,'write','worktree','code_patch','{\"schemaVersion\":1,\"workspaceBinding\":\"git_worktree\"}','d8','settled',?2,?2)",
            params![scope, old_base + 8],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO run_resources(run_id,resource_revision,worktree_cleanup_state,receipt_ref,resource_json)
             VALUES('r-act-8',1,'live',NULL,'{\"worktreeFacts\":{\"dirtyCount\":2,\"untrackedCount\":1,\"aheadCommits\":1}}')",
            [],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO matter_results(result_id,workspace_id,matter_id,brief_revision,run_id,session_id,epoch,attempt_no,evidence_digest,ended_at,execution_outcome,verification_status,verification_json,finalization_status,finalization_reply_message_id,timeline_delivery_status,timeline_message_id)
             VALUES('res-act-8',?1,'m-act-8',1,'r-act-8','s-act-8',0,1,'ev8',?2,'completed','passed','{\"deterministic_gate\":{\"state\":\"blocked\",\"codes\":[\"dirty_worktree\"]}}','completed','reply-act-8','acked','msg-act-8')",
            params![scope, old_base + 8],
        )
        .unwrap();

        tx.commit().unwrap();
    }

    let kernel = MatterKernelV10::open_live(&home).unwrap();
    let snap = kernel
        .read_bot_projection_snapshot_with_options(
            scope,
            &bot_id,
            &logical,
            None,
            ProjectionSnapshotOptions::for_read_projection_v1(),
        )
        .unwrap();

    // Partition 1: 100% of all 7 active/unclosed Matters are returned regardless of old timestamps.
    assert_eq!(snap.active_matter_count, 7);
    let snap_ids: BTreeSet<&str> = snap.matters.iter().map(|m| m.matter_id.as_str()).collect();
    assert!(!snap_ids.contains("m-closed-history"));
    for i in [1, 2, 3, 5, 6, 7, 8] {
        let id = format!("m-act-{i}");
        assert!(
            snap_ids.contains(id.as_str()),
            "active/unclosed matter {id} must NEVER be truncated out of snapshot"
        );
    }

    // Partition 2: Closed window strictly bounded to DEFAULT_CLOSED_MATTER_WINDOW (30).
    assert_eq!(snap.matters.len(), 7 + DEFAULT_CLOSED_MATTER_WINDOW);
    assert_eq!(snap.archived_total, 166);
    assert!(snap.has_more_archived);
    assert!(snap.next_archived_cursor.is_some());

    // Child tables strictly pruned to selected matter_ids (ZERO leakage from 136 excluded archived matters).
    assert!(
        snap.runs
            .iter()
            .all(|r| snap_ids.contains(r.matter_id.as_str()))
    );
    assert!(
        snap.results
            .iter()
            .all(|r| snap_ids.contains(r.matter_id.as_str()))
    );
    let selected_run_ids: BTreeSet<&str> = snap.runs.iter().map(|r| r.run_id.as_str()).collect();
    assert!(
        snap.resources
            .iter()
            .all(|x| selected_run_ids.contains(x.run_id.as_str()))
    );
    assert!(
        snap.views
            .iter()
            .all(|v| snap_ids.contains(v.matter_id.as_str()))
    );

    // Full read_projection_v1 carries bounded items, archive metadata, and exact open gate action!
    let main = Main {
        workspace: scope,
        bot: &bot_id,
        logical: &logical,
    };
    let req = ReadProjectionV1Request {
        workspace_id: scope.to_owned(),
        bot_id: bot_id.clone(),
        logical_conversation_id: logical.clone(),
        after_seq: None,
        cursor: None,
        limit: 50,
        locale: "zh".to_owned(),
    };
    let proj = read_projection_v1(&kernel, main, &req, vec![]).unwrap();
    assert_eq!(proj.items.len(), 7 + DEFAULT_CLOSED_MATTER_WINDOW);
    let dirty = proj
        .items
        .iter()
        .find(|m| m.matter_id == "m-act-8")
        .unwrap();
    assert_eq!(dirty.presentation.phase, Phase::NeedsUser);
    assert_eq!(dirty.presentation.badge_label.zh, "有未提交改动");
    assert_eq!(proj.archived_total, Some(166));
    assert_eq!(proj.has_more_archived, Some(true));
    assert!(proj.next_archived_cursor.is_some());
    assert!(
        proj.actions
            .iter()
            .any(|a| a.kind == "decision_gate" && a.action_id.contains("gate-act-7")),
        "open decision gate on oldest active matter must reach ProjectionBar actions"
    );

    // Deterministic cursor pagination traverses ALL remaining 136 archived Matters with 0 duplicates, 0 gaps,
    // and authoritative MatterPresentationV1 on every single row!
    let mut seen_closed: BTreeSet<String> = snap
        .matters
        .iter()
        .filter(|m| m.matter_id.starts_with("m-closed-"))
        .map(|m| m.matter_id.clone())
        .collect();
    assert_eq!(seen_closed.len(), 30);

    let mut cursor = proj.next_archived_cursor.clone();
    let mut extra_count = 0usize;
    while let Some(cur) = cursor.take() {
        let page = read_archived_matters_page(&kernel, main, Some(&cur), 25).unwrap();
        for item in &page.items {
            assert!(
                item.matter_id.starts_with("m-closed-"),
                "archive page must only contain closed terminal matters, got {}",
                item.matter_id
            );
            assert!(
                seen_closed.insert(item.matter_id.clone()),
                "duplicate archived matter {} in cursor pagination",
                item.matter_id
            );
            let pres = &item.presentation;
            assert!(!pres.badge_label.zh.is_empty());
            assert!(!pres.badge_label.en.is_empty());
            extra_count += 1;
        }
        if page.has_more {
            assert!(page.next_cursor.is_some());
            cursor = page.next_cursor;
        } else {
            assert!(page.next_cursor.is_none());
        }
    }
    assert_eq!(extra_count, 136);
    assert_eq!(seen_closed.len(), 166);
    assert!(seen_closed.contains("m-closed-history"));
}

#[test]
fn r08_v2_2_heavy_180mb_legacy_db_cold_and_warm_projection_under_50ms() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let ws = temp.path().join("workspace");
    fs::create_dir_all(&ws).unwrap();

    let host = crate::NativeProjectHost::new(&home, "wave-d-r08-2", Some(2)).unwrap();
    let (entry, profile) = host.bind_workspace(&ws, Some("Heavy180MB")).unwrap();
    host.ensure_lease(&entry.workspace_id).unwrap();
    let logical = host.logical_main(&profile).unwrap();
    let bot_id = profile.registration_id.as_deref().unwrap().to_owned();
    let scope = entry.workspace_id.as_str();
    drop(host);

    let db_path = home.join(MATTER_DATABASE);
    {
        let conn = Connection::open(&db_path).unwrap();
        // Fast fixture synthesis only; live reads below reopen via MatterKernelV10::open_live.
        conn.execute_batch("PRAGMA synchronous = OFF; PRAGMA journal_mode = WAL;")
            .unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        let big_brief_pad = "B".repeat(750_000); // ~750 KB
        let big_res_pad = "R".repeat(420_000); // ~420 KB -> ~1.17 MB per Matter * 160 ~= 188 MB
        for i in 1..=160_i64 {
            let status = if i % 6 == 0 { "cancelled" } else { "delivered" };
            seed_closed_matter(
                &tx,
                scope,
                &bot_id,
                &logical,
                100 + i,
                1_700_000_000_000 + i * 1000,
                status,
                &big_brief_pad,
                &big_res_pad,
                "unknown",
            );
        }
        // 5 active Matters older than all 160 closed Matters.
        for i in 1..=5_i64 {
            let id = format!("m-active-{i}");
            let status = if i == 1 { "waiting" } else { "in_progress" };
            let waiting = (status == "waiting").then_some("{\"reason\":\"migrated wait\"}");
            tx.execute(
                "INSERT INTO matters(matter_id,scope,owner_bot_id,logical_conversation_id,number,brief_revision,brief_json,status,delivery_contract,changed_at,created_at,waiting_json)
                 VALUES(?1,?2,?3,?4,?5,1,?6,?7,'conditional_fix',?8,?8,?9)",
                params![
                    id,
                    scope,
                    bot_id,
                    logical,
                    i,
                    empty_brief_json(&id, i, status, "2025-01-01T00:00:00Z", ""),
                    status,
                    1_600_000_000_000 + i * 1000,
                    waiting,
                ],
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
        "R08-v2 #2 requires >= 180 MB SQLite DB, got {db_bytes} bytes"
    );

    let main = Main {
        workspace: scope,
        bot: &bot_id,
        logical: &logical,
    };
    let req = ReadProjectionV1Request {
        workspace_id: scope.to_owned(),
        bot_id: bot_id.clone(),
        logical_conversation_id: logical.clone(),
        after_seq: None,
        cursor: None,
        limit: 50,
        locale: "zh".to_owned(),
    };

    // Cold open + first snapshot & read_projection_v1
    let cold_kernel = MatterKernelV10::open_live(&home).unwrap();
    let t0 = Instant::now();
    let cold_snap = cold_kernel
        .read_bot_projection_snapshot_with_options(
            scope,
            &bot_id,
            &logical,
            None,
            ProjectionSnapshotOptions::for_read_projection_v1(),
        )
        .unwrap();
    let cold_snap_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let t1 = Instant::now();
    let cold_proj = read_projection_v1(&cold_kernel, main, &req, vec![]).unwrap();
    let cold_proj_ms = t1.elapsed().as_secs_f64() * 1000.0;

    assert_eq!(cold_snap.active_matter_count, 5);
    assert_eq!(cold_snap.matters.len(), 35);
    assert_eq!(cold_proj.items.len(), 35);
    assert_eq!(cold_proj.archived_total, Some(160));

    // Warm repeated reads (10x)
    let mut warm_snap_ms = Vec::with_capacity(10);
    let mut warm_proj_ms = Vec::with_capacity(10);
    for _ in 0..10 {
        let s0 = Instant::now();
        let s = cold_kernel
            .read_bot_projection_snapshot_with_options(
                scope,
                &bot_id,
                &logical,
                None,
                ProjectionSnapshotOptions::for_read_projection_v1(),
            )
            .unwrap();
        warm_snap_ms.push(s0.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(s.matters.len(), 35);

        let p0 = Instant::now();
        let p = read_projection_v1(&cold_kernel, main, &req, vec![]).unwrap();
        warm_proj_ms.push(p0.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(p.items.len(), 35);
    }
    warm_snap_ms.sort_by(f64::total_cmp);
    warm_proj_ms.sort_by(f64::total_cmp);
    let snap_p50 = warm_snap_ms[5];
    let snap_p95 = warm_snap_ms[9];
    let proj_p50 = warm_proj_ms[5];
    let proj_p95 = warm_proj_ms[9];

    println!(
        "R08_V2_BENCHMARK db_bytes={db_bytes} matters=165 active=5 closed=160 cold_snap_ms={cold_snap_ms:.2} cold_proj_ms={cold_proj_ms:.2} warm_snap_p50_ms={snap_p50:.2} warm_snap_max_ms={snap_p95:.2} warm_proj_p50_ms={proj_p50:.2} warm_proj_max_ms={proj_p95:.2}"
    );

    assert!(
        cold_snap_ms < 50.0,
        "cold read_bot_projection_snapshot must be < 50 ms on 180 MB DB, got {cold_snap_ms:.2} ms"
    );
    assert!(
        cold_proj_ms < 50.0,
        "cold read_projection_v1 must be < 50 ms on 180 MB DB, got {cold_proj_ms:.2} ms"
    );
    assert!(
        snap_p95 < 50.0,
        "warm read_bot_projection_snapshot max must be < 50 ms on 180 MB DB, got {snap_p95:.2} ms"
    );
    assert!(
        proj_p95 < 50.0,
        "warm read_projection_v1 max must be < 50 ms on 180 MB DB, got {proj_p95:.2} ms"
    );
    // `temp` drops here and immediately removes the ~188 MB temporary SQLite DB.
}

#[tokio::test]
async fn r08_v2_3_unknown_worktree_four_condition_self_heal_and_guardrails() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let ws_a = temp.path().join("ws-positive");
    let ws_b = temp.path().join("ws-negative");
    let ws_c = temp.path().join("ws-quiesce");
    fs::create_dir_all(&ws_a).unwrap();
    fs::create_dir_all(&ws_b).unwrap();
    fs::create_dir_all(&ws_c).unwrap();

    let host = crate::NativeProjectHost::new(&home, "wave-d-r08-3", Some(2)).unwrap();
    let (entry_a, profile_a) = host.bind_workspace(&ws_a, Some("HealPos")).unwrap();
    let (entry_b, profile_b) = host.bind_workspace(&ws_b, Some("HealNeg")).unwrap();
    let (entry_c, profile_c) = host.bind_workspace(&ws_c, Some("HealQuiesce")).unwrap();
    host.ensure_lease(&entry_a.workspace_id).unwrap();
    host.ensure_lease(&entry_b.workspace_id).unwrap();
    host.ensure_lease(&entry_c.workspace_id).unwrap();
    let logical_a = host.logical_main(&profile_a).unwrap();
    let logical_b = host.logical_main(&profile_b).unwrap();
    let logical_c = host.logical_main(&profile_c).unwrap();
    let bot_a = profile_a.registration_id.as_deref().unwrap().to_owned();
    let bot_b = profile_b.registration_id.as_deref().unwrap().to_owned();
    let bot_c = profile_c.registration_id.as_deref().unwrap().to_owned();

    let absent_wt = home
        .join("goal-plans")
        .join("worktrees")
        .join("plan-gone")
        .join("plan-gone");
    let dirty_wt_b = home
        .join("goal-plans")
        .join("worktrees")
        .join("plan-dirty-b")
        .join("plan-dirty-b");
    let dirty_wt_c = home
        .join("goal-plans")
        .join("worktrees")
        .join("plan-dirty-c")
        .join("plan-dirty-c");
    fs::create_dir_all(&dirty_wt_b).unwrap();
    fs::create_dir_all(&dirty_wt_c).unwrap();
    let dirty_file_b = dirty_wt_b.join("dirty.txt");
    let dirty_file_c = dirty_wt_c.join("dirty.txt");
    let dirty_bytes = b"owner-uncommitted-changes-must-survive\n";
    fs::write(&dirty_file_b, dirty_bytes).unwrap();
    fs::write(&dirty_file_c, dirty_bytes).unwrap();

    // Seed Workspace A (positive self-heal: settled isolation='none' + settled absent managed worktree)
    {
        let conn = Connection::open(home.join(MATTER_DATABASE)).unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        // A1: isolation='none', settled, worktree_cleanup_state='unknown'
        tx.execute(
            "INSERT INTO matters(matter_id,scope,owner_bot_id,logical_conversation_id,number,brief_revision,brief_json,status,delivery_contract,changed_at,created_at,delivery_json)
             VALUES('m-a1',?1,?2,?3,1,1,'{}','delivered','research_report',1000,1000,'{}')",
            params![entry_a.workspace_id, bot_a, logical_a],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO matter_session_owners VALUES(?1,'s-a1','m-a1')",
            [&entry_a.workspace_id],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO matter_runs(run_id,scope,matter_id,brief_revision,session_id,epoch,attempt_no,execution_mode,isolation,delivery_contract,contract_json,contract_digest,state,started_at,ended_at)
             VALUES('r-a1',?1,'m-a1',1,'s-a1',0,1,'read_only','none','research_report','{}','da1','settled',900,1000)",
            [&entry_a.workspace_id],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO run_resources VALUES('r-a1',1,'unknown',NULL,'{\"legacy\":true}')",
            [],
        )
        .unwrap();

        // A2: isolation='worktree', settled, absent managed worktree path on disk
        tx.execute(
            "INSERT INTO matters(matter_id,scope,owner_bot_id,logical_conversation_id,number,brief_revision,brief_json,status,delivery_contract,changed_at,created_at,delivery_json)
             VALUES('m-a2',?1,?2,?3,2,1,'{}','delivered','code_patch',2000,2000,'{}')",
            params![entry_a.workspace_id, bot_a, logical_a],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO matter_session_owners VALUES(?1,'s-a2','m-a2')",
            [&entry_a.workspace_id],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO matter_runs(run_id,scope,matter_id,brief_revision,session_id,epoch,attempt_no,execution_mode,isolation,delivery_contract,contract_json,contract_digest,state,started_at,ended_at)
             VALUES('r-a2',?1,'m-a2',1,'s-a2',0,1,'write','worktree','code_patch','{}','da2','settled',1900,2000)",
            [&entry_a.workspace_id],
        )
        .unwrap();
        let a2_res = json!({ "deliveryBinding": { "worktreePath": absent_wt } }).to_string();
        tx.execute(
            "INSERT INTO run_resources VALUES('r-a2',1,'unknown',NULL,?1)",
            [a2_res],
        )
        .unwrap();

        // Seed Workspace B (4 negative guardrails — NONE may be marked 'cleaned'!)
        for (idx, (mid, rid, sid, rstate, res_json)) in [
            (
                "m-b1",
                "r-b1",
                "s-b1",
                "running",
                json!({ "deliveryBinding": { "worktreePath": absent_wt } }).to_string(),
            ),
            (
                "m-b2",
                "r-b2",
                "s-b2",
                "effect_unknown",
                json!({ "deliveryBinding": { "worktreePath": absent_wt } }).to_string(),
            ),
            (
                "m-b3",
                "r-b3",
                "s-b3",
                "settled",
                json!({ "deliveryBinding": { "worktreePath": dirty_wt_b } }).to_string(),
            ),
            (
                "m-b4",
                "r-b4",
                "s-b4",
                "settled",
                json!({ "deliveryBinding": { "worktreePath": "/tmp/unmanaged/../outside" } })
                    .to_string(),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let num = (idx + 1) as i64;
            tx.execute(
                "INSERT INTO matters(matter_id,scope,owner_bot_id,logical_conversation_id,number,brief_revision,brief_json,status,delivery_contract,changed_at,created_at,delivery_json)
                 VALUES(?1,?2,?3,?4,?5,1,'{}','delivered','code_patch',3000,3000,'{}')",
                params![mid, entry_b.workspace_id, bot_b, logical_b, num],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO matter_session_owners VALUES(?1,?2,?3)",
                params![entry_b.workspace_id, sid, mid],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO matter_runs(run_id,scope,matter_id,brief_revision,session_id,epoch,attempt_no,execution_mode,isolation,delivery_contract,contract_json,contract_digest,state,started_at,ended_at)
                 VALUES(?1,?2,?3,1,?4,0,1,'write','worktree','code_patch','{}',?5,?6,2900,3000)",
                params![rid, entry_b.workspace_id, mid, sid, format!("db{num}"), rstate],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO run_resources VALUES(?1,1,'unknown',NULL,?2)",
                params![rid, res_json],
            )
            .unwrap();
        }

        // Seed Workspace C (ONLY settled existing dirty worktree -> Branch C quiesce against 60s spin)
        tx.execute(
            "INSERT INTO matters(matter_id,scope,owner_bot_id,logical_conversation_id,number,brief_revision,brief_json,status,delivery_contract,changed_at,created_at,delivery_json)
             VALUES('m-c1',?1,?2,?3,1,1,'{}','delivered','code_patch',4000,4000,'{}')",
            params![entry_c.workspace_id, bot_c, logical_c],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO matter_session_owners VALUES(?1,'s-c1','m-c1')",
            [&entry_c.workspace_id],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO matter_runs(run_id,scope,matter_id,brief_revision,session_id,epoch,attempt_no,execution_mode,isolation,delivery_contract,contract_json,contract_digest,state,started_at,ended_at)
             VALUES('r-c1',?1,'m-c1',1,'s-c1',0,1,'write','worktree','code_patch','{}','dc1','settled',3900,4000)",
            [&entry_c.workspace_id],
        )
        .unwrap();
        let c1_res = json!({ "deliveryBinding": { "worktreePath": dirty_wt_c } }).to_string();
        tx.execute(
            "INSERT INTO run_resources VALUES('r-c1',1,'unknown',NULL,?1)",
            [c1_res],
        )
        .unwrap();

        tx.commit().unwrap();
    }

    // Verify pre-heal: Workspace A needs maintenance and blocks erasure!
    let mut kernel = MatterKernelV10::open_live(&home).unwrap();
    assert!(
        kernel
            .needs_matter_maintenance(&entry_a.workspace_id)
            .unwrap()
    );
    let writer_a = kernel
        .workspace_writer_state(&entry_a.workspace_id)
        .unwrap()
        .unwrap();
    let seq_before = writer_a.projection_seq;
    let fence_a = Fence {
        workspace: &entry_a.workspace_id,
        owner: &writer_a.owner,
        generation: writer_a.generation,
        now: writer_a.lease_until - 1000,
    };
    assert!(matches!(
        kernel.erase_workspace(fence_a, false),
        Err(KernelError::Unknown)
    ));
    drop(kernel);

    // Self-heal Workspace A
    let rep_a = host
        .self_heal_unknown_worktree_resources(&entry_a.workspace_id)
        .unwrap();
    assert_eq!(rep_a.scanned, 2);
    assert_eq!(rep_a.healed_none, 1);
    assert_eq!(rep_a.healed_cleaned, 1);
    assert_eq!(rep_a.retained_unknown, 0);
    assert_eq!(rep_a.errors, 0);

    // Zero business mutation (projection_seq unchanged), zero main-Bot inbox wake,
    // needs_matter_maintenance -> false, and workspace erasure UNBLOCKED!
    let mut kernel = MatterKernelV10::open_live(&home).unwrap();
    let writer_a_after = kernel
        .workspace_writer_state(&entry_a.workspace_id)
        .unwrap()
        .unwrap();
    assert_eq!(writer_a_after.projection_seq, seq_before);
    assert!(
        host.inbox()
            .take_batch(&entry_a.workspace_id, i64::MAX, true)
            .events
            .is_empty()
    );
    assert!(
        !kernel
            .needs_matter_maintenance(&entry_a.workspace_id)
            .unwrap()
    );
    kernel
        .erase_workspace(fence_a, false)
        .expect("self-healed workspace A must now erase cleanly");
    drop(kernel);

    // Negative guardrails on Workspace B: ZERO false heals, dirty file byte-identical, erasure still blocked!
    let rep_b = host
        .self_heal_unknown_worktree_resources(&entry_b.workspace_id)
        .unwrap();
    assert_eq!(rep_b.healed_none, 0);
    assert_eq!(rep_b.healed_cleaned, 0);
    assert_eq!(rep_b.retained_unknown, 2); // only settled r-b3 & r-b4 entered candidate scan; running/effect_unknown excluded in SQL!
    assert_eq!(fs::read(&dirty_file_b).unwrap(), dirty_bytes);
    {
        let conn = Connection::open(home.join(MATTER_DATABASE)).unwrap();
        for rid in ["r-b1", "r-b2", "r-b3", "r-b4"] {
            let st: String = conn
                .query_row(
                    "SELECT worktree_cleanup_state FROM run_resources WHERE run_id=?",
                    [rid],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(st, "unknown", "{rid} MUST stay unknown");
        }
    }
    let mut kernel = MatterKernelV10::open_live(&home).unwrap();
    let writer_b = kernel
        .workspace_writer_state(&entry_b.workspace_id)
        .unwrap()
        .unwrap();
    let fence_b = Fence {
        workspace: &entry_b.workspace_id,
        owner: &writer_b.owner,
        generation: writer_b.generation,
        now: writer_b.lease_until - 1000,
    };
    assert!(matches!(
        kernel.erase_workspace(fence_b, false),
        Err(KernelError::Unknown)
    ));
    drop(kernel);

    // Branch C: dirty worktree retained as 'unknown', dirty file intact, AND zero 60s maintenance spin!
    let cancel = CancellationToken::new();
    let t0 = "2026-12-17T10:00:00.000Z";
    assert!(
        host.maintenance_preflight(&entry_c.workspace_id, t0, None)
            .needs_run
    );
    let mrep = host
        .run_background_maintenance(&entry_c.workspace_id, t0, None, &cancel)
        .await
        .unwrap();
    assert_eq!(mrep.self_healed_worktrees, 0);
    assert_eq!(fs::read(&dirty_file_c).unwrap(), dirty_bytes);
    // Subsequent 60s ticks within cooldown MUST stay quiescent (zero 60s spin storm).
    for ts in [
        "2026-12-17T10:01:00.000Z",
        "2026-12-17T10:02:00.000Z",
        "2026-12-17T10:05:00.000Z",
    ] {
        assert!(
            !host
                .maintenance_preflight(&entry_c.workspace_id, ts, None)
                .needs_run,
            "Branch C retained dirty worktree must NOT spin maintenance at {ts}"
        );
    }
    // After user removes the dirty worktree and cooldown elapses, maintenance wakes once and heals to 'cleaned'!
    fs::remove_dir_all(&dirty_wt_c).unwrap();
    let t16 = "2026-12-17T10:16:00.000Z";
    assert!(
        host.maintenance_preflight(&entry_c.workspace_id, t16, None)
            .needs_run
    );
    let mrep2 = host
        .run_background_maintenance(&entry_c.workspace_id, t16, None, &cancel)
        .await
        .unwrap();
    assert_eq!(mrep2.self_healed_worktrees, 1);
    assert!(
        !host
            .maintenance_preflight(&entry_c.workspace_id, "2026-12-17T10:17:00.000Z", None)
            .needs_run
    );
}

#[test]
fn r08_v2_4_six_legacy_incomplete_classes_zero_remigration_and_quarantine_guard() {
    // 1. Real v9 SQLite -> v10 candidate upgrade opens directly as live v10 with zero rebuild!
    {
        let mig_dir = tempfile::tempdir().unwrap();
        let v9_home = mig_dir.path().join("v9");
        let v9_db_path = v9_home.join(MATTER_DATABASE);
        fs::create_dir_all(v9_db_path.parent().unwrap()).unwrap();
        MatterStore::new(&v9_home).create_legacy_fixture().unwrap();
        let v9 = Connection::open(&v9_db_path).unwrap();
        v9.execute_batch(
            "INSERT INTO matter_numbers VALUES('w-mig',1);
             INSERT INTO matters(matter_id,scope,number,document)
             VALUES('m-v9','w-mig',1,'{\"matterId\":\"m-v9\",\"number\":1,\"title\":\"Old v9 task\",\"goal\":\"Migrate cleanly\",\"status\":\"waiting\",\"waiting\":{\"reason\":\"legacy wait\",\"source\":{\"kind\":\"external\",\"ref\":\"ext-1\"}},\"revision\":1,\"briefRevision\":1,\"createdAt\":\"2026-12-01T00:00:00.000Z\",\"updatedAt\":\"2026-12-01T00:00:00.000Z\",\"lastEffectiveChangeAt\":\"2026-12-01T00:00:00.000Z\",\"needsYou\":false,\"cancelSettling\":false,\"doneMeans\":[],\"origin\":{\"kind\":\"bot_chat\",\"ref\":\"msg-v9\"},\"deliveryHistory\":[]}');
             INSERT INTO matter_session_owners VALUES('w-mig','s-v9','m-v9');
             INSERT INTO matter_runs(matter_id,scope,session_id,follow_up_epoch,document)
             VALUES('m-v9','w-mig','s-v9',0,'{\"role\":\"worker\",\"executionMode\":\"write\",\"state\":\"settled\",\"endedAt\":\"2026-12-01T00:01:00.000Z\"}');",
        )
        .unwrap();
        drop(v9);

        let v10_dir = mig_dir.path().join("v10");
        fs::create_dir_all(&v10_dir).unwrap();
        let candidate = v10_dir.join("candidate.sqlite");
        upgrade_v9_to_v10_candidate(Some(&v9_db_path), &candidate).unwrap();
        let kernel = MatterKernelV10::open_isolated(&v10_dir).unwrap();
        assert!(kernel.needs_matter_maintenance("w-mig").unwrap());
    }

    // 2. Contract-less legacy task in non-Git directory:
    //    - FullLocal resumes safely as InPlace + ConditionalFix even with stale repoKey hint & code_patch!
    //    - RestrictedLocal strictly refuses with write_not_authorized + clear MatterPresentationV1!
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let non_git_ws = temp.path().join("non-git-workspace");
    fs::create_dir_all(&non_git_ws).unwrap();

    let host = crate::NativeProjectHost::new(&home, "wave-d-r08-4", Some(2)).unwrap();
    let (entry, profile) = host.bind_workspace(&non_git_ws, Some("LegacyUX")).unwrap();
    let scope = &entry.workspace_id;
    let logical = host.logical_main(&profile).unwrap();
    let bot_id = profile.registration_id.as_deref().unwrap().to_owned();
    host.ensure_lease(scope).unwrap();
    set_access(&home, scope, &logical, LocalAccessLevel::FullLocal);

    let service = MatterService::new(&home);
    let turn = LiveDispatch {
        scope,
        workspace: &non_git_ws,
        conversation_id: &logical,
        anchors: &["wave-d-anchor".to_owned()],
        holds_lease: true,
    };
    let created = service
        .dispatch_supervised(
            host.supervisor(),
            &turn,
            &json!({
                "operationId": "wd-legacy-init",
                "title": "Legacy non-Git contract-less task",
                "goal": "Clean files in non-Git folder",
                "doneMeans": ["Files cleaned"],
                "specBody": "Body",
                "accessMode": "workspace_write",
                "workspaceBinding": "in_place",
            }),
        )
        .unwrap();
    let legacy_mid = created["matterId"].as_str().unwrap().to_owned();
    let init_run = created["runId"].as_str().unwrap().to_owned();
    host.supervisor()
        .cancel_session_by_agent(scope, &init_run, "settled", true)
        .unwrap();

    // Inject migrated contract_json='{}' run with stale repoKey hint & code_patch delivery_contract
    {
        let conn = Connection::open(home.join(MATTER_DATABASE)).unwrap();
        let brief_rev: i64 = conn
            .query_row(
                "SELECT brief_revision FROM matters WHERE matter_id=?",
                [&legacy_mid],
                |r| r.get(0),
            )
            .unwrap();
        conn.execute(
            "INSERT INTO matter_session_owners VALUES(?1,'s-legacy-repo-hint',?2)",
            params![scope, legacy_mid],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO matter_runs(run_id,scope,matter_id,brief_revision,session_id,epoch,attempt_no,execution_mode,isolation,delivery_contract,contract_json,contract_digest,state,started_at,ended_at)
             VALUES('r-legacy-repo-hint',?1,?2,?3,'s-legacy-repo-hint',2,1,'write','worktree','code_patch','{}','legacy-empty','settled',1700000000000,1700000001000)",
            params![scope, legacy_mid, brief_rev],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO run_resources VALUES('r-legacy-repo-hint',1,'cleaned',NULL,'{\"deliveryBinding\":{\"repoKey\":\"stale-missing-repo\",\"baseRef\":\"main\"}}')",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE matters SET active_run_id='r-legacy-repo-hint' WHERE matter_id=?",
            [&legacy_mid],
        )
        .unwrap();
    }

    // Under RestrictedLocal: strict rejection (NEVER auto-elevates!) + clear MatterPresentationV1!
    set_access(&home, scope, &logical, LocalAccessLevel::RestrictedLocal);
    let denied = service.handoff_supervised(
        host.supervisor(),
        &turn,
        &json!({
            "matterId": legacy_mid,
            "operationId": "wd-legacy-restricted",
            "brief": "Try write resume in RestrictedLocal",
        }),
    );
    assert!(
        matches!(denied, Err(MatterError::Rejected("write_not_authorized"))),
        "RestrictedLocal must reject contract-less write resume, got {denied:?}"
    );
    let restricted_pres = crate::vnext::projection::build_matter_presentation(
        &crate::vnext::projection::MatterPresentationInput {
            matter_id: legacy_mid.clone(),
            matter_status: "in_progress".to_owned(),
            failure_code: Some("write_not_authorized".into()),
            ..Default::default()
        },
    );
    assert_eq!(restricted_pres.phase, Phase::NeedsUser);
    assert_eq!(restricted_pres.tone, Tone::Warn);
    assert!(
        restricted_pres
            .actions
            .iter()
            .any(|a| a.kind == AvailableActionKind::OpenPermissions)
    );

    // Under FullLocal: even with stale repoKey hint + deliveryContract='code_patch' in non-Git dir,
    // gracefully falls back to InPlace + ConditionalFix!
    set_access(&home, scope, &logical, LocalAccessLevel::FullLocal);
    let resumed = service
        .handoff_supervised(
            host.supervisor(),
            &turn,
            &json!({
                "matterId": legacy_mid,
                "operationId": "wd-legacy-nongit-ok",
                "brief": "Resume legacy task safely in non-Git dir",
                "deliveryContract": "code_patch",
            }),
        )
        .expect(
            "legacy contract-less task with stale repoKey hint must resume in-place in non-Git dir",
        );
    let resumed_run = resumed["runId"].as_str().unwrap();
    let resumed_contract: contract::ExecutionContract = serde_json::from_value(
        MatterStore::new(&home)
            .require(
                scope,
                peer_store::matter::MatterQuery::execution_contract(resumed_run),
            )
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert!(resumed_contract.legacy_compat);
    assert_eq!(
        resumed_contract.effective_workspace_binding(),
        WorkspaceBinding::InPlace
    );
    assert_eq!(
        resumed_contract.delivery(),
        DeliveryContract::ConditionalFix
    );
    host.supervisor()
        .cancel_session_by_agent(scope, resumed_run, "cleanup", true)
        .unwrap();

    // 3. Migrated waiting / pending / effect_unknown / legacy verification_failed (no_code_changes)
    //    one-click reconcile & close -> clears ProjectionBar, BotAttentionBadge, and active list!
    let ts = "2026-12-01T00:00:00.000Z";
    {
        let conn = Connection::open(home.join(MATTER_DATABASE)).unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        // m-stuck-wait (waiting)
        tx.execute(
            "INSERT INTO matters(matter_id,scope,owner_bot_id,logical_conversation_id,number,brief_revision,brief_json,status,delivery_contract,changed_at,created_at,waiting_json)
             VALUES('m-stuck-wait',?1,?2,?3,51,1,?4,'waiting','conditional_fix',1700000010000,1700000010000,'{\"reason\":\"legacy wait\"}')",
            params![scope, bot_id, logical, empty_brief_json("m-stuck-wait", 51, "waiting", ts, "")],
        )
        .unwrap();
        // m-stuck-pend (pending)
        tx.execute(
            "INSERT INTO matters(matter_id,scope,owner_bot_id,logical_conversation_id,number,brief_revision,brief_json,status,delivery_contract,changed_at,created_at)
             VALUES('m-stuck-pend',?1,?2,?3,52,1,?4,'pending','conditional_fix',1700000020000,1700000020000)",
            params![scope, bot_id, logical, empty_brief_json("m-stuck-pend", 52, "pending", ts, "")],
        )
        .unwrap();
        // m-stuck-unk (effect_unknown run + legacy unknown control_op + frozen unknown result)
        tx.execute(
            "INSERT INTO matters(matter_id,scope,owner_bot_id,logical_conversation_id,number,brief_revision,brief_json,status,delivery_contract,changed_at,created_at)
             VALUES('m-stuck-unk',?1,?2,?3,53,1,?4,'in_progress','code_patch',1700000030000,1700000030000)",
            params![scope, bot_id, logical, empty_brief_json("m-stuck-unk", 53, "in_progress", ts, "")],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO matter_session_owners VALUES(?1,'s-stuck-unk','m-stuck-unk')",
            [scope],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO matter_runs(run_id,scope,matter_id,brief_revision,session_id,epoch,attempt_no,execution_mode,isolation,delivery_contract,contract_json,contract_digest,state,started_at)
             VALUES('r-stuck-unk',?1,'m-stuck-unk',1,'s-stuck-unk',0,1,'write','none','code_patch','{}','d-unk','effect_unknown',1700000030000)",
            [scope],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO matter_results(result_id,workspace_id,matter_id,brief_revision,run_id,session_id,epoch,attempt_no,evidence_digest,ended_at,execution_outcome,verification_status,verification_json,finalization_status,timeline_delivery_status)
             VALUES('res-stuck-unk',?1,'m-stuck-unk',1,'r-stuck-unk','s-stuck-unk',0,1,'ev-unk',1700000030000,'unknown','unknown','{}','unknown','unknown')",
            [scope],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO control_operations(scope,principal,operation_id,method,fingerprint,state,subject_id,receipt_json,updated_at_ms)
             VALUES(?1,'legacy-migration','legacy-ctrl-53','dispatch_run','fp53','unknown','m-stuck-unk',NULL,1700000030000)",
            [scope],
        )
        .unwrap();
        // m-stuck-nocode (delivered with legacy verification_status='blocked' + no_code_changes)
        tx.execute(
            "INSERT INTO matters(matter_id,scope,owner_bot_id,logical_conversation_id,number,brief_revision,brief_json,status,delivery_contract,changed_at,created_at,delivery_json)
             VALUES('m-stuck-nocode',?1,?2,?3,54,1,?4,'delivered','code_patch',1700000040000,1700000040000,'{\"summary\":\"no changes\"}')",
            params![scope, bot_id, logical, empty_brief_json("m-stuck-nocode", 54, "delivered", ts, "")],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO matter_session_owners VALUES(?1,'s-stuck-nocode','m-stuck-nocode')",
            [scope],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO matter_runs(run_id,scope,matter_id,brief_revision,session_id,epoch,attempt_no,execution_mode,isolation,delivery_contract,contract_json,contract_digest,state,started_at,ended_at)
             VALUES('r-stuck-nocode',?1,'m-stuck-nocode',1,'s-stuck-nocode',0,1,'write','worktree','code_patch','{}','d-nc','settled',1700000040000,1700000041000)",
            [scope],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO matter_results(result_id,workspace_id,matter_id,brief_revision,run_id,session_id,epoch,attempt_no,evidence_digest,ended_at,execution_outcome,verification_status,verification_json,finalization_status,finalization_reply_message_id,timeline_delivery_status,timeline_message_id)
             VALUES('res-stuck-nocode',?1,'m-stuck-nocode',1,'r-stuck-nocode','s-stuck-nocode',0,1,'ev-nc',1700000041000,'completed','blocked','{\"deterministic_gate\":{\"state\":\"blocked\",\"codes\":[\"no_code_changes\"]}}','completed','rep-54','acked','msg-54')",
            [scope],
        )
        .unwrap();
        tx.commit().unwrap();
    }

    let main = Main {
        workspace: scope,
        bot: &bot_id,
        logical: &logical,
    };
    let req = ReadProjectionV1Request {
        workspace_id: scope.to_owned(),
        bot_id: bot_id.clone(),
        logical_conversation_id: logical.clone(),
        after_seq: None,
        cursor: None,
        limit: 50,
        locale: "zh".to_owned(),
    };

    // Before closure: verify MatterPresentationV1 exposes CloseMatter on all 4 legacy matters!
    {
        let kernel = MatterKernelV10::open_live(&home).unwrap();
        let before = read_projection_v1(&kernel, main, &req, vec![]).unwrap();
        for mid in [
            "m-stuck-wait",
            "m-stuck-pend",
            "m-stuck-unk",
            "m-stuck-nocode",
        ] {
            let item = before
                .items
                .iter()
                .find(|m| m.matter_id == mid)
                .unwrap_or_else(|| panic!("missing {mid} before close"));
            let pres = &item.presentation;
            assert!(
                pres.actions
                    .iter()
                    .any(|a| a.kind == AvailableActionKind::CloseMatter && a.enabled),
                "{mid} must expose enabled CloseMatter action, got {:?}",
                pres.actions
            );
        }
        let unk = &before
            .items
            .iter()
            .find(|m| m.matter_id == "m-stuck-unk")
            .unwrap()
            .presentation;
        assert_eq!(unk.phase, Phase::EffectUnknown);
        assert!(
            unk.actions
                .iter()
                .any(|a| a.kind == AvailableActionKind::CloseMatter && a.label.zh == "核对并关闭")
        );
    }

    // One-click Reconcile & Close all 4 legacy matters!
    for (i, mid) in [
        "m-stuck-wait",
        "m-stuck-pend",
        "m-stuck-unk",
        "m-stuck-nocode",
    ]
    .into_iter()
    .enumerate()
    {
        let commit = service
            .close_user(
                host.supervisor(),
                scope,
                &format!("wd-reconcile-close-{i}"),
                mid,
                MatterVersions {
                    revision: 1,
                    brief_revision: Some(1),
                },
                CloseInput {
                    summary: None,
                    force: true,
                    force_reason: Some("人工核对并关闭".into()),
                    reconcile_unknown: true,
                },
            )
            .unwrap_or_else(|e| panic!("reconcile_and_close failed for {mid}: {e:?}"));
        assert_eq!(commit.receipt["status"], "cancelled", "{mid}");
        assert_eq!(commit.receipt["cancelSettling"], false, "{mid}");
    }

    // After closure: all 4 immediately transition to Phase::Cancelled and exit ProjectionBar/active list!
    {
        let kernel = MatterKernelV10::open_live(&home).unwrap();
        let after = read_projection_v1(&kernel, main, &req, vec![]).unwrap();
        for mid in [
            "m-stuck-wait",
            "m-stuck-pend",
            "m-stuck-unk",
            "m-stuck-nocode",
        ] {
            let item = after.items.iter().find(|m| m.matter_id == mid).unwrap();
            let pres = &item.presentation;
            assert_eq!(
                pres.phase,
                Phase::Cancelled,
                "{mid} must transition to Cancelled after reconcile & close"
            );
            assert!(
                !after.actions.iter().any(|a| a.action_id.contains(mid)),
                "{mid} must be cleared from ProjectionBar actions"
            );
            assert_eq!(
                item.semantic_code, "cancelled",
                "{mid} semantic_code must be cancelled (never reconcile) after reconcile & close"
            );
            assert!(
                item.display.zh.contains("已取消") && !item.display.zh.contains("执行结果待对账"),
                "{mid} zh display must say 已取消 without contradictory 执行结果待对账: {}",
                item.display.zh
            );
            assert!(
                item.display.en.contains("Cancelled")
                    && !item.display.en.contains("Reconciliation required"),
                "{mid} en display must say Cancelled without contradictory Reconciliation required: {}",
                item.display.en
            );
        }
        let unk_after = after
            .items
            .iter()
            .find(|m| m.matter_id == "m-stuck-unk")
            .unwrap();
        assert_eq!(
            unk_after.finalization.status,
            peer_protocol::projection::FinalizationState::Superseded
        );
        assert_eq!(
            unk_after.timeline.status,
            peer_protocol::projection::TimelineState::None
        );
        let snap = kernel
            .read_bot_projection_snapshot_with_options(
                scope,
                &bot_id,
                &logical,
                None,
                ProjectionSnapshotOptions::for_read_projection_v1(),
            )
            .unwrap();
        assert!(
            snap.runs
                .iter()
                .filter(|r| r.matter_id == "m-stuck-unk")
                .all(|r| r.state == "settled")
        );
    }

    // 3b. ADR 160 worker_fences contract:
    // - Unreconciled live fence (fenced = 1) MUST block reconcile_unknown closure.
    // - Already-reconciled abandoned fence (disposition = 'abandoned', fenced = 0) MUST allow closure.
    {
        let conn = Connection::open(home.join(MATTER_DATABASE)).unwrap();
        conn.execute(
            "INSERT INTO matters(matter_id,scope,owner_bot_id,logical_conversation_id,number,brief_revision,brief_json,status,delivery_contract,changed_at,created_at)
             VALUES('m-fenced-unk',?1,?2,?3,56,1,?4,'in_progress','code_patch',1700000045000,1700000045000)",
            params![scope, bot_id, logical, empty_brief_json("m-fenced-unk", 56, "in_progress", ts, "")],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO matter_session_owners VALUES(?1,'s-fenced-unk','m-fenced-unk')",
            [scope],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO matter_runs(run_id,scope,matter_id,brief_revision,session_id,epoch,attempt_no,execution_mode,isolation,delivery_contract,contract_json,contract_digest,state,started_at)
             VALUES('r-fenced-unk',?1,'m-fenced-unk',1,'s-fenced-unk',0,1,'write','none','code_patch','{}','d','effect_unknown',1700000045000)",
            [scope],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO worker_fences(scope,session_id,follow_up_epoch,attempt_id,run_id,worktree_id,generation,fencing_token,disposition,fenced,reason,proof_ref,version)
             VALUES(?1,'s-fenced-unk',0,'att-1','r-fenced-unk',NULL,'gen-1',2,'abandoned',1,'unconfirmed stop',NULL,2)",
            [scope],
        )
        .unwrap();
    }
    let fenced_blocked = service.close_user(
        host.supervisor(),
        scope,
        "wd-fenced-close-blocked",
        "m-fenced-unk",
        MatterVersions {
            revision: 1,
            brief_revision: Some(1),
        },
        CloseInput {
            summary: None,
            force: true,
            force_reason: Some("try close with fenced=1".into()),
            reconcile_unknown: true,
        },
    );
    assert!(
        fenced_blocked.is_err(),
        "unreconciled worker_fences(fenced=1) MUST block reconcile_unknown close, got {fenced_blocked:?}"
    );
    let key = peer_store::matter::worktree_fences::WorkerKey {
        session_id: "s-fenced-unk".into(),
        run_id: "r-fenced-unk".into(),
        follow_up_epoch: 0,
        attempt_id: "att-1".into(),
        generation: "gen-1".into(),
        worktree_id: None,
    };
    let released = service
        .transition_worker(
            scope,
            &key,
            2,
            peer_store::matter::worktree_fences::Stop::Reconciled("worker-stop:verified"),
        )
        .unwrap();
    assert!(!released.fenced);
    let reconciled_fence_closed = service
        .close_user(
            host.supervisor(),
            scope,
            "wd-fenced-close-after-reconcile",
            "m-fenced-unk",
            MatterVersions {
                revision: 2,
                brief_revision: Some(1),
            },
            CloseInput {
                summary: None,
                force: true,
                force_reason: Some("close after fence reconciled".into()),
                reconcile_unknown: true,
            },
        )
        .expect("reconciled abandoned fence (fenced=0) must allow reconcile_unknown close");
    assert_eq!(reconciled_fence_closed.receipt["status"], "cancelled");

    // 4. Quarantine safety floor: quarantined workspace MUST reject reconcile_unknown!
    {
        let conn = Connection::open(home.join(MATTER_DATABASE)).unwrap();
        conn.execute(
            "INSERT INTO matters(matter_id,scope,owner_bot_id,logical_conversation_id,number,brief_revision,brief_json,status,delivery_contract,changed_at,created_at,waiting_json)
             VALUES('m-quarantined',?1,?2,?3,55,1,?4,'waiting','conditional_fix',1700000050000,1700000050000,'{\"reason\":\"q\"}')",
            params![scope, bot_id, logical, empty_brief_json("m-quarantined", 55, "waiting", ts, "")],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO data_migration_markers(workspace_id,migration,source,snapshot_id,cursor_json,digest,state,revision,updated_at)
             VALUES(?1,10,'legacy','snap-1','\"done\"','digest','quarantined',1,1700000050000)",
            [scope],
        )
        .unwrap();
    }
    let blocked = service.close_user(
        host.supervisor(),
        scope,
        "wd-quarantine-attempt",
        "m-quarantined",
        MatterVersions {
            revision: 1,
            brief_revision: Some(1),
        },
        CloseInput {
            summary: None,
            force: true,
            force_reason: Some("try bypass".into()),
            reconcile_unknown: true,
        },
    );
    assert!(
        matches!(blocked, Err(MatterError::Rejected("WORKSPACE_QUARANTINED"))),
        "quarantined workspace MUST reject reconcile_unknown close, got {blocked:?}"
    );
}
