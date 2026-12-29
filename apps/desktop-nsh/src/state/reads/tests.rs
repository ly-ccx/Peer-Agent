use super::*;
#[test]
fn keyed_head_paging_and_late_completions() {
    let mut a = Window::default();
    let mut b = Window::default();
    assert!(a.begin(1, None, None));
    assert!(b.begin(2, None, None));
    assert!(!a.begin(3, None, None));
    assert!(!a.begin(4, Some("old"), Some("old")));
    assert!(b.finish(2, None, None, true));
    assert!(!a.confirmed);
    a.invalidate(false);
    assert!(a.failed());
    a.invalidate(true);
    assert!(a.begin(5, None, None));
    assert!(!a.finish(1, None, None, true));
    assert_eq!(a.head, Read::Pending(5));
    assert!(a.finish(5, None, None, true));
    assert!(!a.begin(6, Some("stale"), Some("cursor")));
    assert!(a.begin(7, Some("cursor"), Some("cursor")));
    assert!(a.begin(8, None, None));
    assert!(a.finish(8, None, None, true));
    assert!(!a.finish(7, Some("cursor"), Some("new"), true));
    assert!(a.begin(9, None, None));
    assert!(!a.finish(9, None, None, false));
    assert!(a.confirmed && a.failed() && b.confirmed);
    a.invalidate(true);
    assert!(a.confirmed && a.needs_head());
}

#[test]
fn promotion_preserves_pending_but_registration_and_logical_switch_revoke_it() {
    let b = RuntimeBridge::new_isolated();
    b.update_snapshot(|s| {
        s.bots.push(BotListItem {
            workspace_id: "w".into(),
            bot_id: "r".into(),
            ..Default::default()
        });
        s.connected = true;
        s.ready = true;
        assert!(
            s.conversations
                .entry("w".into())
                .or_default()
                .read
                .begin(1, None, None)
        );
    });
    b.update_snapshot(|s| s.bots[0].logical_conversation_id = "first".into());
    assert_eq!(b.snapshot().conversations["w"].read.head, Read::Pending(1));
    b.update_snapshot(|s| s.bots[0].logical_conversation_id = "second".into());
    assert!(!b.snapshot().conversations.contains_key("w"));
    b.update_snapshot(|s| {
        s.conversations.entry("w".into()).or_default().read = Window::ready();
        s.projection_reads.insert("w".into(), Read::Pending(4));
    });
    b.update_snapshot(|s| s.bots[0].bot_id = "replaced".into());
    assert!(!b.snapshot().conversations.contains_key("w"));
    assert!(!b.snapshot().projection_reads.contains_key("w"));
}

#[test]
fn first_read_positive_generation_disconnect_and_rebind_invalidation() {
    let b = RuntimeBridge::new_isolated();
    b.update_snapshot(|s| {
        s.ready = true;
        s.connected = true;
        s.generation = 1;
        s.bots.push(BotListItem {
            workspace_id: "ws-a".into(),
            bot_id: "bot-1".into(),
            logical_conversation_id: "cid-1".into(),
            ..Default::default()
        });
        assert!(
            s.conversations
                .entry("ws-a".into())
                .or_default()
                .read
                .begin(11, None, None)
        );
        assert!(
            s.group_threads
                .entry("grp-1".into())
                .or_default()
                .read
                .begin(12, None, None)
        );
        s.projection_reads.insert("ws-a".into(), Read::Pending(13));
    });
    b.update_snapshot(|s| s.connected = false);
    let snap = b.snapshot();
    assert_eq!(snap.conversations["ws-a"].read.head, Read::Failed);
    assert_eq!(snap.group_threads["grp-1"].read.head, Read::Failed);
    assert!(snap.projection_reads.is_empty());

    b.update_snapshot(|s| {
        s.connected = true;
        s.generation = 2;
    });
    let snap = b.snapshot();
    assert_eq!(snap.conversations["ws-a"].read.head, Read::Idle);
    assert_eq!(snap.group_threads["grp-1"].read.head, Read::Idle);
}

#[test]
fn first_read_gap_generation_switch_must_evict_stale_matter_detail_errors() {
    let b = RuntimeBridge::new_isolated();
    b.update_snapshot(|s| {
        s.ready = true;
        s.connected = true;
        s.generation = 1;
        s.bots.push(BotListItem {
            workspace_id: "ws-a".into(),
            bot_id: "bot-1".into(),
            ..Default::default()
        });
        s.matter_detail_errors
            .insert("#1".into(), "stale gen-1 error".into());
    });
    b.update_snapshot(|s| {
        s.generation = 2;
    });
    assert!(
        b.snapshot().matter_detail_errors.is_empty(),
        "generation bump must not retain prior-generation matter_detail_errors"
    );
}

