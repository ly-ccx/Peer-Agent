use super::*;
use redact_quiet_preview as clean;
type Rows = Result<Vec<QuietTimelineItem>, ()>;
fn item(
    id: String,
    at: i64,
    source_rank: u8,
    source_seq: u64,
    payload: Payload,
    inspect_target: Target,
) -> QuietTimelineItem {
    QuietTimelineItem {
        sort_key: QuietFeedSortKey {
            occurred_at_ms: at,
            source_rank,
            source_seq,
            stable_id: id.clone(),
        },
        id,
        occurred_at: iso(at),
        payload,
        inspect_target,
    }
}
fn actor(kind: &str, id: &str, name: &str) -> QuietActorRef {
    QuietActorRef {
        kind: kind.into(),
        id: clean(id, 96),
        display_name: clean(name, 96),
        avatar_seed: None,
    }
}
pub(super) fn bot_actor(host: &NativeProjectHost, id: &str) -> QuietActorRef {
    let mut peer_bot = actor("bot", id, id);
    if crate::is_valid_workspace_id(id)
        && let Some(p) = host.profiles().read(id)
    {
        peer_bot.display_name = clean(&p.display_name, 96);
        peer_bot.avatar_seed = Some(clean(
            p.avatar_salt.as_deref().unwrap_or(&p.workspace_id),
            96,
        ));
    }
    peer_bot
}
fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}
pub(super) fn collect_turn_items(raw: &[Value], window: TimeWindow) -> Rows {
    let replies: std::collections::HashSet<_> = raw
        .iter()
        .filter(|v| v["kind"] == "agent_reply")
        .map(|v| text(v, "turnId"))
        .collect();
    let mut out = vec![];
    for v in raw.iter().filter(|v| v["kind"] == "agent_turn") {
        let at = ms(text(v, "createdAt")).ok_or(())?;
        if !window.contains(at) {
            continue;
        }
        let id = v["turnId"].as_str().unwrap_or(text(v, "id"));
        if replies.contains(id) {
            continue;
        }
        let Some(summary) = summary::read_summary(v) else {
            if v["quietSummary"].is_object() {
                return Err(());
            }
            continue;
        };
        out.push(item(
            format!("turn:{id}"),
            at,
            rank::SILENT_TURN,
            v["seq"].as_u64().unwrap_or_default(),
            Payload::SilentTurn {
                turn_id: id.into(),
                turn_kind: clean(text(v, "turnKind"), 32),
                summary,
                causal_mail_id: v["causalMailId"].as_str().map(|s| clean(s, 96)),
            },
            Target::SilentTurn { turn_id: id.into() },
        ));
    }
    Ok(out)
}
pub(super) fn live_wait(w: &EventWait) -> LiveWaitItem {
    let provider = match w.kind.as_str() {
        "pr" | "workflow_run" => "github",
        "timer_once" => "timer",
        "process_exit" => "process",
        _ => "webhook",
    };
    let title = match w.kind.as_str() {
        "pr" => format!("PR #{}", w.filter_json["number"]),
        "workflow_run" => format!("Run {}", w.filter_json["runId"]),
        _ => w.kind.clone(),
    };
    LiveWaitItem {
        wait_id: w.wait_id.clone(),
        wait_kind: w.kind.clone(),
        provider: actor(
            "provider",
            provider,
            if provider == "github" {
                "GitHub"
            } else {
                provider
            },
        ),
        title: clean(&title, 120),
        status: w.status.clone(),
        created_at: w.created_at.clone(),
        deadline_at: w.deadline_at.clone(),
        matter_id: w.matter_id.clone(),
        external_url: safe_wait_external_url(&w.kind, text(&w.cursor, "url")).map(str::to_owned),
        version: w.version,
    }
}
pub(super) fn outcome(w: &EventWait) -> Option<String> {
    let o = w.outcome_json.as_ref()?;
    ["summary", "conclusion", "status", "reason", "event"]
        .iter()
        .find_map(|k| o[k].as_str())
        .map(|s| clean(s, 180))
}
fn executor(info: &Value) -> QuietActorRef {
    let manifest = &info["delegationOrigin"]["workerRuntimeSelection"]["manifestId"];
    match manifest
        .as_str()
        .or_else(|| info["runtimeIdentity"]["manifestId"].as_str())
        .or_else(|| info["engine"].as_str())
    {
        Some("codex") => actor("executor", "codex", "Codex"),
        Some("claude_code") => actor("executor", "claude_code", "Claude Code"),
        Some("opencode") => actor("executor", "opencode", "OpenCode"),
        Some("gemini_cli") => actor("executor", "gemini_cli", "Gemini CLI"),
        Some("peer") => actor("executor", "peer", "Peer"),
        _ => actor("executor", "worker", "Worker"),
    }
}

