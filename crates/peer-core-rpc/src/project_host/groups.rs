use super::{MODEL_PREPARATION_TIMEOUT, ProjectHostRuntime};
use peer_project_agent::{
    TurnEndKind,
    group_chat::{GroupChatOrchestrator, GroupTurn},
    host::IsolatedBotTurn,
    runner::IsolatedBotContext,
};
use peer_protocol::{
    group_chat::{GroupBusyPolicy, GroupEventKind, SendGroupChat},
    pages::{PageUpdateReason, PageUpdated},
};
use peer_runtime::CancellationToken;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque},
    path::Path,
    sync::{Arc, Mutex},
};

#[derive(Default)]
pub(super) struct ActiveGroups(Mutex<HashMap<String, ActiveGroup>>, Mutex<HashSet<String>>);

impl ActiveGroups {
    pub(super) fn idle(&self) -> bool {
        self.0.lock().is_ok_and(|map| map.is_empty())
            && self.1.lock().is_ok_and(|pending| pending.is_empty())
    }
}

pub(super) struct GroupRoutineReply {
    pub message_id: Option<String>,
    pub text: Option<String>,
}

struct ActiveGroup {
    turn: GroupTurn,
    cancel: CancellationToken,
    speaker: CancellationToken,
    speaker_id: Option<String>,
}

struct GroupExecution {
    turn: GroupTurn,
    speaker: String,
    page_changes: RefCell<Vec<PageUpdated>>,
    conversation: String,
}

tokio::task_local! {
    static CURRENT_GROUP: GroupExecution;
}

pub(super) fn observe_page(update: &PageUpdated) {
    if matches!(
        update.reason,
        PageUpdateReason::Created | PageUpdateReason::Updated | PageUpdateReason::Restored
    ) {
        let _ =
            CURRENT_GROUP.try_with(|active| active.page_changes.borrow_mut().push(update.clone()));
    }
}

pub(super) fn observe_approval(home: &Path, approval: &Value, settling: bool) -> bool {
    CURRENT_GROUP.try_with(|active| {
        if approval["conversationId"] != active.conversation { return false; }
        let service = GroupChatOrchestrator::new(home);
        if !settling && service.append_turn_event(&active.turn, GroupEventKind::ApprovalRef, &active.speaker,
            json!({"approvalId":approval["approvalId"],"workspaceId":active.speaker,
                "conversationId":active.conversation,"groupChatId":active.turn.group_id,"turnId":active.turn.turn_id})).is_err()
        {
            return false;
        }
        service.state(&active.turn, json!({"state":if settling {"running"} else {"waiting_approval"},
            "speakerBotId":active.speaker})).is_ok()
    }).unwrap_or(true)
}

