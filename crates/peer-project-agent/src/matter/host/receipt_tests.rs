use peer_store::matter::v10::*;
use serde_json::json;

const RUN: Run = Run {
    matter: "m",
    run: "r",
    epoch: 0,
    version: 2,
};
const F: Fence = Fence {
    workspace: "w",
    owner: "host",
    generation: 1,
    now: 100,
};
fn seed(root: &std::path::Path) -> Result<(MatterKernelV10, String, String)> {
    let mut k = MatterKernelV10::open_isolated(root)?;
    let l = k.initialize_workspace(F, 10000, "bot")?;
    let run = Run { version: 1, ..RUN };
    k.initialize_run(
        Operation {
            fence: F,
            key: "create",
        },
        &l,
        run,
        "s",
        &json!({"deliveryContract":"code_patch","executionMode":"write","isolation":"worktree"}),
        10000,
    )?;
    let id = k.settle_run(
        Operation {
            fence: F,
            key: "settle",
        },
        run,
        Evidence {
            report_digest: "digest",
            commit: None,
            evidence_refs: vec!["tool-result".into()],
            outcome: "completed",
            lease_token: 1,
        },
    )?;
    k.record_verification(
        Operation {
            fence: F,
            key: "verify",
        },
        RUN,
        &id,
        1,
        "passed",
        &json!({"proof":"ref"}),
    )?;
    Ok((k, l, id))
}
fn claim(k: &mut MatterKernelV10, fence: Fence, id: &str, version: i64) -> Result<Lease<'static>> {
    let key = format!("claim-{version}");
    let receipt = k.claim_finalization(
        Operation { fence, key: &key },
        RUN,
        id,
        version,
        fence.now + 500,
    )?;
    let [seq, generation, version] = serde_json::from_str(&receipt)?;
    Ok(Lease {
        seq,
        generation,
        version,
        owner: "host",
    })
}

#[test]
fn verification_crash_replay_rejects_late_reply_and_foreign_origin() -> Result<()> {
    let home = tempfile::tempdir()?;
    let (mut k, l, id) = seed(home.path())?;
    let lease = claim(&mut k, F, &id, 2)?;
    let conclusion = Conclusion {
        status: "completed",
        summary: Some("verified"),
        error: None,
        action: None,
    };
    let anchor = k.commit_finalization(
        Operation {
            fence: F,
            key: "finish",
        },
        RUN,
        &id,
        3,
        lease,
        &conclusion,
    )?;
    assert!(matches!(
        k.interrupt_after_timeline_sync(F, &l),
        Err(Error::Unknown)
    ));
    drop(k);
    let mut k = MatterKernelV10::open_isolated(home.path())?;
    assert!(
        k.commit_next_timeline_item(
            Fence {
                workspace: "foreign",
                ..F
            },
            &l
        )
        .is_err()
    );
    assert_eq!(k.commit_next_timeline_item(F, &l)?, Some(anchor));
    assert!(
        k.commit_finalization(
            Operation {
                fence: F,
                key: "late"
            },
            RUN,
            &id,
            3,
            lease,
            &Conclusion {
                summary: Some("late"),
                ..conclusion
            }
        )
        .is_err()
    );
    assert_eq!(k.commit_next_timeline_item(F, &l)?, None);
    assert_eq!(
        k.read_logical_timeline_page("w", &l, None, 10)?
            .messages
            .len(),
        1
    );
    Ok(())
}

#[test]
fn failed_finalization_has_bounded_backoff_and_one_versioned_reopen() -> Result<()> {
    let home = tempfile::tempdir()?;
    let (mut k, _, id) = seed(home.path())?;
    let mut fence = F;
    let mut version = 2;
    for round in 0..3 {
        let lease = claim(&mut k, fence, &id, version)?;
        let key = format!("failure-{round}");
        k.commit_finalization(
            Operation { fence, key: &key },
            RUN,
            &id,
            version + 1,
            lease,
            &Conclusion {
                status: "failed",
                summary: None,
                error: Some(json!({"code":"MODEL_UNAVAILABLE"})),
                action: Some(("retry", json!({}))),
            },
        )?;
        version += 2;
        assert!(claim(&mut k, fence, &id, version).is_err());
        fence.now += 1000;
    }
    assert!(claim(&mut k, fence, &id, version).is_err());
    assert!(
        k.reopen_finalization(
            Operation {
                fence,
                key: "stale"
            },
            RUN,
            &id,
            version - 1
        )
        .is_err()
    );
    let op = Operation {
        fence,
        key: "reopen",
    };
    let reply = k.reopen_finalization(op, RUN, &id, version)?;
    assert_eq!(k.reopen_finalization(op, RUN, &id, version)?, reply);
    assert!(
        k.reopen_finalization(
            Operation {
                fence,
                key: "duplicate"
            },
            RUN,
            &id,
            version
        )
        .is_err()
    );
    claim(&mut k, fence, &id, version + 1)?;
    Ok(())
}