// The old wire format only has a single summary field. Keep the business
// meaning from the projection, including the distinction between failure and
// missing verification. Never display a raw executor phase as the summary.
fn legacy_summary(number: u64, kind: &str, run: &Value) -> String {
    use peer_protocol::projection::{
        FinalizationState as F, ProjectionOutcome as O, ProjectionStatus as V, TimelineState as T,
    };
    let outcome = match kind {
        "failed" => Some(O::Failed),
        "cancelled" | "run_cancelled" => Some(O::Cancelled),
        "interrupted" => Some(O::Interrupted),
        "completed" | "needs_review" | "accepted" | "run_accepted" | "result_ready"
        | "succeeded" | "delivered" => Some(O::Completed),
        "session_ended" | "run_settled" | "partial" => Some(O::Unknown),
        _ => None,
    };
    let (outcome, verification) = match text(run, "hostStatus") {
        "verification_failed" => (Some(O::Completed), V::Rejected),
        "cancelled" => (Some(O::Cancelled), V::Unknown),
        "interrupted" => (Some(O::Interrupted), V::Unknown),
        "failed" => (Some(O::Failed), V::Unknown),
        "result_ready" => (Some(O::Completed), V::Pending),
        _ => (outcome, V::Pending),
    };
    let finalization = match text(&run["finalizationState"], "kind") {
        "failed" => F::Failed,
        "unknown" => F::Unknown,
        "completed" => F::Completed,
        _ => F::Pending,
    };
    crate::vnext::projection::semantic(number, outcome, verification, finalization, T::None)
        .1
        .zh
}
fn pr_number(s: &str) -> Option<u64> {
    static PR: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)(?:/pull/|PR\s*#?)([1-9]\d*)").unwrap()
    });
    PR.captures(s)?[1].parse().ok()
}
struct Worker {
    matter_id: Option<String>,
    matter_number: Option<u64>,
    session_id: Option<String>,
    executor: QuietActorRef,
    target_title: String,
}
impl Worker {
    fn payload(self, kind: &str, body: &str, pr: Option<u64>) -> (u8, Payload) {
        let Self {
            matter_id,
            matter_number,
            session_id,
            executor,
            target_title,
        } = self;
        match kind {
            "run_dispatched" | "dispatched" | "dispatch" | "followup" | "follow_up"
            | "cancelled" | "run_cancelled" => (
                rank::WORKER_HANDOFF,
                Payload::WorkerHandoff {
                    matter_id,
                    matter_number,
                    session_id,
                    executor,
                    target_title,
                    instruction_preview: clean(body, 180),
                    action: if kind.contains("cancel") {
                        "cancel"
                    } else if kind.starts_with("follow") {
                        "followup"
                    } else {
                        "dispatch"
                    }
                    .into(),
                },
            ),
            "run_accepted" | "accepted" | "result_ready" | "delivered" | "run_settled"
            | "session_ended" | "completed" | "succeeded" | "failed" | "partial"
            | "needs_review" => (
                rank::WORKER_DELIVERY,
                Payload::WorkerDelivery {
                    matter_id,
                    matter_number,
                    session_id,
                    executor,
                    target_title,
                    outcome: match kind {
                        "failed" | "partial" | "needs_review" => kind,
                        "result_ready" | "completed" | "run_settled" | "session_ended" => {
                            "needs_review"
                        }
                        _ => "succeeded",
                    }
                    .into(),
                    summary: clean(body, 200),
                    pr_number: pr.or_else(|| pr_number(body)),
                    review_phase: None,
                    reply_message_id: None,
                    verification_receipt_id: None,
                },
            ),
            "status_changed" | "session_progress" | "run_started" | "running" | "waiting_input"
            | "paused" | "resumed" | "waiting" | "blocked" => (
                rank::WORKER_STATUS,
                Payload::WorkerStatus {
                    matter_id,
                    matter_number,
                    session_id,
                    executor,
                    target_title,
                    status_text: clean(body, 180),
                    phase: kind.into(),
                },
            ),
            _ => (
                rank::COORDINATION_EVENT,
                Payload::CoordinationEvent {
                    event_kind: clean(kind, 64),
                    actor: executor,
                    title: target_title,
                    detail: Some(clean(body, 180)),
                    matter_id,
                },
            ),
        }
    }
}
// Join only the admitted assistant activity to its host-validated review receipt.
// Keep the activity identity and timestamp so later dispositions replace the row.
fn review_milestone<'a>(doc: &'a Value, message: &Value) -> Option<(&'static str, &'a str)> {
    let review = &doc["candidateReview"];
    let reply = review["replyMessageId"].as_str()?;
    if reply.trim().is_empty()
        || message != reply
        || doc["status"] == "cancelled"
        || doc["cancelSettling"] == true
        || doc["historyWithheld"] == true
    {
        return None;
    }
    let phase = match review["phase"].as_str()? {
        "awaiting_confirmation" => "awaiting_confirmation",
        "revision_requested" => "revision_requested",
        "accepted" | "delivered" => "accepted",
        _ => return None,
    };
    Some((phase, reply))
}

