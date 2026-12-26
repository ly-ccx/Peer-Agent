#![forbid(unsafe_code)]

//! Native Project Agent runtime (ADR 80–88, 91–103, 117, 129–131).
//!
//! Owns project identity, bot profiles, durable input queues, inbox event streams,
//! input drafts, project memory, objectives/watches, execution scheduling,
//! delegated session supervision, verification/acceptance, and the single-threaded
//! ProjectAgentRunner actor. Never depends on terminal UI crates.

pub mod acceptance;
pub mod attachments;
pub mod bot_bus;
pub mod bot_search;
pub mod cards;
pub mod circuit_breaker;
pub mod context_delta;
pub mod coordination_bridge;
mod coordination_log;
pub mod orchestration;
mod turn_action;
pub use coordination_log::coordination_log;
mod bot_interactions;
mod bot_teams;
pub mod coordination_recovery;
pub mod digest;
mod direct_handoff;
mod direct_steps;
pub mod directory;
pub mod drafts;
mod git_baselines;
mod global_bot;
mod global_preferences;
pub mod group_chat;
pub mod host;
pub mod inbox;
pub mod inherited_background;
pub mod input_delivery;
pub mod input_queue;
pub mod interactive_provider;
pub mod interactive_results;
mod managed_bot;
pub mod matter;
pub mod memory;
pub mod objectives;
pub mod obligation;
pub mod pages;
pub mod profile;
pub mod provider;
pub mod quiet_reply;
mod quote_scope;
pub mod recovery;
pub mod registry;
pub mod reply;
pub mod routine_migration;
pub mod routine_schedule;
mod routine_tools;
pub mod routines;
pub mod runner;
mod runtime_binding;
mod runtime_probe;
pub mod scheduler;
mod search_cache;
pub mod search_index;
pub mod session_projection;
pub mod skill_packs;
pub mod supervisor;
pub mod system_context;
pub mod verifier;
pub mod wake_envelope;
pub mod watchdog;
pub mod workspace_index;
pub mod worktree;

use std::{fmt, fs, io::Write, path::Path};
use tempfile::NamedTempFile;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

