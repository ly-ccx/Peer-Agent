//! Governed `project_agent` CapabilityProvider implementing `peer_runtime::providers::CapabilityProvider`.
//!
//! Every delegation, memory, and objective tool enters through the unified chain:
//! `CapabilityProvider -> Manifest -> RuntimeProjection(RuntimeMode::ProjectAgent) -> ToolCall -> PermissionGrant -> Evidence`.

use crate::{
    BotProfileStore, CommitAgentMessageRequest, ConversationSearchDocument,
    ConversationSearchIndex, CoordinationHub, DigestQueue, ExecutionObligationService,
    INTERACTIVE_INSPECT_CAPABILITY, INTERACTIVE_INSPECT_TOOL, InteractiveResultStore, MemoryFilter,
    MemoryStore, MessageSessionRequest, ObjectiveActions, ObjectiveStore, ProjectError,
    SessionSupervisor, SpawnCriterion, SpawnSessionRequest, UpdateObjectiveRequest,
    UserAnchorCandidate,
    acceptance::verdict_ref_for,
    memory_secret_reason, objective_action_card_id,
    objectives::{CreateObjectiveRequest, ObjectiveBudget, ObjectiveMilestone},
    quote_scope::{QuoteScope, diagnostic_id, visible_session},
    reply::{
        ComposeReplyInput, SessionStatusFact, StatusClaim, Surfacing, SurfacingEvent,
        decide_surfacing, normalize_proactivity, resolve_user_anchors,
    },
    skill_packs::{
        ACTIVATE_SKILL_PACK_CAPABILITY, ACTIVATE_SKILL_PACK_TOOL, all_skill_pack_ids,
        find_skill_pack,
    },
};
use peer_protocol::{ExecutionResourceScope, interactive_result::InteractiveOwner};
use peer_runtime::{
    CancellationToken,
    capability::{CapabilityError as HostError, ProviderPermission},
    model::NativeModel,
    providers::{
        CapabilityProvider, EffectFuture, EffectOutcome, PreparedEffect, ProviderCall,
        ToolOutputKind,
    },
};
use peer_store::ConversationStore;
use peer_store::delegation_handoff::DelegationHandoff;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[derive(Debug, Clone, Default)]
pub struct TurnExecutionState {
    pub(crate) logical: Option<crate::runner::logical::LogicalTurn>,
    pub workspace_id: String,
    pub workspace_path: PathBuf,
    pub conversation_id: String,
    pub turn_id: String,
    pub kind: String,
    pub(crate) allow_quiet: bool,
    pub(crate) autonomous_wake: bool,
    pub(crate) bus_parent: Option<String>,
    pub current_input_anchors: Vec<String>,
    pub current_input_id: String,
    pub(crate) quote_scope: QuoteScope,
    pub valid_user_message_ids: HashSet<String>,
    pub answered_user_message_ids: HashSet<String>,
    pub user_anchor_candidates: Vec<UserAnchorCandidate>,
    pub unreported_anchor_sessions: Vec<(String, String, String)>,
    pub prior_report_fact_keys: HashSet<String>,
    pub read_result_revisions: HashMap<String, String>,
    pub worker_model_selection: Value,
    pub reply_committed_id: Option<String>,
    pub post_reply_rejected: bool,
    pub(crate) cross_project_observation: bool,
    pub work_id: String,
    pub waiting_session_ids: Vec<String>,
    pub spawned_session_ids: Vec<String>,
    pub messaged_session_ids: Vec<String>,
    pub cancelled_session_ids: Vec<String>,
    pub coordination_notice_sessions: HashSet<String>,
    pub wake_reports: Arc<HashMap<String, crate::WorkSessionReport>>,
    pub published_interactive_refs: Vec<String>,
    pub activated_packs: Vec<String>,
    pub(crate) mounted_tools: Vec<MountedTool>,
    pub(crate) requested_mounted_tools: Vec<String>,
    pub(crate) memory_inputs: std::collections::BTreeMap<String, String>,
    pub(crate) learned_anchors: HashSet<String>,
    pub(crate) micro_attempted: bool,
    pub(crate) micro_proposals: std::collections::BTreeMap<String, Value>,
    pub(crate) memory_epoch: Option<u64>,
    pub(crate) learned_refs: Vec<Value>,
    pub memory_learned: Vec<String>,
    pub memory_used: Vec<String>,
    pub holds_lease: bool,
    pub(crate) matter: crate::matter::tools::TurnMatterAuthorization,
    pub(crate) matter_changes: Vec<Value>,
    pub(crate) pending_handoff: Option<(String, DelegationHandoff)>,
    pub(crate) turn_action: crate::turn_action::TurnActionFacts,
}

#[derive(Clone, Debug)]
pub(crate) struct MountedTool {
    pub alias: String,
    pub description: String,
    pub fits: bool,
}

pub(crate) struct CapFailure {
    pub(crate) err: ProjectError,
    extra: Option<Value>,
}

impl From<ProjectError> for CapFailure {
    fn from(err: ProjectError) -> Self {
        Self { err, extra: None }
    }
}

pub struct ProjectCapabilityProvider {
    data_home: PathBuf,
    supervisor: Arc<SessionSupervisor>,
    coordination: Arc<CoordinationHub>,
    verifier_model: Option<NativeModel>,
    reply_model: Option<NativeModel>,
    state: Arc<Mutex<TurnExecutionState>>,
    memory_epoch: Option<u64>,
    lease_epoch: Option<String>,
    routine_hooks: crate::routines::RoutineToolHooks,
}

impl ProjectCapabilityProvider {
    pub fn new(
        data_home: impl AsRef<Path>,
        supervisor: Arc<SessionSupervisor>,
        state: Arc<Mutex<TurnExecutionState>>,
    ) -> Self {
        Self::with_coordination(
            data_home,
            supervisor,
            Arc::new(CoordinationHub::new()),
            state,
        )
    }

    pub fn with_coordination(
        data_home: impl AsRef<Path>,
        supervisor: Arc<SessionSupervisor>,
        coordination: Arc<CoordinationHub>,
        state: Arc<Mutex<TurnExecutionState>>,
    ) -> Self {
        let lease_epoch = state
            .lock()
            .ok()
            .and_then(|state| coordination.lease_epoch(&state.workspace_id));
        Self {
            data_home: data_home.as_ref().to_path_buf(),
            supervisor,
            coordination,
            verifier_model: None,
            reply_model: None,
            state,
            memory_epoch: None,
            lease_epoch,
            routine_hooks: Default::default(),
        }
    }

    pub(crate) fn with_routine_hooks(mut self, hooks: crate::routines::RoutineToolHooks) -> Self {
        self.routine_hooks = hooks;
        self
    }

    pub(crate) fn with_memory_epoch(mut self, epoch: u64) -> Self {
        self.memory_epoch = Some(epoch);
        self
    }

    pub(crate) fn with_reply_model(mut self, model: NativeModel) -> Self {
        self.reply_model = Some(model);
        self
    }

    pub(crate) fn with_verifier_model(mut self, model: Option<NativeModel>) -> Self {
        self.verifier_model = model;
        self
    }

    fn manifest(name: &str, cap_id: &str, description: &str, schema: Value) -> (String, Value) {
        (
            name.to_owned(),
            json!({
                "capabilityId": cap_id,
                "displayName": name,
                "description": description,
                "sideEffectLevel": "L1",
                "modeScopes": ["project_agent"],
                "inputSchema": schema,
            }),
        )
    }
}