#[test]
fn first_read_gap_disconnect_and_reconnect_must_evict_stale_matter_detail_errors() {
    let b = RuntimeBridge::new_isolated();
    b.update_snapshot(|s| {
        s.ready = true;
        s.connected = true;
        s.generation = 1;
        s.bots.push(BotListItem {
            workspace_id: "ws-a".into(),
            bot_id: "bot-1".into(),
            ..Default::default()
        });
        s.matter_detail_errors
            .insert("#1".into(), "stale connected error".into());
    });
    b.update_snapshot(|s| s.connected = false);
    assert!(
        b.snapshot().matter_detail_errors.is_empty(),
        "disconnect must evict prior-connection matter_detail_errors"
    );
    b.update_snapshot(|s| {
        s.matter_detail_errors
            .insert("#1".into(), "stale offline error".into());
    });
    // Same-generation reconnect must still clear pre-reconnect errors.
    b.update_snapshot(|s| s.connected = true);
    assert!(
        b.snapshot().matter_detail_errors.is_empty(),
        "same-generation reconnect must evict pre-reconnect matter_detail_errors"
    );
}

#[test]
fn first_read_positive_switch_a_b_a_empty_slow_read_and_out_of_order_window_tickets() {
    let mut a = Window::default();
    let mut b = Window::default();
    // A confirms truly empty first; B stays slow/pending across A -> B -> A switch.
    assert!(a.begin(1, None, None));
    assert!(a.finish(1, None, None, true));
    assert!(a.confirmed && a.head == Read::Confirmed);

    assert!(b.begin(2, None, None));
    assert!(!b.confirmed && b.head == Read::Pending(2));

    // Stale out-of-order ticket on B is rejected; real slow-read failure stays scoped to B.
    assert!(!b.finish(1, None, None, true));
    assert_eq!(b.head, Read::Pending(2));
    assert!(!b.finish(2, None, None, false));
    assert!(!b.confirmed && b.head == Read::Failed);

    // Returning to A preserves confirmed empty even if a refresh fails later.
    assert!(a.begin(3, None, None));
    assert!(!a.finish(3, None, None, false));
    assert!(a.confirmed && a.head == Read::Failed);
}

#[test]
fn r1_same_generation_out_of_order_old_fail_never_poisons_new_success_and_alias_fences() {
    let b = RuntimeBridge::new_isolated();
    b.update_snapshot(|s| {
        s.ready = true;
        s.connected = true;
        s.generation = 1;
        s.bots.push(BotListItem {
            workspace_id: "ws-a".into(),
            bot_id: "bot-a".into(),
            ..Default::default()
        });
        s.bots.push(BotListItem {
            workspace_id: "ws-b".into(),
            bot_id: "bot-b".into(),
            ..Default::default()
        });
    });

    // 1. Old UserOpen `#1` starts before newer canonical `m-1` succeeds -> late failure rejected.
    let mut t_old_alias = None;
    b.update_snapshot(|s| {
        t_old_alias = begin_matter_detail_read(s, "ws-a", "#1", true);
    });
    let t_old_alias = t_old_alias.unwrap();

    let mut t_new_canon = None;
    b.update_snapshot(|s| {
        t_new_canon = begin_matter_detail_read(s, "ws-a", "m-1", true);
    });
    let t_new_canon = t_new_canon.unwrap();

    let detail_a = MatterDetailSnapshot {
        workspace_id: "ws-a".into(),
        matter_id: "m-1".into(),
        number: 1,
        revision: 2,
        title: "工作区 A 任务 #1".into(),
        ..Default::default()
    };
    let mut accepted = false;
    b.update_snapshot(|s| {
        accepted = accept_matter_detail(s, &t_new_canon, detail_a.clone());
    });
    assert!(accepted);

    let mut old_fail_applied = false;
    b.update_snapshot(|s| {
        old_fail_applied = fail_matter_detail(s, &t_old_alias, "stale fail".into());
    });
    assert!(
        !old_fail_applied,
        "older same-generation #1 failure must not poison newer m-1 success"
    );
    assert!(b.snapshot().matter_detail_errors.is_empty());

    // 2. Old BackgroundSync `#1` starts before newer UserOpen `m-1` fails -> late success rejected.
    let mut t_old_bg = None;
    b.update_snapshot(|s| {
        t_old_bg = begin_matter_detail_read(s, "ws-a", "#1", false);
    });
    let t_old_bg = t_old_bg.unwrap();

    let mut t_new_user_fail = None;
    b.update_snapshot(|s| {
        t_new_user_fail = begin_matter_detail_read(s, "ws-a", "m-1", true);
    });
    let t_new_user_fail = t_new_user_fail.unwrap();

    let mut new_fail_applied = false;
    b.update_snapshot(|s| {
        new_fail_applied = fail_matter_detail(s, &t_new_user_fail, "new fail".into());
    });
    assert!(new_fail_applied);

    let mut stale_ok_applied = false;
    b.update_snapshot(|s| {
        stale_ok_applied = accept_matter_detail(s, &t_old_bg, detail_a.clone());
    });
    assert!(
        !stale_ok_applied,
        "older same-generation BackgroundSync success must not clear newer UserOpen failure"
    );
    assert_eq!(
        b.snapshot()
            .matter_detail_errors
            .get(&matter_detail_key("ws-a", "m-1"))
            .map(String::as_str),
        Some("new fail")
    );

    // 3. Cross-workspace `#1`: ws-b succeeding on `#1` never clears ws-a's error, and
    // mismatched `detail.workspace_id` is rejected.
    let mut t_b = None;
    b.update_snapshot(|s| {
        t_b = begin_matter_detail_read(s, "ws-b", "#1", true);
    });
    let t_b = t_b.unwrap();
    let mut wrong_ws_accepted = false;
    b.update_snapshot(|s| {
        wrong_ws_accepted = accept_matter_detail(s, &t_b, detail_a.clone());
    });
    assert!(
        !wrong_ws_accepted,
        "cross-workspace detail must be rejected"
    );

    let detail_b = MatterDetailSnapshot {
        workspace_id: "ws-b".into(),
        matter_id: "m-b-1".into(),
        number: 1,
        revision: 1,
        title: "工作区 B 任务 #1".into(),
        ..Default::default()
    };
    let mut ws_b_accepted = false;
    b.update_snapshot(|s| {
        ws_b_accepted = accept_matter_detail(s, &t_b, detail_b);
    });
    assert!(ws_b_accepted);
    assert_eq!(
        b.snapshot()
            .matter_detail_errors
            .get(&matter_detail_key("ws-a", "m-1"))
            .map(String::as_str),
        Some("new fail"),
        "ws-b #1 success must not clear ws-a's error"
    );
}