pub use acceptance::{
    AcceptanceDecision, AcceptanceFacts, CHANGED_FILE_CONFIRM_LIMIT, HostAuthorityFacts,
    VerificationCheck, VerificationVerdict, anchor_requests_review, compute_verification_verdict,
    decide_session_acceptance, evaluate_acceptance_close_gate, handoff_question_id,
    is_handoff_conflict, verdict_ref_for,
};
pub use attachments::{
    INLINE_IMAGE_THRESHOLD_BYTES, INPUT_ATTACHMENT_LIMIT, MAX_FILE_ATTACHMENT_BYTES,
    MAX_IMAGE_ATTACHMENT_BYTES, MAX_TEXT_ATTACHMENT_BYTES, attachments_from_messages,
    attachments_from_messages_persisted, load_local_image_attachment,
    materialize_image_attachments, materialize_image_attachments_in_workspace,
    normalize_input_attachments, normalize_user_upload, persist_input_attachments,
    project_user_message_for_model, project_user_message_for_model_in_workspace,
    resolve_workspace_file_attachment_path, resolve_workspace_image_data_url,
    sanitize_attachment_filename,
};
pub use cards::{
    CardResolution, ConfirmCardInput, TaskQuestionDraft, append_card_resolution,
    latest_task_question, project_cards, project_waiting_user_question_cards,
    project_waiting_user_question_cards_with_queued, project_workspace_cards,
    read_card_resolutions,
};
pub use circuit_breaker::{
    CIRCUIT_COOLDOWN_MS, CIRCUIT_FAILURE_LIMIT, CircuitAdmit, CircuitBreaker, CircuitBreakerState,
    CircuitBreakerStore, FailureOutcome,
};
pub use coordination_bridge::{
    CommitAgentMessageRequest, CoordinationHub, coordination_work_id, sha256_hex, sha256_json,
};
pub use coordination_recovery::{
    execute_recovery_restore, execute_recovery_retain, inspect_coordination_fork, inspect_recovery,
    needs_recovery_attention, occupied_recovery_view,
};
pub use digest::{DigestItem, DigestQueue, DueDigest, digest_separator};
pub use directory::{
    AttentionItem, AttentionKind, BotDetail, BotDirectory, BotListFilter, BotListItem,
    BotListMessage, BotListSession, BotRowProjection, BotRowState, FamiliarizeOffer,
    InteractionPage, MarkReadResult, QuestionState, ReadConversationOptions, ReplyQuestionStatus,
    default_familiarize_offer, filter_bot_list, is_answer_recorded, is_visible_bot_message,
    project_bot_attention, project_bot_attention_with_cards, project_bot_list_item,
    project_bot_list_message, project_reply_questions, project_reply_questions_with_queued,
    sort_bot_list,
};
pub use drafts::{
    DraftAttachment, DraftBody, DraftEnvelope, DraftQuote, DraftSnapshot, DraftTaskRef,
    DraftWriteRequest, HydratedDraftBody, HydratedDraftEnvelope, HydratedDraftSnapshot,
    InputDraftStore,
};
pub use global_bot::{BUILTIN_GLOBAL_BOT_PROTECTED, GlobalBotBootstrap};
pub use global_preferences::{
    GlobalBotPreferences, GlobalBotPreferencesPatch, global_bot_preferences,
    update_global_bot_preferences,
};
pub use host::ConversationHandoffRequest;
pub use host::{
    FAMILIARIZE_READ_CAPABILITIES, FamiliarizeKind, ForegroundTickReport, HostTickReport,
    InputsConsumedListener, LeaseStatus, MaintenanceReport, NativeProjectHost,
    RESPONSIBILITY_QUESTION, StartFamiliarizeResult, bot_list_json,
};
pub use inbox::{InboxBatch, InboxCursor, InboxDiagnosticSnapshot, ProjectInbox};
pub use inherited_background::{CapturedBackground, capture_inherited_background};
pub use input_queue::{
    ConsumeOutcome, InputDiagnosticSnapshot, InputQueue, PendingProbe, ProjectInput,
    QueuedInputMeta, SubmitInputRequest, input_message_id,
};
pub use interactive_provider::{
    INTERACTIVE_READ_RULES, WorkSessionInteractiveContext, WorkSessionInteractiveProvider,
    interactive_context_extension,
};
pub use interactive_results::{
    INTERACTIVE_INSPECT_CAPABILITY, INTERACTIVE_INSPECT_TOOL, INTERACTIVE_RESULTS_PER_BOT,
    INTERACTIVE_STORE_BYTES, INTERACTIVE_TOMBSTONE_LIMIT, InteractiveContentBridge,
    InteractiveResultStore, InteractiveValidationError, PublishInteractiveRequest,
    ValidatedPublicationRequest, build_cleanup_expected_digest,
    is_interactive_results_enabled_in_settings, task_result_references,
};
pub use memory::{
    AdmissionContext, AdmissionDecision, CURATOR_EXCLUDED_CAPABILITY_PREFIXES, CURATOR_INTERVAL_MS,
    CuratorCandidate, CuratorClock, CuratorOutcome, EpisodeLog, FrozenMemoryItem,
    MaintenanceOutcome, MemoryCandidateRecord, MemoryConflictDecision, MemoryCurator,
    MemoryEpisode, MemoryFileAnchor, MemoryFilter, MemoryHit, MemoryIndex, MemoryItem,
    MemoryMaintenance, MemorySnapshot, MemoryStore, USER_INPUTS_PER_RUN, WriteCuratedMemoryRequest,
    WriteMemoryRequest, bot_memory_scope, capture_file_anchors, create_snapshot, curator_prompt,
    decide_memory_admission, fingerprint_material, is_effective_memory, is_task_end_event,
    memory_conflict_decision, memory_secret_reason, parse_curator_output, read_file_anchor,
    read_snapshots, validate_curator_candidate,
};
pub use objectives::{
    AppendObservationRequest, CreateObjectiveRequest, ObjectiveActionItem, ObjectiveActions,
    ObjectiveBudget, ObjectiveCommandPatch, ObjectiveItem, ObjectiveMilestone, ObjectiveStore,
    ProbeOutcome, UpdateObjectiveRequest, WatchCursorState, WatchHost, WatchObservation,
    WatchReconcileReport, objective_action_card_id,
};
pub use obligation::{
    AutoResolvedGrant, ExecutionObligationService, OBLIGATION_FORMAT_VERSION,
    OBLIGATION_GRANT_TTL_MS, ObligationClassification, canonical_grant_key,
    classify_execution_obligation, host_resource_plan_from_plan, inspect_unknown_outcome_advisory,
    list_persisted_obligation_grants_enriched, obligation_display_title, obligation_id_for,
    read_coordination_read_model_buckets, read_coordination_snapshot_readonly,
    read_persisted_obligation_grants, reconcile_unknown_outcome, select_pending_grants,
};
pub use profile::{
    AvatarPartsPatch, BOT_AVATAR_COLORS, BOT_AVATAR_HEADS, BOT_AVATAR_NECKS, BOT_AVATAR_SHAPES,
    BOT_COMMUNICATION_STYLES, BOT_PROFILE_COMMUNICATION_STYLES, BotAvatar, BotCapabilityPolicy,
    BotKind, BotProfile, BotProfileStore, CreateBotProfile, clean_display_name, generate_avatar,
};
pub use provider::{ProjectCapabilityProvider, TurnExecutionState};
pub use quiet_reply::{
    QUIET_REPLY_MARKER, QuietReplyParse, is_quiet_reply, parse_quiet_reply,
    without_growing_quiet_marker,
};
pub use recovery::{
    ProjectRecoveryBarrier, RECOVERY_PHASES, RecoveryDiagnostic, RecoveryRunCounts,
};
pub use registry::{ProjectRegistry, ProjectRegistryEntry};
pub use reply::{
    ComposeReplyInput, ComposedReply, SessionStatusFact, StatusClaim, Surfacing, SurfacingDecision,
    SurfacingEvent, UserAnchorCandidate, compose_reply, decide_surfacing, normalize_proactivity,
    resolve_user_anchors,
};
pub use runner::{
    AgentTurnOutcome, ProjectAgentActivity, ProjectAgentRunner, RunTurnOptions, TurnEndKind,
    hydrate_agent_turn_record, read_retry_continuity,
};
pub use scheduler::{
    ExecutionScheduler, QueueEntry, QueuedBehind, ScheduleDecision, SelectionOutcome, SlotKind,
    normalize_concurrency, slot_of,
};
pub use search_index::{
    ConversationSearchDocument, ConversationSearchHit, ConversationSearchIndex,
    collect_conversation_search_documents,
};
pub use session_projection::{
    FollowUpProjection, LifecycleDecision, ListSessionsQuery, PagedSessions, build_session_report,
    build_verification_detail, decide_lifecycle, get_session_projected, list_sessions_paged,
    list_sessions_projected, list_sessions_with_matter_owners, project_completion_review_for_plan,
    session_observation_revision, supervision_recovery, verification_content_hash,
};
pub use skill_packs::{
    ACTIVATE_SKILL_PACK_CAPABILITY, ACTIVATE_SKILL_PACK_TOOL, CORE_CAPABILITIES, SKILL_PACKS,
    SkillPackSpec, ToolProjectionMode, TurnProjectionSignals, all_skill_pack_ids,
    auto_activated_packs, build_allowlist, find_skill_pack, ordered_definitions,
    render_unactivated_pack_catalog,
};
pub use supervisor::{
    DEFAULT_WORKER_MAX_TURNS, DEFAULT_WORKTREE_GC_MIN_IDLE_SECS, MessageSessionOutcome,
    MessageSessionRequest, SessionSupervisor, SpawnCriterion, SpawnSessionRequest,
    WorkSessionReport, WorkSessionSummary, WorktreeGcSweepReport,
};
pub use system_context::{ProjectAgentContextInput, assemble_project_agent_context};
pub use verifier::{
    READ_ONLY_CAPABILITY_CEILING, VerifierIssue, VerifierOutcome, VerifierReport,
    WORK_SESSION_EXCLUDED_CAPABILITY_PREFIXES, WORKER_CAPABILITY_CEILING, WorkSessionProfile,
    decode_verifier_report, extend_worker_allowlist_with_bot_capabilities, model_family,
    render_bot_mounted_capabilities_summary, resolve_work_session_profile,
    run_independent_verifier,
};
pub use watchdog::{
    FailureDescription, PROGRESS_THROTTLE_MS, SAME_CAUSE_RETRY_LIMIT, STALL_WINDOW_MS,
    SameCauseAssessment, StallAssessment, WatchPublisher, WatchSessionFacts, assess_same_cause,
    assess_stall, delegation_event_id, delegation_facts_for_workspace, describe_failure,
    stable_failure_class, watch_facts_from_plan,
};
pub use worktree::{GoalWorktreeAdapter, HandoffOutcome, WorktreeHandle};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectError {
    pub code: &'static str,
    pub detail: String,
    pub matter_failure: Option<Box<peer_protocol::project_matter::MatterRunFailure>>,
}