impl CapabilityProvider for ProjectCapabilityProvider {
    fn manifests(&self) -> Vec<(String, Value)> {
        let mut manifests = vec![
            Self::manifest(
                "spawn_session",
                "local.delegation.spawn_session",
                "Compatibility dispatch for explicitly authorized work without a Matter, or for an existing unbound Session. For new work, use create_matter and dispatch_matter_run. To rerun or supersede an existing task with its original specification, supply supersedes (on user turns, omitted fields are inherited; on wake turns, supply only supersedes). To retry a blocked isolation binding, supply its sessionId as supersedes and its isolationRevision as expectedIsolationRevision, with targetRepo or baseRef as needed.",
                json!({
                    "type": "object",
                    "anyOf": [{"required": ["title", "brief", "successCriteria", "kind", "readOnly"]}, {"required": ["supersedes"]}],
                    "properties": {
                        "anchorMessageIds": {
                            "type": "array",
                            "minItems": 1,
                            "items": {"type": "string"},
                            "description": "Optional on normal user turns (host auto-anchors to current user input when omitted)."
                        },
                        "title": {"type": "string", "maxLength": 60},
                        "brief": {"type": "string", "maxLength": 4000},
                        "kind": {"type": "string", "enum": ["code", "research", "docs", "ui", "ops", "other"]},
                        "readOnly": {"type": "boolean"},
                        "capabilityPreset": {
                            "type": "string",
                            "enum": ["read_only", "code_edit", "code_edit_and_shell", "web_research"],
                            "description": "Optional capability intent. Workers already have web tools and local diagnostics. Read-only workers cannot write files or run modifying commands."
                        },
                        "resourceTags": {"type":"array","maxItems":16,"items":{"type":"string"},"description":"Declared managed resources, e.g. cargo, gpu or port:3000."},
                        "requiredCapabilities": {
                            "type": "array",
                            "items": {"type": "string"},
                            "description": "Optional explicit worker capability IDs (host derives safe capabilities automatically from readOnly, capabilityPreset, and successCriteria when omitted)."
                        },
                        "priority": {"type": "string", "enum": ["high", "normal", "low"]},
                        "dependsOn": {"type": "array", "items": {"type": "string"}},
                        "supersedes": {"type": "string"},
                        "expectedIsolationRevision": {"type":"integer", "minimum":1, "description":"Use with supersedes to retry the specified blocked binding in place. A stale revision returns the current task without dispatching."},
                        "relatedNoticeId": {"type": "string", "description":"Delegate a helper for this Worker notice under its original user authorization. Supply at most one coordination source."},
                        "relatedRequestId": {"type": "string", "description":"Delegate a helper for this open Worker question under its original user authorization."},
                        "objectiveId": {"type": "string"},
                        "isolation": {"type": "string", "enum": ["auto", "none", "worktree"], "default": "auto"},
                        "targetRepo": {"type":"string", "description":"Authorized checkout key from the host candidate list. Use a direct child key, or . for the workspace checkout."},
                        "baseRef": {"type":"string", "description":"Locally available named Git ref. Defaults to the selected checkout HEAD."},
                        "runtimeSpec": peer_protocol::runtime_harness::worker_runtime_spec_schema(),
                        "successCriteria": {
                            "type": "array",
                            "minItems": 1,
                            "maxItems": 8,
                            "items": {
                                "type": "object",
                                "required": ["kind", "description"],
                                "properties": {
                                    "id": {"type": "string"},
                                    "kind": {
                                        "type": "string",
                                        "enum": ["command", "test", "file-contains", "file-exists", "model_review"],
                                        "description": "Use command/test/file-exists/file-contains for mechanical checks, and model_review for report completeness, audit, or quality checks (verified automatically by the independent verifier without requiring manual user sign-off). On read-only tasks that request web search or fetch, model_review items only guide the report and are not independently verified."
                                    },
                                    "description": {"type": "string"},
                                    "command": {"type": "string"},
                                    "path": {"type": "string"},
                                    "expect": {"type": "string"}
                                },
                                "additionalProperties": false
                            }
                        }
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "list_sessions",
                "local.delegation.list_sessions",
                "List delegated work sessions for this project.",
                json!({
                    "type": "object",
                    "properties": {
                        "status": {"type": "string"},
                        "limit": {"type": "integer", "minimum": 1, "maximum": 50}
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "get_session",
                "local.delegation.get_session",
                "Inspect a delegated work session summary or verified report.",
                json!({
                    "type": "object",
                    "required": ["sessionId"],
                    "properties": {
                        "sessionId": {"type": "string"},
                        "detail": {"type": "string", "enum": ["summary", "report", "coordination"]},
                        "followUpEpoch": {"type":"integer","minimum":0},
                        "beforeCursor": {"type":"string"},
                        "limit": {"type":"integer","minimum":1,"maximum":50},
                        "requestId": {"type":"string"},
                        "noticeId": {"type":"string"}
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "cancel_session",
                "local.delegation.cancel_session",
                "Cancel or dismiss an active, queued, failed, verification-failed, unaccepted result_ready, or stale cancelled delegated work session so it leaves the active follow-up list. Dead/failed/verification-failed sessions may be cancelled autonomously without waiting for a user turn.",
                json!({
                    "type": "object",
                    "required": ["sessionId", "reason"],
                    "properties": {
                        "sessionId": {"type": "string"},
                        "reason": {"type": "string"},
                        "requestId": {"type":"string"},
                        "expectedRequestRevision": {"type":"integer","minimum":1},
                        "receiptId": {"type":"string"}
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "control_work",
                "local.delegation.control_work",
                "Pause, cancel, or resume a delegated work session anchored to a user message.",
                json!({
                    "type": "object",
                    "required": ["sessionId", "action", "anchorMessageId"],
                    "properties": {
                        "sessionId": {"type": "string"},
                        "action": {"type": "string", "enum": ["pause", "cancel", "resume"]},
                        "anchorMessageId": {"type": "string"}
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "reprioritize_session",
                "local.delegation.reprioritize_session",
                "Change scheduling priority of a queued delegated session.",
                json!({
                    "type": "object",
                    "required": ["sessionId", "priority"],
                    "properties": {
                        "sessionId": {"type": "string"},
                        "priority": {"type": "string", "enum": ["high", "normal", "low"]},
                        "anchorMessageId": {"type": "string"}
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "message_session",
                "local.delegation.message_session",
                "Answer a pending worker question (answer), steer active work (amend), or continue a finished task in its existing conversation and workspace (followup).",
                json!({
                    "type": "object",
                    "required": ["sessionId", "text", "intent"],
                    "properties": {
                        "sessionId": {"type": "string"},
                        "text": {"type": "string", "maxLength": 8000},
                        "intent": {"type": "string", "enum": ["answer", "amend", "followup"]},
                        "expectedEpoch": {"type": "integer", "minimum": 0},
                        "requestId": {"type":"string"},
                        "expectedRequestRevision": {"type":"integer","minimum":1},
                        "receiptId": {"type":"string"},
                        "chosenOptionId": {"type":"string"},
                        "attachments": {"type": "array", "items": {"type": "string"}, "maxItems": 100}
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "escalate_worker_question",
                "local.delegation.escalate_worker_question",
                "Raise an in-scope Worker question to the user only when trusted evidence cannot resolve a product, scope, or priority decision, or when the host records the coordination loop guard.",
                json!({
                    "type":"object","required":["expectedRevision","reason","parentRationale"],
                    "properties":{
                        "requestId":{"type":"string"}, "sourceNoticeId":{"type":"string"},
                        "expectedRevision":{"type":"integer","minimum":1},
                        "reason":{"type":"string","enum":["product_ambiguity","scope_or_gate_change","priority_conflict","coordination_loop_guard"]},
                        "parentRationale":{"type":"string","minLength":1,"maxLength":1000},
                        "recommendedOptionId":{"type":"string"},
                        "question":{"type":"string","minLength":1,"maxLength":1000},
                        "options":{"type":"array","maxItems":5,"items":{"type":"object",
                            "required":["id","label","summary"],"additionalProperties":false,
                            "properties":{"id":{"type":"string","pattern":"^[A-Za-z0-9_-]{1,64}$"},
                            "label":{"type":"string","minLength":1,"maxLength":80},"summary":{"type":"string","minLength":1,"maxLength":300},
                            "recommended":{"type":"boolean"}}}}
                    },"additionalProperties":false
                }),
            ),
            Self::manifest(
                "verify_session",
                "local.delegation.verify_session",
                "Inspect acceptance or run bounded independent read-only verification for a completed session. A missing or failed verdict, force, or focus requests a new check.",
                json!({
                    "type": "object",
                    "required": ["sessionId"],
                    "properties": {
                        "sessionId": {"type": "string"},
                        "focus": {"type": "string", "maxLength": 500},
                        "operationId":{"type":"string","minLength":1,"maxLength":128},
                        "expectedVersion":{"type":"integer","minimum":1},
                        "force": {"type": "boolean"}
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "wait_for_sessions",
                "local.delegation.wait_for_sessions",
                "Deprecated compatibility tool. On user turns simply reply in natural text after spawning sessions; on wake turns output NO_REPLY to stay quiet while child sessions run.",
                json!({
                    "type": "object",
                    "required": ["sessionIds"],
                    "properties": {
                        "sessionIds": {"type": "array", "minItems": 1, "maxItems": 20, "items": {"type": "string"}}
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "post_reply",
                "local.delegation.post_reply",
                "Optional structured reply tool. Use only to attach quick-reply question options or override surfacing or sources. For normal answers, delegation acknowledgments, and wake summaries, simply output your reply directly as natural text.",
                json!({
                    "type": "object",
                    "required": ["text"],
                    "properties": {
                        "replyTo": {
                            "type": "array",
                            "items": {"type": "string"},
                            "description": "User message IDs from Current input anchors being answered. May be omitted on normal user turns to auto-anchor to the current user message; on wake turns when anchors are empty, pass proactive: true."
                        },
                        "text": {
                            "type": "string",
                            "maxLength": crate::reply::TEXT_MAX,
                            "description": "Your direct message spoken to the user. Write naturally like a human teammate: lead with clear conclusions in the user's language, and never expose internal tool names, JSON fields (like workerOutput), raw session UUIDs, or protocol status enums (like result_ready / verification_failed / supersedes)."
                        },
                        "proactive": {"type": "boolean"},
                        "sources": {
                            "type": "array",
                            "items": {"type": "string"},
                            "description": "Raw delegated work session UUIDs belonging to this project (NEVER file paths or directory names). Omit or pass [] when not citing delegated sessions."
                        },
                        "statusClaims": {
                            "type": "array",
                            "description": "Optional explicit status claims for cited sessions (host fills omitted claims from persisted host facts, while still rejecting any explicit claim that disagrees with host state).",
                            "items": {
                                "type": "object",
                                "required": ["sessionId", "status"],
                                "properties": {
                                    "sessionId": {"type": "string"},
                                    "status": {"type": "string"}
                                },
                                "additionalProperties": false
                            }
                        },
                        "question": {
                            "type": "object",
                            "properties": {
                                "options": {"type": "array", "items": {"type": "string"}},
                                "expiresAt": {"type": "string"},
                                "prompt": {"type": "string"},
                                "agentRequestId": {"type": "string"},
                                "expectedRequestRevision": {"type": "integer"}
                            },
                            "additionalProperties": false
                        }
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "set_proactivity",
                "local.delegation.set_proactivity",
                "Update this bot's proactive notification level anchored to a user message.",
                json!({
                    "type": "object",
                    "required": ["level", "anchorMessageId"],
                    "properties": {
                        "level": {"type": "string", "enum": ["quiet", "low", "standard", "high", "muted"]},
                        "anchorMessageId": {"type": "string"}
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "memory_search",
                "local.memory.search",
                "Search project facts and user preferences via FTS5 index.",
                json!({
                    "type": "object",
                    "required": ["query"],
                    "properties": {
                        "query": {"type": "string"},
                        "limit": {"type": "integer", "minimum": 1, "maximum": 50}
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "memory_write",
                "local.memory.write",
                "Record a sourced project fact/decision/procedure or user preference.",
                json!({
                    "type": "object",
                    "required": ["scope", "kind", "text", "sourceRefs"],
                    "properties": {
                        "scope": {"type": "string", "enum": ["project", "user"]},
                        "kind": {"type": "string", "enum": ["fact", "preference", "decision", "procedure", "responsibility"]},
                        "text": {"type": "string", "maxLength": 2000},
                        "sourceRefs": {"type": "array", "minItems": 1, "items": {"type": "string"}},
                        "pinned": {"type": "boolean"},
                        "anchorMessageId": {"type": "string"}
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "memory_forget",
                "local.memory.forget",
                "Mark a memory item as forgotten.",
                json!({
                    "type": "object",
                    "required": ["scope", "id"],
                    "properties": {
                        "scope": {"type": "string", "enum": ["project", "user"]},
                        "id": {"type": "string"},
                        "reason": {"type": "string"}
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "memory_list",
                "local.memory.list",
                "List active project and user memories.",
                json!({
                    "type": "object",
                    "properties": {
                        "scope": {"type": "string", "enum": ["project", "user"]},
                        "kind": {"type": "string"}
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "create_objective",
                "local.objective.create",
                "Create a tracked project objective with optional deterministic watches.",
                json!({
                    "type": "object",
                    "required": ["title", "outcome"],
                    "properties": {
                        "title": {"type": "string", "maxLength": 120},
                        "outcome": {"type": "string", "maxLength": 2000},
                        "autonomy": {"type": "string", "enum": ["report_only", "propose", "act"]},
                        "originMessageId": {"type": "string"},
                        "anchorMessageId": {"type": "string"},
                        "createdBy": {"type": "string", "enum": ["user_request", "agent_proposal"]},
                        "watches": {"type": "array"},
                        "milestones": {"type": "array"},
                        "successSignals": {"type": "array"},
                        "budget": {"type": "object"},
                        "deadline": {"type": "string"},
                        "requestId": {"type": "string"}
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "list_objectives",
                "local.objective.list",
                "List tracked objectives for this project.",
                json!({
                    "type": "object",
                    "properties": {},
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "get_objective",
                "local.objective.get",
                "Inspect a single tracked project objective by ID.",
                json!({
                    "type": "object",
                    "required": ["objectiveId"],
                    "properties": {
                        "objectiveId": {"type": "string"}
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "update_objective",
                "local.objective.update",
                "Update fields, watches, milestones, budget, or deadline of an existing objective.",
                json!({
                    "type": "object",
                    "required": ["objectiveId"],
                    "properties": {
                        "objectiveId": {"type": "string"},
                        "title": {"type": "string", "maxLength": 120},
                        "outcome": {"type": "string", "maxLength": 2000},
                        "autonomy": {"type": "string", "enum": ["report_only", "propose", "act"]},
                        "watches": {"type": "array"},
                        "milestones": {"type": "array"},
                        "successSignals": {"type": "array"},
                        "budget": {"type": "object"},
                        "deadline": {"type": ["string", "null"]},
                        "autoAccept": {"type": "boolean"},
                        "expectedVersion": {"type": "integer"}
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "pause_objective",
                "local.objective.pause",
                "Pause an active project objective.",
                json!({
                    "type": "object",
                    "required": ["objectiveId"],
                    "properties": {
                        "objectiveId": {"type": "string"},
                        "expectedVersion": {"type": "integer"}
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "resume_objective",
                "local.objective.resume",
                "Resume a paused project objective.",
                json!({
                    "type": "object",
                    "required": ["objectiveId"],
                    "properties": {
                        "objectiveId": {"type": "string"},
                        "expectedVersion": {"type": "integer"}
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "close_objective",
                "local.objective.close",
                "Close an objective as achieved or abandoned with optional evidence references.",
                json!({
                    "type": "object",
                    "required": ["objectiveId", "status"],
                    "properties": {
                        "objectiveId": {"type": "string"},
                        "status": {"type": "string", "enum": ["achieved", "abandoned"]},
                        "evidenceRefs": {"type": "array", "items": {"type": "string"}}
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "resume_session",
                "local.delegation.resume_session",
                "Resume a delegated work session. On wake, only host-confirmed recoverable technical interruptions with settled effects can resume.",
                json!({
                    "type": "object",
                    "required": ["sessionId"],
                    "properties": {
                        "sessionId": {"type": "string"},
                        "anchorMessageId": {"type": "string"}
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "get_verification_detail",
                "local.delegation.get_verification_detail",
                "Read host verification verdict details, criterion results, evidence references, and changed files for a session.",
                json!({
                    "type": "object",
                    "required": ["sessionId"],
                    "properties": {
                        "sessionId": {"type": "string"}
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "search_conversation",
                "local.delegation.search_history",
                "Search visible project conversation history by substring with automatic secret redaction.",
                json!({
                    "type": "object",
                    "required": ["query"],
                    "properties": {
                        "query": {"type": "string"},
                        "limit": {"type": "integer", "minimum": 1, "maximum": 50},
                        "kinds": {"type": "array", "items": {"type": "string"}}
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "send_agent_message",
                "local.delegation.send_agent_message",
                "Send a durable parent-to-child update, question, or answer via the coordination mailbox.",
                json!({
                    "type": "object",
                    "required": ["text", "purpose"],
                    "properties": {
                        "sessionId": {"type": "string", "maxLength": 200},
                        "text": {"type": "string", "maxLength": 4000},
                        "purpose": {"type": "string", "enum": ["update", "question", "answer"]},
                        "delivery": {"type": "string", "enum": ["mailbox_only", "ensure_turn"]},
                        "expectedRevision": {"type": "integer", "minimum": 0},
                        "expectedExecutionEpoch": {"type": "string", "maxLength": 200},
                        "replyTo": {"type": "string", "maxLength": 200},
                        "decisionRequest": {"type": "object"},
                        "decisionAnswer": {"type": "object"}
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "coordinate_work",
                "local.delegation.coordinate_work",
                "Query coordination v2 mandate revisions or issue revision-guarded work control actions.",
                json!({
                    "type": "object",
                    "required": ["action", "reason"],
                    "properties": {
                        "action": {"type": "string", "enum": ["parallel", "augment", "revise", "query", "answer", "cancel", "replace", "handoff", "resume", "assess"]},
                        "assessment": {"type": "object"},
                        "afterSessionId": {"type": "string", "maxLength": 200},
                        "eventId": {"type": "string", "maxLength": 200},
                        "payloadOffset": {"type": "integer", "minimum": 0},
                        "inputId": {"type": "string", "maxLength": 200},
                        "afterInputId": {"type": "string", "maxLength": 200},
                        "expectedWorkRevision": {"type": "integer", "minimum": 0},
                        "workId": {"type": "string", "maxLength": 200},
                        "sessionId": {"type": "string", "maxLength": 200},
                        "expectedRevision": {"type": "integer", "minimum": 0},
                        "reason": {"type": "string", "maxLength": 500},
                        "text": {"type": "string", "maxLength": 4000},
                        "replyTo": {"type": "string", "maxLength": 200},
                        "task": {"type": "object"}
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "read_work_notes",
                "local.continuity.read_notes",
                "Read scoped working-context notes persisted in the Coordination V2 journal.",
                json!({
                    "type": "object",
                    "properties": {
                        "workId": {"type": "string", "maxLength": 200},
                        "noteId": {"type": "string", "maxLength": 200},
                        "limit": {"type": "integer", "minimum": 1, "maximum": 50}
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "write_work_note",
                "local.continuity.write_note",
                "Write or update a named versioned working-context note using optimistic expectedRevision.",
                json!({
                    "type": "object",
                    "required": ["name", "text", "expectedRevision"],
                    "properties": {
                        "workId": {"type": "string", "maxLength": 200},
                        "name": {"type": "string", "maxLength": 120},
                        "text": {"type": "string", "maxLength": 12000},
                        "expectedRevision": {"type": "integer", "minimum": 0},
                        "sourceRefs": {"type": "array", "maxItems": 32, "items": {"type": "string", "maxLength": 300}}
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "search_work_history",
                "local.continuity.search_history",
                "Search bounded pages of work conversation history with automatic secret redaction.",
                json!({
                    "type": "object",
                    "properties": {
                        "workId": {"type": "string", "maxLength": 200},
                        "conversationId": {"type": "string", "maxLength": 200},
                        "query": {"type": "string", "maxLength": 500},
                        "before": {"type": "string", "maxLength": 300},
                        "limit": {"type": "integer", "minimum": 1, "maximum": 50}
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "prepare_context_handoff",
                "local.continuity.prepare_handoff",
                "Prepare a durable continuity handoff window in Coordination V2.",
                json!({
                    "type": "object",
                    "required": ["hint"],
                    "properties": {
                        "workId": {"type": "string", "maxLength": 200},
                        "hint": {"type": "string", "maxLength": 6000},
                        "previousWindowId": {"type": "string", "maxLength": 200},
                        "historyCursor": {"type": "string", "maxLength": 300}
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "inspect_execution_obligation",
                "local.delegation.inspect_execution_obligation",
                "Inspect unsettled execution obligations, recorder liveness, and allowed actions. Pass a resource conflict's claimId in obligationIds to inspect a legacy claim in this conversation.",
                json!({
                    "type": "object",
                    "properties": {
                        "sessionIds": {"type": "array", "minItems": 1, "maxItems": 20, "items": {"type": "string"}},
                        "obligationIds": {"type": "array", "minItems": 1, "maxItems": 20, "items": {"type": "string"}},
                        "detail": {"type": "string", "enum": ["summary", "evidence"]}
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "request_obligation_authorization",
                "local.delegation.request_obligation_authorization",
                "Request host authorization to retire/restore execution follow-up or close an unsettled claim. Proven-dead legacy close_claim may be host-issued without a user card.",
                json!({
                    "type": "object",
                    "required": ["items"],
                    "properties": {
                        "items": {
                            "type": "array",
                            "minItems": 1,
                            "maxItems": 20,
                            "items": {
                                "type": "object",
                                "required": ["obligationId", "sessionId", "operationId", "evidenceRevision", "actions"],
                                "properties": {
                                    "obligationId": {"type": "string"},
                                    "sessionId": {"type": "string"},
                                    "operationId": {"type": "string"},
                                    "evidenceRevision": {"type": "string"},
                                    "actions": {"type": "array", "minItems": 1, "items": {"type": "string"}}
                                },
                                "additionalProperties": false
                            }
                        }
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "resolve_execution_obligation",
                "local.delegation.resolve_execution_obligation",
                "Resolve confirmed execution obligations idempotently using grantId and idempotencyKey.",
                json!({
                    "type": "object",
                    "required": ["grantId", "idempotencyKey", "items"],
                    "properties": {
                        "grantId": {"type": "string"},
                        "idempotencyKey": {"type": "string", "minLength": 16, "maxLength": 128},
                        "items": {
                            "type": "array",
                            "minItems": 1,
                            "maxItems": 20,
                            "items": {
                                "type": "object",
                                "required": ["sessionId", "operationId", "actions"],
                                "properties": {
                                    "sessionId": {"type": "string"},
                                    "operationId": {"type": "string"},
                                    "actions": {"type": "array", "minItems": 1, "items": {"type": "string"}}
                                },
                                "additionalProperties": false
                            }
                        }
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "propose_objective_action",
                "local.objective.propose_action",
                "Reserve an auto-spawn or create a user-approval proposal card for an active objective watch event batch.",
                json!({
                    "type": "object",
                    "required": ["objectiveId", "eventIds", "task"],
                    "properties": {
                        "objectiveId": {"type": "string"},
                        "eventIds": {"type": "array", "minItems": 1, "maxItems": 20, "items": {"type": "string"}},
                        "task": {"type": "object"},
                        "forceProposal": {"type": "boolean"}
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                INTERACTIVE_INSPECT_TOOL,
                INTERACTIVE_INSPECT_CAPABILITY,
                "Inspect metadata or fallback text of an admitted fixed interactive result or publication receipt.",
                json!({
                    "type": "object",
                    "required": ["target", "view"],
                    "properties": {
                        "target": {"type": "object"},
                        "view": {"type": "string", "enum": ["metadata", "text", "program", "data", "evaluate"]},
                        "bindingId": {"type": "string"},
                        "selector": {"type": "object"},
                        "followupId": {"type": "string"},
                        "offset": {"type": "integer", "minimum": 0},
                        "limit": {"type": "integer", "minimum": 1, "maximum": 4000}
                    },
                    "additionalProperties": false
                }),
            ),
            Self::manifest(
                "activate_mounted_tools",
                "local.delegation.activate_mounted_tools",
                "Find admitted Skill and MCP tool aliases by keyword or request up to three aliases in the next model request. Activation does not grant permission.",
                json!({
                    "type":"object","additionalProperties":false,
                    "properties":{
                        "query":{"type":"string","maxLength":120},
                        "aliases":{"type":"array","minItems":1,"maxItems":3,"items":{"type":"string"}}
                    }
                }),
            ),
            Self::manifest(
                ACTIVATE_SKILL_PACK_TOOL,
                ACTIVATE_SKILL_PACK_CAPABILITY,
                "Activate one or more on-demand Project Agent capability packs to unlock their tools and receive their usage guide.",
                json!({
                    "type": "object",
                    "required": ["packs"],
                    "properties": {
                        "packs": {
                            "type": "array",
                            "minItems": 1,
                            "maxItems": 4,
                            "items": {
                                "type": "string",
                                "enum": all_skill_pack_ids()
                            },
                            "description": "Capability pack IDs to activate for the remainder of this turn."
                        }
                    },
                    "additionalProperties": false
                }),
            ),
        ];
        for (name, capability) in [
            ("memory_propose", "local.memory.propose"),
            ("memory_remember", "local.memory.remember"),
        ] {
            manifests.push(Self::manifest(
                name,
                capability,
                "Propose a reusable memory grounded in a verbatim clause from the current user message. Preferences in this project stay local.",
                json!({
                    "type": "object",
                    "required": ["text", "kind"],
                    "properties": {
                        "text": {"type": "string", "maxLength": 2000},
                        "kind": {"type": "string", "enum": ["fact", "preference", "decision", "procedure", "responsibility", "project_preference", "user_profile", "user_preference", "cross_project_rule"]},
                        "anchorMessageId": {"type": "string"},
                        "pinned": {"type": "boolean"},
                        "expiresAt": {"type": "string"},
                        "topicKey": {"type": "string", "maxLength": 120},
                        "topicValue": {"type": "string", "maxLength": 200},
                        "scope": {"type":"string","enum":["project","global"]},
                        "importance": {"type":"integer","minimum":1,"maximum":5},
                        "tags":{"type":"array","maxItems":16,"items":{"type":"string","maxLength":64}},
                        "applicability":{"type":"object","properties":{"condition":{"type":"string","maxLength":300},"paths":{"type":"array","maxItems":16,"items":{"type":"string"}}},"additionalProperties":false},
                        "operation":{"type":"string","enum":["ADD","NOOP","UPDATE","SUPERSEDE","CONFLICT"]},
                        "targetId":{"type":"string"},"expectedRevision":{"type":"string"}
                    },
                    "additionalProperties": false
                }),
            ));
        }
        manifests.push(Self::manifest("memory_read_topic","local.memory.read_topic","Read a governed Markdown topic by stable identity and optional revision.",json!({"type":"object","required":["topic_id"],"properties":{"topic_id":{"type":"string"},"revision":{"type":"string"},"offset":{"type":"integer","minimum":0}},"additionalProperties":false})));
        let bound = self
            .state
            .lock()
            .is_ok_and(|state| state.logical.as_ref().is_some_and(|t| t.task.is_some()));
        manifests.extend(crate::matter::tools::projected_manifests(bound));
        manifests.extend(crate::orchestration::services::manifests());
        manifests.extend(crate::routine_tools::manifests());
        // host_lease_status already has a shared ADR 160 manifest.
        manifests.extend(
            crate::bot_bus::tools::manifests()
                .into_iter()
                .filter(|(name, _)| name != "host_lease_status"),
        );
        manifests
    }

    fn prepare(
        &mut self,
        capability: &str,
        mut args: Value,
        _workspace: &Path,
        _home: &Path,
    ) -> Result<Box<dyn PreparedEffect>, HostError> {
        if let Some(t) = &self
            .state
            .lock()
            .map_err(|_| HostError("turn_state_unavailable"))?
            .logical
        {
            t.check()
                .map_err(|_| HostError("foreground_attempt_fenced"))?;
            if let Some((id, _)) = &t.task
                && !crate::matter::tools::bound_arguments(id, capability, &args)
            {
                return Err(HostError("MATTER_TARGET_FROZEN"));
            }
        }
        if crate::routine_tools::CAPABILITIES.contains(&capability) {
            return crate::routine_tools::RoutineEffect::prepare(
                capability,
                args,
                self.data_home.clone(),
                Arc::clone(&self.coordination),
                Arc::clone(&self.state),
                self.routine_hooks.clone(),
                self.lease_epoch.clone(),
            );
        }
        if let Some(tool) = crate::orchestration::services::tool_for(capability) {
            tool.validate_orchestration(&args)
                .map_err(|_| HostError("INVALID_INPUT"))?;
        } else if !capability.starts_with("local.delegation.")
            && !capability.starts_with("local.memory.")
            && !capability.starts_with("local.objective.")
            && !capability.starts_with("local.continuity.")
            && !crate::bot_bus::tools::CAPABILITIES.contains(&capability)
            && !crate::matter::tools::CAPABILITIES.contains(&capability)
            && capability != INTERACTIVE_INSPECT_CAPABILITY
        {
            return Err(HostError("tool_not_projected"));
        }
        if capability == crate::matter::tools::CANCEL_CAPABILITY {
            crate::matter::cancel_cleanup_flags(&args)
                .map_err(|_| HostError("INVALID_ARGUMENTS"))?;
        }
        if capability == "local.matter.matter_read" {
            crate::matter::normalize_matter_read_offsets(&mut args);
        }
        let search_root =
            if capability == "local.bus.project_search" && args["scope"] != "conversations" {
                Some(
                    self.state
                        .lock()
                        .map_err(|_| HostError("TURN_UNAVAILABLE"))?
                        .workspace_path
                        .clone(),
                )
            } else {
                None
            };
        let group = if let Some(tool) =
            crate::orchestration::services::tool_for(capability).filter(|t| t.is_group())
        {
            let access = {
                let s = self
                    .state
                    .lock()
                    .map_err(|_| HostError("PERMISSION_DENIED"))?;
                let logical = s
                    .logical
                    .as_ref()
                    .filter(|t| {
                        t.task.is_none()
                            && t.logical == s.conversation_id
                            && s.holds_lease
                            && !s.current_input_anchors.is_empty()
                    })
                    .ok_or(HostError("PERMISSION_DENIED"))?;
                if self
                    .lease_epoch
                    .as_deref()
                    .is_none_or(|e| !self.coordination.holds_generation(&s.workspace_id, e))
                {
                    return Err(HostError("LEASE_REQUIRED"));
                }
                logical
                    .group_access
                    .clone()
                    .ok_or(HostError("PERMISSION_DENIED"))?
            };
            Some(
                crate::group_chat::control::Request::new(
                    &self.data_home,
                    access,
                    tool.wire_name(),
                    args.clone(),
                )
                .map_err(|e| HostError(e.code))?,
            )
        } else {
            None
        };
        Ok(Box::new(PreparedProjectEffect {
            group,
            search_root,
            capability: capability.to_owned(),
            args,
            data_home: self.data_home.clone(),
            supervisor: Arc::clone(&self.supervisor),
            coordination: Arc::clone(&self.coordination),
            verifier_model: self.verifier_model.clone(),
            reply_model: self.reply_model.clone(),
            state: Arc::clone(&self.state),
            memory_epoch: self.memory_epoch,
            lease_epoch: self.lease_epoch.clone(),
            admission: None,
        }))
    }
}

struct PreparedProjectEffect {
    group: Option<crate::group_chat::control::Request>,
    search_root: Option<PathBuf>,
    capability: String,
    args: Value,
    data_home: PathBuf,
    supervisor: Arc<SessionSupervisor>,
    coordination: Arc<CoordinationHub>,
    verifier_model: Option<NativeModel>,
    reply_model: Option<NativeModel>,
    state: Arc<Mutex<TurnExecutionState>>,
    memory_epoch: Option<u64>,
    lease_epoch: Option<String>,
    admission: Option<peer_runtime::providers::EffectAdmission>,
}

impl PreparedEffect for PreparedProjectEffect {
    fn args(&self) -> &Value {
        &self.args
    }

    fn admission(&mut self, port: peer_runtime::providers::EffectAdmission) {
        self.admission = Some(port);
    }

    fn destructive_review(&self) -> Option<&'static str> {
        (self.capability == crate::matter::tools::CANCEL_CAPABILITY && self.args["force"] == true)
            .then_some(crate::matter::tools::FORCE_CLEANUP_REVIEW)
    }

    fn requires_scoped_approval(&self) -> bool {
        self.capability == crate::matter::tools::CANCEL_CAPABILITY
    }

    fn write_scope_facts(&self) -> Option<Value> {
        self.group
            .as_ref()?
            .review
            .as_ref()
            .map(|review| json!({"kind":"group","groupReview":review}))
    }
    fn requires_once_approval(&self) -> bool {
        if let Some(group) = &self.group {
            return group.ask();
        }
        self.capability == "local.bus.host_lease_request"
            && self.args["ttl_ms"].as_u64().is_some_and(|ms| ms > 900_000)
            || self.capability == "local.host.lease.request"
                && self.args["ttlMs"].as_u64().is_some_and(|ms| ms > 900_000)
    }

    fn output_kind(&self) -> ToolOutputKind {
        if self.group.is_some() && self.permission() == ProviderPermission::Read {
            return ToolOutputKind::TurnObservation;
        }
        if self.capability == "local.bus.list_bots"
            && self.state.lock().is_ok_and(|state| {
                BotProfileStore::new(&self.data_home)
                    .read(&state.workspace_id)
                    .is_some_and(|profile| profile.is_global())
            })
        {
            ToolOutputKind::TurnObservation
        } else {
            ToolOutputKind::Structured
        }
    }

    fn read_scope(&self) -> Result<Option<&std::path::Path>, HostError> {
        Ok(self.search_root.as_deref())
    }

    fn permission(&self) -> ProviderPermission {
        if self.group.as_ref().is_some_and(|g| g.replay)
            || crate::orchestration::services::tool_for(&self.capability)
                .is_some_and(|t| t.is_read_only())
        {
            ProviderPermission::Read
        } else {
            ProviderPermission::ProjectControl
        }
    }

    fn scopes(&self) -> Result<Vec<ExecutionResourceScope>, HostError> {
        Ok(vec![])
    }

    fn start(
        self: Box<Self>,
        call: ProviderCall,
        cancel: CancellationToken,
    ) -> Result<EffectFuture, HostError> {
        Ok(Box::pin(async move {
            if !self
                .state
                .lock()
                .is_ok_and(|s| s.logical.as_ref().is_none_or(|t| t.check().is_ok()))
            {
                return EffectOutcome::not_dispatched("foreground_attempt_fenced");
            }
            if self.group.is_some()
                || self.destructive_review().is_some()
                || matches!(
                    self.capability.as_str(),
                    "local.worktree.worktree_handoff_resolve"
                        | "local.matter.matter_spec_write"
                        | "local.bus.bus_broadcast"
                        | "local.bus.host_lease_request"
                        | "local.bus.host_lease_release"
                )
            {
                let Some(gate) = &self.admission else {
                    return EffectOutcome::not_dispatched("runtime_approval_unavailable");
                };
                if let Err(error) = gate.check().await {
                    return EffectOutcome::not_dispatched(error.0);
                }
            }
            if cancel.is_cancelled() {
                return EffectOutcome {
                    status: "cancelled",
                    output: json!({"ok": false, "error": "CANCELLED"}),
                    error: Some("CANCELLED"),
                    artifacts: vec![],
                    ended: true,
                    materialization: None,
                    input_diagnostic: None,
                    not_dispatched: true,
                };
            }
            let files = if let Some(root) = &self.search_root {
                let Some(port) = self.admission.clone() else {
                    return EffectOutcome::not_dispatched("PERMISSION_DENIED");
                };
                let ws = match self.state.lock() {
                    Ok(s) => s.workspace_id.clone(),
                    Err(_) => return EffectOutcome::not_dispatched("TURN_UNAVAILABLE"),
                };
                match crate::orchestration::services::file_matches(
                    &self.data_home,
                    &ws,
                    root,
                    self.args["query"].as_str().unwrap_or_default(),
                    port,
                    cancel.clone(),
                )
                .await
                {
                    Ok(rows) => rows,
                    Err(e) => return EffectOutcome::failed(e.code),
                }
            } else {
                Default::default()
            };
            let lease_changed = (self.capability.starts_with("local.matter.")
                || self.capability.starts_with("local.bot.roster_"))
                && self.lease_epoch.as_deref().is_some_and(|epoch| {
                    self.state.lock().map_or(true, |state| {
                        !self
                            .coordination
                            .holds_generation(&state.workspace_id, epoch)
                    })
                });
            let res = if lease_changed {
                Err(ProjectError::code("LEASE_REQUIRED").into())
            } else if let Some(group) = &self.group {
                group
                    .run(&self.data_home, |profiles| {
                        let s = self
                            .state
                            .lock()
                            .map_err(|_| ProjectError::code("TURN_UNAVAILABLE"))?;
                        if cancel.is_cancelled()
                            || s.conversation_id != call.conversation_id()
                            || self.lease_epoch.as_deref().is_none_or(|e| {
                                !self.coordination.holds_generation(&s.workspace_id, e)
                            })
                        {
                            return Err(ProjectError::code("PERMISSION_DENIED"));
                        }
                        s.logical
                            .as_ref()
                            .ok_or_else(|| ProjectError::code("PERMISSION_DENIED"))?
                            .check()?;
                        if !profiles.is_empty() {
                            let mutes = self
                                .supervisor
                                .scheduler()
                                .bus()?
                                .store
                                .transaction(|tx| tx.mutes())?;
                            if mutes.contains("*")
                                || profiles.iter().any(|p| mutes.contains(&p.workspace_id))
                            {
                                return Err(ProjectError::code("BUS_MUTED"));
                            }
                        }
                        Ok(())
                    })
                    .map_err(|err| {
                        let extra = if matches!(
                            err.code,
                            "OUTCOME_UNKNOWN" | "GROUP_ALREADY_EXISTS" | "RATE_LIMITED"
                        ) {
                            serde_json::from_str::<Value>(&err.detail)
                                .ok()
                                .map(|details| json!({"details":details}))
                        } else {
                            None
                        };
                        CapFailure { err, extra }
                    })
            } else if let Some(tool) = crate::orchestration::services::tool_for(&self.capability) {
                (|| -> Result<_, ProjectError> {
                    let mut state = self
                        .state
                        .lock()
                        .map_err(|_| ProjectError::code("TURN_UNAVAILABLE"))?;
                    if state.conversation_id != call.conversation_id()
                        || self.lease_epoch.as_deref().is_none_or(|epoch| {
                            !self
                                .coordination
                                .holds_generation(&state.workspace_id, epoch)
                        })
                    {
                        return Err(ProjectError::code("LEASE_REQUIRED"));
                    }
                    crate::orchestration::services::execute(
                        &self.data_home,
                        &self.supervisor,
                        &mut state,
                        tool,
                        &self.args,
                        files,
                        self.lease_epoch
                            .as_deref()
                            .ok_or_else(|| ProjectError::code("LEASE_REQUIRED"))?,
                    )
                })()
                .map_err(Into::into)
            } else if crate::bot_bus::tools::CAPABILITIES.contains(&self.capability.as_str()) {
                (|| -> Result<_, ProjectError> {
                    let state = self
                        .state
                        .lock()
                        .map_err(|_| ProjectError::code("TURN_UNAVAILABLE"))?;
                    let epoch = self
                        .lease_epoch
                        .as_deref()
                        .filter(|e| self.coordination.holds_generation(&state.workspace_id, e))
                        .ok_or_else(|| ProjectError::code("LEASE_REQUIRED"))?;
                    crate::bot_bus::tools::execute(
                        self.supervisor.scheduler().bus()?,
                        &self.capability,
                        &self.args,
                        &state,
                        epoch,
                    )
                })()
                .map_err(Into::into)
            } else if self.capability.starts_with("local.memory.")
                || (self.capability == ACTIVATE_SKILL_PACK_CAPABILITY
                    && self.args["packs"].as_array().is_some_and(|packs| {
                        packs
                            .iter()
                            .any(|pack| pack.as_str().is_some_and(|id| id.trim() == "memory"))
                    }))
            {
                self.execute_memory(call.tool_call_id())
            } else if self.capability == "local.delegation.post_reply" {
                self.post_checked_reply(call.tool_call_id(), &cancel).await
            } else if self.capability == "local.delegation.verify_session" {
                self.verify_session(&cancel).await
            } else if matches!(
                self.capability.as_str(),
                "local.delegation.inspect_execution_obligation"
                    | "local.delegation.request_obligation_authorization"
                    | "local.delegation.resolve_execution_obligation"
            ) {
                execute_async_obligation_capability(
                    &self.capability,
                    &self.args,
                    &self.data_home,
                    &self.supervisor,
                    &self.coordination,
                    &self.state,
                    call.tool_call_id(),
                )
                .await
            } else {
                execute_project_capability(
                    &self.capability,
                    &self.args,
                    &self.data_home,
                    &self.supervisor,
                    &self.coordination,
                    &self.state,
                    call.tool_call_id(),
                    None,
                )
            };
            match res {
                Ok(output) => EffectOutcome {
                    status: "success",
                    output,
                    error: None,
                    artifacts: vec![],
                    ended: true,
                    materialization: None,
                    input_diagnostic: None,
                    not_dispatched: false,
                },
                Err(failure) => {
                    let mut out = json!({
                        "ok": false,
                        "error": failure.err.code,
                        "message": failure.err.detail,
                    });
                    if failure.err.code == "PROFILE_UNAVAILABLE"
                        && let Ok(details) = serde_json::from_str::<Value>(&failure.err.detail)
                    {
                        out["message"] = details["reason"].clone();
                        out["details"] = details;
                    }
                    if failure.err.code == "PERMISSION_DENIED"
                        && failure.err.detail == peer_protocol::subagent_roster::EDIT_DISABLED
                    {
                        out["details"] = json!({"causeCode":"ROSTER_EDIT_DISABLED"});
                    }
                    if let (Some(dst), Some(Value::Object(src))) =
                        (out.as_object_mut(), failure.extra)
                    {
                        for (k, v) in src {
                            dst.insert(k, v);
                        }
                    }
                    EffectOutcome {
                        status: "failed",
                        output: out,
                        error: Some(failure.err.code),
                        artifacts: vec![],
                        ended: true,
                        materialization: None,
                        input_diagnostic: None,
                        not_dispatched: false,
                    }
                }
            }
        }))
    }
}

impl PreparedProjectEffect {
    fn execute_memory(&self, call_id: &str) -> Result<Value, CapFailure> {
        use crate::memory::policy::{PolicyGate, effective_memory_policy};
        let workspace = self
            .state
            .lock()
            .map_err(|_| ProjectError::code("turn_state_unavailable"))?
            .workspace_id
            .clone();
        let rejection = |policy: crate::memory::policy::EffectiveMemoryPolicy| CapFailure {
            err: ProjectError::code("memory_disabled"),
            extra: Some(policy.rejection()),
        };
        let admission = PolicyGate::open(&self.data_home, &workspace)
            .map_err(|_| rejection(effective_memory_policy(&self.data_home, &workspace)))?;
        if self
            .lease_epoch
            .as_deref()
            .is_some_and(|epoch| !self.coordination.holds_generation(&workspace, epoch))
        {
            return Err(ProjectError::code("LEASE_REQUIRED").into());
        }
        let available = if matches!(
            self.capability.as_str(),
            "local.memory.propose"
                | "local.memory.remember"
                | "local.memory.read_topic"
                | "local.memory.search"
        ) {
            crate::memory::proposal::available(&admission.1)
        } else {
            admission.1.allows_legacy_read()
        };
        if !available
            || self
                .memory_epoch
                .is_some_and(|epoch| epoch != admission.1.policy_epoch)
        {
            return Err(rejection(admission.1));
        }
        // The same gate protects the tool entry and all synchronous store commits.
        execute_project_capability(
            &self.capability,
            &self.args,
            &self.data_home,
            &self.supervisor,
            &self.coordination,
            &self.state,
            call_id,
            Some(&admission),
        )
    }

    async fn post_checked_reply(
        &self,
        id: &str,
        cancel: &CancellationToken,
    ) -> Result<Value, CapFailure> {
        use crate::reply::repair::{Pass, repair_once};
        let commit = |pass: Pass<'_>| {
            let mut state = self
                .state
                .lock()
                .map_err(|_| ProjectError::code("STATE_LOCK_POISONED"))?;
            if !state.holds_lease
                || state.reply_committed_id.is_some()
                || self.lease_epoch.as_deref().is_some_and(|epoch| {
                    !self
                        .coordination
                        .holds_generation(&state.workspace_id, epoch)
                })
            {
                return Err(ProjectError::code("LEASE_REQUIRED").into());
            }
            commit_reply_pass(
                &self.args,
                &self.data_home,
                &self.supervisor,
                &mut state,
                id,
                ReplyOrigin::Structured,
                pass,
            )
        };
        let mut pending = None;
        let initial = commit(Pass::Inspect(&mut pending));
        let result = if let Some(input) = pending {
            let scope = self
                .state
                .lock()
                .map_err(|_| ProjectError::code("STATE_LOCK_POISONED"))?
                .workspace_id
                .clone();
            let repaired = repair_once(
                &self.data_home,
                &scope,
                &input,
                self.reply_model.as_ref(),
                cancel,
                std::time::Duration::from_secs(8),
            )
            .await;
            // Rebuild facts and ownership from the host after releasing the lock across HTTP.
            commit(Pass::Finish(repaired))
        } else {
            initial
        };
        if result.is_err()
            && let Ok(mut state) = self.state.lock()
        {
            state.post_reply_rejected = true;
        }
        result
    }

    async fn verify_session(&self, cancel: &CancellationToken) -> Result<Value, CapFailure> {
        let sid = self.args["sessionId"]
            .as_str()
            .ok_or_else(|| ProjectError::code("invalid_input"))?;
        let focus = self.args["focus"]
            .as_str()
            .map(str::trim)
            .filter(|focus| !focus.is_empty());
        if focus.is_some_and(|text| text.chars().count() > 500) {
            return Err(ProjectError::code("invalid_input").into());
        }
        let (workspace, plan) = {
            let state = self
                .state
                .lock()
                .map_err(|_| ProjectError::code("STATE_LOCK_POISONED"))?;
            if !state.holds_lease {
                return Err(ProjectError::code("LEASE_REQUIRED").into());
            }
            check_quote_scope(&state, &self.supervisor, sid)?;
            let plan =
                self.supervisor
                    .plan_for_bot(&state.workspace_id, &state.conversation_id, sid)?;
            (state.workspace_id.clone(), plan)
        };
        let origin = &plan["delegationOrigin"];
        let operation = self.args["operationId"].as_str().map(str::to_owned);
        let version = self.args["expectedVersion"].as_i64();
        let bound = origin["matterId"].is_string();
        if bound && (operation.is_none() || version.is_none()) {
            return Err(ProjectError::code("UPGRADE_REQUIRED").into());
        }
        let force = self.args["force"] == true || focus.is_some();
        // A session whose evidence the verifier cannot read needs no check until
        // one is forced; its recorded host errors stay visible (ADR 137 D2).
        let review_not_required = crate::acceptance::independent_review_not_required(&plan);
        let missing_or_failed = !review_not_required
            && (origin["independentVerifier"] == "failed"
                || origin["independentVerifier"] == "missing"
                || origin["independentVerifier"].is_null()
                || plan["verificationReport"]["passed"] == false);
        if bound || ((force || missing_or_failed) && self.verifier_model.is_some()) {
            // Ordinary conversation execution is local-thread only. Keep it on a
            // blocking-pool thread while the provider effect stays Send.
            let epoch = self
                .coordination
                .lease_epoch(&workspace)
                .ok_or_else(|| ProjectError::code("LEASE_REQUIRED"))?;
            let coordination = Arc::clone(&self.coordination);
            let runtime = tokio::runtime::Handle::current();
            let supervisor = Arc::clone(&self.supervisor);
            let focus = focus.map(str::to_owned);
            let model = self.verifier_model.clone();
            let child = cancel.child_token();
            let _cancel_on_drop = child.clone().drop_guard();
            return Ok(tokio::task::spawn_blocking(move || {
                runtime.block_on(supervisor.verify_requested_session(
                    plan,
                    focus.as_deref(),
                    model.as_ref(),
                    &child,
                    || coordination.holds_generation(&workspace, &epoch),
                    operation.as_deref(),
                    version,
                ))
            })
            .await
            .map_err(|_| ProjectError::code("verifier_task_failed"))??);
        }
        let decision = self
            .supervisor
            .settle_session(&workspace, sid, false, false, None, true)?;
        Ok(json!({"ok": true, "sessionId": sid, "decision": decision, "reverified": false}))
    }
}

fn quote_scope_failure(
    state: &TurnExecutionState,
    supervisor: &SessionSupervisor,
    target_session: Option<&str>,
) -> CapFailure {
    let attempted_session = target_session.and_then(diagnostic_id).filter(|id| {
        supervisor
            .find_plan_by_session(&state.workspace_id, id)
            .is_some_and(|plan| {
                visible_session(&plan, &state.workspace_id, &state.conversation_id, id)
            })
    });
    let mut extra = state.quote_scope.diagnostic().unwrap_or_default();
    extra["attemptedSessionId"] = json!(attempted_session);
    CapFailure {
        err: ProjectError::new(
            "out_of_scope",
            "Target session is outside quoted user message scope",
        ),
        extra: Some(extra),
    }
}

fn check_quote_scope(
    state: &TurnExecutionState,
    supervisor: &SessionSupervisor,
    target_session: &str,
) -> Result<(), CapFailure> {
    if state.quote_scope.allows(target_session) {
        Ok(())
    } else {
        Err(quote_scope_failure(state, supervisor, Some(target_session)))
    }
}

fn resolve_anchors_for_state(
    supplied: &[String],
    state: &TurnExecutionState,
) -> Result<Vec<String>, CapFailure> {
    if state.user_anchor_candidates.is_empty() {
        if supplied
            .iter()
            .any(|a| !state.valid_user_message_ids.contains(a.trim()))
        {
            return Err(ProjectError::code("invalid_anchor").into());
        }
        return Ok(supplied.iter().map(|s| s.trim().to_owned()).collect());
    }
    resolve_user_anchors(supplied, &state.user_anchor_candidates).map_err(|(err, diag)| {
        CapFailure {
            err,
            extra: Some(diag),
        }
    })
}

#[derive(PartialEq, Eq)]
pub(crate) enum ReplyOrigin {
    Structured,
    Natural,
    DispatchReceipt,
    FailureNotice,
}

fn remember_proposal(home: &Path, state: &mut TurnExecutionState, anchor: &str, output: &Value) {
    if output["ok"] == true {
        state.learned_anchors.insert(anchor.into());
    }
    if let Some(id) = output["learned"]["id"].as_str() {
        let Ok(reference) = serde_json::from_value(output["learned"].clone()) else {
            return;
        };
        let Ok(db) = crate::memory::migration::open_memory_governance(home) else {
            return;
        };
        if db
            .record_attribution(
                &reference,
                &state.turn_id,
                "learned",
                crate::parse_iso_ms(&crate::now_iso()).unwrap_or_default(),
            )
            .is_err()
        {
            return;
        }
        if output["userCorrected"] == true {
            let _ = db.record_attribution(
                &reference,
                &state.turn_id,
                "user_corrected",
                crate::parse_iso_ms(&crate::now_iso()).unwrap_or_default(),
            );
        }
        if !state.memory_learned.iter().any(|known| known == id) {
            state.memory_learned.push(id.into());
            state.learned_refs.push(output["learned"].clone());
        }
    }
}

fn capture_explicit_requests(home: &Path, state: &mut TurnExecutionState) {
    use crate::memory::{policy::PolicyGate, proposal};
    if state.cross_project_observation || state.memory_epoch.is_none() {
        return;
    }
    let pending: Vec<_> = state
        .memory_inputs
        .iter()
        .filter(|(id, _)| !state.learned_anchors.contains(*id))
        .filter_map(|(id, text)| {
            Some((
                id.clone(),
                text.clone(),
                proposal::explicit_clause(text)?.to_owned(),
            ))
        })
        .collect();
    if pending.is_empty() {
        return;
    }
    let Ok((_gate, policy)) = PolicyGate::open(home, &state.workspace_id) else {
        return;
    };
    if Some(policy.policy_epoch) != state.memory_epoch || !proposal::available(&policy) {
        return;
    }
    for (id, input, text) in pending {
        let kind = if crate::memory::is_global_bot(home, &state.workspace_id) {
            "user_preference"
        } else {
            "project_preference"
        };
        let args = state
            .micro_proposals
            .remove(&id)
            .unwrap_or_else(|| json!({"kind":kind,"text":text}));
        if args.is_null() {
            continue;
        }
        if let Ok(result) =
            proposal::propose(home, &state.workspace_path, &policy, &id, &input, &args)
        {
            remember_proposal(home, state, &id, &result);
        }
    }
}

pub(crate) fn commit_composed_reply(
    args: &Value,
    data_home: &Path,
    supervisor: &SessionSupervisor,
    state: &mut TurnExecutionState,
    tool_call_id: &str,
    origin: ReplyOrigin,
) -> Result<Value, CapFailure> {
    commit_reply_pass(
        args,
        data_home,
        supervisor,
        state,
        tool_call_id,
        origin,
        crate::reply::repair::Pass::Host,
    )
}

fn commit_reply_pass(
    args: &Value,
    data_home: &Path,
    supervisor: &SessionSupervisor,
    state: &mut TurnExecutionState,
    tool_call_id: &str,
    origin: ReplyOrigin,
    pass: crate::reply::repair::Pass<'_>,
) -> Result<Value, CapFailure> {
    let natural = origin != ReplyOrigin::Structured;
    let fallback = origin == ReplyOrigin::FailureNotice;
    let text = args["text"]
        .as_str()
        .ok_or_else(|| ProjectError::code("invalid_input"))?;
    let redacted;
    let text = if state.cross_project_observation && !natural {
        redacted = crate::runner::tool_preview::redacted_observation_reply(text);
        &redacted
    } else {
        text
    };
    let mut proactive = args["proactive"].as_bool().unwrap_or(false);
    let raw_reply_to: Vec<String> = args["replyTo"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let mut reply_to = if raw_reply_to.is_empty() {
        if !proactive && state.kind == "user" && !state.current_input_anchors.is_empty() {
            state.current_input_anchors.clone()
        } else {
            Vec::new()
        }
    } else {
        resolve_anchors_for_state(&raw_reply_to, state)?
    };
    let raw_sources: Vec<String> = args["sources"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let mut status_claims: Vec<StatusClaim> = args["statusClaims"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|item| {
                    Some(StatusClaim {
                        session_id: item["sessionId"].as_str()?.to_owned(),
                        status: item["status"].as_str()?.to_owned(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let question = args.get("question").filter(|v| v.is_object()).cloned();

    let sessions = supervisor.list_sessions(&state.workspace_id);
    let project_session_ids: HashSet<String> =
        sessions.iter().map(|s| s.session_id.clone()).collect();
    // Normalize optional `session:` prefix when it matches a real project session,
    // deduplicate sources, merge any claimed real project session IDs, and auto-fill
    // omitted statusClaims from persisted host facts while preserving strict rejection
    // of explicit mismatched claims and forged sources.
    let mut sources: Vec<String> = Vec::new();
    let mut seen_sources = HashSet::new();
    for raw in raw_sources {
        let trimmed = raw.trim();
        let normalized = if project_session_ids.contains(trimmed) {
            trimmed.to_owned()
        } else if let Some(stripped) = trimmed.strip_prefix("session:")
            && project_session_ids.contains(stripped)
        {
            stripped.to_owned()
        } else {
            raw
        };
        if (!natural || project_session_ids.contains(&normalized))
            && seen_sources.insert(normalized.clone())
        {
            sources.push(normalized);
        }
    }
    for claim in &mut status_claims {
        if !project_session_ids.contains(&claim.session_id)
            && let Some(stripped) = claim.session_id.trim().strip_prefix("session:")
            && project_session_ids.contains(stripped)
        {
            claim.session_id = stripped.to_owned();
        }
        if project_session_ids.contains(&claim.session_id)
            && seen_sources.insert(claim.session_id.clone())
        {
            sources.push(claim.session_id.clone());
        }
    }
    if natural || state.kind == "user" {
        for sid in state
            .spawned_session_ids
            .iter()
            .chain(&state.messaged_session_ids)
        {
            if project_session_ids.contains(sid) && seen_sources.insert(sid.clone()) {
                sources.push(sid.clone());
            }
        }
    }
    let unreported_anchor_sessions: Vec<_> = state
        .unreported_anchor_sessions
        .iter()
        .filter(|(_, sid, revision)| {
            origin != ReplyOrigin::DispatchReceipt
                && !state.messaged_session_ids.contains(sid)
                && !state.cancelled_session_ids.contains(sid)
                && sessions.iter().any(|session| {
                    session.session_id == *sid
                        && session.updated_at == *revision
                        && session.status == "result_ready"
                })
        })
        .map(|(anchor, sid, _)| (anchor.clone(), sid.clone()))
        .collect();
    if natural {
        for session in sessions
            .iter()
            .filter(|session| session.status == "result_ready")
        {
            let sid = &session.session_id;
            let read_this_revision = state.read_result_revisions.get(sid)
                == Some(&session.updated_at)
                || state.wake_reports.get(sid).is_some_and(|report| {
                    report.summary.status == "result_ready"
                        && report.summary.updated_at == session.updated_at
                });
            let anchored = unreported_anchor_sessions
                .iter()
                .any(|(anchor, id)| id == sid && reply_to.contains(anchor));
            let already_reported = state
                .prior_report_fact_keys
                .contains(&crate::reply::result_fact_key(sid, &session.updated_at));
            let cite = origin == ReplyOrigin::Natural
                && (read_this_revision || anchored)
                && !already_reported
                && !state.messaged_session_ids.contains(sid)
                && !state.cancelled_session_ids.contains(sid);
            if cite {
                if seen_sources.insert(sid.clone()) {
                    sources.push(sid.clone());
                }
            } else if seen_sources.remove(sid) {
                sources.retain(|source| source != sid);
            }
        }
    }
    // When a wake turn posts a reply citing sessions whose originating user input has not yet
    // received any agent_reply (e.g. after `wait_for_sessions`), inherit those unanswered
    // anchors automatically so the user message transitions cleanly to replied.
    if state.kind == "wake" && reply_to.is_empty() && !sources.is_empty() {
        let mut seen_reply_to = HashSet::new();
        for sid in &sources {
            if let Some(sess) = sessions.iter().find(|s| s.session_id == *sid) {
                for anc in &sess.anchor_message_ids {
                    if state.valid_user_message_ids.contains(anc)
                        && (fallback || !state.answered_user_message_ids.contains(anc))
                        && seen_reply_to.insert(anc.clone())
                    {
                        reply_to.push(anc.clone());
                    }
                }
            }
        }
    }
    let mut fact_ids = sources.clone();
    for (anchor, id) in &unreported_anchor_sessions {
        if reply_to.contains(anchor) && project_session_ids.contains(id) && !fact_ids.contains(id) {
            fact_ids.push(id.clone())
        }
    }
    let reports: Vec<_> = fact_ids
        .iter()
        .map(|sid| {
            state
                .wake_reports
                .get(sid)
                .filter(|report| {
                    sessions.iter().any(|session| {
                        session.session_id == *sid
                            && session.updated_at == report.summary.updated_at
                    })
                })
                .cloned()
                .or_else(|| supervisor.read_report(&state.workspace_id, sid).ok())
        })
        .collect();
    let session_facts: Vec<SessionStatusFact> = fact_ids
        .iter()
        .zip(&reports)
        .filter_map(|(sid, rep)| {
            let s = sessions.iter().find(|s| s.session_id == *sid)?;
            let rep = rep.as_ref().filter(|report| {
                report.summary.status == s.status && report.summary.updated_at == s.updated_at
            });
            Some(SessionStatusFact {
                session_id: s.session_id.clone(),
                status: s.status.clone(),
                source_revision: Some(s.updated_at.clone()),
                observation_revision: None,
                independent_verifier: rep.map(|r| r.independent_verifier.clone()),
                verdict_outcome: rep.map(|r| r.verdict_outcome.clone()),
                verdict_ref: rep.map(|r| verdict_ref_for(&s.session_id, &r.verdict_outcome)),
            })
        })
        .collect();
    if !matches!(pass, crate::reply::repair::Pass::Finish(_))
        && session_facts
            .iter()
            .any(|fact| fact.status == "result_ready" && fact.verdict_outcome.is_none())
    {
        return Err(ProjectError::code("session_state_changed").into());
    }
    let explicit_claim_ids: HashSet<String> =
        status_claims.iter().map(|c| c.session_id.clone()).collect();
    for fact in &session_facts {
        if (natural
            || args.get("statusClaims").is_none()
            || matches!(pass, crate::reply::repair::Pass::Host))
            && sources.contains(&fact.session_id)
            && !explicit_claim_ids.contains(&fact.session_id)
        {
            status_claims.push(StatusClaim {
                session_id: fact.session_id.clone(),
                status: fact.status.clone(),
            });
        }
    }

    if natural && state.kind == "wake" && reply_to.is_empty() {
        proactive = true;
    }

    let profiles = BotProfileStore::new(data_home);
    let proactivity = profiles
        .read(&state.workspace_id)
        .and_then(|p| p.proactivity)
        .unwrap_or_else(|| "standard".into());
    let pinned_matter_thread = state
        .matter
        .target
        .as_ref()
        .is_some_and(|(id, _)| *id == state.conversation_id);
    let surfacing = if state.kind == "user" || fallback || pinned_matter_thread {
        Surfacing::Message
    } else {
        let cites_user_task = sessions.iter().any(|session| {
            sources.contains(&session.session_id)
                && session
                    .anchor_message_ids
                    .iter()
                    .any(|anchor| state.valid_user_message_ids.contains(anchor))
        });
        // An acknowledged task can still report immediately at low proactivity. With
        // proactivity off, unanchored follow-ups retain their digest delivery policy.
        let is_agent_proactive = proactive
            && reply_to.is_empty()
            && question.is_none()
            && (normalize_proactivity(Some(&proactivity)) == "off" || !cites_user_task);
        decide_surfacing(
            &SurfacingEvent {
                origin: if is_agent_proactive {
                    "objective_signal"
                } else {
                    "user_request"
                }
                .into(),
                kind: if question.is_some() {
                    "needs_user"
                } else if is_agent_proactive && sources.is_empty() {
                    "idea"
                } else {
                    "result"
                }
                .into(),
                novelty: true,
                severity: if is_agent_proactive && sources.is_empty() {
                    "info"
                } else {
                    "notable"
                }
                .into(),
                deadline_imminent: false,
            },
            &proactivity,
            false,
            question.is_some(),
        )
        .decision
    };

    let ready_sessions: Vec<_> = session_facts
        .iter()
        .filter(|fact| fact.status == "result_ready")
        .filter_map(|fact| Some((fact.session_id.clone(), fact.source_revision.clone()?)))
        .collect();
    let mut interactive_refs = Vec::new();
    let mut other_refs = Vec::new();
    let mut seen_ev = HashSet::new();
    // ADR 118 (2026-11-25 amendment): attach verified interactive results published directly by
    // Main Bot during this turn (newest revision first), ahead of delegated worker evidence.
    for r in state.published_interactive_refs.iter().rev() {
        if r.starts_with(peer_protocol::interactive_result::INTERACTIVE_RESULT_PREFIX)
            && seen_ev.insert(r.clone())
        {
            interactive_refs.push(r.clone());
        }
    }
    for rep in reports.into_iter().flatten() {
        for r in rep.evidence_refs {
            if !seen_ev.insert(r.clone()) {
                continue;
            }
            if r.starts_with(peer_protocol::interactive_result::INTERACTIVE_RESULT_PREFIX) {
                interactive_refs.push(r);
            } else {
                other_refs.push(r);
            }
        }
    }
    // ADR 118 §9.5: prioritize confirmed fixed interactive result references first within
    // the reply's bounded evidence budget so interactive cards are never pushed out by routine reads.
    let mut ev_refs = interactive_refs;
    ev_refs.extend(other_refs);
    ev_refs.truncate(20);

    let reply_id = format!("reply-{tool_call_id}");
    let composed = crate::reply::repair::compose(
        ComposeReplyInput {
            message_id: reply_id.clone(),
            turn_id: Some(state.turn_id.clone()),
            kind: state.kind.clone(),
            text: text.to_owned(),
            reply_to,
            sources: sources.clone(),
            status_claims,
            proactive,
            question,
            valid_user_message_ids: state.valid_user_message_ids.clone(),
            project_session_ids,
            session_facts,
            memory_used: state.memory_used.clone(),
            memory_learned: state.memory_learned.clone(),
            evidence_refs: ev_refs,
            surfacing,
            prior_report_fact_keys: state.prior_report_fact_keys.clone(),
            unreported_anchor_sessions,
        },
        pass,
    )?;

    if composed.suppressed_duplicate {
        state.reply_committed_id = Some("suppressed".into());
        state.post_reply_rejected = false;
        return Ok(json!({
            "ok": true,
            "suppressed": true,
            "control": { "terminal": true, "reason": "project_agent_reply" }
        }));
    }

    if surfacing == Surfacing::Silent {
        state.reply_committed_id = Some("silent".into());
        state.post_reply_rejected = false;
        return Ok(json!({
            "ok": true,
            "suppressed": true,
            "surfacing": "silent",
            "control": { "terminal": true, "reason": "project_agent_reply" }
        }));
    }

    let at = crate::now_iso();
    let mut msg = composed.message;
    let fallback = fallback || msg["fallback"] == true;
    msg["createdAt"] = json!(at);
    if !fallback {
        capture_explicit_requests(data_home, state);
    }
    if state.memory_epoch.is_some()
        && !state.cross_project_observation
        && let Ok((_gate, policy)) =
            crate::memory::policy::PolicyGate::open(data_home, &state.workspace_id)
        && Some(policy.policy_epoch) == state.memory_epoch
        && crate::memory::proposal::available(&policy)
        && let Ok(scope) = crate::bot_memory_scope(data_home, &state.workspace_id)
        && let Ok(db) = crate::memory::proposal::existing_governance(data_home)
    {
        let global = scope
            .workspace_id()
            .map(|_| peer_protocol::memory::MemoryScopeKey::global());
        for scope in std::iter::once(scope).chain(global) {
            if let Ok(events) = db.turn_attributions(&scope, &state.turn_id) {
                for (kind, reference) in events {
                    if crate::memory::proposal::refs_current(
                        data_home,
                        &state.workspace_id,
                        &state.workspace_path,
                        std::slice::from_ref(&reference),
                    ) {
                        let values = msg["meta"]
                            .as_object_mut()
                            .expect("composed reply metadata")
                            .entry(kind)
                            .or_insert_with(|| json!([]));
                        if let Some(refs) = values.as_array_mut() {
                            refs.push(json!(reference));
                        }
                    }
                }
            }
        }
    }
    if !state.learned_refs.is_empty() {
        msg["meta"]["memoryLearned"] = json!(state.memory_learned);
        msg["meta"]["learned"] = json!(state.learned_refs);
    }
    if state.cross_project_observation {
        msg["meta"]["crossProjectObservation"] = json!(true);
        msg["memorySourceAdmission"] = json!("blocked");
    }
    if fallback {
        msg["meta"]["fallback"] = json!(true);
    }
    crate::turn_action::stamp_reply(&mut msg, &state.turn_action);
    if msg["fallback"] == true {
        crate::reply::repair::append_confirmed_actions(&mut msg);
    }

    if surfacing == Surfacing::Digest {
        let committed = msg["content"].as_str().unwrap_or_default().to_owned();
        DigestQueue::new(data_home).hold(
            &state.workspace_id,
            Some(&reply_id),
            &committed,
            Some(msg),
            Some(&at),
        )?;
        for k in composed.report_fact_keys {
            state.prior_report_fact_keys.insert(k);
        }
        state.reply_committed_id = Some(format!("digest:{reply_id}"));
        state.post_reply_rejected = false;
        return Ok(json!({
            "ok": true,
            "queuedForDigest": true,
            "messageId": reply_id,
            "surfacing": "digest",
            "control": { "terminal": true, "reason": "project_agent_reply" }
        }));
    }

    let reply_id = if let Some(t) = &state.logical {
        t.seal(&msg)?
    } else {
        ConversationStore::new(data_home)
            .append_message_idempotent(&state.conversation_id, &msg, &at, None)
            .map_err(ProjectError::from)?;
        reply_id
    };

    // Policy auto-acceptance for any cited `result_ready` sessions after reply is durably posted.
    for (sid, revision) in ready_sessions.iter().filter(|_| msg["fallback"] != true) {
        // The durable reply is also the recovery receipt if settlement fails.
        if let Err(error) = supervisor.settle_reported_revision(
            &state.workspace_id,
            sid,
            revision,
            state.holds_lease,
        ) {
            peer_runtime::diagnostics::stderr_line(format_args!(
                "project delivery settlement pending: {sid} revision {revision}: {}",
                error.code
            ));
        }
    }
    for k in composed.report_fact_keys {
        state.prior_report_fact_keys.insert(k);
    }
    state.reply_committed_id = Some(reply_id.clone());
    state.post_reply_rejected = false;
    Ok(json!({
        "ok": true,
        "messageId": reply_id,
        "committedContent": if natural {msg["content"].clone()}else{Value::Null},
        "surfacing": surfacing.as_str(),
        "control": { "terminal": true, "reason": "project_agent_reply" }
    }))
}

fn search_messages(
    data_home: &Path,
    state: &TurnExecutionState,
    conversation: &str,
) -> Result<Vec<Value>, CapFailure> {
    if let Some(turn) = &state.logical {
        if conversation != turn.logical {
            return Err(ProjectError::code("working_context_unavailable").into());
        }
        let mut rows = turn.search_history()?;
        // The current admitted input can precede the segment writer. Never
        // include later queued inputs that this execution hasn't seen.
        if let Some(text) = state.memory_inputs.get(&turn.input_ref)
            && !rows.iter().any(|row| row["id"] == turn.input_ref)
        {
            rows.push(
                json!({"id":turn.input_ref,"kind":"user_input","role":"user","content":text}),
            );
        }
        Ok(rows)
    } else {
        crate::read_full_conversation_messages(&ConversationStore::new(data_home), conversation)
            .map_err(|e| ProjectError::from(e).into())
    }
}

fn execute_search_conversation(
    args: &Value,
    data_home: &Path,
    state: &TurnExecutionState,
) -> Result<Value, CapFailure> {
    let query = args["query"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ProjectError::code("invalid_input"))?;
    let limit = args["limit"].as_u64().unwrap_or(10).clamp(1, 50) as usize;
    let kinds_filter: Option<HashSet<String>> = args["kinds"].as_array().map(|arr| {
        arr.iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    });
    let messages = search_messages(data_home, state, &state.conversation_id)?;
    let mut docs = Vec::new();
    let mut row_by_id: std::collections::HashMap<String, (&str, Value)> =
        std::collections::HashMap::new();
    for m in messages.iter().rev() {
        if m["meta"]["crossProjectObservation"] == true
            || m["meta"]["compaction"].is_object()
            || matches!(m["kind"].as_str(), Some("compaction" | "agent_turn"))
        {
            continue;
        }
        let kind = m["kind"].as_str().unwrap_or("");
        let eff_kind = if kind.is_empty() && m["role"] == "user" {
            "user_input"
        } else {
            kind
        };
        if let Some(ref allowed) = kinds_filter {
            if !allowed.contains(eff_kind) {
                continue;
            }
        } else if !matches!(eff_kind, "user_input" | "agent_reply" | "system_card") {
            continue;
        }
        let Some(msg_id) = m["id"].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        let content = m["content"].as_str().unwrap_or("");
        if content.trim().is_empty() {
            continue;
        }
        let title: String = content.split_whitespace().collect::<Vec<_>>().join(" ");
        let clipped_title: String = title.chars().take(80).collect();
        let doc = ConversationSearchDocument {
            id: format!("message:{}:{msg_id}", state.workspace_id),
            kind: "message".into(),
            workspace_id: state.workspace_id.clone(),
            title: clipped_title,
            text: content.to_owned(),
            message_id: Some(msg_id.to_owned()),
            session_id: None,
            memory_id: None,
            updated_at: m["createdAt"].as_str().unwrap_or("").to_owned(),
        };
        docs.push(doc);
        row_by_id.insert(msg_id.to_owned(), (eff_kind, m.clone()));
    }

    let db_path = data_home
        .join("project-runtime")
        .join(&state.workspace_id)
        .join("search-index.sqlite");
    let idx = ConversationSearchIndex::open(&db_path)?;
    idx.apply_delta(std::iter::empty(), &docs)?;
    let hits = idx.search(query, Some(&state.workspace_id), Some(&["message"]), 200)?;

    let mut matches = Vec::new();
    for hit in hits {
        let Some(msg_id) = hit.message_id.as_deref() else {
            continue;
        };
        let Some((eff_kind, m)) = row_by_id.get(msg_id) else {
            continue;
        };
        let content = m["content"].as_str().unwrap_or("");
        let redacted = memory_secret_reason(content).is_some();
        let snippet: String = if redacted {
            "[REDACTED]".to_owned()
        } else {
            content.chars().take(300).collect()
        };
        matches.push(json!({
            "id": m["id"],
            "kind": eff_kind,
            "role": m["role"],
            "createdAt": m["createdAt"],
            "snippet": snippet,
            "redacted": redacted,
        }));
        if matches.len() >= limit {
            break;
        }
    }
    Ok(json!({ "ok": true, "matches": matches }))
}

fn execute_objective_capability(
    capability: &str,
    args: &Value,
    data_home: &Path,
    state: &TurnExecutionState,
) -> Result<Value, CapFailure> {
    let store = ObjectiveStore::new(data_home);
    match capability {
        "local.objective.create" => {
            let supplied_anchor = args["anchorMessageId"]
                .as_str()
                .or_else(|| args["originMessageId"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let origin_message_id = if let Some(raw) = supplied_anchor {
                resolve_anchors_for_state(&[raw.to_owned()], state)?
                    .into_iter()
                    .next()
                    .ok_or_else(|| ProjectError::code("invalid_anchor"))?
            } else {
                state
                    .current_input_anchors
                    .first()
                    .cloned()
                    .or_else(|| {
                        state
                            .user_anchor_candidates
                            .last()
                            .map(|c| c.message_id.clone())
                    })
                    .ok_or_else(|| ProjectError::code("invalid_anchor"))?
            };
            let default_created_by = if state.current_input_anchors.is_empty() {
                "agent_proposal"
            } else {
                "user_request"
            };
            let created_by = args["createdBy"].as_str().unwrap_or(default_created_by);
            let milestones: Vec<ObjectiveMilestone> =
                if args.get("milestones").is_some_and(|v| !v.is_null()) {
                    serde_json::from_value(args["milestones"].clone())
                        .map_err(|_| ProjectError::code("invalid_input"))?
                } else {
                    vec![]
                };
            let budget: Option<ObjectiveBudget> =
                if args.get("budget").is_some_and(|v| !v.is_null()) {
                    Some(
                        serde_json::from_value(args["budget"].clone())
                            .map_err(|_| ProjectError::code("invalid_input"))?,
                    )
                } else {
                    None
                };
            let (item, replayed) = store.create(&CreateObjectiveRequest {
                workspace_id: &state.workspace_id,
                project_agent_conversation_id: &state.conversation_id,
                origin_message_id: &origin_message_id,
                title: args["title"].as_str().unwrap_or(""),
                outcome: args["outcome"].as_str().unwrap_or(""),
                autonomy: args["autonomy"].as_str().unwrap_or("propose"),
                created_by,
                watches: args["watches"].as_array().cloned().unwrap_or_default(),
                milestones,
                success_signals: args["successSignals"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default(),
                budget,
                deadline: args["deadline"].as_str(),
                request_id: args["requestId"].as_str(),
            })?;
            Ok(json!({ "ok": true, "objective": item, "replayed": replayed }))
        }
        "local.objective.list" => {
            let items = store.list(&state.workspace_id)?;
            Ok(json!({ "ok": true, "items": items }))
        }
        "local.objective.get" => {
            let oid = args["objectiveId"]
                .as_str()
                .ok_or_else(|| ProjectError::code("invalid_input"))?;
            let item = store
                .get(&state.workspace_id, oid)?
                .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
            Ok(json!({ "ok": true, "objective": item }))
        }
        "local.objective.update" => {
            let oid = args["objectiveId"]
                .as_str()
                .ok_or_else(|| ProjectError::code("invalid_input"))?;
            let watches = args
                .get("watches")
                .filter(|v| !v.is_null())
                .map(|v| {
                    v.as_array()
                        .cloned()
                        .ok_or_else(|| ProjectError::code("invalid_input"))
                })
                .transpose()?;
            let milestones = args
                .get("milestones")
                .filter(|v| !v.is_null())
                .map(|v| {
                    serde_json::from_value::<Vec<ObjectiveMilestone>>(v.clone())
                        .map_err(|_| ProjectError::code("invalid_input"))
                })
                .transpose()?;
            let success_signals = args
                .get("successSignals")
                .filter(|v| !v.is_null())
                .map(|v| {
                    v.as_array()
                        .cloned()
                        .ok_or_else(|| ProjectError::code("invalid_input"))
                })
                .transpose()?;
            let budget = args
                .get("budget")
                .filter(|v| !v.is_null())
                .map(|v| {
                    serde_json::from_value::<ObjectiveBudget>(v.clone())
                        .map_err(|_| ProjectError::code("invalid_input"))
                })
                .transpose()?;
            let deadline = args
                .as_object()
                .and_then(|m| m.get("deadline"))
                .map(|v| {
                    if v.is_null() {
                        Ok(None)
                    } else {
                        v.as_str()
                            .map(Some)
                            .ok_or_else(|| ProjectError::code("invalid_input"))
                    }
                })
                .transpose()?;
            let item = store.update(
                &state.workspace_id,
                oid,
                &UpdateObjectiveRequest {
                    title: args["title"].as_str(),
                    outcome: args["outcome"].as_str(),
                    autonomy: args["autonomy"].as_str(),
                    watches,
                    milestones,
                    success_signals,
                    budget,
                    deadline,
                    auto_accept: args["autoAccept"].as_bool(),
                    expected_version: args["expectedVersion"].as_u64(),
                },
            )?;
            Ok(json!({ "ok": true, "objective": item }))
        }
        "local.objective.pause" | "local.objective.resume" => {
            let oid = args["objectiveId"]
                .as_str()
                .ok_or_else(|| ProjectError::code("invalid_input"))?;
            let status = if capability == "local.objective.pause" {
                "paused"
            } else {
                "active"
            };
            let item = store.update_status(
                &state.workspace_id,
                oid,
                status,
                args["expectedVersion"].as_u64(),
            )?;
            Ok(json!({ "ok": true, "objective": item }))
        }
        "local.objective.close" => {
            let oid = args["objectiveId"]
                .as_str()
                .ok_or_else(|| ProjectError::code("invalid_input"))?;
            let status = args["status"]
                .as_str()
                .ok_or_else(|| ProjectError::code("invalid_input"))?;
            let evidence_refs: Vec<String> = args["evidenceRefs"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let item = store.close(&state.workspace_id, oid, status, evidence_refs)?;
            Ok(json!({ "ok": true, "objective": item }))
        }
        _ => Err(ProjectError::code("tool_not_projected").into()),
    }
}

fn supersedes_target(args: &Value) -> Option<&str> {
    args["supersedes"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn spawn_from_args(
    args: &Value,
    state: &mut TurnExecutionState,
    supervisor: &SessionSupervisor,
    coordination: &CoordinationHub,
    handoff: Option<DelegationHandoff>,
) -> Result<crate::WorkSessionSummary, CapFailure> {
    let superseded_id = supersedes_target(args);
    if let Some(sid) = superseded_id {
        check_quote_scope(state, supervisor, sid)?;
    }
    if state.matter.target.is_some() {
        return Err(ProjectError::code("USE_DISPATCH_MATTER_RUN").into());
    }
    use peer_runtime::parent_coordination::journal::DispatchSource;
    let dispatch_source = match (args.get("relatedNoticeId"), args.get("relatedRequestId")) {
        (None, None) => None,
        (Some(Value::String(id)), None) if !id.is_empty() => {
            Some(DispatchSource::Notice(id.clone()))
        }
        (None, Some(Value::String(id))) if !id.is_empty() => {
            Some(DispatchSource::Request(id.clone()))
        }
        _ => return Err(ProjectError::code("invalid_input").into()),
    };
    let dispatch = dispatch_source
        .map(|source| {
            supervisor.prepare_parent_dispatch(&state.workspace_id, &state.conversation_id, source)
        })
        .transpose()?;
    if state.matter.origin_chat_id.is_some()
        && state.kind == "user"
        && !state.matter.allow_untracked_dispatch
        && superseded_id.is_none()
        && dispatch.is_none()
    {
        return Err(ProjectError::code("MATTER_REQUIRED").into());
    }
    let mut raw_anchors: Vec<String> = match args.get("anchorMessageIds") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect(),
        Some(_) => return Err(ProjectError::code("invalid_input").into()),
    };
    if raw_anchors.is_empty()
        && args.get("anchorMessageIds").is_none_or(Value::is_null)
        && state.kind == "user"
        && !state.current_input_anchors.is_empty()
    {
        raw_anchors = state.current_input_anchors.clone();
    }
    if raw_anchors.is_empty() && dispatch.is_none() {
        return Err(ProjectError::code("invalid_anchor").into());
    }
    let anchors = if let Some(dispatch) = dispatch.as_ref() {
        check_quote_scope(state, supervisor, &dispatch.binding.session_id)?;
        dispatch.anchors.clone()
    } else {
        resolve_anchors_for_state(&raw_anchors, state)?
    };
    let superseded_plan = superseded_id.and_then(|sid| {
        supervisor
            .plan_for_bot(&state.workspace_id, &state.conversation_id, sid)
            .ok()
    });
    let criteria_inherited =
        args.get("successCriteria").is_none_or(Value::is_null) && superseded_plan.is_some();
    let mut criteria: Vec<SpawnCriterion> = if criteria_inherited {
        serde_json::from_value(
            superseded_plan
                .as_ref()
                .expect("checked superseded_plan")
                .get("successCriteria")
                .cloned()
                .unwrap_or(Value::Null),
        )
        .map_err(|err| {
            ProjectError::new("invalid_input", format!("invalid successCriteria: {err}"))
        })?
    } else {
        serde_json::from_value(args["successCriteria"].clone()).map_err(|err| {
            ProjectError::new("invalid_input", format!("invalid successCriteria: {err}"))
        })?
    };
    let anchor_text =
        supervisor.anchor_text_for_ids(&state.workspace_id, &state.conversation_id, &anchors);
    let user_requested_manual = crate::acceptance::anchor_requests_review(&anchor_text);
    for c in &mut criteria {
        // Model-generated criteria must not invent human-blocking `manual` gates unless
        // the user's anchor message explicitly requested manual review/confirmation
        // (mirrors `criterion-authority.mjs`). Promote unauthorized `manual` -> `model_review`
        // so the independent verifier checks it automatically.
        if !criteria_inherited && c.kind.eq_ignore_ascii_case("manual") && !user_requested_manual {
            c.kind = "model_review".to_owned();
        }
        if c.description.trim().is_empty() {
            c.description = if let Some(cmd) = c.command.as_deref().filter(|s| !s.trim().is_empty())
            {
                let clipped: String = cmd.trim().chars().take(120).collect();
                format!("Run command: {clipped}")
            } else if let Some(path) = c.path.as_deref().filter(|s| !s.trim().is_empty()) {
                format!("Verify {} on {}", c.kind, path.trim())
            } else if let Some(exp) = c.expect.as_deref().filter(|s| !s.trim().is_empty()) {
                let clipped: String = exp.trim().chars().take(120).collect();
                format!("Verify {}: {clipped}", c.kind)
            } else {
                format!("Verify {} criterion", c.kind)
            };
        }
    }
    let inherited_read_only = superseded_plan
        .as_ref()
        .and_then(|p| p["delegationOrigin"]["readOnly"].as_bool());
    let read_only = args["readOnly"]
        .as_bool()
        .or(inherited_read_only)
        .unwrap_or(true);
    let mut required_caps: Vec<String> = args["requiredCapabilities"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if required_caps.is_empty()
        && let Some(preset) = args["capabilityPreset"].as_str().map(str::trim)
    {
        let preset_caps: &[&str] = match (preset, read_only) {
            ("read_only", _) | ("code_edit", true) | ("code_edit_and_shell", true) => &[
                "local.file.read",
                "local.file.list",
                "local.file.search",
                "local.git.query",
            ],
            ("code_edit", false) => &[
                "local.file.read",
                "local.file.list",
                "local.file.search",
                "local.git.query",
                "local.file.write",
                "local.file.edit",
            ],
            ("code_edit_and_shell", false) => &[
                "local.file.read",
                "local.file.list",
                "local.file.search",
                "local.git.query",
                "local.file.write",
                "local.file.edit",
                "local.shell.exec",
                "local.shell.stop",
            ],
            ("web_research", _) => &[
                "local.file.read",
                "local.file.list",
                "local.file.search",
                "local.git.query",
                "local.web.search",
                "local.web.fetch",
            ],
            _ => return Err(ProjectError::code("invalid_input").into()),
        };
        required_caps = preset_caps.iter().map(|s| (*s).to_owned()).collect();
    } else if required_caps.is_empty()
        && args["capabilityPreset"].is_null()
        && let Some(old_plan) = superseded_plan.as_ref()
    {
        required_caps = old_plan["delegationOrigin"]["requiredCapabilities"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .filter(|cap| {
                        !read_only
                            || !crate::verifier::expand_requested_capabilities(cap)
                                .contains(&"local.file.write")
                    })
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        // Upgrade legacy web-research plans created before built-in `local.web.search`
        // existed so rerunning them via `supersedes` immediately receives web search too.
        let has_web_fetch = required_caps.iter().any(|c| {
            matches!(
                c.trim().to_ascii_lowercase().as_str(),
                "local.web.fetch" | "web_fetch"
            )
        });
        let has_web_search = required_caps.iter().any(|c| {
            matches!(
                c.trim().to_ascii_lowercase().as_str(),
                "local.web.search" | "web_search"
            )
        });
        if has_web_fetch && !has_web_search {
            required_caps.push("local.web.search".to_owned());
        }
    }
    let depends_on: Vec<String> = if let Some(arr) = args["dependsOn"].as_array() {
        arr.iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    } else if let Some(old_plan) = superseded_plan.as_ref() {
        old_plan["delegationOrigin"]["dependsOn"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let title = args["title"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| superseded_plan.as_ref().and_then(|p| p["title"].as_str()))
        .unwrap_or("")
        .to_owned();
    let explicit_brief = args["brief"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(|text| crate::direct_handoff::reissued_text(text, handoff.as_ref()));
    let inherited = explicit_brief
        .is_none()
        .then_some(superseded_plan.as_ref())
        .flatten();
    let handoff = handoff.or_else(|| inherited.and_then(crate::direct_handoff::task_handoff));
    let brief = explicit_brief
        .or_else(|| {
            inherited.and_then(|plan| plan["goal"].as_str().map(crate::direct_handoff::task_text))
        })
        .unwrap_or("")
        .to_owned();
    let kind = args["kind"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            superseded_plan
                .as_ref()
                .and_then(|p| p["delegationOrigin"]["kind"].as_str())
        })
        .unwrap_or("other")
        .to_owned();
    let priority = args["priority"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            superseded_plan
                .as_ref()
                .and_then(|p| p["delegationOrigin"]["priority"].as_str())
        })
        .unwrap_or("normal")
        .to_owned();
    let objective_id = args["objectiveId"]
        .as_str()
        .or_else(|| {
            superseded_plan
                .as_ref()
                .and_then(|p| p["delegationOrigin"]["objectiveId"].as_str())
        })
        .map(str::to_owned);
    let isolation = args["isolation"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            superseded_plan.as_ref().and_then(|p| {
                p["deliveryBinding"]["requestedIsolation"]
                    .as_str()
                    .or_else(|| p["deliveryBinding"]["executionIsolation"].as_str())
            })
        })
        .unwrap_or("auto")
        .to_owned();
    let binding = superseded_plan
        .as_ref()
        .map(|plan| &plan["deliveryBinding"]);
    let target_repo = args["targetRepo"]
        .as_str()
        .or_else(|| binding.and_then(|binding| binding["repoKey"].as_str()))
        .map(str::to_owned);
    let base_ref = args["baseRef"]
        .as_str()
        .or_else(|| binding.and_then(|binding| binding["baseRef"].as_str()))
        .map(str::to_owned);
    let request = SpawnSessionRequest {
        workspace_id: state.workspace_id.clone(),
        workspace_path: state.workspace_path.clone(),
        parent_conversation_id: state.conversation_id.clone(),
        anchor_message_ids: anchors,
        input_id: state.current_input_id.clone(),
        surface: supervisor.surface_str().to_owned(),
        title,
        brief,
        kind,
        read_only,
        resource_tags: crate::bot_bus::declared_tags(args.get("resourceTags").or_else(|| {
            superseded_plan
                .as_ref()
                .and_then(|p| p["delegationOrigin"].get("resourceTags"))
        }))?,
        required_capabilities: required_caps,
        success_criteria: criteria,
        priority,
        depends_on,
        supersedes: superseded_id.map(str::to_owned),
        objective_id,
        isolation,
        target_repo,
        base_ref,
        runtime_spec: args
            .get("runtimeSpec")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| ProjectError::code("invalid_runtime_binding"))?,
        worker_model_selection: state.worker_model_selection.clone(),
    };
    let spawned = match dispatch {
        Some(dispatch) => supervisor.spawn_parent_dispatch(request, dispatch.source, handoff)?,
        None => supervisor.spawn_session_with_handoff(request, state.holds_lease, handoff)?,
    };
    state.spawned_session_ids.push(spawned.session_id.clone());
    if !state.work_id.is_empty() && coordination.holds(&state.workspace_id) {
        let _ = coordination.ensure_work(
            &state.workspace_id,
            &state.work_id,
            &state.conversation_id,
            &state.current_input_anchors,
            std::slice::from_ref(&spawned.session_id),
            "runnable",
        );
    }
    Ok(spawned)
}

fn execute_continuity_capability(
    capability: &str,
    args: &Value,
    data_home: &Path,
    coordination: &CoordinationHub,
    state: &TurnExecutionState,
    tool_call_id: &str,
) -> Result<Value, CapFailure> {
    let work_id = args["workId"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| state.work_id.clone());
    if work_id.is_empty() {
        return Err(ProjectError::code("working_context_unavailable").into());
    }
    match capability {
        "local.continuity.read_notes" => {
            if coordination
                .read_work(&state.workspace_id, &work_id)?
                .is_none()
            {
                return Err(ProjectError::code("working_context_unavailable").into());
            }
            let limit = args["limit"].as_u64().unwrap_or(20).clamp(1, 50) as usize;
            let notes = coordination.read_work_notes(
                &state.workspace_id,
                &work_id,
                None,
                args["noteId"].as_str(),
                limit,
            )?;
            Ok(json!({ "ok": true, "notes": notes }))
        }
        "local.continuity.write_note" => {
            let work = coordination
                .read_work(&state.workspace_id, &work_id)?
                .ok_or_else(|| ProjectError::code("working_context_unavailable"))?;
            if matches!(
                work["state"].as_str(),
                Some("paused" | "cancelled" | "coalesced" | "delivered")
            ) {
                return Err(ProjectError::code("work_execution_stopped").into());
            }
            let name = args["name"]
                .as_str()
                .ok_or_else(|| ProjectError::code("work_note_invalid"))?;
            let text = args["text"]
                .as_str()
                .ok_or_else(|| ProjectError::code("work_note_invalid"))?;
            let expected_revision = args["expectedRevision"]
                .as_u64()
                .ok_or_else(|| ProjectError::code("work_note_invalid"))?;
            let source_refs: Vec<String> = args["sourceRefs"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let (note, replayed) = coordination.write_work_note(
                &state.workspace_id,
                &work_id,
                &state.conversation_id,
                name,
                text,
                expected_revision,
                source_refs,
                tool_call_id,
            )?;
            Ok(json!({ "ok": true, "note": note, "replayed": replayed }))
        }
        "local.continuity.search_history" => {
            if coordination
                .read_work(&state.workspace_id, &work_id)?
                .is_none()
            {
                return Err(ProjectError::code("working_context_unavailable").into());
            }
            let conv_id = args["conversationId"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&state.conversation_id);
            let query = args["query"]
                .as_str()
                .map(|s| s.trim().to_lowercase())
                .unwrap_or_default();
            let before = args["before"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let limit = args["limit"].as_u64().unwrap_or(20).clamp(1, 50) as usize;
            let messages = search_messages(data_home, state, conv_id)?;
            let mut matches = Vec::new();
            let mut seen_before = before.is_none();
            for m in messages.iter().rev() {
                let id = m["id"].as_str().unwrap_or("");
                if !seen_before {
                    if Some(id) == before {
                        seen_before = true;
                    }
                    continue;
                }
                if m["meta"]["compaction"].is_object()
                    || matches!(m["kind"].as_str(), Some("compaction" | "agent_turn"))
                {
                    continue;
                }
                let raw_text = m["content"].as_str().unwrap_or("");
                if raw_text.is_empty() {
                    continue;
                }
                if !query.is_empty() && !raw_text.to_lowercase().contains(&query) {
                    continue;
                }
                let redacted = memory_secret_reason(raw_text).is_some();
                let snippet: String = if redacted {
                    "[sensitive history content omitted]".to_owned()
                } else {
                    raw_text.chars().take(2000).collect()
                };
                matches.push(json!({
                    "messageId": id,
                    "conversationId": conv_id,
                    "kind": m["kind"],
                    "text": snippet,
                    "redacted": redacted,
                }));
                if matches.len() >= limit {
                    break;
                }
            }
            let next_cursor = matches
                .last()
                .and_then(|m| m["messageId"].as_str())
                .map(str::to_owned);
            Ok(json!({
                "ok": true,
                "matches": matches,
                "nextCursor": next_cursor,
                "searchedOnePage": true,
            }))
        }
        "local.continuity.prepare_handoff" => {
            let work = coordination
                .read_work(&state.workspace_id, &work_id)?
                .ok_or_else(|| ProjectError::code("working_context_unavailable"))?;
            if matches!(
                work["state"].as_str(),
                Some("paused" | "cancelled" | "coalesced" | "delivered")
            ) {
                return Err(ProjectError::code("work_execution_stopped").into());
            }
            let hint = args["hint"]
                .as_str()
                .ok_or_else(|| ProjectError::code("context_hint_invalid"))?;
            let (window, replayed) = coordination.prepare_context_handoff(
                &state.workspace_id,
                &work_id,
                &state.conversation_id,
                hint,
                args["previousWindowId"].as_str(),
                args["historyCursor"].as_str(),
                tool_call_id,
            )?;
            Ok(json!({
                "ok": true,
                "window": window,
                "replayed": replayed,
                "providerWindowChanged": false,
            }))
        }
        _ => Err(ProjectError::code("tool_not_projected").into()),
    }
}

fn execute_send_agent_message(
    args: &Value,
    data_home: &Path,
    supervisor: &SessionSupervisor,
    coordination: &CoordinationHub,
    state: &TurnExecutionState,
    tool_call_id: &str,
) -> Result<Value, CapFailure> {
    let sid = args["sessionId"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ProjectError::code("agent_identity_mismatch"))?;
    check_quote_scope(state, supervisor, sid)?;
    let plan = supervisor
        .find_plan_by_session(&state.workspace_id, sid)
        .ok_or_else(|| ProjectError::code("agent_out_of_scope"))?;
    if plan["delegationOrigin"]["workspaceId"].as_str() != Some(state.workspace_id.as_str())
        || plan["delegationOrigin"]["parentConversationId"].as_str()
            != Some(state.conversation_id.as_str())
    {
        return Err(ProjectError::code("agent_out_of_scope").into());
    }
    let child_conv_id = plan["conversationId"]
        .as_str()
        .ok_or_else(|| ProjectError::code("agent_conversation_unavailable"))?;
    let text = args["text"]
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.chars().count() <= 4_000)
        .ok_or_else(|| ProjectError::code("invalid_input"))?;
    let purpose = args["purpose"]
        .as_str()
        .filter(|p| matches!(*p, "update" | "question" | "answer"))
        .ok_or_else(|| ProjectError::code("invalid_input"))?;
    let ensure_turn = args["delivery"].as_str() == Some("ensure_turn") || purpose == "answer";
    let work_id = if !state.work_id.is_empty() {
        state.work_id.clone()
    } else {
        crate::coordination_work_id(
            &state.conversation_id,
            std::slice::from_ref(&sid.to_owned()),
        )
    };
    coordination.ensure_work(
        &state.workspace_id,
        &work_id,
        &state.conversation_id,
        &state.current_input_anchors,
        &[sid.to_owned()],
        "runnable",
    )?;
    if let Some(exp_rev) = args["expectedRevision"].as_u64() {
        let coord_state = coordination.read_state(&state.workspace_id)?;
        let cur_rev = coord_state["mandates"][&work_id]["goalRevision"]
            .as_u64()
            .unwrap_or(0);
        if exp_rev != cur_rev {
            return Err(ProjectError::code("goal_revision_conflict").into());
        }
    }

    let (msg, replayed) = coordination.commit_agent_message(
        &state.workspace_id,
        CommitAgentMessageRequest {
            work_id: &work_id,
            session_id: sid,
            direction: "parent_to_child",
            purpose,
            text,
            sender_conversation_id: &state.conversation_id,
            recipient_conversation_id: child_conv_id,
            ensure_turn,
            goal_revision: args["expectedRevision"].as_u64(),
            execution_epoch: args["expectedExecutionEpoch"].as_str(),
            reply_to: args["replyTo"].as_str(),
            decision_answer: args.get("decisionAnswer").filter(|v| v.is_object()),
            delivery_key: tool_call_id,
        },
    )?;

    let at = crate::now_iso();
    let msg_id = msg["messageId"].as_str().unwrap_or(tool_call_id);
    ConversationStore::new(data_home)
        .append_message_idempotent(
            child_conv_id,
            &json!({
                "id": msg_id,
                "role": "user",
                "kind": "agent_message",
                "senderRole": "parent_bot",
                "senderKind": "parent_steer",
                "content": text,
                "agentMessage": msg,
                "createdAt": at,
            }),
            &at,
            None,
        )
        .map_err(ProjectError::from)?;

    let session_status = supervisor
        .list_sessions(&state.workspace_id)
        .into_iter()
        .find(|s| s.session_id == sid)
        .map(|s| s.status)
        .unwrap_or_default();
    if ensure_turn
        && !matches!(
            session_status.as_str(),
            "accepted" | "cancelled" | "failed" | "superseded"
        )
    {
        let _ = supervisor.message_session_as_parent(
            &state.workspace_id,
            sid,
            text,
            if purpose == "answer" {
                "answer"
            } else {
                "amend"
            },
            true,
        );
    }

    Ok(json!({
        "ok": true,
        "messageId": msg_id,
        "sessionId": sid,
        "workId": work_id,
        "delivery": if ensure_turn { "queued" } else { "mailbox_only" },
        "replayed": replayed,
    }))
}

fn execute_coordinate_work(
    args: &Value,
    supervisor: &SessionSupervisor,
    coordination: &CoordinationHub,
    state: &mut TurnExecutionState,
    tool_call_id: &str,
) -> Result<Value, CapFailure> {
    let action = args["action"]
        .as_str()
        .ok_or_else(|| ProjectError::code("invalid_input"))?;
    let reason = args["reason"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ProjectError::code("invalid_input"))?;
    let sid_opt = args["sessionId"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let coord_state = coordination.read_state(&state.workspace_id)?;
    let work_id = args["workId"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            sid_opt.and_then(|sid| {
                coord_state["works"]
                    .as_object()?
                    .values()
                    .find(|w| {
                        w["sessionIds"]
                            .as_array()
                            .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some(sid)))
                    })
                    .and_then(|w| w["workId"].as_str().map(str::to_owned))
            })
        })
        .unwrap_or_else(|| state.work_id.clone());

    if let Some(sid) = sid_opt {
        check_quote_scope(state, supervisor, sid)?;
    }
    if action == "query" {
        let mandate = &coord_state["mandates"][&work_id];
        let work = &coord_state["works"][&work_id];
        let goal_revision = mandate["goalRevision"].as_u64().unwrap_or(0);
        let sessions = supervisor.list_sessions(&state.workspace_id);
        let session =
            sid_opt.and_then(|sid| sessions.iter().find(|s| s.session_id == sid).cloned());
        let open_requests: Vec<Value> = coord_state["agentRequests"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(_, r)| r.clone())
            .filter(|r| {
                r["status"] == "open"
                    && sid_opt.is_none_or(|sid| r["sessionId"].as_str() == Some(sid))
            })
            .collect();
        return Ok(json!({
            "ok": true,
            "action": "query",
            "workId": work_id,
            "goalRevision": goal_revision,
            "work": work,
            "mandate": mandate,
            "session": session,
            "sessions": sessions,
            "agentRequests": open_requests,
        }));
    }

    if state.current_input_anchors.is_empty() {
        return Err(ProjectError::code("current_user_required").into());
    }
    if matches!(action, "parallel" | "replace")
        && let Some(predecessor) = supersedes_target(&args["task"])
    {
        check_quote_scope(state, supervisor, predecessor)?;
    }
    if state.quote_scope.is_scoped() {
        // A work-wide decision can also change existing sessions addressed by workId.
        for sid in [
            &coord_state["works"][&work_id]["sessionIds"],
            &coord_state["mandates"][&work_id]["sessionIds"],
        ]
        .into_iter()
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(Value::as_str)
        {
            check_quote_scope(state, supervisor, sid)?;
        }
    }
    if matches!(
        action,
        "cancel" | "resume" | "answer" | "augment" | "revise" | "handoff"
    ) && sid_opt.is_none()
    {
        return Err(ProjectError::code("invalid_input").into());
    }

    coordination.ensure_work(
        &state.workspace_id,
        &work_id,
        &state.conversation_id,
        &state.current_input_anchors,
        &sid_opt.map(|s| vec![s.to_owned()]).unwrap_or_default(),
        "runnable",
    )?;
    let mandate = coordination.record_coordination_decision(
        &state.workspace_id,
        &work_id,
        action,
        reason,
        args["expectedRevision"].as_u64(),
        state.current_input_anchors.clone(),
        tool_call_id,
        sid_opt,
    )?;

    let mut extra_session: Value = Value::Null;
    match action {
        "cancel" => {
            let sid = sid_opt.ok_or_else(|| ProjectError::code("invalid_input"))?;
            let updated =
                supervisor.cancel_session_by_agent(&state.workspace_id, sid, reason, true)?;
            extra_session = json!(updated);
        }
        "resume" => {
            let sid = sid_opt.ok_or_else(|| ProjectError::code("invalid_input"))?;
            let updated = supervisor.resume_session(&state.workspace_id, sid, true)?;
            extra_session = json!(updated);
        }
        "answer" | "augment" | "revise" => {
            let sid = sid_opt.ok_or_else(|| ProjectError::code("invalid_input"))?;
            let text = args["text"].as_str().unwrap_or(reason);
            let intent = if action == "answer" {
                "answer"
            } else {
                "amend"
            };
            let updated = supervisor.message_session_as_parent(
                &state.workspace_id,
                sid,
                text,
                intent,
                true,
            )?;
            extra_session = json!(updated);
        }
        "handoff" => {
            let sid = sid_opt.ok_or_else(|| ProjectError::code("invalid_input"))?;
            let _ = supervisor.handoff_worktree(&state.workspace_id, sid, true)?;
        }
        "parallel" | "replace" => {
            if action == "replace"
                && let Some(old_sid) = sid_opt
            {
                let _ = supervisor.cancel_session_by_agent(
                    &state.workspace_id,
                    old_sid,
                    reason,
                    true,
                )?;
            }
            if args["task"].is_object() {
                let spawned =
                    spawn_from_args(&args["task"], state, supervisor, coordination, None)?;
                extra_session = json!(spawned);
            }
        }
        "assess" => {}
        _ => return Err(ProjectError::code("invalid_input").into()),
    }

    Ok(json!({
        "ok": true,
        "action": action,
        "workId": work_id,
        "goalRevision": mandate["goalRevision"],
        "mandate": mandate,
        "session": extra_session,
    }))
}

fn coordination_answer_identity(
    args: &Value,
) -> Result<crate::supervisor::parent_coordination::AnswerIdentity<'_>, ProjectError> {
    let text = |field| {
        args.get(field)
            .map(|value| {
                value
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| ProjectError::code("invalid_input"))
            })
            .transpose()
    };
    Ok(crate::supervisor::parent_coordination::AnswerIdentity {
        request_id: text("requestId")?,
        expected_revision: args
            .get("expectedRequestRevision")
            .map(|value| {
                value
                    .as_u64()
                    .filter(|revision| *revision > 0)
                    .ok_or_else(|| ProjectError::code("invalid_input"))
            })
            .transpose()?,
        receipt_id: text("receiptId")?,
        chosen_option_id: text("chosenOptionId")?,
        wake_amend: false,
    })
}

fn project_isolation_receipt(out: &mut Value, plan: &Value) {
    let Some(binding) = crate::session_projection::session_delivery_binding(plan) else {
        return;
    };
    out["requestedIsolation"] = binding["requestedIsolation"].clone();
    out["effectiveIsolation"] = binding["effectiveIsolation"].clone();
    out["deliveryBinding"] = binding;
    if plan["delegationOrigin"]["phase"] == "blocked" {
        out["isolationRevision"] = plan["version"].clone();
        out["nextAction"] = json!(
            "Retry with supersedes and expectedIsolationRevision. Supply a current targetRepo candidate or a valid local baseRef as needed."
        );
    }
}

fn matter_tool_failure(capability: &str, error: crate::matter::MatterError) -> CapFailure {
    let collaboration = matches!(
        capability,
        "local.matter.matter_dispatch"
            | "local.matter.matter_read"
            | "local.matter.matter_diagnostics"
            | "local.matter.matter_post"
            | "local.matter.matter_submit"
            | "local.matter.matter_resolve"
            | "local.matter.handoff_run"
            | crate::matter::tools::CANCEL_CAPABILITY
    );
    let code = match error {
        crate::matter::MatterError::RuntimeRejected(error) => {
            let admission = serde_json::from_str::<Value>(&error.detail).ok();
            return CapFailure {
                err: error,
                extra: admission.map(|value| json!({"runtimeAdmission":value})),
            };
        }
        crate::matter::MatterError::ClosingBlocked(blockers) => {
            return ProjectError::new(
                "MATTER_CLOSING_BLOCKED",
                json!({"closingBlockers":blockers}).to_string(),
            )
            .into();
        }
        crate::matter::MatterError::ArtifactTooLarge {
            field,
            bytes,
            limit,
        } => {
            return CapFailure {
                err: ProjectError::new(
                    "matter_artifact_too_large",
                    format!("{field} is {bytes} bytes; limit is {limit}"),
                ),
                extra: Some(json!({
                    "recoverable": true,
                    "field": field,
                    "bytes": bytes,
                    "limit": limit,
                })),
            };
        }
        crate::matter::MatterError::Rejected(code) => code,
        crate::matter::MatterError::Store(
            peer_store::matter::MatterStoreError::RevisionConflict { .. },
        ) => "REVISION_CONFLICT",
        crate::matter::MatterError::Store(
            peer_store::matter::MatterStoreError::OperationConflict,
        ) if collaboration => "OPERATION_CONFLICT",
        _ => "MATTER_UNAVAILABLE",
    };
    let failure = ProjectError::code(code);
    if collaboration {
        CapFailure {
            err: failure,
            extra: Some(json!({"recoverable": true, "code": code})),
        }
    } else {
        failure.into()
    }
}

#[allow(clippy::too_many_arguments)]
fn execute_project_capability(
    capability: &str,
    args: &Value,
    data_home: &Path,
    supervisor: &SessionSupervisor,
    coordination: &CoordinationHub,
    state_lock: &Mutex<TurnExecutionState>,
    tool_call_id: &str,
    memory_policy: Option<&(
        crate::memory::policy::PolicyGate,
        crate::memory::policy::EffectiveMemoryPolicy,
    )>,
) -> Result<Value, CapFailure> {
    let mut state = state_lock
        .lock()
        .map_err(|_| ProjectError::code("STATE_LOCK_POISONED"))?;
    if !state.holds_lease {
        return Err(ProjectError::code("LEASE_REQUIRED").into());
    }
    let handoff = if capability == "local.matter.dispatch_matter_run" {
        None
    } else {
        state
            .pending_handoff
            .take()
            .filter(|(id, _)| id == tool_call_id)
            .map(|(_, facts)| facts)
    };
    if capability.starts_with("local.delegation.")
        && let Some(session) = args["sessionId"].as_str()
        && let Some(plan) = supervisor.find_plan_by_session(&state.workspace_id, session)
        && plan["delegationOrigin"]["matterBriefRevision"].is_number()
    {
        check_quote_scope(&state, supervisor, session)?;
        return Err(ProjectError::code("out_of_scope").into());
    }
    match capability {
        cap if crate::matter::tools::CAPABILITIES.contains(&cap) => {
            if cap == "local.matter.dispatch_matter_run"
                && let Some(sid) = args["run"]["sessionId"].as_str()
            {
                check_quote_scope(&state, supervisor, sid)?;
            }
            crate::matter::MatterService::new(data_home)
                .execute_tool(supervisor, &mut state, cap, tool_call_id, args)
                .map_err(|error| matter_tool_failure(cap, error))
        }
        "local.delegation.spawn_session" => {
            if state.matter.target.is_some() {
                return Err(ProjectError::code("USE_DISPATCH_MATTER_RUN").into());
            }
            if let Some(session) = supersedes_target(args)
                && supervisor
                    .find_plan_by_session(&state.workspace_id, session)
                    .is_some_and(|plan| plan["delegationOrigin"]["matterId"].is_string())
            {
                return Err(ProjectError::code("USE_DISPATCH_MATTER_RUN").into());
            }
            let related =
                args.get("relatedNoticeId").is_some() || args.get("relatedRequestId").is_some();
            let (spawned, retry_count) = if let Some(revision) =
                args.get("expectedIsolationRevision")
            {
                let revision = revision
                    .as_u64()
                    .filter(|revision| *revision > 0)
                    .ok_or_else(|| ProjectError::code("invalid_input"))?;
                let session = supersedes_target(args)
                    .filter(|_| !related)
                    .ok_or_else(|| ProjectError::code("invalid_input"))?;
                check_quote_scope(&state, supervisor, session)?;
                let (summary, queued) = supervisor.retry_bot_isolation(
                    &state,
                    session,
                    revision,
                    args["targetRepo"].as_str(),
                    args["baseRef"].as_str(),
                )?;
                if queued {
                    state.spawned_session_ids.push(summary.session_id.clone());
                }
                (summary, None)
            } else if let Some(session) = supersedes_target(args)
                && let Ok(plan) =
                    supervisor.plan_for_bot(&state.workspace_id, &state.conversation_id, session)
                && plan["delegationOrigin"]["phase"] == "blocked"
            {
                check_quote_scope(&state, supervisor, session)?;
                (supervisor.summarize(&plan), None)
            } else if state.current_input_anchors.is_empty() && !related {
                let predecessor = args["supersedes"]
                    .as_str()
                    .filter(|_| state.kind == "wake")
                    .ok_or_else(|| ProjectError::code("current_user_required"))?;
                check_quote_scope(&state, supervisor, predecessor)?;
                if state.matter.target.is_some() {
                    return Err(ProjectError::code("USE_DISPATCH_MATTER_RUN").into());
                }
                let (spawned, count) = supervisor.retry_session(&state, predecessor, args)?;
                state.spawned_session_ids.push(spawned.session_id.clone());
                (spawned, Some(count))
            } else {
                (
                    spawn_from_args(args, &mut state, supervisor, coordination, handoff)?,
                    None,
                )
            };
            let mut result = json!({
                "ok": true,
                "sessionId": spawned.session_id,
                "planId": spawned.plan_id,
                "status": spawned.status,
                "phase": spawned.phase,
                "queued": spawned.phase == "queued",
                "approvalId": spawned.approval_id,
            });
            if let Some(plan) =
                supervisor.find_plan_by_session(&state.workspace_id, &spawned.session_id)
            {
                project_isolation_receipt(&mut result, &plan);
            }

            if let Some(count) = retry_count {
                result["autoRetryCount"] = json!(count);
                result["maxAutoRetries"] =
                    json!(crate::supervisor::autonomy::MAX_AUTONOMOUS_RETRIES);
            }
            Ok(result)
        }
        "local.delegation.list_sessions" => {
            let status_filter = args["status"].as_str();
            let limit = args["limit"].as_u64().unwrap_or(20).clamp(1, 50) as usize;
            let items: Vec<_> = supervisor
                .list_sessions(&state.workspace_id)
                .into_iter()
                .filter(|s| status_filter.is_none_or(|f| s.status == f))
                .take(limit)
                .collect();
            Ok(json!({ "ok": true, "sessions": items }))
        }
        "local.delegation.get_session" => {
            let sid = args["sessionId"]
                .as_str()
                .ok_or_else(|| ProjectError::code("invalid_input"))?;
            if args["detail"] == "coordination" {
                check_quote_scope(&state, supervisor, sid)?;
                let plan =
                    supervisor.plan_for_bot(&state.workspace_id, &state.conversation_id, sid)?;
                let origin = &plan["delegationOrigin"];
                if !origin["matterId"].is_null()
                    || origin["parentConversationId"].as_str()
                        != Some(state.conversation_id.as_str())
                {
                    return Err(ProjectError::code("out_of_scope").into());
                }
                if args.get("requestId").is_some() || args.get("noticeId").is_some() {
                    let item = crate::coordination_log::coordination_item(
                        data_home,
                        &state.workspace_id,
                        &state.conversation_id,
                        &plan,
                        args["requestId"].as_str(),
                        args["noticeId"].as_str(),
                    )?;
                    return Ok(json!({"ok":true,"item":item}));
                }
                let query:peer_protocol::CoordinationLogQuery = serde_json::from_value(json!({
                    "workspaceId":state.workspace_id,"sessionId":plan["delegationOrigin"]["sessionId"],
                    "followUpEpoch":args["followUpEpoch"],"beforeCursor":args["beforeCursor"],"limit":args["limit"],
                })).map_err(|_| ProjectError::code("coordination_query_invalid"))?;
                let mut page = json!(crate::coordination_log(data_home, &query)?);
                page["ok"] = json!(true);
                return Ok(page);
            }
            let report = supervisor.read_report(&state.workspace_id, sid)?;
            if args["detail"].as_str() == Some("summary") {
                Ok(json!({ "ok": true, "session": report.summary }))
            } else {
                if report.summary.status == "result_ready" {
                    state.read_result_revisions.insert(
                        report.summary.session_id.clone(),
                        report.summary.updated_at.clone(),
                    );
                }
                // Keep report payload compact and non-redundant so normal session reports
                // stay inline without triggering unnecessary multi-round read_tool_result paging.
                let brief_preview: String = if report.task_brief.chars().count() > 400 {
                    let head: String = report.task_brief.chars().take(400).collect();
                    format!("{head}…")
                } else {
                    report.task_brief.clone()
                };
                let ev_total = report.evidence_refs.len();
                let ev_refs: Vec<&String> = report.evidence_refs.iter().take(12).collect();
                let report_detail = args["detail"].as_str() == Some("report");
                let (worker_out, output_page) = if report_detail {
                    let offset = args["offset"].as_u64().unwrap_or(0);
                    let max_chars = args["maxChars"].as_u64().unwrap_or(8_000);
                    let (text, total, truncated) =
                        crate::matter::page_report(&report.worker_output, offset, max_chars);
                    (
                        text,
                        Some(json!({
                            "offset": offset,
                            "maxChars": max_chars.clamp(1, 32_000),
                            "totalChars": total,
                            "truncated": truncated,
                        })),
                    )
                } else if report.worker_output.chars().count() > 3_800 {
                    let head: String = report.worker_output.chars().take(3_800).collect();
                    let path = report.report_path.as_deref().unwrap_or("report.md");
                    (
                        format!(
                            "{head}\n…[preview only, not the complete worker output. Read `{path}` with get_session detail=report, offset, and maxChars.]"
                        ),
                        None,
                    )
                } else {
                    (report.worker_output.clone(), None)
                };
                let mut compact_report = json!({
                    "taskBrief": brief_preview,
                    "evidenceRefs": ev_refs,
                    "changedFiles": report.changed_files,
                    "verdictOutcome": report.verdict_outcome,
                    "independentVerifier": report.independent_verifier,
                    "workerOutput": worker_out,
                    "reportPath": report.report_path,
                    "reportBytes": report.report_bytes,
                    "diffPath": report.diff_path,
                    "diffSummary": report.diff_summary,
                });
                if let Some(page) = output_page {
                    compact_report["outputPage"] = page;
                }
                if let Ok(plan) =
                    supervisor.plan_for_bot(&state.workspace_id, &state.conversation_id, sid)
                {
                    project_isolation_receipt(&mut compact_report, &plan);
                }
                if let Some(ref question) = report.pending_agent_question {
                    compact_report["pendingAgentQuestion"] = json!(question);
                }
                if ev_total > 12 {
                    compact_report["evidenceRefCount"] = json!(ev_total);
                }
                if let Some(ref fc) = report.failure_code {
                    compact_report["failureCode"] = json!(fc);
                }
                if let Some(ref fd) = report.failure_detail {
                    compact_report["failureDetail"] = json!(fd);
                }
                Ok(json!({ "ok": true, "session": report.summary, "report": compact_report }))
            }
        }
        "local.delegation.escalate_worker_question" => {
            let input: peer_protocol::EscalateWorkerQuestion = serde_json::from_value(args.clone())
                .map_err(|_| ProjectError::code("tool_arguments_invalid"))?;
            if state.quote_scope.is_scoped() {
                let ledger = coordination.read_state(&state.workspace_id)?;
                let sid = input
                    .request_id
                    .as_ref()
                    .and_then(|id| ledger["agentRequests"][id]["sessionId"].as_str())
                    .or_else(|| {
                        input
                            .source_notice_id
                            .as_ref()
                            .and_then(|id| ledger["agentMessages"][id]["sessionId"].as_str())
                    })
                    .ok_or_else(|| quote_scope_failure(&state, supervisor, None))?;
                check_quote_scope(&state, supervisor, sid)?;
            }
            Ok(supervisor.escalate_worker_question(
                &state.workspace_id,
                &state.conversation_id,
                input,
            )?)
        }
        "local.delegation.cancel_session" => {
            let sid = args["sessionId"]
                .as_str()
                .ok_or_else(|| ProjectError::code("invalid_input"))?;
            if let Some(receipt_id) = args["receiptId"].as_str() {
                let identity = coordination_answer_identity(args)?;
                let request_id = identity
                    .request_id
                    .ok_or_else(|| ProjectError::code("coordination_request_stale"))?;
                let revision = identity
                    .expected_revision
                    .ok_or_else(|| ProjectError::code("coordination_request_stale"))?;
                check_quote_scope(&state, supervisor, sid)?;
                let summary = supervisor.consume_coordination_cancel(
                    &state.workspace_id,
                    &state.conversation_id,
                    sid,
                    receipt_id,
                    request_id,
                    revision,
                )?;
                state.cancelled_session_ids.push(summary.session_id.clone());
                return Ok(
                    json!({"ok":true,"sessionId":summary.session_id,"status":summary.status}),
                );
            }
            let autonomous_cleanup =
                supervisor.is_dead_or_invalid_session(&state.workspace_id, sid);
            if !autonomous_cleanup && state.current_input_anchors.is_empty() {
                return Err(ProjectError::code("current_user_required").into());
            }
            check_quote_scope(&state, supervisor, sid)?;
            let reason = args["reason"].as_str().unwrap_or("cancelled");
            let updated = if autonomous_cleanup && state.current_input_anchors.is_empty() {
                supervisor.cleanup_session(&state.workspace_id, sid, reason, true)?
            } else {
                supervisor.cancel_session_by_agent(&state.workspace_id, sid, reason, true)?
            };
            state.cancelled_session_ids.push(updated.session_id.clone());
            Ok(json!({ "ok": true, "sessionId": updated.session_id, "status": updated.status }))
        }
        "local.delegation.control_work" => {
            let sid = args["sessionId"]
                .as_str()
                .ok_or_else(|| ProjectError::code("invalid_input"))?;
            let action = args["action"]
                .as_str()
                .ok_or_else(|| ProjectError::code("invalid_input"))?;
            let autonomous_cleanup = action == "cancel"
                && supervisor.is_dead_or_invalid_session(&state.workspace_id, sid);
            if !autonomous_cleanup && state.current_input_anchors.is_empty() {
                return Err(ProjectError::code("current_user_required").into());
            }
            check_quote_scope(&state, supervisor, sid)?;
            let updated = if autonomous_cleanup && state.current_input_anchors.is_empty() {
                supervisor.cleanup_session(&state.workspace_id, sid, "bot_cleanup", true)?
            } else if action == "cancel" {
                supervisor.cancel_session_by_agent(
                    &state.workspace_id,
                    sid,
                    "user_control",
                    true,
                )?
            } else {
                supervisor.control_session(
                    &state.workspace_id,
                    sid,
                    action,
                    "user_control",
                    true,
                )?
            };
            if action == "cancel" {
                state.cancelled_session_ids.push(updated.session_id.clone());
            }
            Ok(json!({ "ok": true, "sessionId": updated.session_id, "status": updated.status }))
        }
        "local.delegation.reprioritize_session" => {
            if state.current_input_anchors.is_empty() {
                return Err(ProjectError::code("current_user_required").into());
            }
            let sid = args["sessionId"]
                .as_str()
                .ok_or_else(|| ProjectError::code("invalid_input"))?;
            let priority = args["priority"]
                .as_str()
                .ok_or_else(|| ProjectError::code("invalid_input"))?;
            check_quote_scope(&state, supervisor, sid)?;
            let updated =
                supervisor.reprioritize_session(&state.workspace_id, sid, priority, true)?;
            Ok(json!({ "ok": true, "sessionId": updated.session_id, "priority": updated.priority }))
        }
        "local.delegation.message_session" => {
            let sid = args["sessionId"]
                .as_str()
                .ok_or_else(|| ProjectError::code("invalid_input"))?;
            let text = args["text"]
                .as_str()
                .ok_or_else(|| ProjectError::code("invalid_input"))?;
            let text = crate::direct_handoff::reissued_text(text, handoff.as_ref());
            let intent = args["intent"]
                .as_str()
                .ok_or_else(|| ProjectError::code("invalid_input"))?;
            check_quote_scope(&state, supervisor, sid)?;
            // ADR 175 §3: Matter-bound followups flow through unified delivery instead of
            // hard-rejecting with `USE_DISPATCH_MATTER_RUN`.
            if intent == "followup"
                && let Some(plan) = supervisor.find_plan_by_session(&state.workspace_id, sid)
                && plan["delegationOrigin"]["matterId"].is_string()
            {
                let run_id = crate::matter::spec_files::canonical_matter_run_id(&plan)
                    .unwrap_or(sid)
                    .to_owned();
                let matter_id = plan["delegationOrigin"]["matterId"]
                    .as_str()
                    .map(str::to_owned);
                // A retry of this tool call must refer to the same delivery,
                // even after the plan head has moved to a later epoch.
                if let Some(attachments) = args.get("attachments") {
                    let ids = attachments
                        .as_array()
                        .ok_or_else(|| ProjectError::code("invalid_input"))?;
                    if !ids.is_empty() {
                        return Err(ProjectError::code("worker_attachments_unsupported").into());
                    }
                }
                let epoch = args
                    .get("expectedEpoch")
                    .unwrap_or(&plan["delegationOrigin"]["followUpEpoch"])
                    .as_u64()
                    .ok_or_else(|| ProjectError::code("invalid_input"))?;
                if tool_call_id.trim().is_empty() || state.turn_id.trim().is_empty() {
                    return Err(ProjectError::code("invalid_input").into());
                }
                let operation = crate::sha256_json(&json!([
                    state.workspace_id,
                    state.conversation_id,
                    state.turn_id,
                    tool_call_id
                ]));
                let resp = supervisor.deliver_worker_message(
                    &peer_contract::worker_delivery::WorkerSendRequest {
                        workspace_id: state.workspace_id.clone(),
                        target_kind:
                            peer_contract::worker_delivery::WorkerDeliveryTargetKind::MatterRun,
                        target_id: run_id,
                        matter_id,
                        operation_id: format!("lead-msg-{operation}"),
                        text: text.to_owned(),
                        intent: Some(
                            peer_contract::worker_delivery::WorkerDeliveryIntent::Followup,
                        ),
                        attachments: Vec::new(),
                        expected_epoch: Some(epoch),
                        ack_unknown_risk: None,
                        interrupt_current: None,
                    },
                    peer_store::matter::v11::DeliverySenderKind::ParentBot,
                    &format!("bot:{}:{}", state.workspace_id, state.conversation_id),
                    true,
                )?;
                return Ok(serde_json::to_value(resp)
                    .map_err(|_| ProjectError::code("OUTCOME_UNKNOWN"))?);
            }
            let autonomous = state.current_input_anchors.is_empty();
            if autonomous && state.kind != "wake" {
                return Err(ProjectError::code("current_user_required").into());
            }
            let expected_epoch = args
                .get("expectedEpoch")
                .map(|value| {
                    value
                        .as_u64()
                        .ok_or_else(|| ProjectError::code("invalid_input"))
                })
                .transpose()?;
            let mut attachments = Vec::new();
            if let Some(ids) = args.get("attachments") {
                let ids = ids
                    .as_array()
                    .filter(|ids| ids.len() <= 100)
                    .ok_or_else(|| ProjectError::code("invalid_input"))?;
                if !ids.is_empty() {
                    let messages = crate::read_full_conversation_messages(
                        &ConversationStore::new(data_home),
                        &state.conversation_id,
                    )
                    .map_err(ProjectError::from)?;
                    let available = crate::attachments::attachments_from_messages_persisted(
                        &messages,
                        &state.current_input_anchors,
                    )?;
                    let mut seen = HashSet::new();
                    for id in ids {
                        let id = id
                            .as_str()
                            .ok_or_else(|| ProjectError::code("invalid_input"))?;
                        if seen.insert(id) {
                            let attachment = available
                                .iter()
                                .find(|attachment| attachment["id"] == id)
                                .ok_or_else(|| {
                                    ProjectError::code("attachment_not_in_current_input")
                                })?;
                            attachments.push(attachment.clone());
                        }
                    }
                }
            }
            let mut answer = coordination_answer_identity(args)?;
            answer.wake_amend = state.coordination_notice_sessions.contains(sid);
            let updated = supervisor.deliver_session_message(
                MessageSessionRequest {
                    workspace_id: &state.workspace_id,
                    session_id: sid,
                    text,
                    intent,
                    expected_epoch,
                    anchor_message_ids: state.current_input_anchors.clone(),
                    worker_model_selection: Some(state.worker_model_selection.clone()),
                    holds_lease: state.holds_lease,
                },
                Some((&state.conversation_id, autonomous)),
                &attachments,
                &answer,
                handoff,
            )?;
            state.messaged_session_ids.push(updated.session_id.clone());
            let mut result = json!(updated);
            result["ok"] = json!(true);
            Ok(result)
        }
        "local.delegation.resume_session" => {
            let sid = args["sessionId"]
                .as_str()
                .ok_or_else(|| ProjectError::code("invalid_input"))?;
            if let Some(raw_anchor) = args["anchorMessageId"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let _ = resolve_anchors_for_state(&[raw_anchor.to_owned()], &state)?;
            }
            check_quote_scope(&state, supervisor, sid)?;
            let updated = if state.current_input_anchors.is_empty() {
                if state.kind != "wake" {
                    return Err(ProjectError::code("current_user_required").into());
                }
                supervisor.resume_technical_session(
                    &state.workspace_id,
                    &state.conversation_id,
                    sid,
                )?
            } else {
                supervisor.resume_session(&state.workspace_id, sid, true)?
            };
            Ok(json!({
                "ok": true,
                "sessionId": updated.session_id,
                "status": updated.status,
                "phase": updated.phase,
            }))
        }
        "local.delegation.get_verification_detail" => {
            let sid = args["sessionId"]
                .as_str()
                .ok_or_else(|| ProjectError::code("invalid_input"))?;
            let detail = supervisor.read_verification_detail(&state.workspace_id, sid)?;
            Ok(json!({ "ok": true, "detail": detail }))
        }
        "local.delegation.search_history" => execute_search_conversation(args, data_home, &state),
        "local.delegation.send_agent_message" => execute_send_agent_message(
            args,
            data_home,
            supervisor,
            coordination,
            &state,
            tool_call_id,
        ),
        "local.delegation.coordinate_work" => {
            execute_coordinate_work(args, supervisor, coordination, &mut state, tool_call_id)
        }
        "local.delegation.wait_for_sessions" => {
            let sids: Vec<String> = args["sessionIds"]
                .as_array()
                .ok_or_else(|| ProjectError::code("invalid_input"))?
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            if sids.is_empty() {
                return Err(ProjectError::code("invalid_input").into());
            }
            let all = supervisor.list_sessions(&state.workspace_id);
            for sid in &sids {
                let Some(s) = all.iter().find(|row| &row.session_id == sid) else {
                    return Err(ProjectError::code("NOT_FOUND").into());
                };
                if !matches!(
                    s.status.as_str(),
                    "queued" | "starting" | "running" | "verifying" | "waiting_user"
                ) {
                    return Err(ProjectError::code("session_not_active").into());
                }
            }
            state.waiting_session_ids = sids.clone();
            Ok(
                json!({ "ok": true, "waiting": sids, "control": { "terminal": true, "reason": "project_agent_wait" } }),
            )
        }
        "local.delegation.post_reply" => {
            let res = commit_composed_reply(
                args,
                data_home,
                supervisor,
                &mut state,
                tool_call_id,
                ReplyOrigin::Structured,
            );
            if res.is_err() {
                state.post_reply_rejected = true;
            }
            res
        }
        "local.delegation.set_proactivity" => {
            if state.current_input_anchors.is_empty() {
                return Err(ProjectError::code("current_user_required").into());
            }
            let level = args["level"]
                .as_str()
                .ok_or_else(|| ProjectError::code("invalid_input"))?;
            let updated =
                BotProfileStore::new(data_home).set_proactivity(&state.workspace_id, level)?;
            Ok(json!({ "ok": true, "proactivity": updated.proactivity }))
        }
        "local.memory.search" => {
            let query = args["query"]
                .as_str()
                .ok_or_else(|| ProjectError::code("invalid_input"))?;
            let limit = args["limit"].as_u64().unwrap_or(10).clamp(1, 50) as usize;
            let policy = &memory_policy
                .ok_or_else(|| ProjectError::code("memory_disabled"))?
                .1;
            if !policy.allows_legacy_read() {
                let rows = crate::memory::search::published(
                    data_home,
                    &state.workspace_path,
                    policy,
                    query,
                    limit,
                    false,
                )?;
                let refs = crate::memory::managed::refs(&rows);
                for r in &refs {
                    if !state.memory_used.contains(&r.id) {
                        state.memory_used.push(r.id.clone());
                    }
                }
                return Ok(json!({"ok":true,"items":rows,"refs":refs}));
            }
            let hits = MemoryStore::new(data_home).search_admitted_in(
                memory_policy
                    .filter(|(_, p)| p.workspace_id == state.workspace_id)
                    .ok_or_else(|| ProjectError::code("memory_disabled"))?,
                query,
                state.workspace_path.to_str().unwrap_or_default(),
                limit,
            )?;
            for h in &hits {
                if !state.memory_used.contains(&h.id) {
                    state.memory_used.push(h.id.clone());
                }
            }
            Ok(
                json!({ "ok": true, "items": hits,"refs":hits.iter().filter_map(crate::matter::memory::legacy_ref).collect::<Vec<_>>() }),
            )
        }
        "local.memory.forget" => {
            let scope = args["scope"]
                .as_str()
                .ok_or_else(|| ProjectError::code("invalid_input"))?;
            let id = args["id"]
                .as_str()
                .ok_or_else(|| ProjectError::code("invalid_input"))?;
            if (scope == "user") != crate::memory::is_global_bot(data_home, &state.workspace_id) {
                return Err(ProjectError::code("invalid_scope").into());
            }
            let reason = args["reason"].as_str();
            let item = MemoryStore::new(data_home).forget(
                scope,
                (scope == "project").then_some(state.workspace_id.as_str()),
                id,
                reason,
            )?;
            Ok(json!({ "ok": true, "item": item }))
        }
        "local.memory.read_topic" => {
            let policy = &memory_policy
                .ok_or_else(|| ProjectError::code("memory_disabled"))?
                .1;
            let output = crate::memory::proposal::read_topic(
                data_home,
                &state.workspace_path,
                policy,
                args["topic_id"]
                    .as_str()
                    .ok_or_else(|| ProjectError::code("invalid_input"))?,
                args["revision"].as_str(),
                args["offset"].as_u64().unwrap_or(0) as usize,
            )?;
            if let Some(id) = output["reference"]["id"].as_str()
                && !state.memory_used.iter().any(|s| s == id)
            {
                state.memory_used.push(id.into());
            }
            Ok(output)
        }
        "local.memory.write" | "local.memory.remember" | "local.memory.propose" => {
            if state.cross_project_observation {
                return Err(ProjectError::code("source_not_admitted").into());
            }
            let anchor = match args["anchorMessageId"].as_str() {
                Some(raw) => resolve_anchors_for_state(&[raw.into()], &state)?
                    .into_iter()
                    .next(),
                None => state.current_input_anchors.last().cloned(),
            }
            .ok_or_else(|| ProjectError::code("current_user_required"))?;
            let input = state
                .memory_inputs
                .get(&anchor)
                .ok_or_else(|| ProjectError::code("source_not_admitted"))?;
            let policy = &memory_policy
                .ok_or_else(|| ProjectError::code("memory_disabled"))?
                .1;
            if let Some(id) = args["targetId"].as_str()
                && !state.memory_used.iter().any(|seen| seen == id)
            {
                return Err(ProjectError::code("target_not_read").into());
            }
            let output = crate::memory::proposal::propose(
                data_home,
                &state.workspace_path,
                policy,
                &anchor,
                input,
                args,
            )?;
            remember_proposal(data_home, &mut state, &anchor, &output);
            Ok(output)
        }
        "local.memory.list" => {
            let items = MemoryStore::new(data_home).list(&MemoryFilter {
                scope: args["scope"].as_str(),
                workspace_id: Some(&state.workspace_id),
                kind: args["kind"].as_str(),
                status: Some("active"),
            });
            Ok(json!({ "ok": true, "items": items }))
        }
        cap if cap.starts_with("local.continuity.") => {
            execute_continuity_capability(cap, args, data_home, coordination, &state, tool_call_id)
        }
        "local.objective.propose_action" => {
            let oid = args["objectiveId"]
                .as_str()
                .ok_or_else(|| ProjectError::code("invalid_input"))?;
            let event_ids: Vec<String> = args["eventIds"]
                .as_array()
                .ok_or_else(|| ProjectError::code("invalid_input"))?
                .iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            if event_ids.is_empty() {
                return Err(ProjectError::code("invalid_input").into());
            }
            let obj = ObjectiveStore::new(data_home)
                .get(&state.workspace_id, oid)?
                .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
            if obj.status != "active" {
                return Err(ProjectError::code("OBJECTIVE_NOT_ACTIVE").into());
            }
            let mut task = args["task"].clone();
            if !task.is_object() {
                return Err(ProjectError::code("invalid_input").into());
            }
            if task["anchorMessageIds"]
                .as_array()
                .is_none_or(Vec::is_empty)
            {
                let fallback = if state.current_input_anchors.is_empty() {
                    vec![obj.origin_message_id.clone()]
                } else {
                    state.current_input_anchors.clone()
                };
                task["anchorMessageIds"] = json!(fallback);
            }
            task["objectiveId"] = json!(oid);
            let force_proposal = args["forceProposal"].as_bool().unwrap_or(false);
            let actions = ObjectiveActions::new(data_home);
            let (action, replayed) =
                actions.prepare(&obj, task.clone(), event_ids, force_proposal)?;
            if action.mode == "auto" && action.session_id.is_none() {
                let spawned = spawn_from_args(&task, &mut state, supervisor, coordination, None)?;
                let _ = actions.link_session(
                    &state.workspace_id,
                    &action.action_id,
                    &spawned.session_id,
                )?;
                Ok(json!({
                    "ok": true,
                    "mode": "auto",
                    "actionId": action.action_id,
                    "sessionId": spawned.session_id,
                    "replayed": replayed,
                    "action": action,
                }))
            } else {
                Ok(json!({
                    "ok": true,
                    "mode": action.mode,
                    "actionId": action.action_id,
                    "cardId": objective_action_card_id(&action.action_id),
                    "replayed": replayed,
                    "action": action,
                }))
            }
        }
        "local.delegation.activate_mounted_tools" => {
            if let Some(aliases) = args["aliases"].as_array() {
                if !(1..=3).contains(&aliases.len()) {
                    return Err(ProjectError::code("invalid_input").into());
                }
                let names: Vec<_> = aliases
                    .iter()
                    .map(|alias| {
                        let alias = alias
                            .as_str()
                            .ok_or_else(|| ProjectError::code("invalid_input"))?;
                        let mounted = state
                            .mounted_tools
                            .iter()
                            .find(|tool| tool.alias == alias)
                            .ok_or_else(|| ProjectError::code("tool_not_mounted"))?;
                        if !mounted.fits {
                            return Err(ProjectError::code("project_tool_definition_capacity"));
                        }
                        Ok(alias.to_owned())
                    })
                    .collect::<Result<_, _>>()?;
                state.requested_mounted_tools = names;
            }
            let query = args["query"].as_str().unwrap_or_default().to_lowercase();
            if query.chars().count() > 120 {
                return Err(ProjectError::code("invalid_input").into());
            }
            let matches: Vec<_> = state
                .mounted_tools
                .iter()
                .filter(|tool| {
                    tool.alias.to_lowercase().contains(&query)
                        || tool.description.to_lowercase().contains(&query)
                })
                .take(30)
                .map(|tool| json!({"alias":tool.alias,"description":tool.description,"fits":tool.fits}))
                .collect();
            Ok(
                json!({"ok":true,"matches":matches,"requestedAliases":state.requested_mounted_tools,
                "note":"Use only aliases whose complete definitions are included in the next request."}),
            )
        }
        cap if cap == ACTIVATE_SKILL_PACK_CAPABILITY => {
            let raw_packs = args["packs"]
                .as_array()
                .ok_or_else(|| ProjectError::code("invalid_input"))?;
            if raw_packs.is_empty() || raw_packs.len() > 4 {
                return Err(ProjectError::code("invalid_input").into());
            }
            let mut specs = Vec::with_capacity(raw_packs.len());
            let mut seen_req = HashSet::new();
            for item in raw_packs {
                let raw_id = item
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| ProjectError::code("invalid_input"))?;
                let Some(spec) = find_skill_pack(raw_id) else {
                    return Err(CapFailure {
                        err: ProjectError::new(
                            "invalid_skill_pack",
                            format!("Unknown capability pack: {raw_id}"),
                        ),
                        extra: Some(json!({
                            "unknownPack": raw_id,
                            "availablePacks": all_skill_pack_ids(),
                        })),
                    });
                };
                if seen_req.insert(spec.id) {
                    specs.push(spec);
                }
            }
            let mut activated = Vec::new();
            let mut already_active = Vec::new();
            let mut unlocked_capabilities = Vec::new();
            let mut guides = serde_json::Map::new();
            for spec in specs {
                if state.activated_packs.iter().any(|p| p == spec.id) {
                    already_active.push(spec.id);
                } else {
                    state.activated_packs.push(spec.id.to_owned());
                    activated.push(spec.id);
                }
                for cap_id in spec.capabilities {
                    unlocked_capabilities.push(*cap_id);
                }
                guides.insert(spec.id.to_owned(), json!(spec.guide));
            }
            Ok(json!({
                "ok": true,
                "activated": activated,
                "alreadyActive": already_active,
                "unlockedCapabilities": unlocked_capabilities,
                "guides": guides,
            }))
        }
        cap if cap == INTERACTIVE_INSPECT_CAPABILITY => {
            let owner = InteractiveOwner {
                workspace_id: state.workspace_id.clone(),
                conversation_id: state.conversation_id.clone(),
            };
            let out = InteractiveResultStore::new(data_home).inspect_for_role(
                "project_agent",
                &owner,
                args,
            )?;
            Ok(out)
        }
        cap if cap.starts_with("local.objective.") => {
            execute_objective_capability(cap, args, data_home, &state)
        }
        _ => Err(ProjectError::code("tool_not_projected").into()),
    }
}

async fn execute_async_obligation_capability(
    capability: &str,
    args: &Value,
    data_home: &Path,
    supervisor: &SessionSupervisor,
    coordination: &CoordinationHub,
    state_lock: &Mutex<TurnExecutionState>,
    tool_call_id: &str,
) -> Result<Value, CapFailure> {
    let (holds_lease, workspace_id, conversation_id) = {
        let g = state_lock
            .lock()
            .map_err(|_| ProjectError::code("STATE_LOCK_POISONED"))?;
        (
            g.holds_lease,
            g.workspace_id.clone(),
            g.conversation_id.clone(),
        )
    };
    if !holds_lease {
        return Err(ProjectError::code("LEASE_REQUIRED").into());
    }
    let svc = ExecutionObligationService::new(data_home, coordination, supervisor);
    match capability {
        "local.delegation.inspect_execution_obligation" => {
            let sids: Vec<String> = args["sessionIds"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let oids: Vec<String> = args["obligationIds"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            svc.inspect_async(&workspace_id, Some(&conversation_id), &sids, &oids)
                .await
                .map_err(Into::into)
        }
        "local.delegation.request_obligation_authorization" => {
            let items = args["items"]
                .as_array()
                .ok_or_else(|| ProjectError::code("invalid_input"))?;
            svc.request_authorization(&workspace_id, &conversation_id, items)
                .await
                .map_err(Into::into)
        }
        "local.delegation.resolve_execution_obligation" => {
            let grant_id = args["grantId"]
                .as_str()
                .ok_or_else(|| ProjectError::code("invalid_input"))?;
            let idempotency_key = args["idempotencyKey"]
                .as_str()
                .ok_or_else(|| ProjectError::code("invalid_input"))?;
            let items = args["items"]
                .as_array()
                .ok_or_else(|| ProjectError::code("invalid_input"))?;
            svc.resolve(
                &workspace_id,
                &conversation_id,
                grant_id,
                idempotency_key,
                items,
                tool_call_id,
            )
            .await
            .map_err(Into::into)
        }
        _ => Err(ProjectError::code("tool_not_projected").into()),
    }
}

#[cfg(test)]
mod isolation_tool_tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn adr144_spawn_tool_defaults_to_auto_and_retries_by_version() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let host = crate::NativeProjectHost::new(home.path(), "test", Some(4)).unwrap();
        let (entry, profile) = host
            .bind_workspace(workspace.path(), Some("Worktrees"))
            .unwrap();
        host.ensure_lease(&entry.workspace_id).unwrap();
        let state = Mutex::new(TurnExecutionState {
            workspace_id: entry.workspace_id,
            workspace_path: workspace.path().to_owned(),
            conversation_id: host.logical_main(&profile).unwrap(),
            kind: "user".into(),
            current_input_anchors: vec!["anchor".into()],
            valid_user_message_ids: HashSet::from(["anchor".into()]),
            holds_lease: true,
            ..Default::default()
        });
        for name in ["Repo-A", "Repo-B"] {
            let repo = workspace.path().join(name);
            std::fs::create_dir(&repo).unwrap();
            let git = |args: &[&str]| {
                let output = Command::new("git")
                    .current_dir(&repo)
                    .args(args)
                    .output()
                    .unwrap();
                assert!(
                    output.status.success(),
                    "git {args:?}: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
            };
            git(&["init", "-b", "main"]);
            git(&[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.test",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--allow-empty",
                "-m",
                name,
            ]);
        }
        let call = |args: Value| {
            execute_project_capability(
                "local.delegation.spawn_session",
                &args,
                home.path(),
                host.supervisor(),
                host.coordination(),
                &state,
                "spawn",
                None,
            )
            .unwrap_or_else(|failure| panic!("{}", failure.err.code))
        };
        let blocked = call(json!({
            "title":"Test worktree", "brief":"Work on Repo-B from origin/not-authorized",
            "kind":"code", "readOnly":false, "isolation":"worktree", "successCriteria":[{"kind":"model_review","description":"Check the outcome"}],
        }));
        assert_eq!(blocked["requestedIsolation"], "worktree");
        assert_eq!(blocked["status"], "blocked");
        assert!(
            blocked
                .get("effectiveIsolation")
                .is_some_and(Value::is_null)
        );
        assert_eq!(
            blocked["deliveryBinding"]["isolationDiagnostic"]["reasonCode"],
            "needs-target"
        );
        let retry = json!({"supersedes":blocked["sessionId"],
            "expectedIsolationRevision":blocked["isolationRevision"],"targetRepo":"Repo-A"});
        let ready = call(retry.clone());
        assert_eq!(ready["sessionId"], blocked["sessionId"]);
        assert_eq!(ready["effectiveIsolation"], "worktree");
        assert_eq!(ready["deliveryBinding"]["repoKey"], "Repo-A");
        assert_eq!(ready["deliveryBinding"]["baseRef"], "HEAD");
        assert_eq!(call(retry)["deliveryBinding"], ready["deliveryBinding"]);
        assert_eq!(state.lock().unwrap().spawned_session_ids.len(), 2);
    }
}
