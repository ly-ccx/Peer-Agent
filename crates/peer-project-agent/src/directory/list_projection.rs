use super::*;

fn session_in_current_list(session: &BotListSession) -> Option<bool> {
    if let Some(ref follow_up) = session.follow_up {
        if follow_up.reason == "obligation_indexed" {
            return None;
        }
        return Some(follow_up.in_current_list);
    }
    Some(
        !TERMINAL_SESSION_STATUSES.contains(&session.status.as_str()) && session.status != "paused",
    )
}

fn active_session_rank(session: &BotListSession) -> u8 {
    if let Some(ref follow_up) = session.follow_up {
        if follow_up.owner == "user" {
            return 0;
        }
        if follow_up.reason == "verification_failed" {
            return 1;
        }
    }
    match session.status.as_str() {
        "waiting_user" => 0,
        "failed" => 1,
        "result_ready" => 2,
        "verifying" => 3,
        "running" | "starting" => 4,
        "waiting_agent" | "stopping" | "awaiting_outcome" => 5,
        "queued" => 6,
        _ => 7,
    }
}

pub fn project_bot_list_item(
    profile: BotProfile,
    last_message: Option<&BotListMessage>,
    sessions: &[BotListSession],
    attention: &[AttentionItem],
    read_cursor: Option<&str>,
) -> BotListItem {
    let owner_key = |s: &BotListSession| {
        (
            s.matter_owner.is_some(),
            s.matter_owner
                .as_ref()
                .map_or_else(|| s.session_id.clone(), |owner| owner.matter_id.clone()),
        )
    };
    let running = sessions
        .iter()
        .filter(|s| RUNNING_STATUSES.contains(&s.status.as_str()))
        .map(owner_key)
        .collect::<HashSet<_>>()
        .len();
    let mut active_sessions: Vec<BotListSession> = Vec::new();
    let mut history = HashSet::new();
    for session in sessions {
        match session_in_current_list(session) {
            Some(true) => active_sessions.push(session.clone()),
            Some(false) => {
                history.insert(owner_key(session));
            }
            None => {}
        }
    }
    active_sessions.sort_by(|a, b| {
        active_session_rank(a)
            .cmp(&active_session_rank(b))
            .then_with(|| {
                let ta = a.updated_at.as_deref().and_then(parse_iso_ms).unwrap_or(0);
                let tb = b.updated_at.as_deref().and_then(parse_iso_ms).unwrap_or(0);
                tb.cmp(&ta)
            })
    });
    let mut active_owners = HashSet::new();
    active_sessions.retain(|session| active_owners.insert(owner_key(session)));
    let active_session_total = active_sessions.len();
    let history_session_total = history.difference(&active_owners).count();
    active_sessions.truncate(20);
    let unread = match last_message {
        Some(msg)
            if msg.role == "assistant"
                && msg.count_unread != Some(false)
                && read_cursor.is_none_or(|c| msg.at.as_str() > c) =>
        {
            1
        }
        _ => 0,
    };
    let mut latest = String::new();
    for candidate in
        std::iter::once(last_message.map(|m| m.activity_at.as_deref().unwrap_or(&m.at)))
            .chain(std::iter::once(profile.updated_at.as_deref()))
            .chain(sessions.iter().map(|s| s.updated_at.as_deref()))
            .flatten()
    {
        if !candidate.is_empty() && (latest.is_empty() || candidate > latest.as_str()) {
            latest = candidate.to_owned();
        }
    }
    let attention_expires_at = attention
        .iter()
        .filter_map(|a| {
            a.expires_at
                .as_deref()
                .and_then(|s| parse_iso_ms(s).map(|ms| (ms, s)))
        })
        .min_by_key(|(ms, _)| *ms)
        .map(|(_, s)| s.to_owned());
    BotListItem {
        bot_id: profile.registration_id.clone(),
        logical_conversation_id: None,
        workspace_id: profile.workspace_id.clone(),
        profile,
        preview: last_message.map(|m| m.text.clone()).unwrap_or_default(),
        last_preview_card: last_message.and_then(|m| m.preview_card.clone()),
        last_active_at: latest,
        state: BotRowState {
            needs_you: attention.len(),
            attention_expires_at,
            unread,
            running,
            agent_status: None,
        },
        active_sessions,
        active_workers: Vec::new(),
        active_session_total,
        history_session_total,
        active_runtime_binding: None,
    }
}

