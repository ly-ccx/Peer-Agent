//! Bot directory, attention projection, reply-question lifecycle, and bounded interaction pages.
//!
//! Matches `packages/protocol/src/project.ts`, `packages/runtime-node/src/project-agent/bot-directory.mjs`,
//! and `packages/runtime-node/src/project-agent/attention.mjs` (ADR 84, ADR 100).

mod search;
pub(crate) use search::DirectorySearch;

use crate::{
    BotProfile, BotProfileStore, FollowUpProjection, InputQueue, ProjectError, ProjectRegistry,
    QueuedInputMeta, SessionSupervisor, atomic_write, cards, is_valid_workspace_id,
    matter::ConversationThreadTarget, now_iso, parse_iso_ms,
};
use peer_runtime::tool_markup::strip_literal_tool_call_blocks;
use peer_store::{ApprovalStore, ConversationStore, SourceRevision, StoreError};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const PREVIEW_MAX: usize = 80;
use peer_protocol::CONTEXT_BOUNDARY_KIND;
use peer_protocol::project_matter::{MatterFailureStage, MatterFailureTransition};
use peer_protocol::runtime_harness::{LockedConversationRuntime, RuntimeBinding, RuntimeKind};

const VISIBLE_KINDS: [&str; 5] = [
    "user_input",
    "agent_reply",
    "system_card",
    "agent_activity",
    CONTEXT_BOUNDARY_KIND,
];
const RUNNING_STATUSES: [&str; 3] = ["starting", "running", "verifying"];
const TERMINAL_SESSION_STATUSES: [&str; 4] = ["accepted", "cancelled", "failed", "superseded"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotListSession {
    pub session_id: String,
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub matter_owner: Option<peer_protocol::project_matter::MatterOwner>,
    pub title: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_confirmation_required: Option<bool>,
    #[serde(default)]
    pub completion_review_required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow_up: Option<FollowUpProjection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow_up_epoch: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_conversation_id: Option<String>,
}

/// Live sub-worker row rendered beneath a Bot avatar in the left sidebar roster (Item #735).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ActiveWorkerRow {
    pub run_id: String,
    pub session_id: String,
    pub follow_up_epoch: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worker_conversation_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matter_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matter_seq: Option<u32>,
    pub title: String,
    pub status: String,
    pub runtime_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    pub elapsed_sec: u64,
    pub is_standalone: bool,
}