impl ProjectError {
    pub fn new(code: &'static str, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
            matter_failure: None,
        }
    }
    pub fn code(code: &'static str) -> Self {
        Self {
            code,
            detail: code.to_owned(),
            matter_failure: None,
        }
    }
}

impl From<peer_protocol::project_matter::WorkerCheckoutFailure> for ProjectError {
    fn from(reason: peer_protocol::project_matter::WorkerCheckoutFailure) -> Self {
        Self {
            code: peer_protocol::project_matter::WorkerCheckoutFailure::CODE,
            detail: reason.summary().into(),
            matter_failure: Some(Box::new(reason.into())),
        }
    }
}

impl From<peer_runtime::conversation_host::DirectTurnStartError> for ProjectError {
    fn from(error: peer_runtime::conversation_host::DirectTurnStartError) -> Self {
        use peer_runtime::conversation_host::DirectTurnStartError;
        match error {
            DirectTurnStartError::Host(error) => error.into(),
            DirectTurnStartError::WorkerCheckout(reason) => reason.into(),
        }
    }
}

impl fmt::Display for ProjectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.detail == self.code {
            f.write_str(self.code)
        } else {
            write!(f, "{}: {}", self.code, self.detail)
        }
    }
}

impl std::error::Error for ProjectError {}

impl From<peer_store::StoreError> for ProjectError {
    fn from(error: peer_store::StoreError) -> Self {
        Self::code(error.code())
    }
}