pub fn sort_bot_list(mut items: Vec<BotListItem>) -> Vec<BotListItem> {
    items.sort_by(|a, b| {
        let ta = parse_iso_ms(&a.last_active_at).unwrap_or(0);
        let tb = parse_iso_ms(&b.last_active_at).unwrap_or(0);
        tb.cmp(&ta)
    });
    items
}

pub fn filter_bot_list(items: Vec<BotListItem>, filter: &BotListFilter) -> Vec<BotListItem> {
    let query = filter
        .query
        .as_deref()
        .map(|s| s.trim().to_lowercase())
        .unwrap_or_default();
    items
        .into_iter()
        .filter(|item| {
            if filter.needs_you_only && item.state.needs_you == 0 {
                return false;
            }
            if query.is_empty() {
                return true;
            }
            let hay = format!("{}\n{}", item.profile.display_name, item.preview).to_lowercase();
            hay.contains(&query)
        })
        .collect()
}

/// Exact Item #735 §3.3 sidebar membership predicate.
///
/// IN: `running` / `starting` / `verifying` / `queued` / `reserved` / `stopping` /
/// live `awaiting_approval` (tool approval, NOT owner decision) /
/// live `waiting_agent` (waiting for parent Bot reply with no `open_gate`).
///
/// OUT: `completed` / `result_ready` / `accepted` / `failed` / `verification_failed` /
/// `cancelled` / `superseded` / `blocked` / `paused` / `unknown` / `awaiting_outcome` /
/// `waiting_user`, or any run whose Matter is terminal or waiting on the owner.
pub fn is_live_sidebar_worker(
    status: &str,
    host_status: Option<&str>,
    matter_terminal: bool,
    matter_needs_you: bool,
    has_open_gate: bool,
) -> bool {
    peer_state_kernel::is_live_sidebar_worker(
        status,
        host_status,
        matter_terminal,
        matter_needs_you,
        has_open_gate,
    )
}

fn canonical_live_worker_status(status: &str, host_status: Option<&str>) -> String {
    let hs = host_status
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if matches!(
        hs.as_str(),
        "awaiting_approval" | "waiting_agent" | "verifying" | "stopping"
    ) {
        return hs;
    }
    match status.trim().to_ascii_lowercase().as_str() {
        "starting" | "working" => "running".to_owned(),
        "reserved" => "queued".to_owned(),
        other => other.to_owned(),
    }
}

fn live_worker_rank(status: &str) -> u8 {
    match status {
        "awaiting_approval" => 0,
        "running" => 1,
        "verifying" => 2,
        "waiting_agent" => 3,
        "stopping" => 4,
        "queued" => 5,
        _ => 6,
    }
}

struct MatterSidebarInfo {
    number: Option<u32>,
    terminal: bool,
    needs_you: bool,
    has_open_gate: bool,
    title: Option<String>,
    run_count: usize,
    live_runs: HashSet<(String, String, u64)>,
}

