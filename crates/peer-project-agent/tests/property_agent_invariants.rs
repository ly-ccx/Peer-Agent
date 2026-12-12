#![forbid(unsafe_code)]

use peer_project_agent::redact_shell_output;
use proptest::prelude::*;

proptest! {
    // D2. A second projection of an already-rendered preview must be stable,
    // including when the visible prefix ends next to a non-BMP scalar.
    #[test]
    fn property_redacted_preview_is_idempotent(
        padding in 3995usize..=4002,
        tail in prop::collection::vec(prop_oneof![Just('a'), Just('界'), Just('🙂')], 0..8),
    ) {
        let input: String = "a".repeat(padding) + &tail.into_iter().collect::<String>();
        let preview = redact_shell_output(&input);
        let rendered_again = redact_shell_output(&preview);
        // Compare suffixes first so boundary failures print a readable witness.
        prop_assert_eq!(
            rendered_again.trim_start_matches('a'),
            preview.trim_start_matches('a')
        );
        prop_assert_eq!(rendered_again, preview);
    }
}

use chrono::{DateTime, Duration, Timelike, Utc};
use chrono_tz::Tz;
use peer_project_agent::routine_schedule::RoutineSchedule;
use peer_protocol::routine::{RoutineMisfirePolicy, RoutineTrigger};
use std::collections::HashSet;

proptest! {
    // C2. Walk UTC forward and keep the first occurrence of each local slot.
    // This oracle never maps a local time back into UTC.
    #[test]
    fn property_calendar_matches_utc_minutes(
        transition in 0usize..5,
        hour in 1u32..=2,
        minute in 0u32..60,
        offset in -180i64..181,
    ) {
        let (zone, pivot) = [
            ("UTC", "2026-03-08T02:00:00Z"),
            ("America/New_York", "2026-03-08T07:00:00Z"),
            ("America/New_York", "2026-11-01T06:00:00Z"),
            ("Australia/Lord_Howe", "2026-04-04T15:00:00Z"),
            ("Australia/Lord_Howe", "2026-10-03T15:30:00Z"),
        ][transition];
        let timezone = zone.parse::<Tz>().unwrap();
        let now = pivot.parse::<DateTime<Utc>>().unwrap() + Duration::minutes(offset);
        let schedule = RoutineSchedule::compile(
            &RoutineTrigger::Cron {
                expression: format!("{minute} {hour} * * *"),
                timezone: zone.into(),
            },
            now,
        )
        .unwrap();
        let mut dates = HashSet::new();
        let mut latest = None;
        let mut next = None;
        for step in -3000..=3000 {
            let instant = now + Duration::minutes(step);
            let wall = instant.with_timezone(&timezone);
            if wall.hour() == hour && wall.minute() == minute && dates.insert(wall.date_naive()) {
                if step <= 0 {
                    latest = Some(instant);
                } else {
                    next = Some(instant);
                    break;
                }
            }
        }
        prop_assert!(latest.is_some() && next.is_some());
        prop_assert_eq!(schedule.next_after(now), next);
        prop_assert_eq!(schedule.latest_at_or_before(now), latest);
    }

    #[test]
    fn property_due_consumes_one_slot(
        delay in prop::sample::select(vec![-1i64, 0, 59, 60, 61, 120, 180]),
        skip in any::<bool>(),
    ) {
        let anchor: DateTime<Utc> = "2026-01-01T00:00:00Z".parse().unwrap();
        let schedule = RoutineSchedule::compile(
            &RoutineTrigger::IntervalSecs {
                seconds: 120,
                anchor_at: None,
            },
            anchor,
        )
        .unwrap();
        let policy = if skip {
            RoutineMisfirePolicy::SkipToNext
        } else {
            RoutineMisfirePolicy::RunOnceCoalesced
        };
        let now = anchor + Duration::seconds(delay);
        let due = schedule.due(anchor, now, policy);
        prop_assert_eq!(due.is_some(), delay >= 0);
        if let Some(due) = due {
            let elapsed_slots = delay / 120;
            prop_assert_eq!(
                due.scheduled_for,
                anchor + Duration::seconds(120 * elapsed_slots)
            );
            prop_assert_eq!(due.skipped, skip && delay >= 60);
            prop_assert_eq!(due.coalesced, !skip && elapsed_slots > 0);
            let next = due.next_run_at.unwrap();
            prop_assert_eq!(next, anchor + Duration::seconds(120 * (elapsed_slots + 1)));
            prop_assert!(schedule.due(next, now, policy).is_none());
        }
    }
}

#[test]
fn property_redacted_preview_surrogate_at_limit() {
    let prefix = "a".repeat(3999);
    let expected = format!("{prefix}\n...[preview truncated]");
    assert_eq!(redact_shell_output(&format!("{prefix}🙂")), expected);
    assert_eq!(redact_shell_output(&expected), expected);
}