impl From<peer_runtime::capability::CapabilityError> for ProjectError {
    fn from(error: peer_runtime::capability::CapabilityError) -> Self {
        Self::code(error.0)
    }
}

/// Matches `^[A-Za-z0-9][A-Za-z0-9_.:-]{0,127}$` used across project-agent stores.
pub fn is_valid_workspace_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.is_empty() || bytes.len() > 128 {
        return false;
    }
    bytes[0].is_ascii_alphanumeric()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
}

/// Matches `^[A-Za-z0-9][A-Za-z0-9_.:-]{0,127}$` for input IDs.
pub fn is_valid_input_id(value: &str) -> bool {
    is_valid_workspace_id(value)
}

/// Matches RFC 4122 UUIDv4 (case-insensitive) used by `projects/registry.json`.
pub fn is_uuid_v4(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (i, &b) in bytes.iter().enumerate() {
        match i {
            8 | 13 | 18 | 23 => {
                if b != b'-' {
                    return false;
                }
            }
            14 => {
                if b != b'4' {
                    return false;
                }
            }
            19 => {
                if !matches!(b, b'8' | b'9' | b'a' | b'b' | b'A' | b'B') {
                    return false;
                }
            }
            _ => {
                if !b.is_ascii_hexdigit() {
                    return false;
                }
            }
        }
    }
    true
}

