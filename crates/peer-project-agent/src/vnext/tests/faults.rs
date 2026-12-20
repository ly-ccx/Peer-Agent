use super::*;
use std::{path::Path, time::Duration};
use tokio_util::sync::CancellationToken;
const SECRETS: [&str; 5] = [
    "sk-CANARY-88272",
    "/fake/CANARY-1983",
    "stderr-CANARY-3135",
    "ENV_CANARY_4192",
    "HTTP-body-CANARY-5424",
];
fn scan(data: &[u8]) {
    for s in SECRETS {
        assert!(!data.windows(s.len()).any(|w| w == s.as_bytes()))
    }
}
fn scan_dir(dir: &Path) {
    for x in fs::read_dir(dir).unwrap() {
        let path = x.unwrap().path();
        if path.is_dir() {
            scan_dir(&path)
        } else {
            scan(&fs::read(path).unwrap())
        }
    }
}
#[tokio::test]
async fn r03_loader_faults_and_zero_leak() {
    use CauseCode::*;
    let (dir, k, l) = fixture("peer");
    let mut h = VNextHost {
        kernel: k,
        hook: (),
    };
    h.kernel
        .enqueue_input(op("first"), &l, "i", "hello")
        .unwrap();
    let first = h
        .kernel
        .claim_next_due_input(op("first-claim"), &l, 500)
        .unwrap()
        .unwrap();
    prepare(
        CancellationToken::new(),
        Duration::from_secs(1),
        "model",
        async { Ok("model".into()) },
    )
    .await
    .unwrap();
    h.kernel
        .transition_attempt(
            op("start"),
            &first.attempt_id,
            first.version,
            db::Transition::Running("turn"),
        )
        .unwrap();
    h.kernel
        .transition_attempt(
            op("answer"),
            &first.attempt_id,
            first.version + 1,
            db::Transition::Answered,
        )
        .unwrap();
    let causes = [
        HelperNotFound,
        HelperDenied,
        HelperTimeout,
        ConfigReadFailed,
        ModelMismatch,
    ];
    for (i, cause) in causes
        .into_iter()
        .chain(causes)
        .chain([
            PreparationTimeout,
            Unknown,
            OauthFailed,
            HelperInvalidReply,
            VerifierUnavailable,
        ])
        .enumerate()
    {
        let id = format!("i-{i}");
        h.kernel
            .enqueue_input(op(&id), &l, &id, "retry me")
            .unwrap();
        let a = h
            .kernel
            .claim_next_due_input(op(&format!("claim-{i}")), &l, 500)
            .unwrap()
            .unwrap();
        let cancel = CancellationToken::new();
        if cause == Unknown {
            cancel.cancel()
        }
        let failure = prepare(cancel, Duration::from_millis(5), "model", async move {
            match cause {
                PreparationTimeout => std::future::pending().await,
                ModelMismatch => Ok("other".into()),
                HelperInvalidReply => Ok(String::new()),
                _ => Err(fault(cause, SECRETS.join(" "))),
            }
        })
        .await
        .unwrap_err();
        assert_eq!(failure.cause, cause);
        h.fail_input(op(&format!("fail-{i}")), &a, failure).unwrap();
        let p = projection(&h.kernel, &l);
        let attempt = p
            .attempts
            .iter()
            .find(|x| x.attempt_id == a.attempt_id)
            .unwrap();
        assert_eq!(json!(attempt.failure)["causeCode"], json!(cause));
        scan(json!(p).to_string().as_bytes());
        while h.flush(F, &l).unwrap().is_some() {}
        if i == 4 {
            h.kernel.seal_and_rotate_segment(F, &l).unwrap();
            drop(h);
            h = VNextHost {
                kernel: Kernel::open_isolated(dir.path()).unwrap(),
                hook: (),
            };
        }
    }
    let main = projection::Main {
        workspace: "w",
        bot: "bot",
        logical: &l,
    };
    let mut q = ReadProjectionV1Request {
        workspace_id: "w".into(),
        bot_id: "bot".into(),
        logical_conversation_id: l.clone(),
        after_seq: None,
        cursor: None,
        limit: 3,
        locale: "zh".into(),
    };
    let mut ids = std::collections::HashSet::new();
    loop {
        let page = projection::read(&h.kernel, main, &q, vec![]).unwrap();
        assert_eq!(page.actions.len(), 15);
        for a in page.attempts {
            assert!(ids.insert(a.attempt_id));
        }
        q.cursor = page.next_cursor;
        if q.cursor.is_none() {
            break;
        }
    }
    assert_eq!(ids.len(), 16);
    let s = snap(&h.kernel, &l);
    assert_eq!(s.attempts.len(), 16);
    assert!(
        s.attempts
            .iter()
            .filter(|a| a.state == "failed")
            .all(|a| a.model_turn_id.is_none())
    );
    h.settle(op("settle"), R, evidence()).unwrap();
    for now in [100, 60100] {
        let f = Fence { now, ..F };
        if now > 100 {
            assert!(
                !h.kernel
                    .claim_model_breaker_probe(op("early"), "provider", "HELPER_TIMEOUT", 1)
                    .unwrap()
            );
            for (key, expected) in [("probe", true), ("double", false)] {
                assert_eq!(
                    h.kernel
                        .claim_model_breaker_probe(
                            Operation { key, fence: f },
                            "provider",
                            "HELPER_TIMEOUT",
                            1
                        )
                        .unwrap(),
                    expected
                )
            }
        }
        let c = claim(&mut h.kernel, &l, now);
        scan(c.untrusted_facts.join("").as_bytes());
        h.finish(
            Operation {
                fence: f,
                key: &format!("finish-{now}"),
            },
            target(),
            &c,
            &Files,
            Reply::Failed(
                fault(HelperTimeout, SECRETS),
                Breaker {
                    provider: "provider",
                    generation: 1,
                },
            ),
        )
        .unwrap();
        assert_eq!(
            projection(&h.kernel, &l).items[0].finalization.status,
            FinalizationState::Failed
        );
    }
    assert_eq!(
        h.kernel
            .is_model_breaker_open("w", "provider", "HELPER_TIMEOUT", 1, 150000)
            .unwrap(),
        db::ModelBreakerDecision::Open
    );
    let mut binding = scheduler::BreakerBinding {
        bot: ("w".into(), "bot".into()),
        provider_ref: "provider".into(),
        generation: 1,
        causes: vec![HelperTimeout],
    };
    assert_eq!(
        scheduler::open_breakers(&h.kernel, std::slice::from_ref(&binding), 150000)
            .unwrap()
            .len(),
        1
    );
    binding.generation = 2;
    assert!(
        scheduler::open_breakers(&h.kernel, &[binding], 150000)
            .unwrap()
            .is_empty()
    );
    h.kernel
        .enqueue_input(op("independent"), &l, "next", "foreground")
        .unwrap();
    assert!(
        h.kernel
            .claim_next_due_input(op("fg"), &l, 300)
            .unwrap()
            .is_some()
    );
    scan(json!(projection(&h.kernel, &l)).to_string().as_bytes());
    scan_dir(dir.path());
    drop(h);
    scan_dir(dir.path());
    println!(
        "R03 seed=3 causes={causes:?} x2 attempts=16 rotate/reopen -> probe at +60s -> open; directory including SQLite/WAL, projection, facts canary hits=0"
    );
}
