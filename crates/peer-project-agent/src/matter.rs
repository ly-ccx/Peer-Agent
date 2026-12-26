//! ADR 141 commands and projections. The store provides the writer transaction;
//! all domain validation operates on its current snapshot.

use crate::{is_valid_workspace_id, now_iso};
use peer_protocol::project_matter::{
    MAX_DECISION_OPTIONS, MAX_MATTER_CRITERIA, MatterClosingBlocker, MatterReviewRequest,
    MatterStatus as Status,
};
use peer_store::matter::{
    Activity, MatterCommit, MatterRead, MatterStore, MatterStoreError, MatterVersions, MatterWrite,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{collections::HashSet, path::Path};

mod activity;
#[cfg(test)]
mod adr164_wave_a_tests;
#[cfg(test)]
mod adr164_wave_c_tests;
#[cfg(test)]
mod adr164_wave_d_tests;
#[cfg(test)]
pub(crate) mod cancel_cleanup_tests;
mod candidate_review;
pub(crate) mod decision_gate;
pub(crate) mod finalization;
mod ledger;
pub mod orphan;
pub use ledger::CloseInput;
mod deliverables;
mod execution;
mod file_resources;
#[cfg(test)]
pub(crate) use primitives::auto_submit_external;
pub(crate) mod spec_files;
pub(crate) use spec_files::{
    ensure_matter_delivery, hydrate_worker_output, page_report, record_worker_delivery,
};
mod runtime_handoff;
pub use runtime_handoff::RuntimeHandoffInput;
mod host;
pub use execution::ClaimSession;
pub(crate) use execution::RunBinding;

pub(crate) mod memory;
mod projection;
pub(crate) use projection::matter_run_engine;
mod pull_requests;
mod review;
mod review_source;
pub(crate) use review::result_evidence;
use review_source::ReviewSource;
pub(crate) mod contract;
pub(crate) mod path_lease;
mod primitives;
mod thread;
pub use primitives::LiveDispatch;
pub(crate) use primitives::{
    ExternalDelivery, ResumeChoice, admit_external_run, auto_submit_external_bound,
    beat_external_lease, beat_external_lease_status, cancel_cleanup_flags, external_resume,
    normalize_matter_read_offsets, release_external_lease, remember_external_session,
};
pub(crate) mod tools;
pub(crate) use projection::summarize_run;
pub use projection::{DetailPage, ListPage};
pub use tools::GroupMatterOrigin;

pub const VERSION: u32 = 1;
const MAX_TEXT: usize = 4096;

#[derive(Debug)]
pub enum MatterError {
    Store(MatterStoreError),
    Rejected(&'static str),
    ArtifactTooLarge {
        field: &'static str,
        bytes: u64,
        limit: u64,
    },
    ClosingBlocked(Vec<MatterClosingBlocker>),
    RuntimeRejected(crate::ProjectError),
}

impl From<MatterStoreError> for MatterError {
    fn from(value: MatterStoreError) -> Self {
        Self::Store(value)
    }
}

pub type Result<T> = std::result::Result<T, MatterError>;

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(from = "ConversationThreadWire", into = "ConversationThreadWire")]
pub enum ConversationThreadTarget {
    #[default]
    MainChat,
    Matter(String),
    Direct(String),
}

#[derive(Deserialize, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
enum ConversationThreadWire {
    MainChat,
    Matter { matter_id: String },
    Direct { conversation_id: String },
}

impl From<ConversationThreadWire> for ConversationThreadTarget {
    fn from(wire: ConversationThreadWire) -> Self {
        match wire {
            ConversationThreadWire::MainChat => Self::MainChat,
            ConversationThreadWire::Matter { matter_id } => Self::Matter(matter_id),
            ConversationThreadWire::Direct { conversation_id } => Self::Direct(conversation_id),
        }
    }
}

impl From<ConversationThreadTarget> for ConversationThreadWire {
    fn from(target: ConversationThreadTarget) -> Self {
        match target {
            ConversationThreadTarget::MainChat => Self::MainChat,
            ConversationThreadTarget::Matter(matter_id) => Self::Matter { matter_id },
            ConversationThreadTarget::Direct(conversation_id) => Self::Direct { conversation_id },
        }
    }
}

impl ConversationThreadTarget {
    pub fn is_main(&self) -> bool {
        matches!(self, Self::MainChat)
    }

    pub(crate) fn is_direct(&self) -> bool {
        !matches!(self, Self::Matter(_))
    }

    pub(crate) fn conversation<'a>(&'a self, main: &'a str) -> &'a str {
        match self {
            Self::MainChat => main,
            Self::Matter(id) | Self::Direct(id) => id,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Actor<'a> {
    MainBot(&'a str),
    User,
    Host,
}

impl Actor<'_> {
    fn name(self) -> &'static str {
        match self {
            Self::MainBot(_) => "main_bot",
            Self::User => "user",
            Self::Host => "host",
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(untagged)]
enum DoneMeans {
    Text(String),
    Items(Vec<Criterion>),
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Criterion {
    id: String,
    text: String,
    #[serde(default)]
    status: CriterionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    waiver_receipt_ref: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum CriterionStatus {
    #[default]
    Open,
    Met,
    Waived,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Brief {
    title: String,
    goal: String,
    #[serde(default)]
    constraints: Vec<String>,
    done_means: DoneMeans,
}

impl Brief {
    fn validate(&self) -> Result<()> {
        validate_text(&self.title, 240)?;
        validate_text(&self.goal, MAX_TEXT)?;
        if self.constraints.len() > 16 {
            return Err(invalid());
        }
        for constraint in &self.constraints {
            validate_text(constraint, 1000)?;
        }
        match &self.done_means {
            DoneMeans::Text(text) => validate_text(text, 1000),
            DoneMeans::Items(items) => {
                if !(1..=MAX_MATTER_CRITERIA).contains(&items.len()) {
                    return Err(MatterError::Rejected("EXECUTION_CRITERIA_LIMIT"));
                }
                let mut ids = HashSet::new();
                for item in items {
                    validate_key(&item.id)?;
                    validate_text(&item.text, 1000)?;
                    if !ids.insert(&item.id)
                        || ((item.status == CriterionStatus::Waived)
                            != item.waiver_receipt_ref.is_some())
                    {
                        return Err(invalid());
                    }
                }
                Ok(())
            }
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Waiting {
    reason: String,
    source: WakeSource,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WakeSource {
    kind: WakeKind,
    r#ref: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum WakeKind {
    PrCiWatch,
    Timer,
    ObjectiveWatch,
    UserDecision,
    HostApproval,
    WorkerCoordination,
    External,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DecisionDraft {
    context: String,
    question: String,
    options: Vec<DecisionOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    approve_done_means: Option<DoneMeans>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DecisionOption {
    id: String,
    label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    summary: Option<String>,
    #[serde(default)]
    recommended: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Update {
    #[serde(default)]
    brief: Option<Brief>,
    #[serde(default)]
    waiting: Option<Waiting>,
    #[serde(default)]
    status: Option<Status>,
    #[serde(default)]
    decision: Option<DecisionDraft>,
    #[serde(default)]
    user_receipt_ref: Option<String>,
    #[serde(default)]
    delivery: Option<DeliveryRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    review: Option<MatterReviewRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    link_pr: Option<peer_protocol::project_matter::MatterPullRequestLink>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeliveryRequest {
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_id: Option<String>,
    pub session_id: Option<String>,
    pub follow_up_epoch: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Answer {
    #[serde(alias = "decisionId")]
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_revision: Option<u64>,
    pub option_id: Option<String>,
    pub text: Option<String>,
}

impl Answer {
    fn fingerprint(&self, id: &str, versions: Option<MatterVersions>) -> Result<Value> {
        match versions {
            Some(cas) => Ok(json!([
                "answer",
                id,
                cas.revision,
                cas.brief_revision,
                self
            ])),
            None if self.decision_revision.is_some_and(|revision| revision > 0)
                && self.option_id.is_some() != self.text.is_some() =>
            {
                Ok(json!(["answer_by_decision_revision", id, self]))
            }
            None => Err(invalid()),
        }
    }
}

pub struct MatterService {
    store: MatterStore,
    home: std::path::PathBuf,
}

pub(super) fn invalid() -> MatterError {
    MatterError::Rejected("INVALID_INPUT")
}

pub(super) fn parse<T: DeserializeOwned>(value: Value) -> Result<T> {
    serde_json::from_value(value).map_err(|_| invalid())
}

const USER_CANCEL_REASON: &str = "用户手动取消";
const USER_REOPEN_REASON: &str = "用户手动重开";

fn validate_text(text: &str, limit: usize) -> Result<()> {
    if text.trim().is_empty()
        || text.len() > limit
        || text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
        || crate::memory::memory_secret_reason(text).is_some()
        || crate::redact_shell_output(text) != text
    {
        return Err(invalid());
    }
    Ok(())
}

fn validate_key(key: &str) -> Result<()> {
    if key.is_empty()
        || key.len() > 160
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_:.".contains(&b))
    {
        return Err(invalid());
    }
    Ok(())
}

fn now() -> String {
    now_iso()
}

fn bump(doc: &mut Value, effective: bool) {
    doc["revision"] = json!(doc["revision"].as_u64().unwrap_or_default() + 1);
    doc["updatedAt"] = json!(now());
    if effective {
        doc["lastEffectiveChangeAt"] = doc["updatedAt"].clone();
    }
}

fn receipt(doc: &Value, activity: &Activity) -> Value {
    json!({
        "ok": true, "version": VERSION, "workspaceId": doc["workspaceId"],
        "matterId": doc["matterId"], "number": doc["number"], "revision": doc["revision"],
        "briefRevision": doc["briefRevision"], "activityId": activity.activity_id, "seq": activity.seq,
        "status": doc["status"],
        "reviewId": doc["review"]["reviewId"],
    })
}

struct Operation<'a> {
    scope: &'a str,
    id: &'a str,
    actor: Actor<'a>,
    memory_refs: &'a [peer_protocol::memory::MemoryRef],
}

impl Operation<'_> {
    fn record(
        &self,
        tx: &MatterWrite<'_>,
        doc: &Value,
        kind: &str,
        body: &str,
        payload: Value,
    ) -> Result<Activity> {
        let mut payload = payload;
        if payload.is_object() {
            if let Actor::MainBot(source) = self.actor {
                payload["sourceRef"] = source.into();
            }
            if !self.memory_refs.is_empty() {
                payload["memoryRefs"] = json!(self.memory_refs);
            }
        }
        let mut activity = Activity {
            activity_id: uuid::Uuid::new_v4().to_string(),
            seq: 0,
            kind: kind.to_owned(),
            actor_kind: self.actor.name().to_owned(),
            body: body.to_owned(),
            payload,
            operation_id: self.id.to_owned(),
            created_at: now(),
        };
        tx.activity(matter_id(doc)?, &mut activity)?;
        Ok(activity)
    }

    fn create(
        &self,
        tx: &MatterWrite<'_>,
        brief: &Brief,
        origin: Value,
    ) -> Result<(Value, Activity)> {
        brief.validate()?;
        if let DoneMeans::Items(items) = &brief.done_means
            && items
                .iter()
                .any(|item| item.status != CriterionStatus::Open)
        {
            return Err(MatterError::Rejected("UNVERIFIED_CRITERION_STATUS"));
        }
        let id = uuid::Uuid::new_v4().to_string();
        let at = now();
        let mut doc = json!(brief);
        doc["doneMeans"] = normalized_criteria(&brief.done_means);
        doc.as_object_mut().expect("brief object").extend(
            json!({
                "origin": origin, "revision": 1, "briefRevision": 1, "status": "pending",
                "needsYou": false, "needsYouDecision": null, "deliveryHistory": [], "cancelSettling": false,
                "createdAt": at, "updatedAt": at, "lastEffectiveChangeAt": at,
            }).as_object().expect("matter defaults").clone(),
        );
        let doc = tx.create(&id, doc)?;
        let activity = self.record(
            tx,
            &doc,
            "created",
            "",
            json!({"origin": doc["origin"],"targetRevision":1}),
        )?;
        Ok((doc, activity))
    }
}

fn matter_id(doc: &Value) -> Result<&str> {
    doc["matterId"].as_str().ok_or_else(invalid)
}

fn normalize_matter_text(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn matter_anchor(doc: &Value) -> Option<&str> {
    doc["originMessageId"]
        .as_str()
        .filter(|value| !value.is_empty())
        .or_else(|| {
            let origin = &doc["origin"];
            (origin["kind"] == "message")
                .then(|| origin["ref"].as_str())
                .flatten()
        })
}

/// Oldest active Matter whose normalized title and goal match, or whose source anchor and title match.
fn find_duplicate(
    tx: &MatterRead<'_>,
    brief: &Brief,
    source: &str,
    group: Option<&GroupMatterOrigin>,
) -> Result<Option<Value>> {
    duplicate_in(tx.open_matters()?, brief, source, group)
}

fn duplicate_in(
    rows: Vec<Value>,
    brief: &Brief,
    source: &str,
    group: Option<&GroupMatterOrigin>,
) -> Result<Option<Value>> {
    let title = normalize_matter_text(&brief.title);
    let goal = normalize_matter_text(&brief.goal);
    let anchor = group.map(|item| item.message_id.as_str()).unwrap_or(source);
    for doc in rows {
        let same_title = doc["title"]
            .as_str()
            .is_some_and(|value| normalize_matter_text(value) == title);
        let same_goal = doc["goal"]
            .as_str()
            .is_some_and(|value| normalize_matter_text(value) == goal);
        if (same_title && same_goal) || (same_title && matter_anchor(&doc) == Some(anchor)) {
            return Ok(Some(doc));
        }
    }
    Ok(None)
}

fn duplicate_receipt(doc: &Value) -> Value {
    json!({
        "ok": true, "version": VERSION, "workspaceId": doc["workspaceId"],
        "matterId": doc["matterId"], "number": doc["number"], "revision": doc["revision"],
        "briefRevision": doc["briefRevision"], "status": doc["status"],
        "deduplicated": true,
        "message": "Reused the active Matter with the same title and goal.",
    })
}

fn empty_draft(tx: &MatterRead<'_>, doc: &Value) -> Result<bool> {
    let id = matter_id(doc)?;
    let (count, _) = tx.run_summary_signal(id)?;
    let links = doc
        .get("externalLinks")
        .and_then(Value::as_array)
        .is_some_and(|items| !items.is_empty());
    Ok(doc["status"] == "pending"
        && count == 0
        && doc["needsYou"] != true
        && !unresolved_decision(doc)
        && !links
        && !tx.has_matter_claim(id)?
        && !tx.has_unsettled_execution(id)?)
}

fn checked(tx: &MatterRead<'_>, id: &str, versions: MatterVersions) -> Result<Value> {
    let doc = tx.get(id)?;
    MatterWrite::verify(&doc, versions)?;
    Ok(doc)
}

fn require_active(doc: &Value) -> Result<()> {
    if matches!(doc["status"].as_str(), Some("delivered" | "cancelled"))
        || doc["cancelSettling"] == true
    {
        return Err(MatterError::Rejected("MATTER_CLOSED"));
    }
    Ok(())
}

pub(crate) fn is_doc_active(doc: &Value) -> bool {
    require_active(doc).is_ok()
}

/// Returns `(matter_id, brief_revision)` when a plan is bound to a Matter run
/// under the same criteria used by `MatterService::execution_admitted`.
pub(crate) fn bound_matter_ref(plan: &Value) -> Option<(&str, u64)> {
    let origin = &plan["delegationOrigin"];
    let brief_revision = origin["matterBriefRevision"].as_u64()?;
    let matter_id = origin["matterId"].as_str()?;
    Some((matter_id, brief_revision))
}

/// Returns true when a plan belongs to a Matter-managed Run (either bound via
/// `bound_matter_ref` or carrying a non-empty `delegationOrigin.matterId`).
pub(crate) fn is_matter_owned_plan(plan: &Value) -> bool {
    bound_matter_ref(plan).is_some()
        || plan["delegationOrigin"]["matterId"]
            .as_str()
            .is_some_and(|id| !id.trim().is_empty())
}

fn unresolved_decision(doc: &Value) -> bool {
    let decision = &doc["needsYouDecision"];
    decision["requestId"].is_string() && decision["settledAt"].is_null()
}

fn set_state(doc: &mut Value, state: Status, waiting: Option<&Waiting>) -> Result<()> {
    if (state == Status::Waiting) != waiting.is_some() {
        return Err(MatterError::Rejected("WAKE_SOURCE_REQUIRED"));
    }
    if let Some(waiting) = waiting {
        validate_text(&waiting.reason, 1000)?;
        validate_key(&waiting.source.r#ref)?;
        if matches!(waiting.source.kind, WakeKind::UserDecision)
            && doc["needsYouDecision"]["requestId"].as_str() != Some(&waiting.source.r#ref)
        {
            return Err(MatterError::Rejected("WAKE_SOURCE_NOT_FOUND"));
        }
    }
    doc["status"] = json!(state);
    doc["waiting"] = json!(waiting);
    if !waiting.is_some_and(|wait| matches!(wait.source.kind, WakeKind::External)) {
        doc.as_object_mut().ok_or_else(invalid)?.remove("waitingOn");
    }
    Ok(())
}

fn worker_wait_run(doc: &Value) -> Option<&str> {
    let source = &doc["waiting"]["source"];
    (source["kind"] == "worker_coordination")
        .then(|| source["ref"].as_str())
        .flatten()
}

fn activate_run(doc: &mut Value, run: &str) -> Result<()> {
    if doc["status"] != "waiting" || worker_wait_run(doc).is_some_and(|waiting| waiting != run) {
        set_state(doc, Status::InProgress, None)?;
    }
    doc["activeRunId"] = json!(run);
    Ok(())
}

fn current_versions(doc: &Value) -> MatterVersions {
    MatterVersions {
        revision: doc["revision"].as_u64().unwrap_or_default(),
        brief_revision: doc["briefRevision"].as_u64(),
    }
}

impl MatterService {
    #[cfg(test)]
    pub(crate) fn fixture(home: &Path, ws: &str) -> Self {
        use peer_store::{HostIdentity, HostLeaseStore, HostSurface, matter::v10::MatterKernelV10};
        let (profile, _) = crate::BotProfileStore::new(home)
            .create(&crate::profile::CreateBotProfile {
                workspace_id: ws,
                display_name: "Matter fixture",
                managed: false,
                agent_conversation_id: &uuid::Uuid::new_v4().to_string(),
                avatar_salt: "fixture",
            })
            .unwrap();
        let mut k = MatterKernelV10::open_live(home).unwrap();
        k.register_bot(ws, profile.registration_id.as_deref().unwrap())
            .unwrap();
        let lease = HostLeaseStore::new(home);
        let now = chrono::Utc::now().timestamp_millis();
        let host =
            HostIdentity::new("fixture", HostSurface::Tui, std::process::id(), "test").unwrap();
        lease.acquire(ws, &host, now).unwrap();
        let owner = lease.inspect(ws).unwrap().unwrap();
        let state = k.workspace_writer_state(ws).unwrap().unwrap();
        k.acquire_or_renew_workspace_lease(
            ws,
            &owner.host_id,
            Some(state.generation),
            now,
            600_000,
        )
        .unwrap();
        Self::new(home)
    }
    pub fn new(home: &Path) -> Self {
        Self {
            store: MatterStore::new(home)
                .with_registration(|home, w| {
                    crate::BotProfileStore::new(home)
                        .read(w)
                        .filter(|p| p.is_active() && p.workspace_id == w)
                        .and_then(|p| p.registration_id)
                })
                .with_revision_hook(crate::orchestration::revision),
            home: home.to_owned(),
        }
    }

    fn mutate(
        &self,
        op: &Operation<'_>,
        fingerprint: &Value,
        f: impl FnOnce(&MatterWrite<'_>) -> Result<Value>,
    ) -> Result<MatterCommit> {
        if !is_valid_workspace_id(op.scope) {
            return Err(invalid());
        }
        validate_key(op.id)?;
        self.store.mutate(
            op.scope,
            op.id,
            &json!([op.actor.name(), fingerprint]),
            |tx| {
                let result = f(tx)?;
                tx.link_memory(matter_id(&result)?, op.memory_refs)?;
                self.admits_memory(op.memory_refs)?;
                Ok(result)
            },
        )
    }

    pub fn create_user(
        &self,
        scope: &str,
        operation_id: &str,
        brief: Brief,
    ) -> Result<MatterCommit> {
        self.create(scope, operation_id, Actor::User, brief)
    }

    pub(crate) fn create(
        &self,
        scope: &str,
        operation_id: &str,
        actor: Actor<'_>,
        brief: Brief,
    ) -> Result<MatterCommit> {
        let op = Operation {
            scope,
            id: operation_id,
            actor,
            memory_refs: &[],
        };
        self.create_with_operation(&op, brief)
    }

    fn create_with_operation(&self, op: &Operation<'_>, brief: Brief) -> Result<MatterCommit> {
        self.create_with_origin(op, brief, None, None, None)
    }

    pub fn create_with_spec(
        &self,
        scope: &str,
        operation: &str,
        brief: Brief,
        body: &str,
    ) -> Result<MatterCommit> {
        let op = Operation {
            scope,
            id: operation,
            actor: Actor::User,
            memory_refs: &[],
        };
        self.create_with_origin(&op, brief, None, None, Some(body))
    }

    fn create_with_origin(
        &self,
        op: &Operation<'_>,
        brief: Brief,
        origin_chat: Option<String>,
        group_origin: Option<&GroupMatterOrigin>,
        body: Option<&str>,
    ) -> Result<MatterCommit> {
        if let Some(text) = body {
            spec_files::validate_control_spec(text)?;
        }
        let origin = match op.actor {
            Actor::MainBot(source) => {
                validate_key(source)?;
                json!({"kind":"message","ref":source})
            }
            _ => json!({"kind":"explicit_user","ref":op.id}),
        };
        let mut fingerprint = if let Some(group) = group_origin {
            json!(["create", brief, origin, group])
        } else {
            json!(["create", brief, origin])
        };
        if let Some(text) = body {
            fingerprint
                .as_array_mut()
                .unwrap()
                .push(json!(crate::sha256_hex(text.as_bytes())));
        }
        self.mutate(op, &fingerprint, |tx| {
            if let Actor::MainBot(source) = op.actor
                && let Some(existing) = find_duplicate(tx, &brief, source, group_origin)?
            {
                return spec_files::duplicate_spec(tx, &existing, body);
            }
            let (mut doc, activity) = op.create(tx, &brief, origin)?;
            if let (Some(chat), Actor::MainBot(source)) = (origin_chat, op.actor)
                && tx.logical_input_origin(source)?.as_ref() == Some(&chat)
            {
                doc["originChatId"] = json!(chat);
                doc["originMessageId"] = json!(source);
                tx.replace(matter_id(&doc)?, current_versions(&doc), &doc)?;
            }
            if doc["originChatId"].is_string() {
                tx.notify_task(
                    matter_id(&doc)?,
                    &activity.activity_id,
                    &json!({"wakeKind":"matter_created", "sourceMessageId":doc["originMessageId"]}),
                )?;
            }
            if let Some(group) = group_origin {
                doc["originKind"] = json!("group_chat");
                doc["originGroupChatId"] = json!(group.group_id);
                doc["originMessageId"] = json!(group.message_id);
                tx.replace(matter_id(&doc)?, current_versions(&doc), &doc)?;
            }
            let mut result = receipt(&doc, &activity);
            let initial;
            let text = if let Some(text) = body {
                text
            } else {
                initial = spec_files::render_matter_spec(&doc, "");
                &initial
            };
            spec_files::register_spec(&self.home, tx, &doc, text, &mut result)?;
            Ok(result)
        })
    }

    fn publish_committed_spec(&self, scope: &str, commit: &MatterCommit) -> Result<()> {
        let Some(id) = commit.receipt["matterId"].as_str() else {
            return Ok(());
        };
        let doc = self.require_query(scope, peer_store::matter::MatterQuery::get(id))?;
        spec_files::publish_spec(&self.home, scope, &doc, "")?;
        Ok(())
    }

    pub fn update_user(
        &self,
        supervisor: &crate::SessionSupervisor,
        scope: &str,
        operation_id: &str,
        id: &str,
        versions: MatterVersions,
        input: Update,
    ) -> Result<MatterCommit> {
        self.update(
            supervisor,
            Operation {
                scope,
                id: operation_id,
                actor: Actor::User,
                memory_refs: &[],
            },
            id,
            versions,
            input,
        )
    }

    fn update(
        &self,
        supervisor: &crate::SessionSupervisor,
        op: Operation<'_>,
        id: &str,
        versions: MatterVersions,
        input: Update,
    ) -> Result<MatterCommit> {
        let reviewed_delivery = input
            .delivery
            .as_ref()
            .is_some_and(|delivery| delivery.review_id.is_some());
        if (input.review.is_some() || input.link_pr.is_some() || reviewed_delivery)
            && !matches!(op.actor, Actor::MainBot(_))
        {
            return Err(MatterError::Rejected("MAIN_BOT_REVIEW_REQUIRED"));
        }
        if let Some(waiting) = &input.waiting {
            self.verify_wake_source(op.scope, &waiting.source)?;
        }
        if let Some(link) = &input.link_pr {
            if input.brief.is_some()
                || input.waiting.is_some()
                || input.status.is_some()
                || input.decision.is_some()
                || input.user_receipt_ref.is_some()
                || input.delivery.is_some()
                || input.review.is_some()
            {
                return Err(invalid());
            }
            return self.link_pull_request(supervisor, &op, id, versions, link);
        }
        if let Some(review) = &input.review {
            if input.brief.is_some()
                || input.waiting.is_some()
                || input.status.is_some()
                || input.decision.is_some()
                || input.user_receipt_ref.is_some()
                || input.delivery.is_some()
            {
                return Err(invalid());
            }
            return self.save_review(supervisor, &op, id, versions, review);
        }
        if reviewed_delivery
            && (input.status != Some(Status::Delivered)
                || input.brief.is_some()
                || input.decision.is_some()
                || input.waiting.is_some()
                || input.user_receipt_ref.is_some()
                || versions.brief_revision.is_none())
        {
            return Err(invalid());
        }
        let _transition = input
            .delivery
            .as_ref()
            .map(|_| supervisor.transition_lock_for_matter())
            .transpose()?;
        let commit = self.mutate(
            &op,
            &json!([
                "update",
                id,
                versions.revision,
                versions.brief_revision,
                input
            ]),
            |tx| {
                // mutate checks the original operation fingerprint before this
                // point, so a previously committed legacy receipt remains replayable.
                if input.delivery.as_ref().is_some_and(|d| {
                    d.review_id.is_none() && (d.session_id.is_some() || d.follow_up_epoch.is_some())
                }) {
                    return Err(MatterError::Rejected("UPGRADE_REQUIRED"));
                }
                let mut doc = checked(tx, id, versions)?;
                require_active(&doc)?;
                if input.status != Some(Status::Delivered) && tx.has_dispatch_intent(id)? {
                    return Err(MatterError::Rejected("SETTLEMENT_PENDING"));
                }
                let mut last = None;
                if let Some(brief) = &input.brief {
                    if versions.brief_revision.is_none() {
                        return Err(MatterError::Rejected("BRIEF_REVISION_REQUIRED"));
                    }
                    brief.validate()?;
                    let previous: DoneMeans = parse(doc["doneMeans"].clone())?;
                    let old: DoneMeans = parse(normalized_criteria(&previous))?;
                    let incoming: DoneMeans = parse(normalized_criteria(&brief.done_means))?;
                    verify_brief_change(&doc, &old, &incoming, input.user_receipt_ref.as_deref())?;
                    let mut next = json!(brief);
                    next["doneMeans"] = json!(incoming);
                    if normalized_criteria(&old) != next["doneMeans"]
                        && next["doneMeans"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .any(|item| {
                                item["status"] == "met"
                                    && !normalized_criteria(&old)
                                        .as_array()
                                        .into_iter()
                                        .flatten()
                                        .any(|old| old == item)
                            })
                    {
                        return Err(MatterError::Rejected("UNVERIFIED_CRITERION_STATUS"));
                    }
                    let fields = next.as_object().expect("brief object");
                    if fields.iter().any(|(key, value)| doc[key] != *value) {
                        decision_gate::brief_changed(tx, id, &mut doc)?;
                        doc.as_object_mut()
                            .expect("matter object")
                            .extend(fields.clone());
                        reset_verified_criteria(&mut doc);
                        doc["briefRevision"] =
                            json!(doc["briefRevision"].as_u64().unwrap_or_default() + 1);
                        last = Some(op.record(
                            tx,
                            &doc,
                            "brief_updated",
                            "",
                            json!({
                                "brief": brief, "targetRevision":doc["briefRevision"],
                                "userReceiptRef":input.user_receipt_ref,
                            }),
                        )?);
                    }
                }
                if let Some(draft) = &input.decision {
                    if unresolved_decision(&doc) || doc["openGateId"].is_string() {
                        return Err(MatterError::Rejected("DECISION_PENDING"));
                    }
                    let card = prepare_decision(draft, &doc)?;
                    let request = card["requestId"].as_str().ok_or_else(invalid)?.to_owned();
                    doc["needsYouDecision"] = card.clone();
                    doc["needsYou"] = true.into();
                    if tx.runs(id, 0, 1, true)?.is_empty() {
                        set_state(
                            &mut doc,
                            Status::Waiting,
                            Some(&Waiting {
                                reason: draft.question.clone(),
                                source: WakeSource {
                                    kind: WakeKind::UserDecision,
                                    r#ref: request,
                                },
                            }),
                        )?;
                    }
                    last = Some(op.record(tx, &doc, "decision_asked", "", card)?);
                }
                if let Some(waiting) = &input.waiting {
                    if input.status != Some(Status::Waiting) {
                        return Err(invalid());
                    }
                    if doc["waiting"]["source"]["kind"] == "user_decision"
                        && doc["waiting"]["source"] != json!(waiting.source)
                    {
                        return Err(MatterError::Rejected("DECISION_PENDING"));
                    }
                }
                if let Some(status) = input.status {
                    match status {
                        Status::Cancelled => return Err(MatterError::Rejected("USE_CANCEL")),
                        Status::InProgress
                            if tx
                                .runs(id, 0, 100, true)?
                                .iter()
                                .all(|run| run["state"] != "running") =>
                        {
                            return Err(MatterError::Rejected("NO_ACTIVE_EXECUTION"));
                        }
                        Status::Pending if unresolved_decision(&doc) => {
                            return Err(MatterError::Rejected("DECISION_PENDING"));
                        }
                        Status::Delivered => {
                            let blockers = self.closing_blockers(tx, &doc, reviewed_delivery)?;
                            if !blockers.is_empty() {
                                return Err(MatterError::ClosingBlocked(blockers));
                            }
                            let request = input.delivery.as_ref().ok_or_else(invalid)?;
                            let delivery = if request.review_id.is_some() {
                                if doc["review"]["candidateVersion"]["kind"] == "direct" {
                                    let Actor::MainBot(source) = op.actor else {
                                        return Err(invalid());
                                    };
                                    tx.require_direct_command(id, source)?;
                                }
                                self.review_delivery(supervisor, tx, &mut doc, request)?
                            } else {
                                execution::waived_delivery(tx, &doc, request)?
                            };
                            last = Some(Self::record_delivery(
                                &op,
                                tx,
                                &mut doc,
                                &request.summary,
                                delivery,
                            )?);
                        }
                        _ => {
                            last = Some(op.record(
                                tx,
                                &doc,
                                "status_changed",
                                "",
                                json!({
                                    "from": doc["status"], "to": status, "waiting":input.waiting,
                                }),
                            )?);
                        }
                    }
                    set_state(&mut doc, status, input.waiting.as_ref())?;
                } else if input.waiting.is_some() || input.delivery.is_some() {
                    return Err(invalid());
                }
                let activity = last.ok_or(MatterError::Rejected("NO_CHANGE"))?;
                bump(&mut doc, true);
                tx.replace(id, versions, &doc)?;
                Ok(receipt(&doc, &activity))
            },
        )?;
        if input.brief.is_some() {
            self.publish_committed_spec(op.scope, &commit)?;
        }
        Ok(commit)
    }

    pub fn comment_user(
        &self,
        scope: &str,
        operation_id: &str,
        id: &str,
        body: &str,
    ) -> Result<MatterCommit> {
        self.comment(
            Operation {
                scope,
                id: operation_id,
                actor: Actor::User,
                memory_refs: &[],
            },
            id,
            None,
            body,
        )
    }

    fn comment(
        &self,
        op: Operation<'_>,
        id: &str,
        expected: Option<MatterVersions>,
        body: &str,
    ) -> Result<MatterCommit> {
        validate_text(body, MAX_TEXT)?;
        self.mutate(
            &op,
            &json!(["comment", id, expected.map(|v| v.revision), body]),
            |tx| {
                let mut doc = tx.get(id)?;
                if !activity::protected_history(&doc) {
                    return Err(MatterError::Rejected("MATTER_HISTORY_WITHHELD"));
                }
                if let Some(expected) = expected {
                    MatterWrite::verify(&doc, expected)?;
                }
                let versions = current_versions(&doc);
                let activity = op.record(
                    tx,
                    &doc,
                    "comment",
                    body,
                    json!({"targetRevision":doc["briefRevision"]}),
                )?;
                bump(&mut doc, true);
                tx.replace(id, versions, &doc)?;
                Ok(receipt(&doc, &activity))
            },
        )
    }

    pub fn answer_decision(
        &self,
        scope: &str,
        operation_id: &str,
        id: &str,
        versions: impl Into<Option<MatterVersions>>,
        answer: Answer,
    ) -> Result<MatterCommit> {
        self.answer_bound_decision(scope, operation_id, id, versions.into(), answer, None)
    }
    fn answer_bound_decision(
        &self,
        scope: &str,
        operation_id: &str,
        id: &str,
        versions: Option<MatterVersions>,
        answer: Answer,
        owner: Option<&crate::vnext::context::OwnerReply>,
    ) -> Result<MatterCommit> {
        let op = Operation {
            scope,
            id: operation_id,
            actor: Actor::User,
            memory_refs: &[],
        };
        let mut fingerprint = answer.fingerprint(id, versions)?;
        if let Some(o) = owner {
            fingerprint = json!([fingerprint, o.logical, o.input, o.text])
        }
        self.mutate(&op, &fingerprint, |tx| {
            let mut doc = tx.get(id)?;
            let versions = versions.unwrap_or(MatterVersions {
                revision: doc["revision"].as_u64().ok_or_else(invalid)?,
                brief_revision: None,
            });
            MatterWrite::verify(&doc, versions)?;
            require_active(&doc)?;
            if !unresolved_decision(&doc)
                || doc["needsYouDecision"]["requestId"] != answer.request_id
                || answer.decision_revision.is_some_and(|revision| {
                    doc["needsYouDecision"]["revision"].as_u64().unwrap_or(1) != revision
                })
            {
                return Err(MatterError::Rejected("DECISION_CLOSED"));
            }
            if owner.is_some()
                && (doc["otherHumanGate"] == true
                    || !doc["needsYouDecision"]["approveDoneMeans"].is_null())
            {
                return Err(invalid());
            }
            let decision = &mut doc["needsYouDecision"];
            if !decision["linkedCoordinationRequestId"].is_null() {
                return Err(MatterError::Rejected("COORDINATION_RECEIPT_REQUIRED"));
            }
            let withdraw = owner.is_some() && answer.option_id.is_none() && answer.text.is_none();
            let mut body = match (&answer.option_id, &answer.text) {
                (None, None) if withdraw => "主人在对话中撤销了这个问题".to_owned(),
                (Some(option), None) => decision["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|item| item["id"] == *option)
                    .and_then(|item| item["label"].as_str())
                    .ok_or_else(invalid)?
                    .to_owned(),
                (None, Some(text)) => {
                    validate_text(text, 2000)?;
                    text.to_owned()
                }
                _ => return Err(invalid()),
            };
            let answer_id = uuid::Uuid::new_v4().to_string();
            if let Some(o) = owner {
                if !withdraw {
                    body = format!("主人在对话中回复：{}", o.text)
                }
                decision["ownerInputId"] = json!(o.input);
                decision["ownerReplySummary"] = json!(body);
                decision["withdrawn"] = json!(withdraw);
            }
            decision["settledAt"] = json!(now());
            decision["answerOptionId"] = json!(answer.option_id);
            decision["answerText"] = json!(answer.text);
            decision["answerReceiptId"] = json!(answer_id);
            let payload = decision.clone();
            doc["lastDecisionReceipt"] = payload.clone();
            doc["needsYou"] = Value::Bool(doc["otherHumanGate"] == true);
            if doc["status"] == "waiting" && doc["waiting"]["source"]["ref"] == answer.request_id {
                set_state(&mut doc, Status::Pending, None)?;
            }
            if let Some(source) = payload["sourceEventId"].as_str() {
                let event = tx.append_matter_event(
                    id,
                    peer_store::matter::MatterEventDraft {
                        event_id: answer_id.clone(),
                        kind: if withdraw {
                            "resolution"
                        } else {
                            "owner_reply"
                        }
                        .into(),
                        author_role: "owner".into(),
                        author_id: "owner".into(),
                        run_id: doc["activeRunId"].as_str().map(str::to_owned),
                        reply_to_event_id: Some(source.to_owned()),
                        blocking: false,
                        body: body.clone(),
                        payload_json: json!({"requestId":answer.request_id}).to_string(),
                        artifact_path: None,
                        artifact_sha256: None,
                        created_at: now(),
                    },
                )?;
                doc["latestSeq"] = json!(event.seq);
            }
            tx.reset_retry_budget(id)?;
            let activity = op.record(
                tx,
                &doc,
                if withdraw {
                    "status_changed"
                } else {
                    "decision_answered"
                },
                &body,
                payload,
            )?;
            tx.notify_task(
                id,
                &activity.activity_id,
                &json!({
                    "requestId":answer.request_id, "receiptId":answer_id, "summary":body,
                }),
            )?;
            bump(&mut doc, true);
            tx.replace(id, versions, &doc)?;
            let mut result = receipt(&doc, &activity);
            result["answerReceiptId"] = json!(answer_id);
            Ok(result)
        })
    }

    pub fn reopen(
        &self,
        scope: &str,
        operation_id: &str,
        id: &str,
        versions: MatterVersions,
        reason: &str,
    ) -> Result<MatterCommit> {
        let reason = if reason.trim().is_empty() {
            USER_REOPEN_REASON
        } else {
            reason
        };
        validate_text(reason, MAX_TEXT)?;
        let op = Operation {
            scope,
            id: operation_id,
            actor: Actor::User,
            memory_refs: &[],
        };
        self.mutate(
            &op,
            &json!([
                "reopen",
                id,
                versions.revision,
                versions.brief_revision,
                reason
            ]),
            |tx| {
                let mut doc = checked(tx, id, versions)?;
                if doc["status"] != "delivered" {
                    return Err(MatterError::Rejected("MATTER_NOT_DELIVERED"));
                }
                let delivery = doc["delivery"].take();
                doc["reopenedAt"] = json!(now());
                reset_verified_criteria(&mut doc);
                doc["deliveryHistory"]
                    .as_array_mut()
                    .ok_or_else(invalid)?
                    .push(delivery);
                set_state(&mut doc, Status::Pending, None)?;
                bump(&mut doc, true);
                tx.replace(id, versions, &doc)?;
                let activity = op.record(
                    tx,
                    &doc,
                    "reopened",
                    reason,
                    json!({"targetRevision":doc["briefRevision"]}),
                )?;
                Ok(receipt(&doc, &activity))
            },
        )
    }

    fn matching_open_matter(
        &self,
        scope: &str,
        brief: &Brief,
        source: &str,
        group: Option<&GroupMatterOrigin>,
    ) -> Result<Option<Value>> {
        self.observe(scope, peer_store::matter::MatterQuery::open_matters())
            .and_then(|rows| duplicate_in(rows.unwrap_or_default(), brief, source, group))
    }

    /// Bot cleanup of a never-started draft. Anything that has run, is waiting, needs a person, or has a claim stays with the user.
    fn cancel_empty_draft(
        &self,
        op: &Operation<'_>,
        id: &str,
        reason: &str,
    ) -> Result<MatterCommit> {
        if !matches!(op.actor, Actor::MainBot(_)) {
            return Err(MatterError::Rejected("MATTER_CANCEL_REQUIRES_USER"));
        }
        validate_text(reason, MAX_TEXT)?;
        validate_key(id)?;
        self.mutate(op, &json!(["cancel_empty_draft", id, reason]), |tx| {
            let mut doc = tx.get(id)?;
            if !empty_draft(tx, &doc)? {
                return Err(MatterError::Rejected("MATTER_CANCEL_REQUIRES_USER"));
            }
            let versions = current_versions(&doc);
            decision_gate::clear_marker(&mut doc);
            doc["cancelReason"] = json!(reason);
            finalize_cancel(&mut doc)?;
            let activity = op.record(
                tx,
                &doc,
                "cancelled",
                reason,
                json!({"emptyDraft": true, "reason": reason}),
            )?;
            bump(&mut doc, true);
            tx.replace(id, versions, &doc)?;
            Ok(receipt(&doc, &activity))
        })
    }

    pub fn cancel(
        &self,
        scope: &str,
        operation_id: &str,
        id: &str,
        versions: MatterVersions,
        reason: &str,
    ) -> Result<MatterCommit> {
        let reason = if reason.trim().is_empty() {
            USER_CANCEL_REASON
        } else {
            reason
        };
        validate_text(reason, MAX_TEXT)?;
        let op = Operation {
            scope,
            id: operation_id,
            actor: Actor::User,
            memory_refs: &[],
        };
        self.mutate(
            &op,
            &json!([
                "cancel",
                id,
                versions.revision,
                versions.brief_revision,
                reason
            ]),
            |tx| {
                let mut doc = checked(tx, id, versions)?;
                if doc["status"] == "cancelled" || doc["cancelSettling"] == true {
                    return Ok(cancel_ack(&doc));
                }
                require_active(&doc)?;
                tx.cancel_pending_notices(id)?;
                tx.cancel_blocked_preparations(id)?;
                let settling = tx.has_unsettled_execution(id)? || tx.has_unreconciled_fence(id)?;
                finalize_cancel(&mut doc)?;
                decision_gate::clear_marker(&mut doc);
                doc["cancelReason"] = json!(reason);
                doc["cancelSettling"] = json!(settling);
                let activity = if settling {
                    let activity = op.record(
                        tx,
                        &doc,
                        "status_changed",
                        reason,
                        json!({"cancelSettling":true}),
                    )?;
                    tx.request_stop(id, &activity.activity_id)?;
                    activity
                } else {
                    op.record(tx, &doc, "cancelled", reason, json!({}))?
                };
                bump(&mut doc, true);
                tx.replace(id, versions, &doc)?;
                let mut result = receipt(&doc, &activity);
                result["cancelSettling"] = json!(settling);
                Ok(result)
            },
        )
    }
}

fn cancel_ack(doc: &Value) -> Value {
    json!({"ok":true,"version":VERSION,"workspaceId":doc["workspaceId"],"matterId":doc["matterId"],"number":doc["number"],"revision":doc["revision"],"briefRevision":doc["briefRevision"],"status":"cancelled","cancelSettling":doc["cancelSettling"]})
}

fn finalize_cancel(doc: &mut Value) -> Result<()> {
    doc["cancelSettling"] = false.into();
    doc["needsYou"] = false.into();
    doc["needsYouDecision"] = Value::Null;
    doc["otherHumanGate"] = false.into();
    set_state(doc, Status::Cancelled, None)
}

fn prepare_decision(draft: &DecisionDraft, doc: &Value) -> Result<Value> {
    validate_text(&draft.context, 1000)?;
    validate_text(&draft.question, 300)?;
    if draft.question.contains(['\n', '\r'])
        || draft.options.len() > MAX_DECISION_OPTIONS
        || draft.options.iter().filter(|o| o.recommended).count() > 1
    {
        return Err(invalid());
    }
    let mut ids = HashSet::new();
    for option in &draft.options {
        validate_key(&option.id)?;
        validate_text(&option.label, 160)?;
        if let Some(summary) = &option.summary {
            validate_text(summary, 300)?;
        }
        if option.label.contains(['\n', '\r']) || !ids.insert(option.id.as_str()) {
            return Err(invalid());
        }
    }
    if draft.approve_done_means.is_some() && !ids.contains("approve") {
        return Err(invalid());
    }
    let mut card = json!(draft);
    let approval = draft
        .approve_done_means
        .as_ref()
        .map(normalized_criteria)
        .unwrap_or(Value::Null);
    card["approveDoneMeans"] = criterion_shape(approval);
    card["targetBriefRevision"] = doc["briefRevision"].clone();
    card["revision"] = json!(1);
    card["requestId"] = json!(uuid::Uuid::new_v4().to_string());
    card["createdAt"] = json!(now());
    card["allowFreeText"] = true.into();
    Ok(card)
}

fn reset_verified_criteria(doc: &mut Value) {
    doc.as_object_mut().expect("matter object").remove("review");
    for criterion in doc["doneMeans"].as_array_mut().into_iter().flatten() {
        if criterion["status"] == "met" {
            criterion["status"] = json!("open");
        }
    }
}

fn normalized_criteria(done: &DoneMeans) -> Value {
    match done {
        DoneMeans::Text(text) => json!([{"id":"matter","text":text,"status":"open"}]),
        DoneMeans::Items(items) => json!(items),
    }
}

fn criterion_shape(mut value: Value) -> Value {
    if let Some(items) = value.as_array_mut() {
        for item in items {
            if let Some(item) = item.as_object_mut() {
                item.remove("waiverReceiptRef");
            }
        }
    }
    value
}

fn verify_brief_change(
    doc: &Value,
    old: &DoneMeans,
    next: &DoneMeans,
    approval_ref: Option<&str>,
) -> Result<()> {
    if old == next {
        return Ok(());
    }
    let potentially_relaxed = match (old, next) {
        (DoneMeans::Items(old), DoneMeans::Items(next)) => {
            old.iter().any(|previous| {
                !next.iter().any(|item| {
                    previous.id == item.id
                        && previous.text == item.text
                        && (item.status != CriterionStatus::Waived || previous == item)
                })
            }) || next.iter().any(|item| {
                item.status == CriterionStatus::Waived
                    && !old.iter().any(|previous| previous == item)
            })
        }
        _ => true,
    };
    if !potentially_relaxed {
        return Ok(());
    }
    let approval = &doc["lastDecisionReceipt"];
    let valid = approval_ref.is_some()
        && approval["answerReceiptId"].as_str() == approval_ref
        && approval["answerOptionId"] == "approve"
        && approval["targetBriefRevision"] == doc["briefRevision"]
        && approval["approveDoneMeans"] == criterion_shape(json!(next));
    let waivers_match = match next {
        DoneMeans::Items(items) => items.iter().all(|item| {
            item.status != CriterionStatus::Waived
                || item.waiver_receipt_ref.as_deref() == approval_ref
                || matches!(old, DoneMeans::Items(previous) if previous.contains(item))
        }),
        DoneMeans::Text(_) => true,
    };
    if valid && waivers_match {
        Ok(())
    } else {
        Err(MatterError::Rejected("USER_RECEIPT_REQUIRED"))
    }
}

#[cfg(test)]
pub(crate) mod tests;

#[cfg(test)]
mod property_input_and_delivery;
