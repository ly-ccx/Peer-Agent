use super::*;

#[derive(Clone)]
pub struct GroupTurn {
    pub initiator: Option<String>,
    pub max_hops: usize,
    registrations: Value,
    pub group_id: String,
    pub turn_id: String,
    pub generation: String,
    pub input_seq: u64,
    pub input_message_id: String,
    pub text: String,
    pub route: Vec<String>,
    attachments: Vec<GroupAttachmentRef>,
}

impl GroupChatOrchestrator {
    pub fn has_public_message(&self, group: &str, message: &str) -> Result<bool> {
        self.store.transact(group, false, |journal| {
            let mut found = false;
            journal.visit(|event| {
                found |= matches!(
                    event.kind,
                    GroupEventKind::UserInput | GroupEventKind::BotMessage
                ) && event.message_id.as_deref() == Some(message)
                    && event.payload["text"].is_string();
                Ok(())
            })?;
            Ok(found)
        })
    }
    pub fn recover(&self) -> Result<Vec<String>> {
        let mut pending = Vec::new();
        for id in self.store.ids()? {
            let ready = self.store.transact(&id, false, |journal| -> Result<bool> {
                let activity = observe(journal, None, None)?.0;
                if let Some(turn) = &activity.turn_id
                    && activity.state.as_deref() != Some("accepted")
                {
                    turn_event(
                        journal,
                        turn,
                        json!({"state":"unknown","code":"GROUP_INTERRUPTED"}),
                    )?;
                    return Ok(activity.queued_seq.is_some());
                }
                Ok(activity.busy())
            });
            match ready {
                Ok(true) => pending.push(id),
                Err(error) if error.code != StoreError::NotFound.code() => return Err(error),
                _ => {}
            }
        }
        Ok(pending)
    }

    pub fn claim(&self, id: &str) -> Result<Option<GroupTurn>> {
        self.store.transact(id, false, |journal| {
            let activity = observe(journal, None, None)?.0;
            let (turn_id, input_seq) = match (
                activity.turn_id,
                activity.state.as_deref(),
                activity.queued_seq,
            ) {
                (Some(turn), Some("accepted"), _) => (turn, activity.input_seq),
                (None, _, Some(seq)) => {
                    let turn = Uuid::new_v4().to_string();
                    turn_event(journal, &turn, json!({"state":"accepted","inputSeq":seq}))?;
                    (turn, seq)
                }
                _ => return Ok(None),
            };
            let input = journal
                .event(input_seq)?
                .ok_or(StoreError::HistoryCorrupt)?;
            let generation = Uuid::new_v4().to_string();
            let route = serde_json::from_value(input.payload["route"].clone())
                .map_err(|_| StoreError::HistoryCorrupt)?;
            let attachments = input
                .payload
                .get("attachments")
                .map(|value| serde_json::from_value(value.clone()))
                .transpose()
                .map_err(|_| StoreError::HistoryCorrupt)?
                .unwrap_or_default();
            let text = input.payload["text"]
                .as_str()
                .ok_or(StoreError::HistoryCorrupt)?
                .to_owned();
            turn_event(
                journal,
                &turn_id,
                json!({"state":"running","generation":generation,"inputSeq":input_seq}),
            )?;
            Ok(Some(GroupTurn {
                initiator: input.author_bot_id,
                max_hops: input.payload["triggerRef"]["hops"].as_u64().unwrap_or(8) as usize,
                registrations: input.payload["registrations"].clone(),
                group_id: id.into(),
                turn_id,
                generation,
                input_seq,
                input_message_id: input.message_id.ok_or(StoreError::HistoryCorrupt)?,
                text,
                route,
                attachments,
            }))
        })
    }

    pub fn speaker_attachments(&self, turn: &GroupTurn, speaker: &str) -> Result<Vec<Value>> {
        turn.attachments
            .iter()
            .filter(|reference| reference.workspace_id == speaker)
            .map(|reference| self.resolve_attachment(reference))
            .collect()
    }

    pub fn cancel_without_speaker(&self, id: &str, turn: &str, scope: &str) -> Result<Value> {
        self.store.transact(id, false, |journal| {
            let activity = observe(journal, None, None)?.0;
            if activity.turn_id.as_deref() == Some(turn) {
                if activity.state.as_deref() == Some("accepted") && scope == "turn" {
                    turn_event(journal, turn, json!({"state":"cancelling","scope":scope}))?;
                    turn_event(journal, turn, json!({"state":"cancelled","scope":scope}))?;
                    return Ok(json!({"ok":true,"turnId":turn,"status":"cancelled"}));
                }
                return Err(ProjectError::code("GROUP_SPEAKER_NOT_ACTIVE"));
            }
            let mut terminal = None;
            journal.visit(|event| {
                if event.turn_id.as_deref() == Some(turn)
                    && event.kind == GroupEventKind::TurnState
                    && let Some(state @ ("completed" | "failed" | "cancelled" | "unknown")) =
                        event.payload["state"].as_str()
                {
                    terminal = Some(state.to_owned());
                }
                Ok(())
            })?;
            let status = terminal.ok_or_else(|| ProjectError::code("GROUP_TURN_NOT_ACTIVE"))?;
            Ok(json!({"ok":true,"turnId":turn,"status":status}))
        })
    }

