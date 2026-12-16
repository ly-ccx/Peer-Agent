use super::*;
fn row(n: i64) -> Value {
    json!({"kind":"agent_turn","role":"assistant","content":"","id":format!("t{n}"),"turnId":format!("t{n}"),"turnKind":"wake","createdAt":iso(n)})
}
#[test]
fn adjacent_pages_legacy_and_visible_replies() {
    let mut raw = QuietWindow {
        turns: vec![
            row(1),
            row(2),
            row(3),
            json!({"kind":"agent_reply","turnId":"t3"}),
        ],
        first: Some(iso(2)),
        has_more: true,
        ..Default::default()
    };
    let tail = sources::collect_turn_items(&raw.turns, TimeWindow::new(&raw, true, 3)).unwrap();
    raw.before = raw.first.take();
    raw.has_more = false;
    let prev = sources::collect_turn_items(&raw.turns, TimeWindow::new(&raw, false, 3)).unwrap();
    assert_eq!(tail.len(), 1);
    assert_eq!(prev.len(), 1);
    assert_eq!(tail[0].id, "turn:t2");
    assert_eq!(prev[0].id, "turn:t1");
}
#[test]
fn persisted_mail_summary_and_scope() {
    let data = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let host = NativeProjectHost::new(data.path(), "test", Some(1)).unwrap();
    let (ws, profile) = host.bind_workspace(repo.path(), Some("Bot")).unwrap();
    let (denied, _) = host.bind_workspace(other.path(), Some("Other")).unwrap();
    let mut turn = row(1);
    let calls = json!([{"name":"shell","input":"token=hidden"},{"name":"peer_control_status"},{"name":"git_status"},{"name":"read_file"}]);
    let rounds = vec![json!({"text":"exec","toolCalls":calls}); 3];
    attach_summary(
        &mut turn,
        summarize(&rounds, 19),
        &[],
        &["d1".into()],
        false,
    );
    assert_eq!(turn["quietSummary"]["commandCount"], 9);
    assert_eq!(turn["quietSummary"]["toolCount"], 12);
    assert_eq!(turn["causalMailId"], "d1");
    assert!(!turn.to_string().contains("hidden"));
    turn["quietSummary"]["stepsPreview"][0]["label"] = json!("界".repeat(70000));
    use peer_store::matter::v10 as db;
    let w = &ws.workspace_id;
    let l = host.logical_main(&profile).unwrap();
    let bot = profile.registration_id.unwrap();
    host.ensure_lease(w).unwrap();
    let mut k = db::MatterKernelV10::open_live(data.path()).unwrap();
    let fence = db::Fence {
        workspace: w,
        owner: host.host_id(),
        generation: k.workspace_writer_state(w).unwrap().unwrap().generation,
        now: chrono::Utc::now().timestamp_millis(),
    };
    let generation = k.foreground_head(w, &bot, &l).unwrap().generation;
    let db::BackgroundClaim::New { attempt, turn: id } = k
        .claim_background(
            fence,
            &bot,
            &l,
            generation,
            &["quiet".into()],
            &"b".repeat(64),
            None,
        )
        .unwrap()
    else {
        panic!()
    };
    let c = db::ForegroundExecution {
        fence,
        bot: &bot,
        logical: &l,
        generation,
        attempt: &attempt,
        turn: &id,
        lease_generation: 1,
    };
    turn["id"] = json!(id);
    turn["turnId"] = json!(id);
    k.record_foreground_execution(c, &turn, &[]).unwrap();
    k.end_background(c, db::BackgroundEnd::Silent).unwrap();
    let target = Target::SilentTurn { turn_id: id };
    let read = |ws: &str| read_quiet_item_detail(data.path(), &host, ws, &target);
    assert_eq!(read(&denied.workspace_id), Err(QuietFeedError::NotFound));
    let detail = read(&ws.workspace_id).unwrap();
    assert!(serde_json::to_vec(&detail).unwrap().len() <= 65536);
    assert_eq!(
        json!(detail)["summary"]["stepsPreview"]
            .as_array()
            .unwrap()
            .len(),
        8
    );
}
#[test]
fn large_window_and_single_source_failure() {
    let data = tempfile::tempdir().unwrap();
    let host = NativeProjectHost::new(data.path(), "test", Some(1)).unwrap();
    let rows = (0..66668)
        .map(|i| {
            if i % 30 == 0 {
                json!({"kind":"user_input","createdAt":iso(i)})
            } else {
                row(i)
            }
        })
        .collect();
    let raw = QuietWindow {
        turns: rows,
        first: Some(iso(66500)),
        has_more: true,
        ..Default::default()
    };
    let project = || {
        project_quiet_feed(
            QuietFeedProjector {
                data_home: data.path(),
                host: &host,
                workspace_id: "bot",
            },
            &raw,
            true,
        )
    };
    let start = std::time::Instant::now();
    let page = project();
    eprintln!(
        "quiet 66668 nodes 2223 visible projection {:?}",
        start.elapsed()
    );
    assert!(page.truncated);
    assert_eq!(page.items.len(), 128);
    assert!(page.items.windows(2).all(|p| p[0].sort_key < p[1].sort_key));
    assert_eq!(page.feed_version, project().feed_version);
    // The published interaction model returns one overflow sentinel.
    let bounded = QuietWindow {
        turns: raw
            .turns
            .iter()
            .rev()
            .filter(|v| v["kind"] == "agent_turn")
            .take(MAX_ITEMS_PER_SOURCE + 1)
            .cloned()
            .collect(),
        first: raw.first.clone(),
        has_more: true,
        ..Default::default()
    };
    let mut timings = Vec::new();
    for _ in 0..20 {
        let start = std::time::Instant::now();
        let projected = project_quiet_feed(
            QuietFeedProjector {
                data_home: data.path(),
                host: &host,
                workspace_id: "bot",
            },
            &bounded,
            true,
        );
        timings.push(start.elapsed());
        assert_eq!(projected.feed_version, page.feed_version);
    }
    timings.sort();
    eprintln!(
        "bounded 129 turns p50 {:?} p95 {:?}",
        timings[9], timings[18]
    );
    let dir = data.path().join("coordination");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("bot-bus.sqlite"), b"bad db").unwrap();
    let degraded = project();
    assert_eq!(degraded.degraded_sources, vec![QuietFeedSource::Bus]);
    assert_eq!(page.items, degraded.items);
}