#[test]
fn r1_background_sync_silent_failure_does_not_swallow_in_flight_user_open_and_rebind_evicts() {
    let b = RuntimeBridge::new_isolated();
    b.update_snapshot(|s| {
        s.ready = true;
        s.connected = true;
        s.generation = 1;
        s.bots.push(BotListItem {
            workspace_id: "ws-a".into(),
            bot_id: "bot-a-1".into(),
            ..Default::default()
        });
    });

    let mut t_user = None;
    let mut t_bg = None;
    b.update_snapshot(|s| {
        t_user = begin_matter_detail_read(s, "ws-a", "m-9", true);
    });
    b.update_snapshot(|s| {
        t_bg = begin_matter_detail_read(s, "ws-a", "m-9", false);
    });
    let t_user = t_user.unwrap();
    let _t_bg = t_bg.unwrap();
    // BackgroundSync fails silently without settling -> in-flight UserOpen failure still records.
    let mut user_failed = false;
    b.update_snapshot(|s| {
        user_failed = fail_matter_detail(s, &t_user, "user open failed".into());
    });
    assert!(user_failed);
    assert_eq!(
        b.snapshot()
            .matter_detail_errors
            .get(&matter_detail_key("ws-a", "m-9"))
            .map(String::as_str),
        Some("user open failed")
    );

    // Rebinding ws-a to a different bot_id evicts ws-a's errors, details, and read tickets.
    let mut t_before_rebind = None;
    b.update_snapshot(|s| {
        t_before_rebind = begin_matter_detail_read(s, "ws-a", "m-9", true);
    });
    let t_before_rebind = t_before_rebind.unwrap();
    b.update_snapshot(|s| {
        s.bots[0].bot_id = "bot-a-2".into();
    });
    assert!(b.snapshot().matter_detail_errors.is_empty());
    let mut post_rebind_fail = false;
    b.update_snapshot(|s| {
        post_rebind_fail = fail_matter_detail(s, &t_before_rebind, "stale rebind fail".into());
    });
    assert!(
        !post_rebind_fail,
        "ticket issued before bot rebind must be rejected"
    );
}