    pub fn context(&self, turn: &GroupTurn, speaker: &str) -> Result<Value> {
        self.store.transact(&turn.group_id, false, |journal| {
            verify_claim(journal, turn)?;
            let snapshot = journal.snapshot().ok_or(StoreError::NotFound)?;
            let members: Vec<_> = snapshot
                .meta
                .member_bot_ids
                .iter()
                .filter_map(|id| self.profile(id))
                .collect();
            if members.len() < 2 || !members.iter().any(|member| member.workspace_id == speaker) {
                return Err(ProjectError::code("INVALID_GROUP_MEMBERS"));
            }
            let mut messages = Vec::new();
            let mut bytes = 0;
            let mut seq = snapshot.latest_seq;
            let floor = projection::index(journal)?
                .floor(
                    &self
                        .profile(speaker)
                        .ok_or_else(|| ProjectError::code("NOT_FOUND"))?,
                )?
                .max(snapshot.boundary_seq);
            self.verify_participants(turn, speaker)?;
            while seq > floor && messages.len() < 40 {
                let event = journal.event(seq)?.ok_or(StoreError::HistoryCorrupt)?;
                seq -= 1;
                if event.seq == turn.input_seq
                    || !matches!(
                        event.kind,
                        GroupEventKind::UserInput
                            | GroupEventKind::BotMessage
                            | GroupEventKind::Handoff
                            | GroupEventKind::TurnState
                    )
                    || event.kind == GroupEventKind::UserInput && event.seq > turn.input_seq
                {
                    continue;
                }
                let Some(text) = (match event.kind {
                    GroupEventKind::Handoff => event.payload["reason"].as_str(),
                    GroupEventKind::TurnState if event.payload["state"] == "waiting_input" => {
                        event.payload["question"]["text"].as_str()
                    }
                    GroupEventKind::TurnState => None,
                    _ => event.payload["text"].as_str(),
                }) else {
                    continue;
                };
                let author = event
                    .author_bot_id
                    .as_deref()
                    .or_else(|| event.payload["speakerBotId"].as_str());
                let name = event.payload["authorName"]
                    .as_str()
                    .or_else(|| {
                        members
                            .iter()
                            .find(|member| Some(member.workspace_id.as_str()) == author)
                            .map(|member| member.display_name.as_str())
                    })
                    .unwrap_or("User");
                let row = json!({"messageId":event.message_id,"authorBotId":author,
                    "kind":event.kind,
                    "content":format!("[Speaker: {name}] {text}")});
                bytes += row.to_string().len();
                if bytes > 16 * 1024 {
                    break;
                }
                messages.push(row);
            }
            messages.reverse();
            Ok(json!({"members":roster(&members),"messages":messages,"speakerBotId":speaker}))
        })
    }

    pub fn take_answer(&self, turn: &GroupTurn, question: &str) -> Result<Option<GroupTurn>> {
        self.store.transact(&turn.group_id, false, |journal| {
            verify_claim(journal, turn)?;
            let activity = observe(journal, None, None)?.0;
            let Some(seq) = activity.answer_seq.filter(|_| {
                activity.state.as_deref() == Some("waiting_input")
                    && activity.question_id.as_deref() == Some(question)
            }) else {
                return Ok(None);
            };
            let input = journal.event(seq)?.ok_or(StoreError::HistoryCorrupt)?;
            let mut next = turn.clone();
            next.input_seq = seq;
            next.text = input.payload["text"]
                .as_str()
                .ok_or(StoreError::HistoryCorrupt)?
                .to_owned();
            next.attachments = serde_json::from_value(input.payload["attachments"].clone())
                .map_err(|_| StoreError::HistoryCorrupt)?;
            turn_event(
                journal,
                &turn.turn_id,
                json!({"state":"running","answerSeq":seq}),
            )?;
            Ok(Some(next))
        })
    }

    pub fn admits_matter_source(&self, group: &str, message: &str, workspace: &str) -> bool {
        self.store
            .transact(group, false, |journal| -> Result<bool> {
                let Some(snapshot) = journal.snapshot() else {
                    return Ok(false);
                };
                if !snapshot
                    .meta
                    .member_bot_ids
                    .iter()
                    .any(|id| id == workspace)
                    || self.profile(workspace).is_none()
                {
                    return Ok(false);
                }
                let mut found = false;
                journal.visit(|event| {
                    found |= event.kind == GroupEventKind::UserInput
                        && event.message_id.as_deref() == Some(message);
                    Ok(())
                })?;
                Ok(found)
            })
            .unwrap_or(false)
    }