#[test]
fn all_sources_merge_with_live_wait_only_on_tail() {
    use crate::bot_bus::{BotBus, BotMailHub};
    use peer_store::matter::Activity;
    let data = tempfile::tempdir().unwrap();
    let home = data.path();
    let repo = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let host = NativeProjectHost::new(home, "test", Some(1)).unwrap();
    let (ws, _) = host.bind_workspace(repo.path(), Some("Target")).unwrap();
    let (peer, _) = host.bind_workspace(other.path(), Some("Sender")).unwrap();
    let id = &ws.workspace_id;
    host.ensure_lease(id).unwrap();
    let bus = BotBus::open(home).unwrap();
    let request = json!({
        "mailKind":"question","idempotencyKey":"mail1","recipientBotId":id,
        "title":"Build","summary":"Bearer secret"
    });
    let receipt = BotMailHub(&bus)
        .send(
            &peer.workspace_id,
            "run",
            None,
            serde_json::from_value(request).unwrap(),
        )
        .unwrap();
    let at = peer_store::bot_bus_store::BotBusStore::open_reader(home)
        .unwrap()
        .unwrap()
        .list_bot_window_events(id, 0, i64::MAX, 1)
        .unwrap()[0]
        .at_ms;

    let document = json!({
        "title":"Build","goal":"goal","doneMeans":"done","status":"pending","revision":1,
        "briefRevision":1,"origin":{"kind":"explicit_user","ref":"op"},"needsYou":false,
        "cancelSettling":false,"deliveryHistory":[],"createdAt":iso(at),
        "updatedAt":iso(at),"lastEffectiveChangeAt":iso(at)
    });
    MatterStore::new(home)
        .with_registration(|root, w| crate::BotProfileStore::new(root).read(w)?.registration_id)
        .write::<_, MatterStoreError>(id, |tx| {
            tx.create("m", document)?;
            for kind in ["run_dispatched", "status_changed", "run_settled"] {
                tx.activity(
                    "m",
                    &mut Activity {
                        activity_id: kind.into(),
                        seq: 0,
                        kind: kind.into(),
                        actor_kind: "host".into(),
                        body: "PR #52".into(),
                        payload: json!({"engine":"codex"}),
                        operation_id: "op".into(),
                        created_at: iso(at),
                    },
                )?;
            }
            let mut wait = EventWait {
                wait_id: "live".into(),
                bot_id: id.clone(),
                matter_id: Some("m".into()),
                conversation_id: None,
                kind: "pr".into(),
                once: true,
                filter_json: json!({"number":52}),
                source_id: "github".into(),
                cursor: json!({"url":"https://github.com/a/b/pull/52"}),
                deadline_at: None,
                deadline_ms: None,
                status: "armed".into(),
                outcome_json: None,
                created_at: iso(at),
                updated_at: iso(at),
                version: 1,
            };
            tx.arm_wait(&wait)?;
            wait.wait_id = "done".into();
            tx.arm_wait(&wait)?;
            wait.status = "fired".into();
            wait.version = 2;
            tx.finish_wait(&wait)
        })
        .unwrap();
    let raw = QuietWindow {
        turns: vec![row(at)],
        first: Some(iso(at)),
        before: Some(iso(at + 1)),
        ..Default::default()
    };
    let read = |tail| {
        project_quiet_feed(
            QuietFeedProjector {
                data_home: home,
                host: &host,
                workspace_id: id,
            },
            &raw,
            tail,
        )
    };
    let page = read(true);
    assert_eq!(
        page.items
            .iter()
            .map(|item| item.sort_key.source_rank)
            .collect::<Vec<_>>(),
        [10, 20, 30, 40, 50, 70],
        "{page:?}"
    );
    assert_eq!(
        json!(page.items[0].payload)["messageId"],
        receipt["messageId"]
    );
    assert_eq!(json!(page.items[4].payload)["prNumber"], 52);
    assert!(!json!(page).to_string().contains("Bearer secret"));
    assert!(page.active_waits[0].external_url.is_some());
    assert!(read(false).active_waits.is_empty());
    for i in [2, 5] {
        let target = &page.items[i].inspect_target;
        assert!(read_quiet_item_detail(home, &host, id, target).is_ok());
        assert_eq!(
            read_quiet_item_detail(home, &host, &peer.workspace_id, target),
            Err(QuietFeedError::NotFound)
        );
    }
}