#[test]
fn r3_read_failure_classification_preserves_unknown_and_records_provable_causes() {
    assert_eq!(
        classify_rpc_error(&peer_core_rpc::LocalCoreError::Timeout {
            method: "project.bot.readConversation".into(),
            timeout: std::time::Duration::from_secs(30),
        }),
        ReadFailureReason::Timeout
    );
    assert_eq!(
        classify_rpc_error(&peer_core_rpc::LocalCoreError::Disconnected {
            reason: "eof".into(),
        }),
        ReadFailureReason::Disconnected
    );
    assert_eq!(
        classify_rpc_error(&peer_core_rpc::LocalCoreError::Shutdown),
        ReadFailureReason::Disconnected
    );
    assert_eq!(
        classify_rpc_error(&peer_core_rpc::LocalCoreError::Cancelled),
        ReadFailureReason::Cancelled
    );
    assert_eq!(
        classify_rpc_error(&peer_core_rpc::LocalCoreError::Rpc(
            peer_core_rpc::RpcError::internal_error("rejected"),
        )),
        ReadFailureReason::RpcRejected
    );
    // Unprovable transport/protocol errors stay Unknown.
    assert_eq!(
        classify_rpc_error(&peer_core_rpc::LocalCoreError::Io {
            message: "broken pipe".into(),
        }),
        ReadFailureReason::Unknown
    );
    assert_eq!(
        classify_rpc_error(&peer_core_rpc::LocalCoreError::Protocol {
            message: "bad frame".into(),
        }),
        ReadFailureReason::Unknown
    );

    let mut w = Window::default();
    assert!(w.begin(1, None, None));
    assert!(!w.finish_with_reason(1, None, None, false, Some(ReadFailureReason::Timeout)));
    assert_eq!(w.last_failure, Some(ReadFailureReason::Timeout));
    w.invalidate(false);
    assert_eq!(w.last_failure, Some(ReadFailureReason::Disconnected));
    w.invalidate(true);
    assert_eq!(w.last_failure, None);
    assert!(w.begin(2, None, None));
    assert!(w.finish_with_reason(2, None, None, true, None));
    assert_eq!(w.last_failure, None);
}

#[test]
fn r4_read_trace_env_is_default_off_independent_of_capture_dir_and_redacted() {
    use std::ffi::OsStr;
    // Default OFF and explicit falsy values stay OFF.
    assert!(!parse_read_trace_env(None));
    for falsy in ["", "  ", "0", "false", "FALSE", "off", "OFF"] {
        assert!(!parse_read_trace_env(Some(OsStr::new(falsy))));
    }
    // Opt-in values enable read-only diagnostics without requiring PEER_NSH_CAPTURE_DIR.
    for truthy in ["1", "true", "light", "dark"] {
        assert!(parse_read_trace_env(Some(OsStr::new(truthy))));
    }

    // Fixed allowlisted stages pass; paths, IDs, or free-form content are rejected.
    assert_eq!(
        format_trace_line("request").as_deref(),
        Some("first-read request")
    );
    assert_eq!(
        format_trace_line("shell-failed").as_deref(),
        Some("first-read shell-failed")
    );
    assert_eq!(format_trace_line("/Users/secret/path"), None);
    assert_eq!(format_trace_line("ws-12345"), None);
    assert_eq!(format_trace_line("user message body"), None);
    assert_eq!(
        format_failure_trace_line(ReadFailureReason::IdentityMismatch),
        "first-read failed reason=identity_mismatch"
    );
    assert_eq!(
        format_failure_trace_line(ReadFailureReason::Unknown),
        "first-read failed reason=unknown"
    );
}

