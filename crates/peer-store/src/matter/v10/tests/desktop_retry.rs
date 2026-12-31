use super::*;
mod progress;
use peer_protocol::projection::RecordedRetryKind::Direct;

fn direct(parent: &str, expected: i64) -> DesktopRetryRequest<'_> {
    DesktopRetryRequest {
        parent,
        expected,
        kind: Direct,
    }
}

#[test]
fn only_an_intact_unstarted_input_or_proven_stopped_denial_can_gain_one_successor() -> Result<()> {
    for case in [
        "accepted",
        "revoked",
        "wrong-input",
        "other-surface",
        "rotated",
        "started",
        "unknown",
        "missing",
        "old-version",
        "another-bot",
    ] {
        let (_dir, mut k, l) = fixture()?;
        let message = json!({
            "id":"input-i","role":"user","kind":"user_input","inputId":if case=="wrong-input"{"other"}else{"i"},
            "surface":if case=="other-surface"{"remote"}else{"desktop"},"content":"original",
            "createdAt":"2026-01-01T00:00:00Z","attachments":[{"id":"first"},{"id":"second"}],
        });
        let root = k.admit_foreground_message(
            ForegroundSubmission {
                workspace: "w",
                bot: "bot",
                logical: &l,
                generation: 0,
                input: "i",
                text: "original",
                question: None,
                admission: Some(&test_admission()),
                now: F.now,
            },
            (case != "missing").then_some(&message),
        );
        if case == "wrong-input" {
            assert!(matches!(root, Err(Error::Invalid)));
            assert_eq!(count(&k.db, "SELECT count(*) FROM turn_attempts"), 0);
            continue;
        }
        let root = root.unwrap_or_else(|err| panic!("admit {case}: {err:?}"));
        let fail = FailureFacts::new(
            FailureStage::ModelLoad,
            if case == "unknown" {
                CauseCode::Unknown
            } else {
                CauseCode::ModelLoadFailed
            },
        )
        .bind(
            FailureSubjectV1::Attempt {
                attempt_id: root.clone(),
            },
            None,
            true,
            false,
        )
        .unwrap();
        let mut v = 1;
        if case == "started" {
            k.transition_attempt(op("prepare"), &root, 1, Transition::Preparing)?;
            k.transition_attempt(op("run"), &root, 2, Transition::Running("turn"))?;
            v = 3;
        }
        k.transition_attempt(op("fail"), &root, v, Transition::Failed(&fail))?;
        if case == "rotated" {
            let h = k.foreground_head("w", "bot", &l)?;
            k.rotate_foreground(op("change"), "bot", &l, h.revision, "clear", None)?;
        }
        let bot = if case == "another-bot" {
            "other"
        } else {
            "bot"
        };
        let version = if case == "old-version" { v } else { v + 1 };
        let allow = |a: &InputAdmission, m: &Value, quote: Option<&DirectQuote>| {
            assert!(quote.is_none());
            a.bot == "bot"
                && a.policy_revision == 7
                && m["text"] == "original"
                && m["inputId"] == "i"
                && m["attachments"] == message["attachments"]
        };
        let available = || {
            k.inspect_desktop_retry("w", bot, &l, &root, version, allow)
                .is_ok_and(|allowed| allowed == Some((true, Direct)))
        };
        assert_eq!(
            available(),
            matches!(case, "accepted" | "revoked"),
            "{case}"
        );
        let attempt = k.retry_desktop(
            op("click"),
            bot,
            &l,
            direct(&root, version),
            |a, m, quote| case != "revoked" && allow(a, m, quote),
        );
        if case == "accepted" {
            let child = attempt?;
            assert_ne!(child, root);
            assert_eq!(
                k.retry_desktop(
                    op("click"),
                    bot,
                    &l,
                    direct(&root, version),
                    |_, _, _| panic!("duplicate must not rerun")
                )?,
                child
            );
            assert!(
                !k.inspect_desktop_retry("w", bot, &l, &root, version, allow)
                    .is_ok_and(|allowed| allowed == Some((true, Direct)))
            );
            assert!(
                k.retry_desktop(op("second-click"), bot, &l, direct(&root, version), allow)
                    .is_err()
            );
            assert_eq!(
                count(
                    &k.db,
                    "SELECT count(*) FROM turn_attempts WHERE parent_attempt_id IS NOT NULL"
                ),
                1
            );
            let claim = k.claim_next_due_input(op("claim"), &l, 800)?.unwrap();
            assert_eq!(claim.attempt_id, child);
            assert_eq!(
                k.claimed_input(F, "bot", &l, &claim)?.unwrap().text,
                "original"
            );
        } else {
            assert!(attempt.is_err(), "{case}");
            assert_eq!(
                count(
                    &k.db,
                    "SELECT count(*) FROM turn_attempts WHERE parent_attempt_id IS NOT NULL"
                ),
                0
            );
        }
        assert_eq!(
            count(
                &k.db,
                "SELECT count(*) FROM timeline_outbox WHERE entity_kind='input'"
            ),
            1
        );
    }
    Ok(())
}