/// Small presentation facts from an already visible, committed card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum BotPreviewCard {
    AgentUnavailable {
        error_code: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        timeout: Option<PreviewTimeout>,
        #[serde(skip_serializing_if = "Option::is_none")]
        restore_timeout: Option<PreviewTimeout>,
    },
    MatterRunFailure {
        number: u64,
        title: String,
        transition: MatterFailureTransition,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        failure_stage: Option<MatterFailureStage>,
    },
    MatterDelivery,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotListMessage {
    pub role: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_card: Option<BotPreviewCard>,
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count_unread: Option<bool>,
    #[serde(skip)]
    activity_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotRowState {
    pub needs_you: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention_expires_at: Option<String>,
    pub unread: usize,
    pub running: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_status: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotListItem {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logical_conversation_id: Option<String>,
    pub workspace_id: String,
    pub profile: BotProfile,
    pub preview: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_preview_card: Option<BotPreviewCard>,
    pub last_active_at: String,
    pub state: BotRowState,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_sessions: Vec<BotListSession>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_workers: Vec<ActiveWorkerRow>,
    #[serde(default)]
    pub active_session_total: usize,
    #[serde(default)]
    pub history_session_total: usize,
    /// Engine of the live direct thread. The profile binding stays the default
    /// for a new thread; this one follows the thread the sidebar is showing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_runtime_binding: Option<RuntimeBinding>,
}

#[derive(Debug, Clone, Default)]
pub struct BotListFilter {
    pub query: Option<String>,
    pub needs_you_only: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttentionKind {
    Question,
    Confirmation,
    Approval,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttentionItem {
    pub id: String,
    pub workspace_id: String,
    pub bot_name: String,
    pub kind: AttentionKind,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuestionState {
    Open,
    Answered,
    Expired,
    Superseded,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyQuestionStatus {
    pub message_id: String,
    pub state: QuestionState,
    pub answered_by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FamiliarizeOffer {
    pub kind: String,
    pub text: String,
    pub action: String,
}

pub fn default_familiarize_offer() -> FamiliarizeOffer {
    FamiliarizeOffer {
        kind: "familiarize".to_owned(),
        text: "要我先熟悉一下这个项目吗？".to_owned(),
        action: "先熟悉一下".to_owned(),
    }
}

#[derive(Debug, Clone)]
pub struct InteractionPage {
    quiet: peer_store::QuietWindow,
    pub messages: Vec<Value>,
    pub next_cursor: Option<String>,
    pub source_version: String,
    window_source_version: String,
    change: peer_store::InteractionChange,
    pub familiarize_offer: Option<FamiliarizeOffer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReadConversationOptions {
    pub include_quiet_feed: bool,
    pub conversation_id: Option<String>,
    pub limit: Option<usize>,
    pub before: Option<String>,
    pub kinds: Option<Vec<String>>,
    pub latest: bool,
    pub presentation_only: bool,
    pub process_for: Option<String>,
    pub view: Option<String>,
    pub source_version: Option<String>,
    pub delta_cursor: Option<String>,
    pub accept_fragments: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarkReadResult {
    pub at: String,
    pub message_id: Option<String>,
    pub changed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewTimeout {
    method: String,
    phase: String,
    budget_ms: u64,
    elapsed_ms: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BotRowProjection {
    pub item: BotListItem,
    pub attention: Vec<AttentionItem>,
    pub titles: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct BotDetail {
    pub item: BotListItem,
    pub path: String,
    pub profile: BotProfile,
}

fn last_summary_message(messages: &[Value]) -> Option<BotListMessage> {
    let latest = messages.iter().rposition(is_directory_summary)?;
    let message = &messages[latest];
    let mut summary = project_bot_list_message(message);
    if let Some(key) = crate::bot_interactions::host_failure_window_key(message) {
        for previous in messages[..latest].iter().rev() {
            if crate::bot_interactions::breaks_host_failure_run(previous) {
                break;
            }
            if !is_visible_bot_message(previous) {
                continue;
            }
            if crate::bot_interactions::host_failure_window_key(previous).as_ref() != Some(&key) {
                break;
            }
            summary.activity_at = Some(message_at(previous).to_owned());
        }
    }
    if summary.text.is_empty()
        && let Some(previous) = messages[..latest]
            .iter()
            .rev()
            .find(|row| is_directory_summary(row) && has_directory_preview(row))
    {
        let previous = project_bot_list_message(previous);
        summary.text = previous.text;
        summary.preview_card = previous.preview_card;
    }
    Some(summary)
}

fn binding_from_thread_metadata(metadata: &Value) -> Option<RuntimeBinding> {
    if let Some(locked) = metadata
        .get("lockedRuntime")
        .filter(|value| !value.is_null())
    {
        let locked = serde_json::from_value::<LockedConversationRuntime>(locked.clone()).ok()?;
        return Some(binding_from_locked(&locked));
    }
    let candidate = metadata.get("runtimeCandidate")?;
    serde_json::from_value(candidate.clone()).ok()
}

fn binding_from_locked(locked: &LockedConversationRuntime) -> RuntimeBinding {
    RuntimeBinding {
        kind: locked.kind,
        instance_id: Some(locked.instance_id.clone()).filter(|id| !id.is_empty()),
        acp_product_id: (locked.kind == RuntimeKind::Acp)
            .then(|| locked.manifest_id.clone())
            .filter(|id| !id.is_empty()),
        ..RuntimeBinding::default()
    }
}

#[cfg(test)]
thread_local! { static DIRECTORY_BODY_ROWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

// This state belongs to one verified history generation. Live approval, queue,
// resolution, child-session and time projections are compared on every read.
struct CachedBotRow {
    sessions: Vec<BotListSession>,
    cursor: Option<String>,
    row: BotRowProjection,
}

const ROW_INPUT_BUDGET: usize = 8 * 1024;

struct DirectoryFacts {
    row: Mutex<Option<CachedBotRow>>,
    head: Option<BotListMessage>,
    cards: Vec<Value>,
}

impl DirectoryFacts {
    // Evaluate expiry, queued answers and sessions on every call. Only the
    // canonical message inputs and the last visible preview are reusable.
    fn from_history(home: &Path, workspace: &str, messages: Vec<Value>) -> Self {
        #[cfg(test)]
        DIRECTORY_BODY_ROWS.set(DIRECTORY_BODY_ROWS.get() + messages.len());
        let head = last_summary_message(&messages);
        let has_cards = messages
            .iter()
            .any(|row| row["question"].is_object() || row["answerTo"].is_string());
        let cards = if has_cards {
            messages
                .into_iter()
                .map(|row| {
                    // Full-history attention additionally uses the legacy
                    // questionContext fallback, absent from a detail card.
                    if row["question"].is_object() {
                        return row;
                    }
                    // Preserve input identities even on legacy non-card rows.
                    let input = json!({
                        "id": row["id"],
                        "inputId": row["inputId"],
                        "answerTo": row["answerTo"],
                    });
                    if !matches!(message_kind(&row), "" | "agent_reply" | "user_input") {
                        return input;
                    }
                    crate::bot_interactions::project(home, workspace, row)
                        .card_fact
                        .unwrap_or(input)
                })
                .collect()
        } else {
            Vec::new()
        };
        Self {
            head,
            cards,
            row: Mutex::default(),
        }
    }
}

type DirectoryHistories =
    crate::search_cache::SearchSourceCache<(String, String), [SourceRevision; 2], DirectoryFacts>;

#[derive(Default)]
struct LogicalSummary {
    history_unavailable: bool,
    logical: Option<String>,
    runtime: Option<RuntimeBinding>,
    messages: Vec<Value>,
}

pub struct BotDirectory {
    data_home: PathBuf,
    profiles: BotProfileStore,
    registry: ProjectRegistry,
    conversations: ConversationStore,
    approvals: ApprovalStore,
    histories: Mutex<DirectoryHistories>,
    reader: std::sync::OnceLock<peer_store::matter::v10::actor::DirectoryReader>,
}

const REBUILD_WAIT: Duration = Duration::from_millis(120);
const VERSION_BACKOFF_MS: [u64; 4] = [8, 16, 32, 64];

fn retry_version_changed<T>(
    mut read: impl FnMut() -> Result<T, ProjectError>,
) -> Result<T, ProjectError> {
    for delay in VERSION_BACKOFF_MS {
        match read() {
            Err(error) if error.code == StoreError::VersionChanged.code() => {
                // Give an atomic writer time to finish publishing its sources.
                // 8+16+32+64 ms stays inside one interactive budget.
                let delay = Duration::from_millis(delay);
                let next = Instant::now() + delay;
                if peer_store::ReadDeadline::restrict(next) < next {
                    return Err(error);
                }
                std::thread::sleep(delay);
                if peer_store::ReadDeadline::expired() {
                    return Err(error);
                }
            }
            result => return result,
        }
    }
    read()
}

/// Interactive reads wait out a rebuild that is already running. The budget is
/// the whole call, and a finished build is observed at once instead of spinning.
fn read_settling<T>(
    deadline: Instant,
    mut read: impl FnMut() -> Result<T, ProjectError>,
) -> Result<T, ProjectError> {
    loop {
        let seen = peer_store::interaction_model_epoch();
        match read() {
            Err(error) if error.code == StoreError::ReadModelRebuilding.code() => {
                let now = Instant::now();
                let epoch = peer_store::interaction_model_epoch();
                if now >= deadline && epoch == seen {
                    return Err(error);
                }
                if now >= deadline {
                    return read();
                }
                if epoch == seen {
                    peer_store::wait_for_interaction_model(
                        seen,
                        deadline.saturating_duration_since(now),
                    );
                }
            }
            other => return other,
        }
    }
}

fn interaction_availability(code: &str) -> &'static str {
    match code {
        "INTERACTION_MODEL_REBUILDING" => "rebuilding",
        "BACKGROUND_VERSION_CHANGED" | "VERSION_CHANGED" => "version_changed",
        _ => "damaged",
    }
}

fn pending_availability(code: &str) -> Option<&'static str> {
    match code {
        "INTERACTION_MODEL_REBUILDING" => Some("rebuilding"),
        "BACKGROUND_VERSION_CHANGED" | "VERSION_CHANGED" => Some("version_changed"),
        _ => None,
    }
}

fn pending_inputs_failure(error: &ProjectError) -> Value {
    let mut payload = json!({
        "pendingInputsErrorCode": crate::input_delivery::InputDeliveryBlocker::new(
            crate::input_delivery::InputDeliveryStage::Queue, error.code, None,
        ).error_code,
    });
    if let Some(state) = pending_availability(error.code) {
        payload["pendingInputsAvailability"] = json!(state);
    }
    payload
}

struct ProfileSnapshot {
    profile: BotProfile,
    path: PathBuf,
    revision: SourceRevision,
}

impl ProfileSnapshot {
    fn check(&self) -> Result<(), ProjectError> {
        if SourceRevision::read(&self.path)? != self.revision {
            return Err(StoreError::VersionChanged.into());
        }
        Ok(())
    }
}

impl BotDirectory {
    pub fn new(data_home: impl AsRef<Path>) -> Self {
        let home = data_home.as_ref().to_path_buf();
        Self {
            profiles: BotProfileStore::new(&home),
            registry: ProjectRegistry::new(&home),
            conversations: ConversationStore::new(&home),
            approvals: ApprovalStore::new(&home),
            reader: Default::default(),
            histories: Mutex::new(DirectoryHistories::new(32 * 1024 * 1024)),
            data_home: home,
        }
    }
}

#[cfg(test)]
fn interleave_read() {
    INTERACTION_READ_INTERLEAVE.with(|slot| {
        if let Some(write) = slot.borrow_mut().take() {
            write();
        }
    });
}

#[cfg(test)]
thread_local! {
    static INTERACTION_READ_INTERLEAVE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod shadow_catalog;

pub use attention::is_answer_recorded;
pub use attention::project_bot_attention;
pub use attention::project_bot_attention_with_cards;
pub(crate) use attention::project_bot_attention_with_cards_and_queued;
pub use attention::project_reply_questions;
pub use attention::project_reply_questions_with_queued;
pub use list_projection::filter_bot_list;
pub use list_projection::project_bot_list_item;
pub use list_projection::sort_bot_list;
pub(crate) use previews::has_directory_preview;
pub(crate) use previews::is_directory_summary;
pub use previews::is_visible_bot_message;
use previews::message_at;
pub(crate) use previews::message_kind;
pub(crate) use previews::present_interactions;
pub use previews::project_bot_list_message;
mod attention;
mod bot_list;
mod conversation_read;
mod interaction_window;
mod list_projection;
mod message_decoration;
mod pending_inputs;
mod previews;
mod profile_read;
mod row_projection;
