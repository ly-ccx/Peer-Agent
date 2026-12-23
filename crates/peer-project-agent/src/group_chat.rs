//! Membership, revision checks, and durable admission for group turns.
use crate::{
    BotProfile, BotProfileStore, ProjectError,
    global_preferences::global_bot_preferences,
    is_valid_input_id, now_iso, sha256_json,
    workspace_index::{self, IndexPage, IndexWindow},
};
use peer_protocol::group_chat::{
    CreateGroupChat, GroupAttachmentRef, GroupAuthorKind, GroupBusyPolicy, GroupChatMeta,
    GroupEvent, GroupEventKind, GroupMention, GroupWindow, ReviseGroupChat, SendGroupChat,
    UpdateGroupChat,
};
use peer_store::{
    StoreError,
    group_chat::{GroupChatStore, GroupCheckpoint, GroupEventDraft, GroupJournal},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};
use uuid::Uuid;

pub(crate) mod control;
mod projection;
pub use control::{GroupListener, hop_limit};
type Result<T> = std::result::Result<T, ProjectError>;

pub struct GroupChatOrchestrator {
    home: PathBuf,
    store: GroupChatStore,
    profiles: BotProfileStore,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupView {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bot_receipt: Option<Value>,
    pub meta: GroupChatMeta,
    pub effective_members: Vec<GroupMember>,
    pub latest_seq: u64,
    pub turn_id: Option<String>,
    pub turn_state: Option<String>,
    pub queued_input_id: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupMember {
    pub bot_id: String,
    pub name: String,
    pub role: &'static str,
    pub workspace_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Activity {
    turn_id: Option<String>,
    queued_input_id: Option<String>,
    queued_seq: Option<u64>,
    input_seq: u64,
    generation: Option<String>,
    state: Option<String>,
    pending_approval: Option<String>,
    question_id: Option<String>,
    answer_seq: Option<u64>,
}

impl Activity {
    fn observe(&mut self, row: &GroupEvent) {
        match (row.kind, row.payload["state"].as_str()) {
            (GroupEventKind::BotMessage, Some("accepted"))
                if row.author_kind == GroupAuthorKind::Bot
                    && row.turn_id.is_some()
                    && row.author_bot_id.is_some()
                    && row.payload["triggerRef"]["directed"] == true
                    && row.payload["route"].as_array().is_some_and(|r| {
                        r.len() == 1 && r[0].as_str() != row.author_bot_id.as_deref()
                    }) =>
            {
                self.turn_id.clone_from(&row.turn_id);
                self.input_seq = row.seq;
                self.state = Some("accepted".into());
            }
            (GroupEventKind::UserInput, Some("accepted")) => {
                self.turn_id.clone_from(&row.turn_id);
                self.input_seq = row.seq;
                self.state = Some("accepted".into());
            }
            (GroupEventKind::UserInput, Some("queued")) => {
                self.queued_input_id = row.payload["inputId"].as_str().map(str::to_owned);
                self.queued_seq = Some(row.seq);
            }
            (GroupEventKind::UserInput, Some("answer")) if row.turn_id == self.turn_id => {
                self.answer_seq = Some(row.seq);
            }
            (GroupEventKind::TurnState, Some("accepted")) => {
                self.queued_input_id = None;
                self.queued_seq = None;
                self.turn_id.clone_from(&row.turn_id);
                self.input_seq = row.payload["inputSeq"].as_u64().unwrap_or_default();
                self.state = Some("accepted".into());
            }
            (GroupEventKind::TurnState, Some("completed" | "failed" | "cancelled" | "unknown"))
                if row.turn_id == self.turn_id =>
            {
                self.turn_id = None;
                self.generation = None;
                self.state = None;
            }
            (GroupEventKind::TurnState, Some(state)) if row.turn_id == self.turn_id => {
                self.state = Some(state.into());
                if state == "waiting_input" {
                    self.question_id = row.payload["question"]["questionId"]
                        .as_str()
                        .map(str::to_owned);
                    self.answer_seq = None;
                }
                if let Some(generation) = row.payload["generation"].as_str() {
                    self.generation = Some(generation.into());
                }
            }
            _ => {}
        }
    }

    fn busy(&self) -> bool {
        self.turn_id.is_some() || self.queued_input_id.is_some()
    }
}

#[derive(Serialize)]
struct Operation {
    key: String,
    fingerprint: String,
}

impl Operation {
    fn new(method: &str, id: &str, request: &impl Serialize) -> Result<Self> {
        if !is_valid_input_id(id) {
            return Err(ProjectError::code("INVALID_OPERATION_ID"));
        }
        Ok(Self {
            key: sha256_json(&json!([method, id])),
            fingerprint: sha256_json(&json!(request)),
        })
    }

    fn replay(&self, row: &GroupEvent) -> Result<Option<Value>> {
        if row.payload["operation"]["key"] != self.key {
            return Ok(None);
        }
        if row.payload["operation"]["fingerprint"] != self.fingerprint {
            return Err(ProjectError::code("OPERATION_ID_CONFLICT"));
        }
        Ok(Some(row.payload["receipt"].clone()))
    }
}

impl GroupChatOrchestrator {
    pub fn new(home: &Path) -> Self {
        Self {
            home: home.to_owned(),
            store: GroupChatStore::new(home),
            profiles: BotProfileStore::new(home),
        }
    }

    fn profile(&self, id: &str) -> Option<BotProfile> {
        self.profiles.read(id).filter(|profile| {
            profile.is_active()
                && (!profile.is_global()
                    || global_bot_preferences(&self.home).is_ok_and(|value| value.visible))
        })
    }

    fn members(&self, ids: &[String]) -> Result<Vec<BotProfile>> {
        if !(2..=6).contains(&ids.len()) {
            return Err(ProjectError::code("GROUP_MEMBER_COUNT"));
        }
        if ids.iter().collect::<HashSet<_>>().len() != ids.len() {
            return Err(ProjectError::code("INVALID_GROUP_MEMBERS"));
        }
        ids.iter()
            .map(|id| {
                self.profile(id)
                    .ok_or_else(|| ProjectError::code("INVALID_GROUP_MEMBERS"))
            })
            .collect()
    }

    pub fn create(&self, request: CreateGroupChat) -> Result<Value> {
        let operation = Operation::new("create", &request.operation_id, &request)?;
        self.store.with_creation_lock(|| {
            for id in self.store.ids()? {
                let replay = self
                    .store
                    .transact(&id, false, |journal| -> Result<Option<Value>> {
                        journal
                            .event(1)?
                            .map_or(Ok(None), |row| operation.replay(&row))
                    });
                match replay {
                    Ok(Some(receipt)) => return Ok(receipt),
                    Err(error) if error.code != StoreError::NotFound.code() => return Err(error),
                    _ => {}
                }
            }
            let members = self.members(&request.member_bot_ids)?;
            let coordinator = choose_coordinator(&members, request.coordinator_bot_id.as_deref())?;
            let description = request.description.unwrap_or_default();
            validate_title(&request.title, &description)?;
            let id = Uuid::new_v4().to_string();
            let now = now_iso();
            let meta = GroupChatMeta {
created_by_bot_id:None,created_by_name:None,
                id: id.clone(),
                title: request.title,
                description,
                member_bot_ids: request.member_bot_ids,
                coordinator_bot_id: coordinator,
                pinned_page_ids: Vec::new(),
                created_at: now.clone(),
                updated_at: now,
                archived: false,
                revision: 1,
            };
            self.store.transact(&id, true, |journal| {
                commit_meta(
                    journal,
                    meta,
                    GroupEventKind::MemberChanged,
                    operation,
                    json!({"members": roster(&members),"registrations":control::registrations(&members), "archivedMembers": []}),
                )
            })
        })
    }

    pub fn get(&self, id: &str) -> Result<GroupView> {
        self.store.transact(id, false, |journal| {
            let snapshot = journal
                .snapshot()
                .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
            let members: Vec<_> = snapshot
                .meta
                .member_bot_ids
                .iter()
                .filter_map(|id| self.profile(id))
                .collect();
            let idx = projection::index(journal)?;
            let (activity, _) = observe_read(journal, None, None)?;
            let bot_receipt = if snapshot.meta.archived {
                None
            } else {
                idx.last_action.clone().filter(|r| {
                    members
                        .iter()
                        .any(|m| r["actorBotId"] == m.workspace_id && idx.floor(m).is_ok())
                })
            };
            Ok(GroupView {
                bot_receipt,
                meta: snapshot.meta.clone(),
                effective_members: roster(&members),
                latest_seq: snapshot.latest_seq,
                turn_id: activity.turn_id,
                turn_state: activity.state,
                queued_input_id: activity.queued_input_id,
            })
        })
    }

    pub fn list(&self, archived: Option<bool>, page: &IndexPage) -> Result<IndexWindow<GroupView>> {
        let mut groups = Vec::new();
        for id in self.store.ids()? {
            match self.get(&id) {
                Ok(group) if archived.is_none_or(|archived| group.meta.archived == archived) => {
                    groups.push(group)
                }
                Err(error) if error.code != StoreError::NotFound.code() => return Err(error),
                _ => {}
            }
        }
        groups.sort_by(|left, right| {
            right
                .meta
                .updated_at
                .cmp(&left.meta.updated_at)
                .then_with(|| left.meta.id.cmp(&right.meta.id))
        });
        workspace_index::window(groups, &archived, page)
    }

    pub fn window(
        &self,
        id: &str,
        before: Option<&str>,
        after: Option<u64>,
        limit: usize,
    ) -> Result<GroupWindow> {
        self.store.transact(id, false, |journal| {
            let mut window = journal.window(before, after, limit)?;
            let snapshot = journal.snapshot().ok_or(StoreError::NotFound)?;
            for event in &mut window.events {
                if let Some(payload) = event.payload.as_object_mut() {
                    for key in [
                        "operation",
                        "receipt",
                        "route",
                        "triggerRef",
                        "openingKey",
                        "registrations",
                    ] {
                        payload.remove(key);
                    }
                    if event.kind == GroupEventKind::BotMessage
                        && event.author_bot_id.as_ref().is_some_and(|id| {
                            !snapshot.meta.member_bot_ids.contains(id) || self.profile(id).is_none()
                        })
                    {
                        payload.insert("authorStatus".into(), json!("archived_member"));
                    }
                }
            }
            Ok(window)
        })
    }

    pub fn update(&self, request: UpdateGroupChat) -> Result<Value> {
        let operation = Operation::new("update", &request.operation_id, &request)?;
        self.mutate(
            &request.group_chat_id,
            request.expected_revision,
            operation,
            |meta| {
                let previous = meta.member_bot_ids.clone();
                let members =
                    self.members(request.patch.member_bot_ids.as_deref().unwrap_or(&previous))?;
                let retained = members
                    .iter()
                    .any(|bot| bot.workspace_id == meta.coordinator_bot_id)
                    .then_some(meta.coordinator_bot_id.as_str());
                meta.coordinator_bot_id = choose_coordinator(
                    &members,
                    request.patch.coordinator_bot_id.as_deref().or(retained),
                )?;
                meta.member_bot_ids = members.iter().map(|bot| bot.workspace_id.clone()).collect();
                if let Some(title) = request.patch.title {
                    meta.title = title;
                }
                if let Some(description) = request.patch.description {
                    meta.description = description;
                }
                validate_title(&meta.title, &meta.description)?;
                let archived_members: Vec<_> = previous
                    .iter()
                    .filter(|id| !meta.member_bot_ids.contains(id))
                    .collect();
                Ok((
                    GroupEventKind::MemberChanged,
                    json!({"members": roster(&members),"registrations":control::registrations(&members), "archivedMembers": archived_members}),
                ))
            },
        )
    }

    pub fn revoke_member(&self, bot_id: &str) -> Result<Vec<String>> {
        if self.profile(bot_id).is_some() {
            return Ok(Vec::new());
        }
        let mut changed = Vec::new();
        for id in self.store.ids()? {
            let result = self.store.transact(&id, false, |journal| -> Result<bool> {
                let mut meta = journal.snapshot().ok_or(StoreError::NotFound)?.meta.clone();
                if !meta.member_bot_ids.iter().any(|id| id == bot_id) {
                    return Ok(false);
                }
                meta.member_bot_ids.retain(|id| id != bot_id);
                let members: Vec<_> = meta
                    .member_bot_ids
                    .iter()
                    .filter_map(|id| self.profile(id))
                    .collect();
                if meta.coordinator_bot_id == bot_id && members.len() >= 2 {
                    meta.coordinator_bot_id = choose_coordinator(&members, None)?;
                }
                meta.revision += 1;
                meta.updated_at = now_iso();
                let name = self
                    .profiles
                    .read(bot_id)
                    .map(|profile| profile.display_name);
                journal.append(GroupEventDraft::system(
                    meta.updated_at.clone(),
                    GroupEventKind::MemberChanged,
                    json!({"meta":meta,"members":roster(&members),"archivedMembers":[{
                        "botId":bot_id,"name":name,"status":"archived_member",
                    }]}),
                ))?;
                Ok(true)
            });
            match result {
                Ok(true) => changed.push(id),
                Err(error) if error.code != StoreError::NotFound.code() => return Err(error),
                _ => {}
            }
        }
        Ok(changed)
    }

    pub fn archive(&self, request: ReviseGroupChat) -> Result<Value> {
        let operation = Operation::new("archive", &request.operation_id, &request)?;
        self.mutate(
            &request.group_chat_id,
            request.expected_revision,
            operation,
            |meta| {
                meta.archived = true;
                Ok((GroupEventKind::MemberChanged, json!({})))
            },
        )
    }

    pub fn new_conversation(&self, request: ReviseGroupChat) -> Result<Value> {
        let operation = Operation::new("newConversation", &request.operation_id, &request)?;
        self.mutate(
            &request.group_chat_id,
            request.expected_revision,
            operation,
            |_| Ok((GroupEventKind::ContextBoundary, json!({}))),
        )
    }

    pub fn append_boundary(
        &self,
        request: peer_protocol::group_chat::AppendGroupBoundary,
    ) -> Result<Value> {
        let operation = Operation::new("newConversation", &request.operation_id, &request)?;
        self.mutate(&request.group_chat_id, None, operation, |_| {
            Ok((GroupEventKind::ContextBoundary, json!({})))
        })
    }

    pub fn pin_page(&self, request: peer_protocol::pages::PinPage) -> Result<Value> {
        let group_id = request
            .group_chat_id
            .as_deref()
            .ok_or_else(|| ProjectError::code("INVALID_INPUT"))?;
        let operation = Operation::new("page.pin", &request.operation_id, &request)?;
        let (page, _) = crate::pages::PageService::new(&self.home, None)
            .request("get", json!({"pageId":request.page_id}))
            .map_err(|_| ProjectError::code("NOT_FOUND"))?;
        let owner = page["record"]["ownerBotId"]
            .as_str()
            .ok_or(StoreError::NotFound)?;
        self.store.transact(group_id, false, |journal| {
            let (_, replay) = observe(journal, Some(&operation), None)?;
            if let Some(replay) = replay {
                return Ok(replay);
            }
            let mut meta = journal.snapshot().ok_or(StoreError::NotFound)?.meta.clone();
            if meta.archived {
                return Err(ProjectError::code("GROUP_ARCHIVED"));
            }
            if meta.revision != request.expected_revision {
                return Err(ProjectError::new(
                    "REVISION_CONFLICT",
                    meta.revision.to_string(),
                ));
            }
            if !meta.member_bot_ids.iter().any(|id| id == owner) || self.profile(owner).is_none() {
                return Err(ProjectError::code("NOT_FOUND"));
            }
            meta.pinned_page_ids.retain(|id| id != &request.page_id);
            if request.pinned {
                meta.pinned_page_ids.push(request.page_id.clone());
            }
            meta.revision += 1;
            meta.updated_at = now_iso();
            let receipt =
                json!({"ok":true,"pin":{"pinned":request.pinned,"revision":meta.revision}});
            journal.append(GroupEventDraft::system(
                meta.updated_at.clone(),
                GroupEventKind::PageRef,
                json!({"pageId":request.page_id,"pinned":request.pinned,
                    "meta":meta,"operation":operation,"receipt":receipt}),
            ))?;
            Ok(receipt)
        })
    }

    fn mutate(
        &self,
        id: &str,
        expected: impl Into<Option<u64>>,
        operation: Operation,
        transform: impl FnOnce(&mut GroupChatMeta) -> Result<(GroupEventKind, Value)>,
    ) -> Result<Value> {
        let expected = expected.into();
        self.store.transact(id, false, |journal| {
            let (activity, replay) = observe(journal, Some(&operation), None)?;
            if let Some(replay) = replay {
                return Ok(replay);
            }
            if activity.busy() {
                return Err(ProjectError::code("GROUP_TURN_IN_FLIGHT"));
            }
            let mut meta = journal
                .snapshot()
                .ok_or_else(|| ProjectError::code("NOT_FOUND"))?
                .meta
                .clone();
            if expected.is_some_and(|r| meta.revision != r) {
                return Err(ProjectError::new(
                    "REVISION_CONFLICT",
                    meta.revision.to_string(),
                ));
            }
            if meta.archived {
                return Err(ProjectError::code("GROUP_ARCHIVED"));
            }
            let (kind, payload) = transform(&mut meta)?;
            commit_meta(journal, meta, kind, operation, payload)
        })
    }

    pub fn admit(&self, request: SendGroupChat) -> Result<Value> {
        let operation = Operation::new("send", &request.operation_id, &request)?;
        if !is_valid_input_id(&request.input_id)
            || request.text.trim().is_empty()
            || request.text.len() > 64 * 1024
        {
            return Err(ProjectError::code("INVALID_GROUP_INPUT"));
        }
        self.store.transact(&request.group_chat_id, false, |journal| {
            let (activity, replay) = observe(journal, Some(&operation), Some(&request.input_id))?;
            if let Some(replay) = replay { return Ok(replay); }
            if let Some(correction) = &request.correction {
                if activity.turn_id.as_deref() != Some(&correction.turn_id)
                    || activity.state.as_deref() != Some("waiting_approval")
                {
                    return Err(ProjectError::code("GROUP_APPROVAL_NOT_PENDING"));
                }
                let mut pending = None;
                journal.visit(|row| {
                    if row.kind == GroupEventKind::ApprovalRef && row.turn_id.as_deref() == Some(&correction.turn_id) {
                        pending = row.payload["approvalId"].as_str().map(str::to_owned);
                    }
                    Ok(())
                })?;
                if pending.as_deref() != Some(&correction.approval_id) {
                    return Err(ProjectError::code("GROUP_APPROVAL_NOT_PENDING"));
                }
            }
            let snapshot = journal.snapshot().ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
            if snapshot.meta.archived { return Err(ProjectError::code("GROUP_ARCHIVED")); }
            let members: Vec<_> = snapshot.meta.member_bot_ids.iter().filter_map(|id| self.profile(id)).collect();
            if members.len() < 2 { return Err(ProjectError::code("GROUP_MEMBER_COUNT")); }
            if request.attachments.len() > crate::attachments::INPUT_ATTACHMENT_LIMIT
                || request.attachments.iter().collect::<HashSet<_>>().len() != request.attachments.len()
            {
                return Err(ProjectError::code("INVALID_GROUP_ATTACHMENTS"));
            }
            for reference in &request.attachments {
                if !members.iter().any(|member| member.workspace_id == reference.workspace_id) {
                    return Err(ProjectError::code("GROUP_ATTACHMENT_UNAVAILABLE"));
                }
                self.resolve_attachment(reference)?;
            }
            if let Some(answer) = &request.answer_to {
                if request.correction.is_some() || !request.mentions.is_empty()
                    || activity.turn_id.as_deref() != Some(answer.turn_id.as_str())
                    || activity.state.as_deref() != Some("waiting_input")
                    || activity.question_id.as_deref() != Some(answer.question_id.as_str())
                    || activity.answer_seq.is_some()
                {
                    return Err(ProjectError::code("GROUP_QUESTION_NOT_PENDING"));
                }
                let message_id = Uuid::new_v4().to_string();
                let receipt = json!({"ok":true,"inputId":request.input_id,"turnId":answer.turn_id,
                    "messageId":message_id,"status":"accepted","seq":snapshot.latest_seq+1});
                journal.append(GroupEventDraft {
                    at:now_iso(),kind:GroupEventKind::UserInput,author_kind:GroupAuthorKind::User,
                    author_bot_id:None,turn_id:Some(answer.turn_id.clone()),message_id:Some(message_id),
                    payload:json!({"text":request.text,"state":"answer","questionId":answer.question_id,
                        "attachments":request.attachments,"inputId":request.input_id,"operation":operation,"receipt":receipt}),
                })?;
                return Ok(receipt);
            }
            let mut route = mention_route(&members, &request.mentions, &request.text)?;
            if route.is_empty() {
                let existing = members.iter().any(|member| member.workspace_id == snapshot.meta.coordinator_bot_id)
                    .then_some(snapshot.meta.coordinator_bot_id.as_str());
                route.push(choose_coordinator(&members, existing)?);
            }
            let busy = activity.busy();
            if busy && (request.on_busy != GroupBusyPolicy::Queue && request.correction.is_none()
                || activity.queued_input_id.is_some()) {
                return Err(ProjectError::code("GROUP_TURN_IN_FLIGHT"));
            }
            let message_id = Uuid::new_v4().to_string();
            let turn_id = (!busy).then(|| Uuid::new_v4().to_string());
            let status = if busy { "queued" } else { "accepted" };
            let receipt = json!({"ok":true, "seq":snapshot.latest_seq + 1, "messageId":message_id,
                "inputId":request.input_id, "turnId":turn_id, "status":status});
            journal.append(GroupEventDraft {
                at: now_iso(), kind: GroupEventKind::UserInput, author_kind: GroupAuthorKind::User,
                author_bot_id: None, turn_id, message_id: Some(message_id),
                payload: json!({"text":request.text, "mentions":request.mentions, "attachments":request.attachments, "state":status, "route":route,
                    "correctsApprovalId":request.correction.as_ref().map(|correction| &correction.approval_id),
                    "inputId":request.input_id, "operation":operation, "receipt":receipt}),
            })?;
            Ok(receipt)
        })
    }

    fn resolve_attachment(&self, reference: &GroupAttachmentRef) -> Result<Value> {
        let unavailable = || ProjectError::code("GROUP_ATTACHMENT_UNAVAILABLE");
        let message = crate::BotDirectory::new(&self.home)
            .committed_bot_message(&reference.workspace_id, None, &reference.message_id)
            .map_err(|_| unavailable())?;
        if message["role"] != "user" || message["kind"] != "user_input" {
            return Err(unavailable());
        }
        crate::attachments::attachments_from_messages_persisted(
            &[message],
            std::slice::from_ref(&reference.message_id),
        )?
        .into_iter()
        .find(|item| item["id"] == reference.attachment_id && item["sourceKind"] == "user_upload")
        .ok_or_else(unavailable)
    }
}

#[derive(Default)]
struct Observation {
    activity: Activity,
    operations: HashMap<String, (u64, Value, Value)>,
    inputs: HashMap<String, u64>,
    approvals: HashMap<String, Value>,
}

impl Observation {
    fn apply(&mut self, row: GroupEvent) {
        self.activity.observe(&row);
        if let Some(key) = row.payload["operation"]["key"].as_str() {
            self.operations.entry(key.into()).or_insert_with(|| {
                (
                    row.seq,
                    row.payload["operation"]["fingerprint"].clone(),
                    row.payload["receipt"].clone(),
                )
            });
        }
        if row.kind == GroupEventKind::UserInput
            && let Some(key) = row.payload["inputId"].as_str()
        {
            self.inputs.entry(key.into()).or_insert(row.seq);
        }
        if row.kind == GroupEventKind::ApprovalRef
            && let Some(turn) = row.turn_id
        {
            self.approvals
                .insert(turn, row.payload["approvalId"].clone());
        }
    }
    fn replay(&self, operation: Option<&Operation>, input: Option<&str>) -> Result<Option<Value>> {
        let found = operation.and_then(|op| self.operations.get(&op.key));
        if input
            .and_then(|key| self.inputs.get(key))
            .is_some_and(|seq| found.is_none_or(|(first, _, _)| seq < first))
        {
            return Err(ProjectError::code("OPERATION_ID_CONFLICT"));
        }
        match (operation, found) {
            (Some(op), Some((_, fingerprint, receipt))) if fingerprint == &op.fingerprint => {
                Ok(Some(receipt.clone()))
            }
            (_, Some(_)) => Err(ProjectError::code("OPERATION_ID_CONFLICT")),
            _ => Ok(None),
        }
    }
}

fn observe(
    journal: &GroupJournal,
    operation: Option<&Operation>,
    input: Option<&str>,
) -> Result<(Activity, Option<Value>)> {
    let mut activity = Activity::default();
    let mut replay = Ok(None);
    journal.visit(|row| {
        activity.observe(&row);
        if replay.as_ref().is_ok_and(Option::is_none) {
            if let Some(operation) = operation {
                replay = operation.replay(&row);
            }
            if input.is_some_and(|input| {
                row.kind == GroupEventKind::UserInput && row.payload["inputId"] == input
            }) && replay.as_ref().is_ok_and(Option::is_none)
            {
                replay = Err(ProjectError::code("OPERATION_ID_CONFLICT"));
            }
        }
        Ok(())
    })?;
    Ok((activity, replay?))
}

fn observe_full(
    journal: &GroupJournal,
    operation: Option<&Operation>,
    input: Option<&str>,
) -> Result<(Activity, Option<Value>)> {
    let (mut activity, replay) = observe(journal, operation, input)?;
    if let Some(turn) = &activity.turn_id {
        journal.visit(|row| {
            if row.kind == GroupEventKind::ApprovalRef && row.turn_id.as_ref() == Some(turn) {
                activity.pending_approval = row.payload["approvalId"].as_str().map(str::to_owned);
            }
            Ok(())
        })?;
    }
    Ok((activity, replay))
}

fn observe_read(
    journal: &GroupJournal,
    operation: Option<&Operation>,
    input: Option<&str>,
) -> Result<(Activity, Option<Value>)> {
    type Cached = (String, (GroupCheckpoint, Observation));
    static CACHE: OnceLock<Mutex<VecDeque<Cached>>> = OnceLock::new();
    let snapshot = journal.snapshot().ok_or(StoreError::NotFound)?;
    if snapshot.latest_seq > 32_768 || journal.committed_bytes()? > 8 * 1024 * 1024 {
        return observe_full(journal, operation, input);
    }
    let id = &snapshot.meta.id;
    let mut cache = CACHE
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prior = cache
        .iter()
        .position(|(key, _)| key == id)
        .and_then(|i| cache.remove(i))
        .map(|(_, v)| v);
    drop(cache);
    let (stamp, observation) = journal.fold_observation(prior, Observation::apply)?;
    let mut activity = observation.activity.clone();
    activity.pending_approval = activity
        .turn_id
        .as_deref()
        .and_then(|id| observation.approvals.get(id))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let result = observation.replay(operation, input);
    if let Some(stamp) = stamp {
        let mut cache = CACHE
            .get()
            .unwrap()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        cache.push_front((id.clone(), (stamp, observation)));
        cache.truncate(8);
    }
    Ok((activity, result?))
}

fn validate_title(title: &str, description: &str) -> Result<()> {
    if title.trim().is_empty() || title.chars().count() > 80 || description.chars().count() > 512 {
        return Err(ProjectError::code("INVALID_GROUP_METADATA"));
    }
    Ok(())
}

fn roster(profiles: &[BotProfile]) -> Vec<GroupMember> {
    profiles
        .iter()
        .map(|p| GroupMember {
            bot_id: p.workspace_id.clone(),
            name: p.display_name.clone(),
            role: if p.is_global() {
                "peer"
            } else {
                "project_agent"
            },
            workspace_id: (!p.is_global()).then(|| p.workspace_id.clone()),
        })
        .collect()
}

fn choose_coordinator(profiles: &[BotProfile], explicit: Option<&str>) -> Result<String> {
    let chosen = if let Some(id) = explicit {
        profiles.iter().find(|profile| profile.workspace_id == id)
    } else {
        profiles
            .iter()
            .find(|profile| profile.is_global())
            .or_else(|| profiles.first())
    };
    chosen
        .map(|profile| profile.workspace_id.clone())
        .ok_or_else(|| ProjectError::code("INVALID_GROUP_MEMBERS"))
}

fn commit_meta(
    journal: &mut GroupJournal,
    mut meta: GroupChatMeta,
    kind: GroupEventKind,
    operation: Operation,
    mut payload: Value,
) -> Result<Value> {
    let seq = journal.snapshot().map_or(1, |snapshot| {
        meta.revision += 1;
        meta.updated_at = now_iso();
        snapshot.latest_seq + 1
    });
    let receipt = if kind == GroupEventKind::ContextBoundary {
        let boundary = Uuid::new_v4().to_string();
        payload["boundaryId"] = json!(boundary);
        json!({"ok":true, "boundaryId": boundary, "seq":seq, "revision":meta.revision})
    } else {
        json!({"ok":true, "meta":meta})
    };
    payload["meta"] = json!(meta);
    payload["operation"] = json!(operation);
    payload["receipt"] = receipt.clone();
    journal.append(GroupEventDraft::system(meta.updated_at, kind, payload))?;
    Ok(receipt)
}

fn mention_route(
    profiles: &[BotProfile],
    mentions: &[GroupMention],
    text: &str,
) -> Result<Vec<String>> {
    let mut sorted: Vec<_> = mentions.iter().collect();
    sorted.sort_by_key(|mention| mention.start);
    let ranges: HashSet<_> = std::iter::once(0)
        .chain(text.chars().scan(0, |offset, point| {
            *offset += point.len_utf16();
            Some(*offset)
        }))
        .collect();
    let mut end = 0;
    let mut seen = HashSet::new();
    let mut route = Vec::new();
    for mention in sorted {
        if mention.start < end
            || mention.end <= mention.start
            || !ranges.contains(&mention.start)
            || !ranges.contains(&mention.end)
            || !profiles
                .iter()
                .any(|profile| profile.workspace_id == mention.bot_id)
        {
            return Err(ProjectError::new(
                "INVALID_GROUP_MENTION",
                format!(
                    "Invalid mention. Available members: {}.",
                    profiles
                        .iter()
                        .map(|profile| profile.display_name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ));
        }
        end = mention.end;
        if seen.insert(&mention.bot_id) {
            route.push(mention.bot_id.clone());
        }
    }
    Ok(route)
}

mod execution;
pub use execution::GroupTurn;

#[cfg(test)]
mod property_mentions;

#[cfg(test)]
mod checkpoint_tests {
    use super::*;
    use std::{fs, io::Write, time::Instant};

    #[test]
    fn shadow_group_observation_checkpoint() {
        let root = tempfile::tempdir().unwrap();
        let service = GroupChatOrchestrator::new(root.path());
        let id = Uuid::new_v4().to_string();
        let dir = root.path().join("group-chats").join(&id);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("events.jsonl");
        let mut log = fs::File::create(&path).unwrap();
        let at = "2026-12-03T00:00:00Z";
        let meta = json!({"id":id,"title":"shadow","description":"","memberBotIds":["a","b"],"coordinatorBotId":"a","pinnedPageIds":[],"createdAt":at,"updatedAt":at,"archived":false,"revision":1});
        for seq in 1..=2000 {
            let (kind, payload) = match seq {
                1 => (GroupEventKind::MemberChanged, json!({"meta":meta})),
                2 => (
                    GroupEventKind::UserInput,
                    json!({"operation":{"key":"send","fingerprint":"v1"},"inputId":"i","state":"accepted","receipt":{"seq":2}}),
                ),
                3 => (
                    GroupEventKind::TurnState,
                    json!({"state":"waiting_approval"}),
                ),
                _ => (
                    GroupEventKind::ApprovalRef,
                    json!({"approvalId":format!("a{seq}")}),
                ),
            };
            writeln!(log,"{}",json!({"groupId":id,"seq":seq,"eventId":seq.to_string(),"turnId":"t","authorKind":"system","at":at,"type":kind,"payload":payload})).unwrap();
        }
        drop(log);
        let check = |journal: &GroupJournal| -> Result<()> {
            for (key, fingerprint, input) in [
                ("send", "v1", Some("i")),
                ("send", "v2", None),
                ("other", "v1", Some("i")),
                ("other", "v1", None),
            ] {
                let op = Operation {
                    key: key.into(),
                    fingerprint: fingerprint.into(),
                };
                assert_eq!(
                    observe_full(journal, Some(&op), input).map_err(|e| e.code),
                    observe_read(journal, Some(&op), input).map_err(|e| e.code)
                );
            }
            Ok(())
        };
        service
            .store
            .transact(&id, false, |journal| -> Result<()> {
                let t = Instant::now();
                let _ = observe(journal, None, None)?;
                let full = t.elapsed();
                let original = observe_full(journal, None, None)?;
                let t = Instant::now();
                assert_eq!(observe_read(journal, None, None)?, original);
                let cold = t.elapsed();
                let t = Instant::now();
                for _ in 0..30 {
                    assert_eq!(observe_read(journal, None, None)?, original);
                }
                let warm = t.elapsed() / 30;
                eprintln!("group N=2000 full={full:?} cold={cold:?} warm={warm:?}");
                check(journal)?;
                journal.append(GroupEventDraft::system(
                    at.into(),
                    GroupEventKind::TurnState,
                    json!({"state":"completed"}),
                ))?;
                check(journal)
            })
            .unwrap();
        for member in ["a", "b"] {
            service
                .profiles
                .create(&crate::CreateBotProfile {
                    workspace_id: member,
                    display_name: member,
                    managed: false,
                    agent_conversation_id: member,
                    avatar_salt: "",
                })
                .unwrap();
        }
        assert_eq!(service.get(&id).unwrap().effective_members.len(), 2);
        service.profiles.archive("a").unwrap();
        assert_eq!(service.get(&id).unwrap().effective_members.len(), 1);
        let log = fs::read_to_string(&path).unwrap().replace("a2000", "x2000");
        fs::write(&path, &log).unwrap();
        service.store.transact(&id, false, |j| check(j)).unwrap();
        fs::remove_file(dir.join("offsets.bin")).unwrap();
        fs::write(&path, format!("{log}{{")).unwrap();
        service.store.transact(&id, false, |j| check(j)).unwrap();
        let replacement = dir.join("replacement");
        fs::write(&replacement, log.replace("x2000", "z2000")).unwrap();
        fs::rename(&replacement, &path).unwrap();
        service
            .store
            .transact(&id, false, |journal| -> Result<()> {
                check(journal)?;
                let mut meta = journal.snapshot().unwrap().meta.clone();
                meta.archived = true;
                meta.revision += 1;
                journal.append(GroupEventDraft::system(
                    at.into(),
                    GroupEventKind::MemberChanged,
                    json!({"meta":meta}),
                ))?;
                check(journal)
            })
            .unwrap();
        assert!(service.get(&id).unwrap().meta.archived);
        fs::write(&path, format!("!{}", &log[1..])).unwrap();
        assert!(service.get(&id).is_err());
    }
}