/// Current host timestamp formatted identically to JS `Date.toISOString()` (millisecond precision).
pub fn now_iso() -> String {
    let now = OffsetDateTime::now_utc();
    format_iso(now).unwrap_or_else(|| "1970-01-01T00:00:00.000Z".into())
}

/// Host timestamp offset from `OffsetDateTime::now_utc()` by `offset_ms` milliseconds.
pub fn now_iso_offset_ms(offset_ms: i64) -> String {
    let target = OffsetDateTime::now_utc() + time::Duration::milliseconds(offset_ms);
    format_iso(target).unwrap_or_else(now_iso)
}

pub fn format_iso(dt: OffsetDateTime) -> Option<String> {
    let fmt = time::format_description::parse_borrowed::<2>(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z",
    )
    .ok()?;
    dt.to_offset(time::UtcOffset::UTC).format(&fmt).ok()
}

pub fn parse_iso_ms(value: &str) -> Option<i64> {
    let dt = OffsetDateTime::parse(value.trim(), &Rfc3339).ok()?;
    i64::try_from(dt.unix_timestamp_nanos() / 1_000_000).ok()
}

/// Normalize ISO timestamp matching `diagnostics.mjs#iso` (`^\d{4}-\d{2}-\d{2}T` + RFC3339).
pub fn normalize_diagnostic_iso(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    if bytes.len() < 11
        || !bytes[..4].iter().all(u8::is_ascii_digit)
        || bytes[4] != b'-'
        || !bytes[5..7].iter().all(u8::is_ascii_digit)
        || bytes[7] != b'-'
        || !bytes[8..10].iter().all(u8::is_ascii_digit)
        || bytes[10] != b'T'
    {
        return None;
    }
    let dt = OffsetDateTime::parse(value, &Rfc3339).ok()?;
    format_iso(dt)
}

/// FNV-1a 32-bit over UTF-16 code units, matching JavaScript `charCodeAt` hashing.
pub(crate) fn fnv1a_utf16(text: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for unit in text.encode_utf16() {
        hash ^= u32::from(unit);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

const WINDOWS_FS_CONFLICT_RETRIES: usize = 25;
const WINDOWS_FS_CONFLICT_BACKOFF: std::time::Duration = std::time::Duration::from_millis(10);

fn is_transient_windows_fs_conflict(error: &std::io::Error) -> bool {
    // ERROR_ACCESS_DENIED (5), ERROR_SHARING_VIOLATION (32),
    // ERROR_LOCK_VIOLATION (33), ERROR_DELETE_PENDING (303).
    cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32 | 33 | 303))
}

fn retry_transient_io_with<T, Op, IsTransient>(
    mut op: Op,
    is_transient: IsTransient,
    max_retries: usize,
    backoff: std::time::Duration,
) -> std::io::Result<T>
where
    Op: FnMut() -> std::io::Result<T>,
    IsTransient: Fn(&std::io::Error) -> bool,
{
    let mut attempt = 0;
    loop {
        match op() {
            Ok(value) => return Ok(value),
            Err(error) if attempt < max_retries && is_transient(&error) => {
                attempt += 1;
                std::thread::sleep(backoff);
            }
            Err(error) => return Err(error),
        }
    }
}

pub(crate) fn retry_transient_windows_io<T>(
    op: impl FnMut() -> std::io::Result<T>,
) -> std::io::Result<T> {
    retry_transient_io_with(
        op,
        is_transient_windows_fs_conflict,
        WINDOWS_FS_CONFLICT_RETRIES,
        WINDOWS_FS_CONFLICT_BACKOFF,
    )
}