    pub fn state(&self, turn: &GroupTurn, payload: Value) -> Result<()> {
        self.store.transact(&turn.group_id, false, |journal| {
            verify_claim(journal, turn)?;
            turn_event(journal, &turn.turn_id, payload)?;
            Ok(())
        })
    }

    fn verify_participants(&self, turn: &GroupTurn, speaker: &str) -> Result<()> {
        if let Some(from) = &turn.initiator {
            for id in [from.as_str(), speaker] {
                if self
                    .profile(id)
                    .and_then(|p| p.registration_id)
                    .as_deref()
                    .is_none_or(|r| Some(r) != turn.registrations[id].as_str())
                {
                    return Err(ProjectError::code("INVALID_GROUP_MEMBERS"));
                }
            }
        }
        Ok(())
    }
    pub fn append_turn_event(
        &self,
        turn: &GroupTurn,
        kind: GroupEventKind,
        speaker: &str,
        mut payload: Value,
    ) -> Result<()> {
        self.store.transact(&turn.group_id, false, |journal| {
            verify_claim(journal, turn)?;
            self.verify_participants(turn, speaker)?;
            if turn.initiator.is_some()
                && payload["text"]
                    .as_str()
                    .is_some_and(|s| !projection::public(s))
            {
                return Err(ProjectError::code("PERMISSION_DENIED"));
            }
            let is_message = kind == GroupEventKind::BotMessage;
            if is_message {
                let profile = self
                    .profile(speaker)
                    .ok_or_else(|| ProjectError::code("INVALID_GROUP_MEMBERS"))?;
                payload["authorName"] = json!(profile.display_name);
            }
            journal.append(GroupEventDraft {
                turn_id: Some(turn.turn_id.clone()),
                author_kind: if is_message {
                    GroupAuthorKind::Bot
                } else {
                    GroupAuthorKind::System
                },
                author_bot_id: Some(speaker.into()),
                message_id: is_message.then(|| Uuid::new_v4().to_string()),
                at: now_iso(),
                kind,
                payload,
            })?;
            Ok(())
        })
    }
}

fn turn_event(journal: &mut GroupJournal, turn: &str, payload: Value) -> Result<GroupEvent> {
    let mut event = GroupEventDraft::system(now_iso(), GroupEventKind::TurnState, payload);
    event.turn_id = Some(turn.into());
    Ok(journal.append(event)?)
}

fn verify_claim(journal: &GroupJournal, turn: &GroupTurn) -> Result<()> {
    let activity = observe(journal, None, None)?.0;
    if activity.turn_id.as_deref() != Some(&turn.turn_id)
        || activity.generation.as_deref() != Some(&turn.generation)
    {
        return Err(ProjectError::code("STALE_GROUP_GENERATION"));
    }
    Ok(())
}

#[cfg(test)]
mod recovery_tests {
    use super::*;

    #[test]
    fn restart_signals_queued_input_and_claims_it_once_after_unknown() {
        let home = tempfile::tempdir().unwrap();
        let service = GroupChatOrchestrator::new(home.path());
        let members = [Uuid::new_v4().to_string(), Uuid::new_v4().to_string()];
        for id in &members {
            service
                .profiles
                .create(&crate::profile::CreateBotProfile {
                    workspace_id: id,
                    display_name: id,
                    managed: false,
                    agent_conversation_id: id,
                    avatar_salt: id,
                })
                .unwrap();
        }
        let created = service
            .create(
                serde_json::from_value(
                    json!({"title":"Test","memberBotIds":members,"operationId":"create"}),
                )
                .unwrap(),
            )
            .unwrap();
        let id = created["meta"]["id"].as_str().unwrap();
        let input = |name: &str| {
            serde_json::from_value(json!({"groupChatId":id,"inputId":name,"operationId":name,"text":name,"onBusy":"queue"})).unwrap()
        };
        service.admit(input("first")).unwrap();
        let first = service.claim(id).unwrap().unwrap();
        let queued = service.admit(input("second")).unwrap();
        assert_eq!(queued["status"], "queued");
        drop(service);
        let restarted = GroupChatOrchestrator::new(home.path());
        assert_eq!(restarted.recover().unwrap(), [id]);
        let second = restarted.claim(id).unwrap().unwrap();
        assert_eq!(second.input_seq, queued["seq"].as_u64().unwrap());
        assert!(restarted.claim(id).unwrap().is_none());
        assert!(
            restarted
                .state(&first, json!({"state":"completed"}))
                .is_err()
        );
        assert!(
            restarted
                .window(id, None, None, 100)
                .unwrap()
                .events
                .iter()
                .any(|e| e.turn_id.as_deref() == Some(&first.turn_id)
                    && e.payload["state"] == "unknown")
        );
        restarted
            .state(&second, json!({"state":"completed"}))
            .unwrap();
        assert_eq!(
            restarted.admit(input("third")).unwrap()["status"],
            "accepted"
        );
    }
}