impl QuietFeedProjector<'_> {
    pub(super) fn collect_bus_items(&self, w: TimeWindow) -> Rows {
        let Some(db) = BotBusStore::open_reader(self.data_home).map_err(|_| ())? else {
            return Ok(vec![]);
        };
        let mut out = vec![];
        for e in db
            .list_bot_window_events(self.workspace_id, w.start, w.end, MAX_ITEMS_PER_SOURCE + 1)
            .map_err(|_| ())?
        {
            let peer_bot = bot_actor(self.host, &e.peer_bot_id);
            let target = Target::CrossBotMail {
                message_id: e.message_id.clone(),
                delivery_id: Some(e.delivery_id.clone()),
            };
            out.push(item(
                format!("mail:{}", e.delivery_id),
                e.at_ms,
                if e.direction == "inbound" {
                    rank::CROSS_BOT_MAIL_IN
                } else {
                    rank::CROSS_BOT_MAIL_OUT
                },
                e.seq,
                Payload::CrossBotMail {
                    direction: e.direction.into(),
                    message_id: e.message_id,
                    delivery_id: Some(e.delivery_id),
                    peer_bot,
                    subject: clean(&e.subject, 140),
                    preview: Some(clean(&e.preview, 180)),
                    mail_kind: clean(&e.mail_kind, 48),
                    correlation_id: Some(clean(&e.correlation_id, 96)),
                    delivery_state: e.delivery_state,
                },
                target,
            ))
        }
        for (seq, at, kind, id) in db
            .lease_window(self.workspace_id, w.start, w.end, 129)
            .map_err(|_| ())?
        {
            out.push(item(
                format!("lease:{seq}"),
                at,
                rank::COORDINATION_EVENT,
                seq,
                Payload::CoordinationEvent {
                    event_kind: kind.clone(),
                    actor: actor("bot", self.workspace_id, self.workspace_id),
                    title: clean(&kind, 80),
                    detail: Some(clean(&id, 96)),
                    matter_id: None,
                },
                Target::WorkSession { session_id: id },
            ))
        }
        Ok(out)
    }
    pub(super) fn collect_wait_items(
        &self,
        w: TimeWindow,
        tail: bool,
    ) -> Result<(Vec<QuietTimelineItem>, Vec<LiveWaitItem>), ()> {
        MatterStore::new(self.data_home)
            .read::<_, MatterStoreError>(self.workspace_id, |db| {
                let Some(db) = db else {
                    return Ok(Default::default());
                };
                let live = if tail {
                    db.armed_waits(33)?.iter().map(live_wait).collect()
                } else {
                    vec![]
                };
                let mut out = vec![];
                for wait in db.settled_waits_in_window(&iso(w.start), &iso(w.end), 65)? {
                    let l = live_wait(&wait);
                    let at = ms(&wait.updated_at).ok_or(MatterStoreError::Unavailable)?;
                    out.push(item(
                        format!("wait:{}", l.wait_id),
                        at,
                        rank::EVENT_WAIT_SETTLED,
                        l.version,
                        Payload::EventWaitSettled {
                            wait_id: l.wait_id.clone(),
                            provider: l.provider,
                            wait_kind: l.wait_kind,
                            title: l.title,
                            final_status: l.status,
                            outcome_summary: outcome(&wait),
                            matter_id: l.matter_id,
                            external_url: l.external_url,
                        },
                        Target::EventWait { wait_id: l.wait_id },
                    ))
                }
                Ok((out, live))
            })
            .map_err(|_| ())
    }
    pub(super) fn collect_matter_and_session_items(&self, w: TimeWindow) -> Rows {
        let events = MatterStore::new(self.data_home)
            .read::<_, MatterStoreError>(self.workspace_id, |db| match db {
                Some(db) => {
                    let mut events = db.quiet_activities(&iso(w.start), &iso(w.end), 129)?;
                    let mut replies = std::collections::HashMap::new();
                    for (doc, a) in &mut events {
                        if a.kind == "matter_thread_message" && a.actor_kind == "main_bot" {
                            let reply = replies
                                .entry(text(doc, "matterId").to_owned())
                                .or_insert_with(|| {
                                    crate::matter::finalization::verification_reply(
                                        self.data_home,
                                        db,
                                        doc,
                                    )
                                });
                            if let Some(reply) = reply
                                && reply["replyMessageId"] == a.payload["messageId"]
                            {
                                a.payload["verificationReply"] = reply.clone();
                            }
                        }
                    }
                    Ok(events)
                }
                None => Ok(vec![]),
            })
            .map_err(|_| ())?;
        let mut out = vec![];
        for (doc, a) in events {
            let id = text(&doc, "matterId");
            // The reservation and confirmation describe one dispatch. Only the
            // confirmed record has an authoritative run identity.
            if a.kind == "run_dispatched" && a.payload["state"] == "requested" {
                continue;
            }
            let p = a
                .payload
                .get("run")
                .filter(|run| run.is_object())
                .unwrap_or(&a.payload);
            let status = text(p, "hostStatus");
            let kind = match (a.kind.as_str(), status) {
                ("run_settled", "failed" | "verification_failed" | "cancelled" | "interrupted") => {
                    "failed"
                }
                ("run_settled", "result_ready") => "needs_review",
                ("status_changed", "waiting_user" | "awaiting_approval") => "waiting_input",
                ("status_changed", "running" | "blocked" | "paused" | "waiting") => status,
                ("run_dispatched", _) if p["followUpEpoch"].as_u64().unwrap_or_default() > 0 => {
                    "followup"
                }
                (k, _) => k,
            };
            let summary = legacy_summary(doc["number"].as_u64().ok_or(())?, kind, p);
            let body = [
                a.body.as_str(),
                text(p, "summary"),
                text(p, "failureSummary"),
                text(p, "blockReason"),
                text(&p["delivery"], "summary"),
            ]
            .into_iter()
            .find(|s| !s.trim().is_empty() && *s != kind && *s != status && *s != text(p, "phase"))
            .unwrap_or(&summary);
            let session_id = p["sessionId"].as_str().map(str::to_owned);
            let worker = Worker {
                matter_id: Some(id.into()),
                matter_number: doc["number"].as_u64(),
                session_id: session_id.clone(),
                executor: executor(p),
                target_title: clean(text(&doc, "title"), 120),
            };
            let (rank, payload) = if let Some(reply) = p
                .get("verificationReply")
                .filter(|_| a.kind == "matter_thread_message" && a.actor_kind == "main_bot")
            {
                (
                    rank::WORKER_DELIVERY,
                    Payload::WorkerDelivery {
                        matter_id: worker.matter_id,
                        matter_number: worker.matter_number,
                        session_id: reply["sessionId"].as_str().map(str::to_owned),
                        executor: worker.executor,
                        target_title: worker.target_title,
                        outcome: "failed".into(),
                        summary: clean(text(reply, "summary"), 200),
                        pr_number: None,
                        review_phase: None,
                        verification_receipt_id: reply["verificationReceiptId"]
                            .as_str()
                            .map(str::to_owned),
                        reply_message_id: reply["replyMessageId"].as_str().map(str::to_owned),
                    },
                )
            } else if a.kind == "matter_thread_message"
                && a.actor_kind == "main_bot"
                && let Some((phase, reply)) = review_milestone(&doc, &p["messageId"])
            {
                (
                    rank::WORKER_DELIVERY,
                    Payload::WorkerDelivery {
                        matter_id: worker.matter_id,
                        matter_number: worker.matter_number,
                        session_id: None,
                        executor: worker.executor,
                        target_title: worker.target_title,
                        outcome: "succeeded".into(),
                        summary: clean(text(&doc["candidateReview"], "leadSummary"), 200),
                        pr_number: None,
                        review_phase: Some(phase.into()),
                        reply_message_id: Some(reply.into()),
                        verification_receipt_id: None,
                    },
                )
            } else {
                worker.payload(kind, body, p["prNumber"].as_u64())
            };
            out.push(item(
                format!("activity:{}", a.activity_id),
                ms(&a.created_at).ok_or(())?,
                rank,
                a.seq,
                payload,
                Target::Matter {
                    matter_id: id.into(),
                    session_id,
                },
            ))
        }
        // Matter activities own linked sessions, including their deliveries.
        let summaries = self.host.supervisor().projected_delegated_summaries();
        // A session may settle on a later page than its dispatch. The goal
        // catalog supplies creation clocks without reading every Plan body.
        let standalone = |s: &&crate::WorkSessionSummary| {
            s.workspace_id == self.workspace_id && s.matter_id.is_none()
        };
        let mut created = std::collections::HashMap::new();
        if w.end != i64::MAX
            && summaries
                .iter()
                .filter(standalone)
                .any(|s| ms(&s.updated_at).is_some_and(|at| at >= w.end))
        {
            for entry in peer_store::GoalStore::new(self.data_home)
                .index_entries()
                .map_err(|_| ())?
            {
                if let Some(at) = ms(text(&entry, "createdAt")).filter(|&at| w.contains(at)) {
                    created.insert(text(&entry, "planId").to_owned(), at);
                }
            }
        }
        let mut sessions: Vec<_> = summaries
            .iter()
            .filter(standalone)
            .filter_map(|s| {
                Some((
                    ms(&s.updated_at)
                        .filter(|&at| w.contains(at))
                        .or_else(|| created.get(&s.plan_id).copied())?,
                    s,
                ))
            })
            .collect();
        sessions.sort_by(|(x, a), (y, b)| y.cmp(x).then(b.session_id.cmp(&a.session_id)));
        for (at, s) in sessions.into_iter().take(MAX_ITEMS_PER_SOURCE + 1) {
            let plan = self
                .host
                .supervisor()
                .read_projection_plan(&s.plan_id)
                .map_err(|_| ())?;
            let worker = Worker {
                matter_id: None,
                matter_number: None,
                session_id: Some(s.session_id.clone()),
                executor: executor(&plan),
                target_title: clean(&s.title, 120),
            };
            if let Some(created) = ms(text(&plan, "createdAt")).filter(|&time| w.contains(time)) {
                let (rank, payload) = Worker {
                    matter_id: None,
                    matter_number: None,
                    session_id: Some(s.session_id.clone()),
                    executor: executor(&plan),
                    target_title: clean(&s.title, 120),
                }
                .payload("dispatch", text(&plan, "goal"), None);
                out.push(item(
                    format!("dispatch:{}", s.session_id),
                    created,
                    rank,
                    0,
                    payload,
                    Target::WorkSession {
                        session_id: s.session_id.clone(),
                    },
                ));
            }
            if !ms(&s.updated_at).is_some_and(|at| w.contains(at)) {
                continue;
            }
            let body = plan["delegationOrigin"]["lastWorkerOutput"]
                .as_str()
                .or_else(|| plan["result"]["summary"].as_str())
                .or_else(|| plan["summary"].as_str())
                .filter(|body| !body.trim().is_empty() && *body != s.phase && *body != s.status)
                .unwrap_or(&s.title);
            let (rank, payload) = worker.payload(&s.status, body, None);
            out.push(item(
                format!("session:{}:{at}", s.session_id),
                at,
                rank,
                s.follow_up_epoch.unwrap_or_default(),
                payload,
                Target::WorkSession {
                    session_id: s.session_id.clone(),
                },
            ));
        }
        Ok(out)
    }
}