fn persist_guarded_with_retry<T, E, Guard, Persist, IsTransient>(
    mut temp: T,
    path: &Path,
    mut before_publish: Guard,
    mut persist: Persist,
    is_transient: IsTransient,
    max_retries: usize,
    backoff: std::time::Duration,
) -> Result<(), ProjectError>
where
    Guard: FnMut() -> Result<(), ProjectError>,
    Persist: FnMut(T, &Path) -> Result<(), (T, E)>,
    IsTransient: Fn(&E) -> bool,
    E: fmt::Display,
{
    let mut attempt = 0;
    loop {
        before_publish()?;
        match persist(temp, path) {
            Ok(()) => return Ok(()),
            Err((returned, error)) if attempt < max_retries && is_transient(&error) => {
                temp = returned;
                attempt += 1;
                std::thread::sleep(backoff);
            }
            Err((_, error)) => {
                return Err(ProjectError::new(
                    "IO_ERROR",
                    format!("rename {}: {error}", path.display()),
                ));
            }
        }
    }
}

/// Atomic file write in target directory with fsync before rename.
pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), ProjectError> {
    atomic_write_guarded(path, bytes, || Ok(()))
}

pub(crate) fn atomic_write_guarded(
    path: &Path,
    bytes: &[u8],
    before_publish: impl FnMut() -> Result<(), ProjectError>,
) -> Result<(), ProjectError> {
    let dir = path
        .parent()
        .ok_or_else(|| ProjectError::code("INVALID_PATH"))?;
    fs::create_dir_all(dir)
        .map_err(|e| ProjectError::new("IO_ERROR", format!("mkdir {}: {e}", dir.display())))?;
    let mut temp = NamedTempFile::new_in(dir)
        .map_err(|e| ProjectError::new("IO_ERROR", format!("tempfile {}: {e}", dir.display())))?;
    temp.write_all(bytes)
        .map_err(|e| ProjectError::new("IO_ERROR", format!("write {}: {e}", path.display())))?;
    temp.as_file()
        .sync_all()
        .map_err(|e| ProjectError::new("IO_ERROR", format!("sync {}: {e}", path.display())))?;
    persist_guarded_with_retry(
        temp,
        path,
        before_publish,
        |file, target| {
            file.persist(target)
                .map(|_| ())
                .map_err(|err| (err.file, err.error))
        },
        is_transient_windows_fs_conflict,
        WINDOWS_FS_CONFLICT_RETRIES,
        WINDOWS_FS_CONFLICT_BACKOFF,
    )?;
    if let Ok(d) = fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

/// Slice a `&str` to at most `max_units` UTF-16 code units cleanly along UTF-8 boundaries.
pub fn utf16_slice(raw: &str, max_units: usize) -> &str {
    let mut units = 0;
    let mut end = 0;
    for (pos, ch) in raw.char_indices() {
        let next = units + ch.len_utf16();
        if next > max_units {
            break;
        }
        units = next;
        end = pos + ch.len_utf8();
    }
    &raw[..end]
}

fn compiled_regex(pattern: &str) -> regex::Regex {
    regex::RegexBuilder::new(pattern)
        .size_limit(128 * 1024)
        .dfa_size_limit(256 * 1024)
        .build()
        .expect("fixed regex pattern")
}

/// Apply the shared shell redaction rules to a bounded UTF-16 preview.
pub fn redact_shell_output(raw: &str) -> String {
    const LIMIT: usize = 4_000;
    const SUFFIX: &str = "\n...[preview truncated]";
    let body = raw.strip_suffix(SUFFIX).unwrap_or(raw);
    let mut text = peer_store::memory_markdown::redact_credential_text(body);
    let mut truncated = body.len() < raw.len();

    // A short matched value can expand into a longer placeholder. Keep
    // complete placeholders so that a second pass sees the same boundary.
    let bounded = utf16_slice(&text, LIMIT);
    if bounded.len() < text.len() {
        let cut = bounded
            .rfind('[')
            .filter(|&start| {
                [
                    "[REDACTED_TOKEN]",
                    "[REDACTED]",
                    "[REDACTED_API_KEY]",
                    "[REDACTED_AWS_KEY]",
                ]
                .iter()
                .any(|marker| {
                    text[start..].starts_with(marker) && bounded.len() - start < marker.len()
                })
            })
            .unwrap_or(bounded.len());
        text.truncate(cut);
        truncated = true;
    }
    if truncated {
        text.push_str(SUFFIX);
    }
    text
}

/// Filter relative diagnostic watch paths matching `packages/runtime-node/src/project-agent/diagnostics.mjs#relativePaths`.
pub fn is_safe_diagnostic_relative_path(item: &str) -> bool {
    use regex::Regex;
    use std::sync::OnceLock;

    let len_u16 = item.encode_utf16().count();
    if len_u16 == 0 || len_u16 > 500 {
        return false;
    }
    if item.starts_with('/') || item.contains('\\') || item.contains(['\r', '\n', '\0']) {
        return false;
    }
    let bytes = item.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return false;
    }
    if item.split('/').any(|seg| seg == "..") {
        return false;
    }
    static SECRET_HINT: OnceLock<Regex> = OnceLock::new();
    let re = SECRET_HINT.get_or_init(|| {
        compiled_regex(
            r"(?i:(?-u:\b)(?:sk|pk|rk)-[A-Za-z0-9]{8,}|Bearer\s|(?:api[_-]?key|token|secret|password)\s*[=:])",
        )
    });
    !re.is_match(item)
}