#[test]
fn r2_gap_f1_same_gen_reconnect_aba_and_rebind_zombie_tickets_must_not_revive() {
    let b = RuntimeBridge::new_isolated();
    b.update_snapshot(|s| {
        s.ready = true;
        s.connected = true;
        s.generation = 1;
        s.bots.push(BotListItem {
            workspace_id: "ws-a".into(),
            bot_id: "bot-a".into(),
            ..Default::default()
        });
        s.bots.push(BotListItem {
            workspace_id: "ws-b".into(),
            bot_id: "bot-b".into(),
            ..Default::default()
        });
    });

    // 1. Same-generation disconnect -> reconnect -> BackgroundSync recreates keys.
    let mut pre_disc_fail = None;
    let mut pre_disc_ok = None;
    b.update_snapshot(|s| {
        pre_disc_fail = begin_matter_detail_read(s, "ws-a", "m-1", true);
    });
    b.update_snapshot(|s| {
        pre_disc_ok = begin_matter_detail_read(s, "ws-a", "m-1b", true);
    });
    let pre_disc_fail = pre_disc_fail.unwrap();
    let pre_disc_ok = pre_disc_ok.unwrap();

    b.update_snapshot(|s| s.connected = false);
    b.update_snapshot(|s| s.connected = true);
    b.update_snapshot(|s| {
        assert!(begin_matter_detail_read(s, "ws-a", "m-1", false).is_some());
        assert!(begin_matter_detail_read(s, "ws-a", "m-1b", false).is_some());
    });

    let mut zombie_failed = false;
    let mut zombie_ok = false;
    let stale_m1b = MatterDetailSnapshot {
        workspace_id: "ws-a".into(),
        matter_id: "m-1b".into(),
        number: 11,
        revision: 1,
        title: "pre-disconnect stale".into(),
        ..Default::default()
    };
    b.update_snapshot(|s| {
        zombie_failed = fail_matter_detail(s, &pre_disc_fail, "pre-disconnect fail".into());
        zombie_ok = accept_matter_detail(s, &pre_disc_ok, stale_m1b);
    });
    assert!(
        !zombie_failed && b.snapshot().matter_detail_errors.is_empty(),
        "F1: pre-disconnect failure ticket must not revive after same-gen reconnect + BackgroundSync"
    );
    assert!(
        !zombie_ok && !b.snapshot().matter_details.contains_key("m-1b"),
        "F1: pre-disconnect success ticket must not revive after same-gen reconnect + BackgroundSync"
    );

    // 2. Remove ws-a -> re-add identical (ws-a, bot-a) -> BackgroundSync while preserving unrelated ws-b.
    let mut t_b_keep = None;
    let mut t_b_err = None;
    let mut t_b_inflight = None;
    b.update_snapshot(|s| {
        t_b_keep = begin_matter_detail_read(s, "ws-b", "m-b-keep", true);
    });
    b.update_snapshot(|s| {
        assert!(accept_matter_detail(
            s,
            t_b_keep.as_ref().unwrap(),
            MatterDetailSnapshot {
                workspace_id: "ws-b".into(),
                matter_id: "m-b-keep".into(),
                number: 90,
                revision: 2,
                title: "ws-b preserved".into(),
                ..Default::default()
            }
        ));
    });
    b.update_snapshot(|s| {
        t_b_err = begin_matter_detail_read(s, "ws-b", "#91", true);
    });
    b.update_snapshot(|s| {
        assert!(fail_matter_detail(
            s,
            t_b_err.as_ref().unwrap(),
            "ws-b error preserved".into()
        ));
    });
    b.update_snapshot(|s| {
        t_b_inflight = begin_matter_detail_read(s, "ws-b", "m-b-live", true);
    });
    let t_b_inflight = t_b_inflight.unwrap();

    let mut pre_rm_ok = None;
    let mut pre_rm_fail = None;
    b.update_snapshot(|s| {
        pre_rm_ok = begin_matter_detail_read(s, "ws-a", "m-2", true);
    });
    b.update_snapshot(|s| {
        pre_rm_fail = begin_matter_detail_read(s, "ws-a", "m-2b", true);
    });
    let pre_rm_ok = pre_rm_ok.unwrap();
    let pre_rm_fail = pre_rm_fail.unwrap();

    b.update_snapshot(|s| s.bots.retain(|bot| bot.workspace_id != "ws-a"));
    b.update_snapshot(|s| {
        s.bots.push(BotListItem {
            workspace_id: "ws-a".into(),
            bot_id: "bot-a".into(),
            ..Default::default()
        });
    });
    b.update_snapshot(|s| {
        assert!(begin_matter_detail_read(s, "ws-a", "m-2", false).is_some());
        assert!(begin_matter_detail_read(s, "ws-a", "m-2b", false).is_some());
    });

    let mut aba_ok = false;
    let mut aba_fail = false;
    let mut ws_b_live_ok = false;
    b.update_snapshot(|s| {
        aba_ok = accept_matter_detail(
            s,
            &pre_rm_ok,
            MatterDetailSnapshot {
                workspace_id: "ws-a".into(),
                matter_id: "m-2".into(),
                number: 2,
                revision: 1,
                title: "pre-removal stale".into(),
                ..Default::default()
            },
        );
        aba_fail = fail_matter_detail(s, &pre_rm_fail, "pre-removal stale err".into());
        ws_b_live_ok = accept_matter_detail(
            s,
            &t_b_inflight,
            MatterDetailSnapshot {
                workspace_id: "ws-b".into(),
                matter_id: "m-b-live".into(),
                number: 92,
                revision: 1,
                title: "ws-b live unaffected".into(),
                ..Default::default()
            },
        );
    });
    let snap = b.snapshot();
    assert!(
        !aba_ok && !snap.matter_details.contains_key("m-2"),
        "F1: pre-removal ABA success ticket must not revive"
    );
    assert!(
        !aba_fail
            && !snap
                .matter_detail_errors
                .contains_key(&matter_detail_key("ws-a", "m-2b")),
        "F1: pre-removal ABA failure ticket must not revive"
    );
    assert!(
        ws_b_live_ok
            && snap.matter_details.contains_key("m-b-keep")
            && snap.matter_details.contains_key("m-b-live")
            && snap
                .matter_detail_errors
                .get(&matter_detail_key("ws-b", "#91"))
                .map(String::as_str)
                == Some("ws-b error preserved"),
        "F1: removing and re-adding ws-a must preserve unrelated ws-b details, errors, and in-flight tickets"
    );

    // 3. Rebind ws-a bot-a -> bot-a-2 -> bot-a + BackgroundSync must still reject pre-rebind ticket.
    let mut pre_rebind = None;
    b.update_snapshot(|s| {
        pre_rebind = begin_matter_detail_read(s, "ws-a", "m-3", true);
    });
    let pre_rebind = pre_rebind.unwrap();
    b.update_snapshot(|s| {
        if let Some(bot) = s.bots.iter_mut().find(|bot| bot.workspace_id == "ws-a") {
            bot.bot_id = "bot-a-2".into();
        }
    });
    b.update_snapshot(|s| {
        if let Some(bot) = s.bots.iter_mut().find(|bot| bot.workspace_id == "ws-a") {
            bot.bot_id = "bot-a".into();
        }
    });
    b.update_snapshot(|s| {
        assert!(begin_matter_detail_read(s, "ws-a", "m-3", false).is_some());
    });
    let mut rebind_revived = false;
    b.update_snapshot(|s| {
        rebind_revived = fail_matter_detail(s, &pre_rebind, "stale rebind err".into());
    });
    assert!(
        !rebind_revived
            && !b
                .snapshot()
                .matter_detail_errors
                .contains_key(&matter_detail_key("ws-a", "m-3")),
        "F1: pre-rebind ticket must not revive even when workspace rebinds back to original bot_id"
    );
}