fn load_matter_sidebar_info(
    data_home: &std::path::Path,
    workspace_id: &str,
    matter_ids: &[String],
) -> Result<HashMap<String, MatterSidebarInfo>, ProjectError> {
    let mut map = HashMap::new();
    if matter_ids.is_empty() {
        return Ok(map);
    }
    let facts = peer_store::matter::MatterStore::new(data_home)
        .query(
            workspace_id,
            peer_store::matter::MatterQuery::sidebar(matter_ids.to_owned()),
        )
        .map_err(|_| ProjectError::code("ROSTER_UNAVAILABLE"))?;
    for (mid, doc, gate, runs) in facts.unwrap_or_default() {
        let status = doc["status"].as_str().unwrap_or("");
        let terminal = matches!(status, "delivered" | "cancelled" | "paused");
        let has_open_gate = doc["openGate"].is_object() && !doc["openGate"].is_null()
            || doc["needsYouDecision"].is_object() && !doc["needsYouDecision"].is_null()
            || gate;
        let needs_you = doc["needsYou"] == true || has_open_gate;
        let number = doc["number"].as_u64().and_then(|n| u32::try_from(n).ok());
        let title = doc["title"].as_str().map(str::to_owned);

        let live_runs = runs
            .iter()
            .filter_map(|run| {
                let state = run["state"].as_str()?;
                if !peer_state_kernel::is_live_run_state(Some(state), run["hostStatus"].as_str()) {
                    return None;
                }
                Some((
                    run["runId"].as_str()?.to_owned(),
                    run["sessionId"].as_str()?.to_owned(),
                    run["followUpEpoch"].as_u64()?,
                ))
            })
            .collect();
        let run_count = runs.len();
        map.insert(
            mid,
            MatterSidebarInfo {
                number,
                terminal,
                needs_you,
                has_open_gate,
                title,
                run_count: run_count.max(1),
                live_runs,
            },
        );
    }
    Ok(map)
}
/// Build the live left-sidebar `activeWorkers` list for one Bot workspace.
/// Zero SQLite overhead when a Bot has no candidate live sub-worker sessions.
pub fn build_active_workers(
    data_home: &std::path::Path,
    workspace_id: &str,
    sessions: &[BotListSession],
    now_ms: i64,
) -> Result<Vec<ActiveWorkerRow>, ProjectError> {
    let candidates: Vec<&BotListSession> = sessions
        .iter()
        .filter(|s| {
            s.ended_at.is_none()
                && (s.matter_owner.is_some()
                    || !s
                        .plan_id
                        .as_deref()
                        .is_some_and(|id| id.starts_with("plan-matter-")))
                && is_live_sidebar_worker(&s.status, s.host_status.as_deref(), false, false, false)
        })
        .collect();
    if candidates.is_empty() {
        return Ok(Vec::new());
    }

    let mut matter_ids = Vec::new();
    let mut seen = HashSet::new();
    for s in &candidates {
        if let Some(mid) = s.matter_owner.as_ref().map(|o| &o.matter_id)
            && seen.insert(mid.clone())
        {
            matter_ids.push(mid.clone());
        }
    }
    let matter_map = load_matter_sidebar_info(data_home, workspace_id, &matter_ids)?;

    let mut rows = Vec::with_capacity(candidates.len());
    for s in candidates {
        let matter_id = s.matter_owner.as_ref().map(|o| o.matter_id.clone());
        let info = matter_id.as_deref().and_then(|mid| matter_map.get(mid));
        if let Some(owner) = &s.matter_owner {
            let (Some(info), Some(run)) = (info, &s.run_id) else {
                continue;
            };
            // A different epoch of the same session may already be settled.
            // Require this exact run instead of denying a whole session by id.
            let identity = (
                run.clone(),
                s.session_id.clone(),
                s.follow_up_epoch.unwrap_or(owner.follow_up_epoch),
            );
            if !info.live_runs.contains(&identity)
                || !is_live_sidebar_worker(
                    &s.status,
                    s.host_status.as_deref(),
                    info.terminal,
                    info.needs_you,
                    info.has_open_gate,
                )
            {
                continue;
            }
        }
        let canon_status = canonical_live_worker_status(&s.status, s.host_status.as_deref());
        let runtime_id = s.runtime_id.clone().unwrap_or_else(|| "peer".to_owned());
        let title = peer_state_kernel::derive_worker_title(&peer_state_kernel::WorkerTitleInput {
            explicit_worker_title: (!s.title.trim().is_empty()).then_some(s.title.as_str()),
            matter_title: info.and_then(|i| i.title.as_deref()),
            sibling_run_count: info.map_or(1, |i| i.run_count),
            engine_label: Some(&runtime_id),
            ..Default::default()
        });
        let started_ms = s
            .started_at
            .as_deref()
            .or(s.updated_at.as_deref())
            .and_then(parse_iso_ms);
        let elapsed_sec = started_ms
            .map(|ms| now_ms.saturating_sub(ms).max(0) as u64 / 1000)
            .unwrap_or(0);
        let is_standalone = matter_id.is_none();
        let matter_seq = info.and_then(|i| i.number).or_else(|| {
            s.matter_owner
                .as_ref()
                .and_then(|o| o.matter_number)
                .and_then(|n| u32::try_from(n).ok())
        });
        rows.push(ActiveWorkerRow {
            run_id: s.run_id.clone().unwrap_or_else(|| s.session_id.clone()),
            session_id: s.session_id.clone(),
            follow_up_epoch: s
                .follow_up_epoch
                .or_else(|| s.matter_owner.as_ref().map(|o| o.follow_up_epoch))
                .unwrap_or(0),
            worker_conversation_id: s.worker_conversation_id.clone(),
            matter_id,
            matter_seq,
            title,
            status: canon_status,
            runtime_id,
            model_id: s.model_id.clone(),
            started_at: s.started_at.clone().or_else(|| s.updated_at.clone()),
            elapsed_sec,
            is_standalone,
        });
    }
    rows.sort_by(|a, b| {
        live_worker_rank(&a.status)
            .cmp(&live_worker_rank(&b.status))
            .then_with(|| {
                let ta = a.started_at.as_deref().and_then(parse_iso_ms).unwrap_or(0);
                let tb = b.started_at.as_deref().and_then(parse_iso_ms).unwrap_or(0);
                tb.cmp(&ta)
            })
            .then_with(|| b.run_id.cmp(&a.run_id))
    });
    Ok(rows)
}

