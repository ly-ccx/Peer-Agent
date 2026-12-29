use super::{authority::*, context::*, engine::*, host::*, *};
use db::{Fence, MatterKernelV10 as Kernel, Operation, Run};
use peer_protocol::projection::*;
use serde_json::json;
use std::{fs, io::Write};
const F: Fence = Fence {
    workspace: "w",
    owner: "host",
    generation: 1,
    now: 100,
};
const R: Run = Run {
    matter: "m",
    run: "r",
    epoch: 1,
    version: 1,
};
const SETTLED: Run = Run { version: 2, ..R };
fn op(key: &str) -> Operation<'_> {
    Operation { fence: F, key }
}
struct Files;
impl Source for Files {
    fn read(&self, t: Target<'_>, _: &str) -> Result<Vec<u8>> {
        Ok(format!("sentinel-{}", t.run.matter).into_bytes())
    }
    fn summary(&self, t: Target<'_>) -> Result<Option<String>> {
        Ok(Some(format!("{}-{}", "摘要".repeat(600), t.run.matter)))
    }
}
fn fixture(engine: &str) -> (tempfile::TempDir, Kernel, String) {
    let dir = tempfile::tempdir().unwrap();
    let mut k = Kernel::open_isolated(dir.path()).unwrap();
    let l = k.initialize_workspace(F, 1000000, "bot").unwrap();
    seed(&mut k, &l, R, engine);
    (dir, k, l)
}
fn seed(k: &mut Kernel, l: &str, r: Run, engine: &str) {
    k.initialize_run(op(&format!("init-{}",r.run)),l,r,&format!("session-{}",r.run),&json!({"deliveryContract":"code_patch","executionMode":"write","isolation":"worktree","runtimeIdentity":engine,"permissionVersion":1,"artifacts":{"spec.md":digest(format!("sentinel-{}",r.matter))}}),900000).unwrap();
}
fn evidence() -> db::Evidence<'static> {
    db::Evidence {
        report_digest: "report",
        commit: None,
        evidence_refs: vec!["proof".into()],
        outcome: "completed",
        lease_token: 1,
    }
}
fn snap(k: &Kernel, l: &str) -> db::BotProjectionDbSnapshot {
    k.read_bot_projection_snapshot("w", "bot", l, None, 512)
        .unwrap()
}
fn target() -> Target<'static> {
    Target {
        workspace: "w",
        run: SETTLED,
        mail_seq: Some(1),
    }
}
fn claim(k: &mut Kernel, l: &str, now: i64) -> Context {
    let r = &snap(k, l).results[0];
    k.claim_finalization(
        Operation {
            key: &format!("claim-{now}"),
            fence: Fence { now, ..F },
        },
        SETTLED,
        &r.result_id,
        r.version,
        now + 500,
    )
    .unwrap();
    select(k, target(), &Files, "host rules", 4096, now).unwrap()
}
fn projection(k: &Kernel, l: &str) -> ReadProjectionV1Response {
    projection::read(
        k,
        projection::Main {
            workspace: "w",
            bot: "bot",
            logical: l,
        },
        &ReadProjectionV1Request {
            workspace_id: "w".into(),
            bot_id: "bot".into(),
            logical_conversation_id: l.into(),
            limit: 512,
            after_seq: None,
            cursor: None,
            locale: "zh".into(),
        },
        vec![],
    )
    .unwrap()
}
#[test]
fn r01_gc_replay() {
    let (dir, mut k, l) = fixture("peer");
    for i in 2..=58 {
        seed(
            &mut k,
            &l,
            Run {
                matter: &format!("m{i}"),
                run: &format!("r{i}"),
                ..R
            },
            "peer",
        )
    }
    let r = Run {
        matter: "m58",
        run: "r58",
        ..R
    };
    for i in 1..=17 {
        k.post_notice(op(&format!("activity-{i}")), r, &json!(i))
            .unwrap();
    }
    let id = k.settle_run(op("settled"), r, evidence()).unwrap();
    let s = snap(&k, &l);
    assert!(
        s.activities
            .iter()
            .any(|a| a.matter_id == "m58" && a.seq == 19 && a.kind == "run_settled")
    );
    assert!(
        s.activities
            .iter()
            .any(|a| a.matter_id == "m58" && a.seq == 18)
    );
    let mut w = db::MaintenanceWriter::open_isolated(dir.path()).unwrap();
    let invariant = |k: &Kernel| {
        let s = snap(k, &l);
        let x = &s.results[0];
        (
            x.result_id.clone(),
            x.review_revision,
            x.finalization_reply_message_id.clone(),
            s.mailbox.len(),
            s.timeline.len(),
            projection(k, &l).actions,
        )
    };
    let before = invariant(&k);
    for i in 0..100 {
        w.update_run_resource("r58", 2 * i, "cleaned", "receipt", &json!("auto_gc"))
            .unwrap();
        w.update_run_resource("r58", 2 * i + 1, "cleaned", "receipt", &json!("idle"))
            .unwrap();
        w.update_matter_view_meta("m58", 2 * i, &format!("title{i}"), i)
            .unwrap();
        w.update_matter_view_meta("m58", 2 * i + 1, &format!("title{i}"), i + 1)
            .unwrap();
    }
    assert_eq!(before, invariant(&k));
    assert_eq!(id, k.settle_run(op("repeat"), r, evidence()).unwrap());
    let s = snap(&k, &l);
    assert_eq!(s.resources[0].resource_revision, 200);
    assert_eq!(s.views[0].revision, 200);
    assert_eq!(s.mailbox.iter().filter(|x| x.kind == "settled").count(), 1);
    let next = Run {
        matter: "follow",
        run: "next",
        epoch: 2,
        ..R
    };
    seed(&mut k, &l, next, "peer");
    k.post_question(op("wait"), next, 1, &json!("waiting"))
        .unwrap();
    let next = Run { version: 2, ..next };
    for key in ["new", "duplicate"] {
        k.settle_run(op(key), next, evidence()).unwrap();
    }
    assert_eq!(
        snap(&k, &l)
            .mailbox
            .iter()
            .filter(|x| x.run_id == "next" && x.kind == "settled")
            .count(),
        1
    );
    println!(
        "R01 seed=58 activities=18/19 GC/title/cursor/idle x100 result={id} stable; epoch=2 settled=1"
    );
}
struct Crash(Failpoint);
impl FailpointHook for Crash {
    fn interrupt(&self, p: Failpoint) -> bool {
        self.0 == p
    }
}
#[test]
fn r05_kill_and_reopen_recovery() {
    use Failpoint::*;
    for p in [
        AfterSettleBeforeClaim,
        AfterFinalizationResponseBeforeCommit,
        AfterFinalizationCommitBeforeOutbox,
        AfterTimelineFsyncBeforeAck,
    ] {
        let (dir, k, l) = fixture("peer");
        let mut h = VNextHost {
            kernel: k,
            hook: Crash(p),
        };
        let mut calls = 0;
        let interrupted = (|| {
            h.settle(op("settle"), R, evidence())?;
            let ctx = claim(&mut h.kernel, &l, 100);
            calls += 1;
            h.finish(op("finish"), target(), &ctx, &Files, Reply::Summary("done"))?;
            h.flush(F, &l)?;
            Ok::<_, VNextError>(())
        })();
        assert_eq!(interrupted, Err(VNextError::Interrupted));
        drop(h);
        for n in 0..2 {
            let mut h = VNextHost {
                kernel: Kernel::open_isolated(dir.path()).unwrap(),
                hook: (),
            };
            let s = snap(&h.kernel, &l);
            assert_eq!(s.results.len(), 1);
            assert_eq!(projection(&h.kernel, &l).items.len(), 1);
            let f = Fence { now: 900 + n, ..F };
            if s.results[0].finalization_status == "pending" {
                let ctx = claim(&mut h.kernel, &l, f.now);
                calls += 1;
                h.finish(
                    Operation {
                        fence: f,
                        key: "recovered",
                    },
                    target(),
                    &ctx,
                    &Files,
                    Reply::Summary("done"),
                )
                .unwrap();
            } else if s.results[0].finalization_status == "running" {
                h.kernel
                    .reclaim_expired_leases_batch(
                        Operation {
                            fence: f,
                            key: &format!("reclaim{n}"),
                        },
                        32,
                    )
                    .unwrap();
                assert!(
                    projection(&h.kernel, &l)
                        .actions
                        .iter()
                        .any(|a| a.kind == "reconcile")
                );
            }
            h.flush(f, &l).unwrap();
            let page = h
                .kernel
                .read_logical_timeline_page("w", &l, None, 10)
                .unwrap();
            assert_eq!(
                page.messages.len(),
                usize::from(p != AfterFinalizationResponseBeforeCommit)
            );
        }
        assert_eq!(calls, 1);
        println!("R05 seed=5 {p:?} -> reopen x2 -> model_calls={calls} unique anchor");
    }
    let (dir, mut k, l) = fixture("peer");
    k.enqueue_input(op("a"), &l, "a", "first").unwrap();
    k.commit_next_timeline_item(F, &l).unwrap();
    let base = dir.path().join(digest(&l));
    fs::OpenOptions::new()
        .append(true)
        .open(base.join("0.jsonl"))
        .unwrap()
        .write_all(b"{bad")
        .unwrap();
    k.enqueue_input(op("b"), &l, "b", "second").unwrap();
    k.commit_next_timeline_item(F, &l).unwrap();
    k.seal_and_rotate_segment(F, &l).unwrap();
    k.enqueue_input(op("c"), &l, "c", "third").unwrap();
    let path = base.join("1.jsonl");
    fs::create_dir(&path).unwrap();
    for now in [100, 1200, 2300] {
        assert!(k.commit_next_timeline_item(Fence { now, ..F }, &l).is_err())
    }
    fs::remove_dir(path).unwrap();
    let x = snap(&k, &l)
        .timeline
        .into_iter()
        .find(|x| x.state == "dead_letter")
        .unwrap();
    k.replay_dead_letter(op("restore"), &x.deterministic_message_id, x.version)
        .unwrap();
    k.commit_next_timeline_item(F, &l).unwrap();
    assert_eq!(
        k.read_logical_timeline_page("w", &l, None, 8)
            .unwrap()
            .messages
            .len(),
        3
    );
}
mod access;
mod faults;
mod matrix;
mod command_denial;
mod views;