#[test]
fn r2_gap_f2_same_authority_rejects_regression_new_source_rebaselines_and_reject_preserves_error() {
    let b = RuntimeBridge::new_isolated();
    b.update_snapshot(|s| {
        s.ready = true;
        s.connected = true;
        s.generation = 1;
        s.bots.push(BotListItem {
            workspace_id: "ws-a".into(),
            bot_id: "bot-a".into(),
            logical_conversation_id: "cid-1".into(),
            ..Default::default()
        });
    });

    // Seed Gen-1 authoritative revision 5 full detail.
    let mut t_g1 = None;
    b.update_snapshot(|s| {
        t_g1 = begin_matter_detail_read(s, "ws-a", "m-1", true);
    });
    b.update_snapshot(|s| {
        assert!(accept_matter_detail(
            s,
            t_g1.as_ref().unwrap(),
            MatterDetailSnapshot {
                workspace_id: "ws-a".into(),
                matter_id: "m-1".into(),
                number: 1,
                revision: 5,
                title: "Authority rev 5".into(),
                ..Default::default()
            }
        ));
    });

    // 1. Mere reconnect (generation 1 -> 2, SAME workspace/bot/registration/logical_conversation_id):
    // must preserve read-only history rev 5 and reject revision regression (rev 1) from same authority.
    b.update_snapshot(|s| s.generation = 2);
    assert_eq!(
        b.snapshot()
            .matter_details
            .get("m-1")
            .map(|d| (d.revision, d.title.as_str())),
        Some((5, "Authority rev 5")),
        "F2: mere transport reconnect must preserve read-only matter history until replaced"
    );
    let mut t_same_auth_low = None;
    b.update_snapshot(|s| {
        t_same_auth_low = begin_matter_detail_read(s, "ws-a", "m-1", false);
    });
    let mut accepted_same_auth_low = false;
    b.update_snapshot(|s| {
        accepted_same_auth_low = accept_matter_detail(
            s,
            t_same_auth_low.as_ref().unwrap(),
            MatterDetailSnapshot {
                workspace_id: "ws-a".into(),
                matter_id: "m-1".into(),
                number: 1,
                revision: 1,
                title: "Same-authority regressed rev 1".into(),
                ..Default::default()
            },
        );
    });
    assert!(
        !accepted_same_auth_low,
        "F2: same-authority revision regression after reconnect must be rejected"
    );
    assert_eq!(
        b.snapshot()
            .matter_details
            .get("m-1")
            .map(|d| (d.revision, d.title.as_str())),
        Some((5, "Authority rev 5"))
    );

    // 2. Rejected accept (lower revision OR decision_only downgrade) must NOT clear a legitimate
    // error or advance settled_seq to block a concurrent UserOpen.
    let mut t_fail = None;
    b.update_snapshot(|s| {
        t_fail = begin_matter_detail_read(s, "ws-a", "m-1", true);
    });
    b.update_snapshot(|s| {
        assert!(fail_matter_detail(
            s,
            t_fail.as_ref().unwrap(),
            "active err".into()
        ));
    });
    let mut t_stale_rev = None;
    b.update_snapshot(|s| {
        t_stale_rev = begin_matter_detail_read(s, "ws-a", "m-1", false);
    });
    let mut accepted_lower = false;
    b.update_snapshot(|s| {
        accepted_lower = accept_matter_detail(
            s,
            t_stale_rev.as_ref().unwrap(),
            MatterDetailSnapshot {
                workspace_id: "ws-a".into(),
                matter_id: "m-1".into(),
                number: 1,
                revision: 4,
                title: "older rev 4".into(),
                ..Default::default()
            },
        );
    });
    assert!(
        !accepted_lower
            && b.snapshot()
                .matter_detail_errors
                .get(&matter_detail_key("ws-a", "m-1"))
                .map(String::as_str)
                == Some("active err"),
        "F2: lower-revision snapshot rejected by decisions::index::accept must not return true or clear error"
    );

    let mut t_dec_only = None;
    b.update_snapshot(|s| {
        t_dec_only = begin_matter_detail_read(s, "ws-a", "m-1", false);
    });
    let mut accepted_dec_only = false;
    b.update_snapshot(|s| {
        accepted_dec_only = accept_matter_detail(
            s,
            t_dec_only.as_ref().unwrap(),
            MatterDetailSnapshot {
                workspace_id: "ws-a".into(),
                matter_id: "m-1".into(),
                number: 1,
                revision: 6,
                decision_only: true,
                title: "decision-only downgrade".into(),
                ..Default::default()
            },
        );
    });
    assert!(
        !accepted_dec_only
            && b.snapshot()
                .matter_detail_errors
                .get(&matter_detail_key("ws-a", "m-1"))
                .map(String::as_str)
                == Some("active err"),
        "F2: decision_only snapshot rejected against full detail must not clear legitimate error"
    );

    // Positive control: newer full revision 6 from same authority succeeds and clears error.
    let mut t_newer_ok = None;
    b.update_snapshot(|s| {
        t_newer_ok = begin_matter_detail_read(s, "ws-a", "m-1", true);
    });
    b.update_snapshot(|s| {
        assert!(accept_matter_detail(
            s,
            t_newer_ok.as_ref().unwrap(),
            MatterDetailSnapshot {
                workspace_id: "ws-a".into(),
                matter_id: "m-1".into(),
                number: 1,
                revision: 6,
                title: "Authority rev 6".into(),
                ..Default::default()
            }
        ));
    });
    assert!(b.snapshot().matter_detail_errors.is_empty());
    assert_eq!(
        b.snapshot().matter_details.get("m-1").map(|d| d.revision),
        Some(6)
    );

    // 3. Provably new authoritative source (bot rebind, and workspace remove+readd) re-baselines low revision.
    b.update_snapshot(|s| {
        s.bots[0].bot_id = "bot-a-rebound".into();
    });
    assert!(!b.snapshot().matter_details.contains_key("m-1"));
    let mut t_rebound = None;
    b.update_snapshot(|s| {
        t_rebound = begin_matter_detail_read(s, "ws-a", "m-1", true);
    });
    b.update_snapshot(|s| {
        assert!(accept_matter_detail(
            s,
            t_rebound.as_ref().unwrap(),
            MatterDetailSnapshot {
                workspace_id: "ws-a".into(),
                matter_id: "m-1".into(),
                number: 1,
                revision: 1,
                title: "New source rev 1".into(),
                ..Default::default()
            }
        ));
    });
    assert_eq!(
        b.snapshot()
            .matter_details
            .get("m-1")
            .map(|d| (d.revision, d.title.as_str())),
        Some((1, "New source rev 1"))
    );

    // Logical conversation switch also establishes a provably new source baseline.
    b.update_snapshot(|s| {
        s.bots[0].logical_conversation_id = "cid-2".into();
    });
    assert!(!b.snapshot().matter_details.contains_key("m-1"));
    let mut t_switched = None;
    b.update_snapshot(|s| {
        t_switched = begin_matter_detail_read(s, "ws-a", "m-1", true);
    });
    b.update_snapshot(|s| {
        assert!(accept_matter_detail(
            s,
            t_switched.as_ref().unwrap(),
            MatterDetailSnapshot {
                workspace_id: "ws-a".into(),
                matter_id: "m-1".into(),
                number: 1,
                revision: 0,
                title: "Switched source rev 0".into(),
                ..Default::default()
            }
        ));
    });
    assert_eq!(
        b.snapshot()
            .matter_details
            .get("m-1")
            .map(|d| (d.revision, d.title.as_str())),
        Some((0, "Switched source rev 0"))
    );
}

