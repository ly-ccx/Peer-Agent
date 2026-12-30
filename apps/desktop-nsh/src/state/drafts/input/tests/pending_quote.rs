//! Only a deliberate click can stage a quote while access metadata loads.
use super::*;

fn original() -> QuoteReference {
    QuoteReference {
        message_id: "q".into(),
        excerpt: "original".into(),
        ..Default::default()
    }
}

#[test]
fn either_order_of_access_metadata_preserves_only_explicit_selection() {
    for revision_first in [false, true] {
        let b = bridge();
        let mut rx = b.test_worker();
        let e = mounted(&b);
        let old = point(&b, &e);
        edit(&b, &e, body("draft"));
        b.update_snapshot(|s| {
            s.access_revisions.clear();
            s.access_policies.clear();
        });
        let q = original();
        assert!(b.stage_quote(&e, &b.snapshot(), &q));
        let mut d = body("draft");
        d.quote = Some(q.clone());
        assert!(!b.submit_editor(old, "stale".into(), d.clone()));
        for revision in [revision_first, !revision_first] {
            assert!(b.pending_quote(&e, &b.snapshot(), &q));
            b.update_snapshot(|s| {
                if revision {
                    s.access_revisions.insert("w".into(), 2);
                } else {
                    s.access_policies
                        .insert("w".into(), WorkspaceAccessLevel::AskBeforeLocal);
                }
            });
        }
        assert!(!b.pending_quote(&e, &b.snapshot(), &q));
        assert!(b.selected_quote(&point(&b, &e), &q));
        assert!(drain(&mut rx).is_empty());
        assert!(b.submit_editor(point(&b, &e), "explicit".into(), d));
        let cmd = one(&mut rx);
        assert!(
            matches!(&cmd, AppCommand::SendBotMessage { quote: Some(actual), .. } if *actual == q)
        );
        assert!(send_check::claim(&b, &cmd));
    }
}

#[test]
fn changed_origin_cannot_revive_a_pending_quote_or_accept_an_old_click() {
    for reason in [
        "registration",
        "thread",
        "disconnect",
        "revision",
        "generation",
    ] {
        let b = bridge();
        let e = mounted(&b);
        b.update_snapshot(|s| {
            s.access_policies.clear();
        });
        let view = b.snapshot();
        let q = original();
        assert!(b.stage_quote(&e, &view, &q));
        b.update_snapshot(|s| match reason {
            "registration" => s.bots[0].profile.registration_id = Some("other".into()),
            "thread" => s.bots[0].logical_conversation_id = "sibling".into(),
            "disconnect" => s.connected = false,
            "revision" => {
                s.access_revisions.insert("w".into(), 8);
            }
            _ => s.generation += 1,
        });
        assert!(!b.stage_quote(&e, &view, &q));
        b.update_snapshot(|s| {
            s.bots = view.bots.clone();
            s.connected = true;
            s.access_revisions = view.access_revisions.clone();
            s.access_policies
                .insert("w".into(), WorkspaceAccessLevel::AskBeforeLocal);
        });
        let now = point(&b, &e);
        assert!(!b.selected_quote(&now, &q), "{reason}");
        assert!(b.select_quote(now, &q));
        assert!(b.selected_quote(&point(&b, &e), &q));
        b.update_snapshot(|s| s.access_revisions.clear());
        b.update_snapshot(|s| {
            s.access_revisions.insert("w".into(), 1);
        });
        assert!(!b.selected_quote(&point(&b, &e), &q));
    }
}

#[test]
fn waiting_shell_holds_or_removes_the_quote_while_masking_the_editor() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for keep in [true, false] {
        let b = bridge();
        b.update_snapshot(|s| {
            s.conversations
                .get_mut("w")
                .unwrap()
                .messages
                .push(ConversationMessage {
                    id: "q".into(),
                    content: "original".into(),
                    role: ConversationRole::User,
                    ..Default::default()
                })
        });
        let mut app = shell(&b);
        let mut rx = b.test_worker();
        app.type_text(EDIT, "sensitive").unwrap();
        app.wait_for(SEND).unwrap();
        b.update_snapshot(|s| s.access_revisions.clear());
        app.wait_for_gone(SEND, std::time::Duration::from_secs(2))
            .unwrap();
        app.press("引用回复").unwrap();
        app.wait_for("id:pending-quote").unwrap();
        assert!(app.screen().layout(EDIT).unwrap().is_none_or(|f| f.hidden));
        while let Ok(cmd) = rx.try_recv() {
            assert!(!matches!(cmd, AppCommand::SendBotMessage { .. }));
        }
        app.press("重新读取").unwrap();
        assert!(
            std::iter::from_fn(|| rx.try_recv().ok())
                .any(|c| matches!(c, AppCommand::ReadAccess(w) if w == "w"))
        );
        if !keep {
            app.press("移除引用").unwrap();
            app.wait_for_gone("id:pending-quote", std::time::Duration::from_secs(2))
                .unwrap();
        }
        b.update_snapshot(|s| {
            s.access_revisions.insert("w".into(), 1);
        });
        app.wait_for(SEND).unwrap();
        assert_eq!(app.screen().input_text(EDIT).unwrap(), Some("sensitive"));
        assert!(drain(&mut rx).is_empty());
        app.press(SEND).unwrap();
        let cmd = one(&mut rx);
        assert_eq!(parts(&cmd).2, "sensitive");
        let AppCommand::SendBotMessage { ref quote, .. } = cmd else {
            unreachable!()
        };
        assert_eq!(
            quote.as_ref().map(|x| x.message_id.as_str()),
            keep.then_some("q")
        );
        assert!(send_check::claim(&b, &cmd));
    }
}