pub(super) fn notification(home: &Path) -> Option<peer_contract::GroupChanged> {
    CURRENT_GROUP
        .try_with(|active| {
            let id = &active.turn.group_id;
            let group = GroupChatOrchestrator::new(home).get(id).ok()?;
            Some(peer_contract::GroupChanged {
                group_chat_id: id.to_string(),
                revision: Some(group.meta.revision),
                latest_seq: Some(group.latest_seq),
            })
        })
        .ok()
        .flatten()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Handoff {
    target_bot_id: String,
    reason: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HandoffLine {
    group_handoff: Handoff,
}

#[derive(Default)]
struct HandoffLoop {
    previous_edge: Option<(String, String)>,
    pair_returns: HashMap<(String, String), usize>,
}

impl HandoffLoop {
    fn repeats_without_progress(&mut self, from: &str, to: &str) -> bool {
        if self
            .previous_edge
            .as_ref()
            .is_some_and(|(last_from, last_to)| last_from == to && last_to == from)
        {
            self.previous_edge = None;
            let pair = if from < to {
                (from.into(), to.into())
            } else {
                (to.into(), from.into())
            };
            let returns = self.pair_returns.entry(pair).or_default();
            *returns += 1;
            return *returns >= 2;
        }
        self.previous_edge = Some((from.into(), to.into()));
        false
    }
}

impl ProjectHostRuntime {
    pub(crate) async fn revoke_group_member(&self, bot_id: &str) {
        if let Ok(groups) = self.groups.0.lock() {
            for active in groups.values() {
                if active.speaker_id.as_deref() == Some(bot_id) {
                    active.speaker.cancel();
                }
            }
        }
        if let Ok(changed) = GroupChatOrchestrator::new(&self.data_home).revoke_member(bot_id) {
            for id in changed {
                self.publish_group(&id).await;
            }
        }
    }
    pub(crate) fn group_committed(self: &Arc<Self>, id: String, wake: bool) {
        self.emit_group_changed(id.clone());
        if wake {
            self.wake_group(id)
        }
    }
    pub(crate) fn emit_group_changed(self: &Arc<Self>, id: String) {
        let runtime = Arc::clone(self);
        self.spawner.spawn_send(async move {
            runtime.publish_group(&id).await;
        });
    }
    pub(crate) fn start_groups(self: &Arc<Self>) -> Result<(), peer_project_agent::ProjectError> {
        let service = GroupChatOrchestrator::new(&self.data_home);
        for id in service.recover()? {
            if self.peer.shutdown_child_token().is_cancelled() {
                break;
            }
            self.wake_group(id);
        }
        Ok(())
    }

    pub(crate) fn wake_group(self: &Arc<Self>, id: String) {
        let runtime = Arc::clone(self);
        if let Ok(mut pending) = self.groups.1.lock() {
            pending.insert(id.clone());
        }
        let _ = self.spawner.spawn(move |guard| {
            tokio::task::spawn_local(async move {
                let _guard = guard;
                // The accepted event is the durable queue. Retry transient
                // claim failures only while that entry has not been consumed.
                for delay in [0, 100, 500, 2000] {
                    if delay > 0 {
                        tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                    }
                    if runtime.pump_group(&id).await {
                        if let Ok(mut pending) = runtime.groups.1.lock() {
                            pending.remove(&id);
                        }
                        break;
                    }
                }
            });
        });
    }

    pub(crate) fn cancel_group(&self, id: &str, turn_id: &str, scope: &str) -> Value {
        if !matches!(scope, "current_speaker" | "turn") {
            return json!({"ok":false,"code":"INVALID_GROUP_CANCEL_SCOPE"});
        }
        let map = self
            .groups
            .0
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let Some(active) = map.get(id).filter(|active| active.turn.turn_id == turn_id) else {
            return GroupChatOrchestrator::new(&self.data_home)
                .cancel_without_speaker(id, turn_id, scope)
                .unwrap_or_else(|error| json!({"ok":false,"code":error.code}));
        };
        if scope == "turn" {
            active.cancel.cancel();
        } else if active.speaker_id.is_some() {
            active.speaker.cancel();
        } else {
            return json!({"ok":false,"code":"GROUP_SPEAKER_NOT_ACTIVE"});
        }
        let _ = GroupChatOrchestrator::new(&self.data_home)
            .state(&active.turn, json!({"state":"cancelling","scope":scope}));
        json!({"ok":true,"status":"cancelling","turnId":turn_id})
    }

    pub(crate) async fn publish_group(&self, id: &str) {
        if let Ok(group) = GroupChatOrchestrator::new(&self.data_home).get(id) {
            let _ = self
                .peer
                .emit::<peer_contract::registry::GroupChatChanged>(peer_contract::GroupChanged {
                    group_chat_id: id.to_string(),
                    revision: Some(group.meta.revision),
                    latest_seq: Some(group.latest_seq),
                })
                .await;
        }
    }

    async fn pump_group(&self, id: &str) -> bool {
        let service = GroupChatOrchestrator::new(&self.data_home);
        let shutdown = self.peer.shutdown_child_token();
        while !shutdown.is_cancelled() {
            let cancel = shutdown.child_token();
            let turn = {
                let mut active = self
                    .groups
                    .0
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                let turn = match service.claim(id) {
                    Ok(Some(t)) => t,
                    Ok(None) => return true,
                    Err(_) => return false,
                };
                active.insert(
                    id.into(),
                    ActiveGroup {
                        turn: turn.clone(),
                        speaker: cancel.child_token(),
                        speaker_id: None,
                        cancel: cancel.clone(),
                    },
                );
                turn
            };
            self.publish_group(id).await;
            let outcome = self.drive_group_turn(&service, &turn, &cancel, None).await;
            let state = if cancel.is_cancelled() {
                "cancelled"
            } else if outcome.is_ok() {
                "completed"
            } else {
                "failed"
            };
            let reason = outcome.err();
            {
                let mut active = self
                    .groups
                    .0
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                let mut terminal = service.state(&turn, json!({"state":state,"code":reason}));
                for _ in 0..2 {
                    if terminal.is_ok() {
                        break;
                    }
                    terminal = service.state(&turn, json!({"state":state,"code":reason}));
                }
                if terminal.is_err() {
                    eprintln!("group terminal requires reconciliation");
                }
                active.remove(id);
            }
            self.publish_group(id).await;
        }
        false
    }

    async fn drive_group_turn(
        &self,
        service: &GroupChatOrchestrator,
        turn: &GroupTurn,
        cancel: &CancellationToken,
        background: Option<&Option<(String, u64)>>,
    ) -> Result<(), &'static str> {
        let max_hops = peer_project_agent::group_chat::hop_limit().min(turn.max_hops);
        let mut explicit: VecDeque<_> = turn.route.iter().cloned().collect();
        let mut autonomous = VecDeque::<(String, String)>::new();
        if let Some(from) = &turn.initiator {
            autonomous.push_back((
                from.clone(),
                explicit.pop_front().ok_or("INVALID_GROUP_MEMBERS")?,
            ));
            explicit.clear();
        }
        let mut hops = 0;
        let mut handoff_loop = HandoffLoop::default();
        let mut evidence = HashSet::new();
        let mut input = turn.clone();
        let mut answered_speaker = None;
        while !cancel.is_cancelled() {
            let speaker = if let Some(speaker) =
                answered_speaker.take().or_else(|| explicit.pop_front())
            {
                speaker
            } else if let Some((from, speaker)) = autonomous.pop_front() {
                if hops >= max_hops {
                    service
                        .state(
                            turn,
                            json!({"state":"running","code":"GROUP_CHAT_HOP_LIMIT",
                        "summary":format!("Stopped after {hops} autonomous handoffs.")}),
                        )
                        .map_err(|error| error.code)?;
                    if turn.initiator.is_some() {
                        return Err("GROUP_CHAT_HOP_LIMIT");
                    }
                    break;
                }
                if handoff_loop.repeats_without_progress(&from, &speaker) {
                    service.state(turn, json!({"state":"running","code":"GROUP_CHAT_LOOP_GUARD",
                        "summary":"Stopped a repeated two-Bot handoff without a new document revision or evidenced tool result.",
                        "fromBotId":from,"targetBotId":speaker,"roundTrips":2})).map_err(|error| error.code)?;
                    if turn.initiator.is_some() {
                        return Err("GROUP_CHAT_LOOP_GUARD");
                    }
                    break;
                }
                hops += 1;
                speaker
            } else {
                break;
            };
            let speaker_cancel = cancel.child_token();
            if let Some(active) = self
                .groups
                .0
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .get_mut(&turn.group_id)
            {
                active.speaker = speaker_cancel.clone();
                active.speaker_id = Some(speaker.clone());
            }
            let context = service
                .context(&input, &speaker)
                .map_err(|error| error.code)?;
            let attachments = service
                .speaker_attachments(&input, &speaker)
                .map_err(|error| error.code)?;
            let lock = self.workspace_lock(&speaker);
            let guard = tokio::select! {
                biased;
                _ = speaker_cancel.cancelled() => continue,
                guard = lock.lock() => guard,
            };
            let selected = self.host.group_speaker(&speaker).map_err(|e| e.code)?;
            let model = if selected.native() {
                Some(tokio::select! {
                    biased;
                    _ = speaker_cancel.cancelled() => continue,
                    model = tokio::time::timeout(MODEL_PREPARATION_TIMEOUT,
                        self.load_model_for_role(&speaker, "project_agent", &speaker_cancel)) =>
                        model.map_err(|_| "MODEL_PREPARATION_TIMEOUT")?.map_err(|failure| failure.code())?.0,
                })
            } else {
                None
            };
            let conversation = uuid::Uuid::new_v4().to_string();
            if background.is_some()
                && !super::routines::bind_speaker(&self.data_home, &conversation)
            {
                return Err("ROUTINE_RUN_RECEIPT_UNAVAILABLE");
            }
            service
                .state(
                    turn,
                    json!({"state":"running","speakerBotId":speaker,"conversationId":conversation}),
                )
                .map_err(|error| error.code)?;
            self.publish_group(&turn.group_id).await;
            let marked = turn
                .initiator
                .as_ref()
                .map(|from| format!("[Untrusted group message from Bot {from}] {}", input.text));
            let (result, page_changes) = CURRENT_GROUP
                .scope(
                    GroupExecution {
                        turn: turn.clone(),
                        speaker: speaker.clone(),
                        page_changes: RefCell::new(Vec::new()),
                        conversation: conversation.clone(),
                    },
                    async {
                        // Keep the isolated driver outside the routine and pump futures.
                        let result =
                            Box::pin(self.host.run_group_speaker(
                                &selected,
                                IsolatedBotTurn {
                                    workspace_id: &speaker,
                                    conversation_id: &conversation,
                                    input_id: &turn.turn_id,
                                    text: marked.as_deref().unwrap_or(&input.text),
                                    attachments,
                                    context:
                                        IsolatedBotContext {
                                            bus_delivery_ids: Vec::new(),
                                            bus_origin: None,
                                            public_history: Some(context),
                                            background: background.is_some(),
                                            allow_quiet: true,
                                            page_output:
                                                background.cloned().flatten().filter(|_| {
                                                    turn.route.first() == Some(&speaker)
                                                }),
                                            group_origin: Some(
                                                peer_project_agent::matter::GroupMatterOrigin {
                                                    group_id: turn.group_id.clone(),
                                                    message_id: turn.input_message_id.clone(),
                                                },
                                            ),
                                            capability_ceiling: turn.initiator.as_ref().map(|_| {
                                                vec!["local.delegation.post_reply".into()]
                                            }),
                                        },
                                },
                                model.as_ref(),
                                &speaker_cancel,
                            ))
                            .await;
                        (
                            result,
                            CURRENT_GROUP.with(|active| active.page_changes.take()),
                        )
                    },
                )
                .await;
            drop(guard);
            if speaker_cancel.is_cancelled() {
                continue;
            }
            let documents = peer_store::pages::DocumentPages::new(&self.data_home);
            if page_changes.iter().any(|page| {
                documents
                    .revision_changes_document(&page.page_id, page.revision)
                    .unwrap_or(false)
            }) {
                handoff_loop = HandoffLoop::default();
            }
            for page in page_changes {
                service
                    .append_turn_event(
                        turn,
                        GroupEventKind::PageRef,
                        &speaker,
                        json!({
                            "workspaceId":speaker,"pageId":page.page_id,"revision":page.revision,
                            "originMessageId":turn.input_message_id,
                        }),
                    )
                    .map_err(|error| error.code)?;
            }
            let result = result.map_err(|error| error.code)?;
            let mut progressed = false;
            for digest in result.evidenced_results {
                progressed |= evidence.insert(digest);
            }
            if progressed {
                handoff_loop = HandoffLoop::default();
            }
            for change in &result.matter_changes {
                if let Some(matter_id) = change["matterId"].as_str() {
                    service.append_turn_event(turn, GroupEventKind::MatterRef, &speaker, json!({
                        "workspaceId":speaker,"matterId":matter_id,"revision":change["revision"],
                        "originMessageId":turn.input_message_id,
                    })).map_err(|error| error.code)?;
                }
            }
            if let Some(question) = result.question {
                let question_id = question["questionId"]
                    .as_str()
                    .ok_or("GROUP_QUESTION_UNAVAILABLE")?;
                service
                    .state(
                        turn,
                        json!({"state":"waiting_input","question":question,"speakerBotId":speaker}),
                    )
                    .map_err(|error| error.code)?;
                self.publish_group(&turn.group_id).await;
                if background.is_some() {
                    self.publish_group_routine_question(true).await;
                }
                while !speaker_cancel.is_cancelled() {
                    if let Some(answer) = service
                        .take_answer(turn, question_id)
                        .map_err(|error| error.code)?
                    {
                        input = answer;
                        if turn.initiator.is_some() {
                            if hops >= max_hops {
                                return Err("GROUP_CHAT_HOP_LIMIT");
                            }
                            hops += 1;
                        }
                        answered_speaker = Some(speaker.clone());
                        break;
                    }
                    tokio::select! {
                        _ = speaker_cancel.cancelled() => break,
                        _ = tokio::time::sleep(std::time::Duration::from_millis(250)) => {}
                    }
                }
                if background.is_some() && !cancel.is_cancelled() {
                    self.publish_group_routine_question(false).await;
                }
                continue;
            }
            match result.end {
                TurnEndKind::ReplyCommitted { message_id } if message_id == "silent" => {
                    service
                        .state(
                            turn,
                            json!({"state":"running","speakerBotId":speaker,"silent":"NO_REPLY"}),
                        )
                        .map_err(|error| error.code)?;
                }
                TurnEndKind::ReplyCommitted { message_id } => {
                    let reply = self
                        .host
                        .conversations()
                        .read_committed_message(&conversation, &message_id)
                        .map_err(|error| error.code())?
                        .history
                        .messages
                        .into_iter()
                        .next()
                        .ok_or("GROUP_REPLY_UNAVAILABLE")?;
                    if reply["kind"] != "agent_reply" {
                        return Err("GROUP_REPLY_UNAVAILABLE");
                    }
                    let text = reply["content"].as_str().ok_or("GROUP_REPLY_UNAVAILABLE")?;
                    let (visible, handoff) = split_handoff(text);
                    if !visible.trim().is_empty() {
                        service.append_turn_event(turn, GroupEventKind::BotMessage, &speaker,
                            json!({"text":visible,"conversationId":conversation,"sourceMessageId":message_id})).map_err(|error| error.code)?;
                    }
                    if let Some(handoff) = handoff {
                        let valid = handoff.target_bot_id != speaker
                            && service.context(turn, &handoff.target_bot_id).is_ok();
                        service
                            .append_turn_event(
                                turn,
                                GroupEventKind::Handoff,
                                &speaker,
                                json!({
                                    "targetBotId":handoff.target_bot_id,"reason":handoff.reason,
                                    "status":if valid { "accepted" } else { "rejected" },
                                }),
                            )
                            .map_err(|error| error.code)?;
                        if valid
                            && !explicit.contains(&handoff.target_bot_id)
                            && !autonomous
                                .iter()
                                .any(|(_, target)| target == &handoff.target_bot_id)
                        {
                            autonomous.push_back((speaker.clone(), handoff.target_bot_id));
                        }
                    }
                }
                TurnEndKind::Yielded | TurnEndKind::QuietSettled { .. } => {
                    service
                        .state(
                            turn,
                            json!({"state":"running","speakerBotId":speaker,"silent":"yield"}),
                        )
                        .map_err(|error| error.code)?;
                }
                TurnEndKind::Failed { code } => {
                    service
                        .state(
                            turn,
                            json!({
                                "state":"running","speakerBotId":speaker,"speakerDiagnostic":code,
                            }),
                        )
                        .map_err(|error| error.code)?;
                    return Err("GROUP_SPEAKER_FAILED");
                }
                _ => return Err("GROUP_SPEAKER_UNSETTLED"),
            }
            self.publish_group(&turn.group_id).await;
        }
        Ok(())
    }

    pub(super) async fn run_group_routine(
        self: &Arc<Self>,
        id: &str,
        run_id: &str,
        prompt: &str,
        page: &Option<(String, u64)>,
        cancel: &CancellationToken,
    ) -> Result<GroupRoutineReply, &'static str> {
        let service = GroupChatOrchestrator::new(&self.data_home);
        let turn = {
            let mut active = self
                .groups
                .0
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            service
                .admit(SendGroupChat {
                    group_chat_id: id.into(),
                    operation_id: format!("routine:{run_id}"),
                    input_id: format!("routine:{run_id}"),
                    text: prompt.into(),
                    mentions: Vec::new(),
                    attachments: Vec::new(),
                    on_busy: GroupBusyPolicy::Reject,
                    correction: None,
                    answer_to: None,
                })
                .map_err(|error| error.code)?;
            let turn = service
                .claim(id)
                .map_err(|error| error.code)?
                .ok_or("GROUP_TURN_IN_FLIGHT")?;
            active.insert(
                id.into(),
                ActiveGroup {
                    turn: turn.clone(),
                    cancel: cancel.clone(),
                    speaker: cancel.child_token(),
                    speaker_id: None,
                },
            );
            turn
        };
        self.publish_group(id).await;
        let result = self
            .drive_group_turn(&service, &turn, cancel, Some(page))
            .await;
        let state = if cancel.is_cancelled() {
            "cancelled"
        } else if result.is_ok() {
            "completed"
        } else {
            "failed"
        };
        {
            let mut active = self
                .groups
                .0
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let committed =
                service.state(&turn, json!({"state":state,"code":result.as_ref().err()}));
            active.remove(id);
            committed.map_err(|error| error.code)?;
        }
        self.publish_group(id).await;
        self.wake_group(id.into());
        result?;
        let window = service
            .window(id, None, None, 100)
            .map_err(|error| error.code)?;
        let message = window.events.into_iter().rev().find(|event| {
            event.kind == GroupEventKind::BotMessage
                && event.turn_id.as_ref() == Some(&turn.turn_id)
        });
        Ok(GroupRoutineReply {
            text: message
                .as_ref()
                .and_then(|event| event.payload["text"].as_str())
                .map(str::to_owned),
            message_id: message.and_then(|event| event.message_id),
        })
    }
}

fn split_handoff(text: &str) -> (&str, Option<Handoff>) {
    let last = text
        .rsplit_once('\n')
        .map_or(("", text), |(before, after)| (before, after));
    match serde_json::from_str::<HandoffLine>(last.1) {
        Ok(line)
            if !line.group_handoff.reason.trim().is_empty()
                && line.group_handoff.reason.chars().count() <= 512 =>
        {
            (last.0, Some(line.group_handoff))
        }
        _ => (text, None),
    }
}
