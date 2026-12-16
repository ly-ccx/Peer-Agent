use peer_project_agent::vnext::{Result, VNextError, context::*, scheduler::*};
use peer_store::matter::v10::{
    self as db, DueKind, Fence, MatterKernelV10 as Kernel, Operation, Run,
};
use serde_json::json;
use std::{
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::SeqCst},
    },
    time::Duration,
};
use tokio::{
    sync::{Barrier, Notify},
    time::{Instant, timeout},
};
use tokio_util::sync::CancellationToken;

const F: Fence = Fence {
    workspace: "w",
    owner: "host",
    generation: 1,
    now: 100,
};
fn op(key: &str) -> Operation<'_> {
    Operation { key, fence: F }
}
fn fixture() -> (tempfile::TempDir, Kernel, String) {
    let d = tempfile::tempdir().unwrap();
    let mut k = Kernel::open_isolated(d.path()).unwrap();
    let l = k.initialize_workspace(F, 1000000, "bot").unwrap();
    (d, k, l)
}
struct Frozen;
impl Clock for Frozen {
    fn wall_ms(&self) -> i64 {
        100
    }
    fn monotonic(&self) -> Instant {
        Instant::now()
    }
}
struct Files(bool);
impl Source for Files {
    fn read(&self, t: Target<'_>, _: &str) -> Result<Vec<u8>> {
        Ok(if self.0 {
            format!("secret-{}", t.run.matter)
        } else {
            "tampered".into()
        }
        .into_bytes())
    }
}
#[derive(Default)]
struct Race {
    started: Arc<Notify>,
    release: Arc<Notify>,
    foreground: Arc<Notify>,
    done: Arc<AtomicU64>,
}
impl Dispatcher for Race {
    fn claim(
        &mut self,
        k: &mut Kernel,
        item: db::DueItem,
        _: i64,
        _: CancellationToken,
    ) -> Result<Job> {
        let foreground = self.foreground.clone();
        let done = self.done.clone();
        match item.kind {
            DueKind::Mail => {
                let (run, epoch, seq): (String, i64, i64) =
                    serde_json::from_str(&item.key).unwrap();
                let snapshot = k.read_task_turn_context("w", &run, &run, epoch, Some(seq), 0)?;
                let r = Run {
                    run: &run,
                    matter: &run,
                    epoch,
                    version: snapshot.authority.run.version,
                };
                let key = format!("lease-{run}-{seq}");
                if snapshot.target.as_ref().unwrap().kind == "settled" {
                    let result = snapshot.result.unwrap();
                    let receipt =
                        k.claim_finalization(op(&key), r, &result.result_id, result.version, 5000)?;
                    let [seq, generation, version] = serde_json::from_str(&receipt).unwrap();
                    let lease = db::Lease {
                        seq,
                        generation,
                        version,
                        owner: "host",
                    };
                    let ctx = select(
                        k,
                        Target {
                            workspace: "w",
                            run: r,
                            mail_seq: Some(seq),
                        },
                        &Files(true),
                        "system",
                        4096,
                        100,
                    )?;
                    return Ok(Box::pin(async move {
                        Box::new(move |k: &mut Kernel, now| {
                            let r = Run {
                                run: &run,
                                matter: &run,
                                version: 3,
                                epoch,
                            };
                            ctx.revalidate(
                                k,
                                Target {
                                    workspace: "w",
                                    run: r,
                                    mail_seq: Some(seq),
                                },
                                &Files(true),
                                now,
                            )?;
                            k.commit_finalization(
                                op(&format!("finish-{run}")),
                                r,
                                &result.result_id,
                                result.version + 1,
                                lease,
                                &db::Conclusion {
                                    status: "no_reply",
                                    summary: None,
                                    error: None,
                                    action: None,
                                },
                            )?;
                            done.fetch_add(1, SeqCst);
                            Ok(())
                        }) as Commit
                    }));
                }
                let receipt = k.claim_due_mail(op(&key), r, 5000)?;
                let [claimed, generation, version] = serde_json::from_str(&receipt).unwrap();
                assert_eq!(claimed, seq);
                let t = Target {
                    workspace: "w",
                    run: r,
                    mail_seq: Some(seq),
                };
                let snap = k.read_task_turn_context("w", &run, &run, epoch, Some(seq), 8)?;
                if snap.target.unwrap().kind == "answer" {
                    return Ok(Box::pin(async {
                        Box::new(|_: &mut Kernel, _| Ok(())) as Commit
                    }));
                }
                let ctx = select(k, t, &Files(true), "system", 1024, 100)?;
                assert!(ctx.input_tokens <= 768);
                assert!(matches!(
                    ctx.revalidate(k, t, &Files(false), 100),
                    Err(VNextError::ContextIncomplete { .. })
                ));
                for other in ["A", "B", "C"] {
                    assert_eq!(
                        ctx.untrusted_facts
                            .join("")
                            .contains(&format!("secret-{other}")),
                        other == run
                    );
                }
                let release = self.release.clone();
                let started = self.started.clone();
                Ok(Box::pin(async move {
                    started.notify_one();
                    if done.load(SeqCst) == 0 {
                        release.notified().await
                    }
                    Box::new(move |k: &mut Kernel, now| {
                        let r = Run {
                            run: &run,
                            matter: &run,
                            epoch,
                            version: 2,
                        };
                        ctx.revalidate(
                            k,
                            Target {
                                workspace: "w",
                                run: r,
                                mail_seq: Some(seq),
                            },
                            &Files(true),
                            now,
                        )?;
                        let lease = db::Lease {
                            seq,
                            generation,
                            version,
                            owner: "host",
                        };
                        let key = format!("answer-{run}");
                        assert!(
                            k.post_answer(
                                Operation {
                                    key: &key,
                                    fence: Fence { now: 5001, ..F }
                                },
                                r,
                                lease,
                                &json!("late")
                            )
                            .is_err()
                        );
                        k.post_answer(op(&key), r, lease, &json!("reply"))?;
                        k.settle_run(
                            op(&format!("settle-{run}")),
                            r,
                            db::Evidence {
                                outcome: "completed",
                                report_digest: "report",
                                evidence_refs: vec!["proof".into()],
                                commit: None,
                                lease_token: 1,
                            },
                        )?;
                        done.fetch_add(1, SeqCst);
                        Ok(())
                    }) as Commit
                }))
            }
            DueKind::Input => {
                let a = k
                    .claim_next_due_input(op("input-claim"), &item.key, 5000)?
                    .unwrap();
                Ok(Box::pin(async move {
                    Box::new(move |k: &mut Kernel, _| {
                        k.transition_attempt(
                            op("run"),
                            &a.attempt_id,
                            a.version,
                            db::Transition::Running("turn"),
                        )?;
                        k.transition_attempt(
                            op("answer"),
                            &a.attempt_id,
                            a.version + 1,
                            db::Transition::Answered,
                        )?;
                        foreground.notify_one();
                        Ok(())
                    }) as Commit
                }))
            }
            DueKind::Timeline => Ok(Box::pin(async move {
                Box::new(move |k: &mut Kernel, _| {
                    k.commit_next_timeline_item(F, &item.key)?;
                    Ok(())
                }) as Commit
            })),
            _ => panic!("unexpected due kind {:?}", item.kind),
        }
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn r04_concurrent_race_and_context_isolation() {
    let (dir, mut k, l) = fixture();
    let mut scheduler = UnifiedScheduler::default();
    let notify = scheduler.notify.clone();
    let polls = scheduler.counters.clone();
    let mut race = Race::default();
    let (started, release, foreground, done) = (
        race.started.clone(),
        race.release.clone(),
        race.foreground.clone(),
        race.done.clone(),
    );
    let stop = CancellationToken::new();
    let cancel = stop.clone();
    let task = tokio::spawn(async move {
        scheduler
            .run(&mut k, &Frozen, &mut race, cancel)
            .await
            .unwrap();
        k
    });
    let barrier = Arc::new(Barrier::new(5));
    let mut workers = vec![];
    for id in ["A", "B", "C"] {
        let mut k = Kernel::open_isolated(dir.path()).unwrap();
        let b = barrier.clone();
        let l = l.clone();
        let wake = notify.clone();
        let worker = async move {
            let r = Run {
                run: id,
                matter: id,
                version: 1,
                epoch: 1,
            };
            let contract = json!({"runtimeIdentity":"peer","permissionVersion":1,
                "executionMode":"write","deliveryContract":"code_patch","isolation":"worktree",
                "artifacts":{"spec.md":digest(format!("secret-{id}"))}});
            k.initialize_run(op(id), &l, r, id, &contract, 50000)
                .unwrap();
            b.wait().await;
            for _ in 0..2 {
                k.post_question(
                    op(&format!("wait-{id}")),
                    r,
                    1,
                    &json!(format!("secret-{id}")),
                )
                .unwrap();
            }
            wake.notify_one();
        };
        workers.push(tokio::spawn(worker));
    }
    let mut maintenance = db::MaintenanceWriter::open_isolated(dir.path()).unwrap();
    let b = barrier.clone();
    let gc = tokio::spawn(async move {
        b.wait().await;
        maintenance
            .update_run_resource("A", 0, "cleaned", "receipt", &json!("auto_gc"))
            .unwrap()
    });
    let mut writer = Kernel::open_isolated(dir.path()).unwrap();
    barrier.wait().await;
    timeout(Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    writer.enqueue_input(op("input"), &l, "i", "hello").unwrap();
    notify.notify_one();
    timeout(Duration::from_secs(3), foreground.notified())
        .await
        .unwrap();
    assert_eq!(done.load(SeqCst), 0);
    release.notify_one();
    for worker in workers {
        worker.await.unwrap()
    }
    gc.await.unwrap();
    timeout(Duration::from_secs(4), async {
        while done.load(SeqCst) < 6 {
            tokio::time::sleep(Duration::from_millis(10)).await
        }
    })
    .await
    .unwrap();
    stop.cancel();
    let k = task.await.unwrap();
    let s = k
        .read_bot_projection_snapshot("w", "bot", &l, None, 32)
        .unwrap();
    assert_eq!(s.attempts[0].state, "answered");
    assert_eq!(s.mailbox.len(), 9);
    assert_eq!(s.results.len(), 3);
    assert!(
        s.results
            .iter()
            .all(|r| r.finalization_status == "no_reply")
    );
    for m in s.mailbox.iter().filter(|m| m.kind == "answer") {
        assert_eq!(m.reply_to_seq, Some(1));
        assert_eq!(m.seq, 2)
    }
    let n = polls.scheduler_polls.load(SeqCst);
    assert!(n < 50);
    println!(
        "R04 seed=4 3 workers -> foreground answered before background release -> 3 isolated replies stale commits=0 polls={n}"
    );
}
// ps reports accumulated process CPU in centiseconds on Darwin. A dedicated
// child keeps the rest of the test harness outside the measurement.
#[cfg(unix)]
fn cpu() -> f64 {
    let out = Command::new("ps")
        .args(["-p", &std::process::id().to_string(), "-o", "time="])
        .output()
        .unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout)
        .unwrap()
        .trim()
        .split(':')
        .fold(0., |s, x| s * 60. + x.parse::<f64>().unwrap())
}
#[cfg(windows)]
fn cpu() -> f64 {
    let query = format!(
        "(Get-Process -Id {}).TotalProcessorTime.TotalSeconds",
        std::process::id()
    );
    let out = Command::new("powershell")
        .args(["-NoProfile", "-Command", &query])
        .output()
        .expect("PowerShell is required for Windows process CPU time");
    assert!(
        out.status.success(),
        "Get-Process failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let raw = String::from_utf8_lossy(&out.stdout);
    // PowerShell formats fractional seconds using the current culture.
    raw.trim()
        .replace(',', ".")
        .parse()
        .unwrap_or_else(|_| panic!("invalid Get-Process TotalProcessorTime.TotalSeconds: {raw:?}"))
}
#[tokio::test]
async fn vnext_projection_and_idle_cpu_proof() {
    if std::env::var_os("VNEXT_CPU_CHILD").is_none() {
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "vnext_projection_and_idle_cpu_proof",
                "--nocapture",
            ])
            .env("VNEXT_CPU_CHILD", "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let (_dir, mut k, _) = fixture();
    let mut scheduler = UnifiedScheduler::default();
    let counters = scheduler.counters.clone();
    let stop = CancellationToken::new();
    let token = stop.clone();
    let task = tokio::spawn(async move {
        scheduler
            .run(&mut k, &SystemClock, &mut Race::default(), token)
            .await
            .unwrap()
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(counters.scheduler_polls.load(SeqCst), 1);
    let start = cpu();
    let wall = Instant::now();
    tokio::time::sleep(Duration::from_secs(6)).await;
    let elapsed = wall.elapsed().as_secs_f64();
    let delta = cpu() - start;
    let n = counters.scheduler_polls.load(SeqCst);
    let empty = counters.empty_wakeups.load(SeqCst);
    println!(
        "idle seed=0 wall={elapsed:.4}s CPU={delta:.4}s ratio={:.6} polls=1->{n} empty={empty}, short window only; 10 min Wave 5",
        delta / elapsed
    );
    assert_eq!(
        (n, empty, counters.executed_batches.load(SeqCst)),
        (1, 0, 0)
    );
    assert!(delta / elapsed < 0.002);
    stop.cancel();
    task.await.unwrap()
}