#[cfg(test)]
mod item735_sidebar_tests {
    use super::*;

    #[test]
    fn active_workers_membership_boundary_matrix() {
        // IN: live worker statuses (including live tool approval & waiting_agent without open gate).
        for (st, hs) in [
            ("running", None),
            ("starting", None),
            ("verifying", None),
            ("queued", None),
            ("reserved", None),
            ("stopping", None),
            ("waiting", Some("awaiting_approval")),
            ("awaiting_approval", None),
            ("waiting", Some("waiting_agent")),
            ("waiting_agent", None),
        ] {
            assert!(
                is_live_sidebar_worker(st, hs, false, false, false),
                "expected IN for status={st} host_status={hs:?}"
            );
        }
        // OUT: terminal, blocked, paused, unknown, waiting_user, or Matter with open_gate / needs_you.
        for (st, hs) in [
            ("completed", None),
            ("result_ready", None),
            ("accepted", None),
            ("failed", None),
            ("verification_failed", None),
            ("cancelled", None),
            ("superseded", None),
            ("blocked", None),
            ("paused", None),
            ("unknown", None),
            ("awaiting_outcome", None),
            ("waiting_user", None),
            ("waiting", None),
            ("running", Some("result_ready")),
        ] {
            assert!(
                !is_live_sidebar_worker(st, hs, false, false, false),
                "expected OUT for status={st} host_status={hs:?}"
            );
        }
        assert!(!is_live_sidebar_worker("running", None, true, false, false));
        assert!(!is_live_sidebar_worker(
            "waiting",
            Some("waiting_agent"),
            false,
            false,
            true
        ));
        assert!(!is_live_sidebar_worker(
            "waiting",
            Some("waiting_agent"),
            false,
            true,
            false
        ));
        assert!(!is_live_sidebar_worker(
            "waiting",
            Some("awaiting_approval"),
            false,
            false,
            true
        ));
    }

    fn live_session() -> BotListSession {
        BotListSession {
            session_id: "standalone-1".into(),
            matter_owner: None,
            title: "执行现场".into(),
            status: "running".into(),
            updated_at: Some("2026-12-24T01:00:00Z".into()),
            started_at: Some("2026-12-24T01:00:00Z".into()),
            ended_at: None,
            result_confirmation_required: None,
            completion_review_required: false,
            conversation_id: Some("worker-standalone-1".into()),
            queue_reason: None,
            follow_up: None,
            phase_label: None,
            anchor_message_id: None,
            plan_id: Some("plan-standalone-1".into()),
            run_id: Some("run-standalone-1".into()),
            host_status: Some("running".into()),
            runtime_id: Some("codex".into()),
            model_id: Some("gpt-6.3-astra".into()),
            follow_up_epoch: Some(0),
            worker_conversation_id: Some("worker-standalone-1".into()),
        }
    }