#[test]
fn milestones_require_the_exact_committed_reply() {
    let mut doc = serde_json::json!({"candidateReview":{"phase":"awaiting_confirmation","replyMessageId":"a"}});
    let reply = Value::from("a");
    assert_eq!(
        review_milestone(&doc, &reply),
        Some(("awaiting_confirmation", "a"))
    );
    assert!(review_milestone(&doc, &Value::from("b")).is_none());
    for phase in ["review_failed", "reviewing", "awaiting_review"] {
        doc["candidateReview"]["phase"] = phase.into();
        assert!(review_milestone(&doc, &reply).is_none());
    }
    doc["candidateReview"]["phase"] = "accepted".into();
    doc["status"] = "cancelled".into();
    assert!(review_milestone(&doc, &reply).is_none());
}

#[test]
fn missing_executor_or_phase_never_invents_a_success() {
    let run = json!({"phase":"completed","provider":"codex-looking-name","hostStatus":"verification_failed"});
    assert_eq!(executor(&run).display_name, "Worker");
    assert_eq!(legacy_summary(58, "failed", &run), "#58 核对未通过");
    assert_eq!(
        legacy_summary(58, "run_settled", &json!({})),
        "#58 执行结果待对账"
    );
    assert_eq!(
        legacy_summary(58, "completed", &json!({})),
        "#58 执行结束，待核对"
    );
}
