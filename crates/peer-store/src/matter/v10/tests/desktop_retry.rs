use super::*;

#[test]
fn only_a_verified_unstarted_desktop_input_can_gain_one_successor() -> Result<()> {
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
        let allow = |a: &InputAdmission, m: &Value| {
            a.bot == "bot"
                && a.policy_revision == 7
                && m["text"] == "original"
                && m["inputId"] == "i"
                && m["attachments"] == message["attachments"]
        };
        let available = || {
            k.desktop_retry_available("w", bot, &l, &root, version, allow)
                .unwrap_or(false)
        };
        assert_eq!(
            available(),
            matches!(case, "accepted" | "revoked"),
            "{case}"
        );
        let attempt = k.retry_desktop(op("click"), bot, &l, &root, version, |a, m| {
            case != "revoked" && allow(a, m)
        });
        if case == "accepted" {
            let child = attempt?;
            assert_ne!(child, root);
            assert_eq!(
                k.retry_desktop(op("click"), bot, &l, &root, version, |_, _| panic!(
                    "duplicate must not rerun"
                ))?,
                child
            );
            assert!(
                !k.desktop_retry_available("w", bot, &l, &root, version, allow)
                    .unwrap_or(false)
            );
            assert!(
                k.retry_desktop(op("second-click"), bot, &l, &root, version, allow)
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