#[test]
fn shell_preview_redacts_credentials_joined_to_previous_output() {
    for key in [
        "AKIA0123456789ABCDEF",
        "ASIA0123456789ABCDEF",
        "Bearer x",
        "sk-abcdefghijklmnopqrst",
    ] {
        let preview = redact_shell_output(&format!("a{key}"));
        assert!(!preview.contains(key));
        assert!(preview.contains("[REDACTED"));
        assert_eq!(redact_shell_output(&preview), preview);
    }
}

proptest! {
    #[test]
    fn property_shell_preview_budget_and_rules(
        padding in prop_oneof![0usize..5, 3960usize..4010],
        words in prop::collection::vec(prop::sample::select(vec![
            "Bearer x", "API_KEY=q", "AKIA0123456789ABCDEF", "sk-abcdefghijklmnopqrst",
            "中文", "🙂", "\n...[preview truncated]", " ", "\n", "Bearer ", "[REDACTED]",
        ]), 0..12),
    ) {
        let input = "a".repeat(padding) + &words.join(" ");
        let output = redact_shell_output(&input);
        prop_assert_eq!(redact_shell_output(&output), output.clone());
        let body = output
            .strip_suffix("\n...[preview truncated]")
            .unwrap_or(&output);
        prop_assert!(body.encode_utf16().count() <= 4000);
        for marker in [
            "Bearer x",
            "API_KEY=q",
            "AKIA0123456789ABCDEF",
            "sk-abcdefghijklmnopqrst",
        ] {
            prop_assert!(!body.contains(marker));
        }
    }
}

use peer_project_agent::{
    BotProfileStore, CreateBotProfile, MemoryStore, group_chat::GroupChatOrchestrator,
};
use serde_json::json;

// D2. Hold one visible corpus fixed across all foreign mutations. Verify each
// mutated marker is admitted in its owning scope before comparing projections.
#[test]
fn property_io_private_memory_isolation() {
    let home = tempfile::tempdir().unwrap();
    let store = MemoryStore::new(home.path());
    let write = |ws: &str, text: &str| {
        let file = store.project_file(ws).unwrap();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let row = json!({"scope":"project","workspaceId":ws,"id":ws,"kind":"decision","text":text,
            "sourceRefs":["synthetic"],"pinned":true,"trust":"stated","status":"active",
            "createdAt":"2026-11-14T04:00:00Z","updatedAt":"2026-11-14T04:00:00Z"});
        std::fs::write(file, format!("{row}\n")).unwrap();
    };
    write("ws-a", "Visible note A");
    let before = store.visible_search_items(Some("ws-a"));
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].text, "Visible note A");
    proptest!(|(foreign in "[a-z界🙂]{1,16}")| {
        let marker = format!("Private synthetic note {foreign}");
        write("ws-b", &marker);
        prop_assert!(
            store
                .visible_search_items(Some("ws-b"))
                .iter()
                .any(|item| item.text == marker)
        );
        let after = store.visible_search_items(Some("ws-a"));
        prop_assert_eq!(&after, &before);
    });
}

proptest! {
    // E1/C1 / INV-05. Offsets and route order are known from concatenation.
    // Reopen after the first claim and verify the durable queue advances once.
    #[test]
    #[ignore = "Nightly reopens the full group journal"]
    fn property_nightly_group_mentions_and_recovery(
        prefix in "[界a🙂]{0,6}",
        swap in any::<bool>(),
        invalid in 0usize..4,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let bots = [
            "00000000-0000-4000-8000-000000000001",
            "00000000-0000-4000-8000-000000000002",
        ];
        let profiles = BotProfileStore::new(dir.path());
        for id in bots {
            profiles
                .create(&CreateBotProfile {
                    workspace_id: id,
                    display_name: id,
                    managed: false,
                    agent_conversation_id: id,
                    avatar_salt: "",
                })
                .unwrap();
        }
        let service = GroupChatOrchestrator::new(dir.path());
        let created = service
            .create(
                serde_json::from_value(
                    json!({"title":"group","memberBotIds":bots,"operationId":"create"}),
                )
                .unwrap(),
            )
            .unwrap();
        let group = &created["meta"]["id"];
        let off = prefix.encode_utf16().count();
        let text = format!("{prefix}🙂界🙂");
        let first = bots[usize::from(swap)];
        let second = bots[usize::from(!swap)];
        let mention =
            |id: &str, start: usize, end: usize| json!({"botId":id,"start":start,"end":end});
        let valid = [
            mention(first, off + 3, off + 5),
            mention(second, off + 2, off + 3),
            mention(first, off, off + 2),
        ];
        let mut bad = valid.clone();
        bad[1] = match invalid {
            0 => mention(second, off + 1, off + 3),
            1 => mention(second, off + 2, off + 6),
            2 => mention(second, off, off + 3),
            _ => mention(second, off + 2, off + 2),
        };
        let input = |id: &str, mentions: &[serde_json::Value]| {
            serde_json::from_value(json!({"groupChatId":group,"operationId":id,"inputId":id,"text":text,"mentions":mentions,"onBusy":"queue"})).unwrap()
        };
        prop_assert_eq!(
            service.admit(input("bad", &bad)).unwrap_err().code,
            "INVALID_GROUP_MENTION"
        );
        service.admit(input("ok", &valid)).unwrap();
        let id = group.as_str().unwrap();
        let active = service.claim(id).unwrap().unwrap();
        prop_assert_eq!(&active.route, &[first, second]);
        let queued = service.admit(input("waiting", &[])).unwrap();
        let restart = GroupChatOrchestrator::new(dir.path());
        prop_assert_eq!(restart.recover().unwrap(), vec![id]);
        let journal = restart.window(id, None, None, 64).unwrap();
        let unknown = journal.events.iter().filter(|event| {
            event.turn_id.as_deref() == Some(active.turn_id.as_str())
                && event.payload["state"] == "unknown"
                && event.payload["code"] == "GROUP_INTERRUPTED"
        }).count();
        prop_assert_eq!(unknown, 1);
        let next = restart.claim(id).unwrap().unwrap();
        prop_assert_eq!(Some(next.input_seq), queued["seq"].as_u64());
        prop_assert!(restart.claim(id).unwrap().is_none());
        prop_assert_eq!(
            restart
                .state(&active, json!({"state":"completed"}))
                .unwrap_err()
                .code,
            "STALE_GROUP_GENERATION"
        );
    }
}