/// Select the acknowledged steer range from one committed mailbox snapshot.
pub(crate) fn committed_steers(
    store: &peer_store::ConversationStore,
    id: &str,
    epoch: u64,
    after: u64,
    through: u64,
) -> Result<Vec<serde_json::Value>, peer_store::StoreError> {
    let (mut messages, _) = store.fold_committed(id, Vec::new, |rows, row, _| {
        if row["followUpEpoch"].as_u64() == Some(epoch)
            && row["steerSeq"]
                .as_u64()
                .is_some_and(|seq| after < seq && seq <= through)
        {
            if row["role"] != "user"
                || !matches!(row["kind"].as_str(), Some("user_correction" | "user_input"))
            {
                return Err(peer_store::StoreError::HistoryCorrupt);
            }
            rows.push(row);
        }
        Ok(())
    })?;
    messages.sort_by_key(|row| row["steerSeq"].as_u64());
    if messages
        .windows(2)
        .any(|pair| pair[0]["steerSeq"] == pair[1]["steerSeq"])
    {
        return Err(peer_store::StoreError::HistoryCorrupt);
    }
    Ok(messages)
}

/// Stream-read every committed message in a conversation without enforcing the
/// bounded 4–8 MiB snapshot cap used by `read_committed`.
pub(crate) fn read_full_conversation_messages(
    store: &peer_store::ConversationStore,
    conv_id: &str,
) -> Result<Vec<serde_json::Value>, peer_store::StoreError> {
    match store.read_conversation_window(conv_id, None, None, true)? {
        Some(page) => Ok(page["window"].as_array().cloned().unwrap_or_default()),
        None => Err(peer_store::StoreError::NotFound),
    }
}

#[cfg(test)]
extern crate self as peer_project_agent;
// Keep the disk-heavy timing gates from measuring one another's SQLite
// transactions. This guard only exists in the combined library test binary.
#[cfg(test)]
static STORAGE_BENCHMARK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub mod quiet_feed;
#[cfg(test)]
#[path = "../tests/support/project_agent_model.rs"]
mod test_model;
pub mod vnext;

#[cfg(test)]
mod atomic_write_tests {
    use super::*;
    use std::io;
    use std::time::Duration;