#[test]
fn r2_gap_f8_editor_change_trace_allowed_and_redacted() {
    use std::ffi::OsStr;
    assert!(!parse_read_trace_env(None));
    assert!(!parse_read_trace_env(Some(OsStr::new("0"))));
    assert_eq!(
        format_trace_line("editor-change").as_deref(),
        Some("first-read editor-change"),
        "F8: R4 allowlist must allow existing production stage 'editor-change' without content"
    );
    assert_eq!(format_trace_line("editor-change secret"), None);
    assert_eq!(format_trace_line("ws-secret-id"), None);
}

#[test]
fn r2_f8_trace_failure_distinguishes_out_of_order_and_identity_mismatch() {
    assert_eq!(
        format_failure_trace_line(ReadFailureReason::OutOfOrder),
        "first-read failed reason=out_of_order"
    );
    assert_eq!(
        format_failure_trace_line(ReadFailureReason::IdentityMismatch),
        "first-read failed reason=identity_mismatch"
    );
    assert_ne!(
        ReadFailureReason::OutOfOrder,
        ReadFailureReason::IdentityMismatch
    );
}

#[test]
fn r2_f2_old_gen_high_revision_cannot_backfill_new_source_or_clear_error() {
    let b = RuntimeBridge::new_isolated();
    b.update_snapshot(|s| {
        s.ready = true;
        s.connected = true;
        s.generation = 1;
        s.bots.push(BotListItem {
            workspace_id: "ws-f2-backfill".into(),
            bot_id: "bot-old".into(),
            logical_conversation_id: "cid-old".into(),
            ..Default::default()
        });
    });
    let mut t_old_gen = None;
    b.update_snapshot(|s| {
        t_old_gen = begin_matter_detail_read(s, "ws-f2-backfill", "m-bf", true);
    });
    let t_old_gen = t_old_gen.unwrap();

    // New authoritative source (generation 2 + rebound bot) accepts fresh low revision 1.
    b.update_snapshot(|s| {
        s.generation = 2;
        s.bots[0].bot_id = "bot-new".into();
        s.bots[0].logical_conversation_id = "cid-new".into();
    });
    let mut t_new_ok = None;
    b.update_snapshot(|s| {
        t_new_ok = begin_matter_detail_read(s, "ws-f2-backfill", "m-bf", true);
    });
    b.update_snapshot(|s| {
        assert!(accept_matter_detail(
            s,
            t_new_ok.as_ref().unwrap(),
            MatterDetailSnapshot {
                workspace_id: "ws-f2-backfill".into(),
                matter_id: "m-bf".into(),
                number: 1,
                revision: 1,
                title: "New source rev 1".into(),
                ..Default::default()
            }
        ));
    });
    // Record a legitimate refresh failure on the new source.
    let mut t_new_err = None;
    b.update_snapshot(|s| {
        t_new_err = begin_matter_detail_read(s, "ws-f2-backfill", "m-bf", true);
    });
    b.update_snapshot(|s| {
        assert!(fail_matter_detail(
            s,
            t_new_err.as_ref().unwrap(),
            "new source refresh err".into()
        ));
    });

    // Late old-generation response carrying high revision 99 MUST be rejected:
    // cannot backfill over rev 1 and cannot clear the legitimate error.
    let mut old_high_accepted = false;
    b.update_snapshot(|s| {
        old_high_accepted = accept_matter_detail(
            s,
            &t_old_gen,
            MatterDetailSnapshot {
                workspace_id: "ws-f2-backfill".into(),
                matter_id: "m-bf".into(),
                number: 1,
                revision: 99,
                title: "Old gen high rev 99".into(),
                ..Default::default()
            },
        );
    });
    let snap = b.snapshot();
    assert!(
        !old_high_accepted,
        "F2: old-generation high-revision response must not backfill new source"
    );
    assert_eq!(
        snap.matter_details
            .get("m-bf")
            .map(|d| (d.revision, d.title.as_str())),
        Some((1, "New source rev 1"))
    );
    assert_eq!(
        snap.matter_detail_errors
            .get(&matter_detail_key("ws-f2-backfill", "m-bf"))
            .map(String::as_str),
        Some("new source refresh err")
    );
}