#[test]
fn direct_quote_reads_one_indexed_answer_and_refuses_later_or_unverified_rows() -> Result<()> {
    let (_dir, mut k, l) = fixture()?;
    k.enqueue_admitted_input(
        op("first"),
        &l,
        "p",
        "earlier",
        None,
        Some(&test_admission()),
    )?;
    let mut first = k.claim_next_due_input(op("claim"), &l, 800)?.unwrap();
    k.transition_attempt(
        op("running"),
        &first.attempt_id,
        first.version,
        Transition::Running("first-turn"),
    )?;
    first.version += 1;
    let answer = k.commit_turn_answer(op("answer"), "bot", &l, &first, "complete reply")?;
    while k.commit_next_timeline_item(F, &l)?.is_some() {}
    let message = json!({
        "id":"input-i","role":"user","kind":"user_input","inputId":"i","surface":"desktop",
        "createdAt":"2026-01-01T00:00:00Z","content":"this","quoteRefs":[answer,"excerpt"],
    });
    let root = k.admit_foreground_message(
        ForegroundSubmission {
            workspace: "w",
            bot: "bot",
            logical: &l,
            generation: 0,
            input: "i",
            text: "this",
            question: None,
            admission: Some(&test_admission()),
            now: F.now,
        },
        Some(&message),
    )?;
    let failure = FailureFacts::new(FailureStage::ModelLoad, CauseCode::ModelLoadFailed)
        .bind(
            FailureSubjectV1::Attempt {
                attempt_id: root.clone(),
            },
            None,
            true,
            false,
        )
        .unwrap();
    k.transition_attempt(op("fail"), &root, 1, Transition::Failed(&failure))?;
    k.enqueue_admitted_input(op("later"), &l, "j", "later", None, Some(&test_admission()))?;
    while k.commit_next_timeline_item(F, &l)?.is_some() {}
    let accepts = |_: &InputAdmission, m: &Value, q: Option<&DirectQuote>| {
        m["inputId"] == "i"
            && m["text"] == "this"
            && q.is_some_and(|q| {
                q.role == "assistant" && q.text == "complete reply" && q.attachments.is_empty()
            })
    };
    assert_eq!(
        k.inspect_desktop_retry("w", "bot", &l, &root, 2, accepts)?,
        Some((true, Direct))
    );
    let later: String = k.db.query_row(
        "SELECT input_ref FROM turn_attempts WHERE input_id='j'",
        [],
        |r| r.get(0),
    )?;
    let this: String = k.db.query_row(
        "SELECT input_ref FROM turn_attempts WHERE input_id='i'",
        [],
        |r| r.get(0),
    )?;
    for refs in [
        json!([answer, "excerpt", "extra"]),
        json!([later]),
        json!([this]),
        json!(["absent"]),
        json!([{}]),
    ] {
        let mut invalid = message.clone();
        invalid["quoteRefs"] = refs;
        assert!(direct_quote::resolve(&k.db, &k.root, "w", "bot", &l, &invalid).is_err());
    }
    assert!(direct_quote::resolve(&k.db, &k.root, "w", "other", &l, &message).is_err());
    // Loss between offer and click must not turn the excerpt into a partial answer.
    k.db.execute("DELETE FROM message_index WHERE message_id=?", [&answer])?;
    assert!(
        k.retry_desktop(op("click"), "bot", &l, direct(&root, 2), |_, _, _| true)
            .is_err()
    );
    assert_eq!(
        count(
            &k.db,
            "SELECT count(*) FROM turn_attempts WHERE parent_attempt_id IS NOT NULL"
        ),
        0
    );
    Ok(())
}