proptest! {
    // C2 / INV-06,07,08. Freeze the clock. A pending timed run stays
    // behind pause; failure can only disable its originating definition.
    #[test]
    #[ignore = "Nightly exercises durable routine transitions"]
    fn property_nightly_routine_failure_revision(
        edit in any::<bool>(),
        minutes in 5i64..12,
    ) {
        use peer_project_agent::{ProjectRegistry, routines::RoutineService};
        use peer_protocol::routine::RoutineRunStatus;
        let home = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let project = ProjectRegistry::new(home.path())
            .register(ws.path().to_str().unwrap(), None)
            .unwrap();
        let bot = project.workspace_id;
        BotProfileStore::new(home.path())
            .create(&CreateBotProfile {
                workspace_id: &bot,
                display_name: "test",
                agent_conversation_id: "chat",
                managed: false,
                avatar_salt: "",
            })
            .unwrap();
        let service = RoutineService::new(home.path());
        let mut now: DateTime<Utc> = "2026-12-04T00:00:00Z".parse().unwrap();
        let doc=service.create("create",serde_json::from_value(json!({"name":"v1","prompt":"first","targetKind":"bot","targetId":bot,"trigger":{"kind":"interval_secs","seconds":60},"enabled":true,"misfirePolicy":"run_once_coalesced","outputMode":"chat_only"})).unwrap(),now).unwrap();
        let id = &doc["routine"]["id"];
        service
            .set_runtime_paused(&json!({"paused":true,"operationId":"pause"}))
            .unwrap();
        now += Duration::minutes(minutes);
        prop_assert!(service.claim_due(now).unwrap().jobs.is_empty());
        service
            .set_runtime_paused(&json!({"paused":false,"operationId":"resume"}))
            .unwrap();
        for failure in 1..=3 {
            let mut run = service.claim_due(now).unwrap().jobs.pop().unwrap().run;
            if failure == 3 && edit {
                service.mutate("update",&json!({"routineId":id,"operationId":"edit","expectedRevision":1,"patch":{"name":"v2"}}),now).unwrap();
            }
            run.status = RoutineRunStatus::Failed;
            let current = service.transition(&run, now).unwrap();
            if failure == 3 {
                prop_assert_eq!(current.revision, 2);
                prop_assert_eq!(current.definition.enabled, edit);
                prop_assert_eq!(current.consecutive_failures, if edit { 0 } else { 3 });
            }
            now += Duration::minutes(minutes);
        }
    }
}

// A2/C1. Reopen the queue and replay an accepted ID with arbitrary replacement
// text. The original timestamp, body and row count are authoritative.
#[test]
fn property_io_input_replay_keeps_first_accepted_row() {
    use peer_project_agent::{InputQueue, SubmitInputRequest};

    let home = tempfile::tempdir().unwrap();
    let submit = |id, text: &str| {
        InputQueue::new(home.path())
            .submit_input(&SubmitInputRequest {
                input_id: id,
                workspace_id: "ws",
                text,
                surface: "desktop",
                anchor_refs: vec![],
                quote_refs: vec![],
                task_refs: vec![],
                attachment_refs: vec![],
                attachments: vec![],
                answer_to: None,
                history_ref: None,
                history_snapshot_id: None,
                history_confirmed: None,
            })
            .unwrap()
    };
    let ids = ["one", "two", "three"];
    let original = ids.map(|id| submit(id, id));
    proptest!(|(index in 0usize..3, replacement in "[a-z界🙂]{1,12}")| {
        let replay = submit(ids[index], &replacement);
        prop_assert_eq!(&replay.text, &original[index].text);
        prop_assert_eq!(&replay.created_at, &original[index].created_at);
        prop_assert_eq!(
            InputQueue::new(home.path()).list("ws").unwrap().len(),
            ids.len()
        );
    });
}