    #[test]
    fn persist_guarded_retries_transient_conflicts_and_rechecks_guard() {
        let target = Path::new("profile.json");
        let mut guards = 0usize;
        let mut attempts = 0usize;
        let result = persist_guarded_with_retry(
            "temp",
            target,
            || {
                guards += 1;
                Ok(())
            },
            |temp, _| {
                attempts += 1;
                if attempts < 3 {
                    Err((
                        temp,
                        io::Error::new(io::ErrorKind::PermissionDenied, "busy"),
                    ))
                } else {
                    Ok(())
                }
            },
            |err| err.kind() == io::ErrorKind::PermissionDenied,
            5,
            Duration::ZERO,
        );
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(attempts, 3);
        assert_eq!(guards, 3);

        // Guard failure aborts immediately without another persist attempt.
        let mut guard_calls = 0usize;
        let mut persist_calls = 0usize;
        let guard_failed = persist_guarded_with_retry(
            "temp",
            target,
            || {
                guard_calls += 1;
                if guard_calls == 2 {
                    Err(ProjectError::code("LOCK_OWNERSHIP_CHANGED"))
                } else {
                    Ok(())
                }
            },
            |temp, _| {
                persist_calls += 1;
                Err((
                    temp,
                    io::Error::new(io::ErrorKind::PermissionDenied, "busy"),
                ))
            },
            |err| err.kind() == io::ErrorKind::PermissionDenied,
            5,
            Duration::ZERO,
        );
        assert_eq!(guard_failed.unwrap_err().code, "LOCK_OWNERSHIP_CHANGED");
        assert_eq!(guard_calls, 2);
        assert_eq!(persist_calls, 1);

        // Persistent transient errors fail closed once retries are exhausted.
        let mut exhausted_calls = 0usize;
        let exhausted = persist_guarded_with_retry(
            "temp",
            target,
            || Ok(()),
            |temp, _| {
                exhausted_calls += 1;
                Err((
                    temp,
                    io::Error::new(io::ErrorKind::PermissionDenied, "busy"),
                ))
            },
            |err| err.kind() == io::ErrorKind::PermissionDenied,
            2,
            Duration::ZERO,
        );
        assert_eq!(exhausted.unwrap_err().code, "IO_ERROR");
        assert_eq!(exhausted_calls, 3);
    }

    #[test]
    fn retry_transient_io_retries_transient_and_fails_closed() {
        let mut calls = 0usize;
        let ok = retry_transient_io_with(
            || {
                calls += 1;
                if calls < 3 {
                    Err(io::Error::new(io::ErrorKind::PermissionDenied, "locked"))
                } else {
                    Ok(42usize)
                }
            },
            |err| err.kind() == io::ErrorKind::PermissionDenied,
            4,
            Duration::ZERO,
        );
        assert_eq!(ok.unwrap(), 42);
        assert_eq!(calls, 3);

        let mut non_transient_calls = 0usize;
        let not_found = retry_transient_io_with(
            || {
                non_transient_calls += 1;
                Err::<(), _>(io::Error::new(io::ErrorKind::NotFound, "missing"))
            },
            |err| err.kind() == io::ErrorKind::PermissionDenied,
            4,
            Duration::ZERO,
        );
        assert_eq!(not_found.unwrap_err().kind(), io::ErrorKind::NotFound);
        assert_eq!(non_transient_calls, 1);
    }

    #[cfg(windows)]
    #[test]
    fn atomic_write_guarded_retries_windows_reader_without_delete_sharing() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("profile.json");
        fs::write(&target, b"old").unwrap();
        let reader = fs::OpenOptions::new()
            .read(true)
            .share_mode(0x1 | 0x2)
            .open(&target)
            .unwrap();
        let (started, wait) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                wait.recv().unwrap();
                std::thread::sleep(Duration::from_millis(25));
                drop(reader);
            });
            started.send(()).unwrap();
            atomic_write_guarded(&target, b"new", || Ok(())).unwrap();
        });
        assert_eq!(fs::read(&target).unwrap(), b"new");
    }
}

pub mod subagent_roster;