    #[test]
    fn sidebar_keeps_parallel_runs_and_drops_finished_or_unbound_matter_rows() {
        let dir = tempfile::tempdir().unwrap();
        let first = live_session();
        let mut other = first.clone();
        other.run_id = Some("run-2".into());
        other.session_id = "other-session".into();
        let mut old = first.clone();
        old.status = "waiting_agent".into();
        old.host_status = None;
        old.runtime_id = None;
        old.ended_at = Some("2026-12-22T00:00:00Z".into());
        let mut missing = first.clone();
        missing.plan_id = Some("plan-matter-unavailable".into());
        missing.matter_owner = Some(peer_protocol::project_matter::MatterOwner {
            matter_id: "missing".into(),
            matter_number: Some(61),
            follow_up_epoch: 0,
            run_available: false,
        });
        let mut detached = missing.clone();
        detached.matter_owner = None;
        let rows = build_active_workers(
            dir.path(),
            "ws-a",
            &[first, old, missing, detached, other],
            1200,
        )
        .unwrap();
        assert_eq!(rows.len(), 2);
        assert!(
            rows.iter()
                .all(|w| w.runtime_id == "codex" && w.is_standalone)
        );
        assert!(rows.iter().any(|w| w.run_id == "run-2"));
        assert!(rows.iter().any(|w| w.run_id == "run-standalone-1"));
    }

    #[test]
    fn standalone_direct_worker_enters_active_workers_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let sess = live_session();
        let rows = build_active_workers(
            dir.path(),
            "ws-a",
            &[sess],
            parse_iso_ms("2026-12-24T01:01:18Z").unwrap(),
        )
        .unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].is_standalone);
        assert_eq!(rows[0].matter_id, None);
        assert_eq!(rows[0].elapsed_sec, 78);
        assert_eq!(rows[0].runtime_id, "codex");
        assert!(!peer_state_kernel::is_generic_worker_label(&rows[0].title));
    }

    #[test]
    fn all_four_engines_share_worker_title_schema_and_prompt_rule() {
        let native_tools = crate::matter::tools::manifests();
        for tool in ["matter_dispatch", "matter_handoff_run"] {
            let entry = native_tools
                .iter()
                .find(|(name, _)| name == tool)
                .expect("native tool present");
            assert!(
                entry.1["inputSchema"]["properties"]["workerTitle"].is_object(),
                "native {tool} missing workerTitle schema"
            );
        }
        let legacy = native_tools
            .iter()
            .find(|(name, _)| name == "dispatch_matter_run")
            .expect("dispatch_matter_run present");
        assert!(
            legacy.1["inputSchema"]["properties"]["run"]["properties"]["workerTitle"].is_object()
        );
        let ws_schema = peer_protocol::orchestration::tool_schema("worker_start");
        assert!(ws_schema["properties"]["worker_title"].is_object());
        let instructions =
            peer_runtime::system_context::instructions::ProjectInstructions::default();
        let sys_ctx = crate::system_context::assemble_project_agent_context(
            &crate::system_context::ProjectAgentContextInput {
                pending_decisions: None,
                subagent_roster: None,
                workspace_id: "ws-735",
                workspace_path: "/tmp/ws-735",
                bot_name: "大皮",
                communication_style: "default",
                provider: "peer",
                model: "gpt-6.3-astra",
                turn_kind: "user",
                instructions: &instructions,
                vault_rules: None,
                memories: &[],
                omitted_memories: 0,
                sessions: &[],
                objectives: &[],
                current_input_anchors: &[],
                wake_events: &[],
                continuity_summary: None,
                retry_continuity: None,
                working_context: None,
                agent_messages: &[],
                skill_pack_catalog: None,
                mounted_capabilities_summary: None,
                host_surface: "desktop",
                interactive_publishing_available: false,
                routine_capable: false,
                interactive_catalog_prompt: None,
            },
        );
        assert!(sys_ctx.contains("worker_title"));
        assert!(crate::runner::external_launch::DIRECT_LEAD_NOTE.contains("worker_title"));
    }
}
