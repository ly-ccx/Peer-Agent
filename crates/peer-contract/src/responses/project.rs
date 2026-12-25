use super::*;
use crate::routine::Routine;

records! {
    GroupSent {ok:bool} [input_id:String,turn_id:String,message_id:String,status:String,seq:u64,code:String]
    GroupCancelled {ok:bool} [turn_id:String,status:String,code:String,cancel_pending:bool]
    PredictionCancelled {} [ok:bool,cancelled:bool,request_id:String,status:String]
    ProfileUpdated {ok:bool} [profile:BotProfileSummary,code:String]
    BotRead {ok:bool} [at:String,message_id:String,changed:bool,code:String]
    BotSearch {ok:bool,items:Vec<crate::common::BotListItem>,hits:Vec<SearchHit>} []
    SearchHit {} [workspace_id:String,bot_id:String,conversation_id:String,message_id:String,title:String,role:String,text:String,snippet:String,created_at:String,at:String,kind:String]
    BotSessionCancelled {ok:bool} [session:SessionStatus,code:String]
    SessionStatus {session_id:String,status:String} [workspace_id:String,title:String,matter_id:String,updated_at:String,created_at:String,summary:String]
    BotStopped {ok:bool} [code:String,turn_id:String,stopped:bool,cancelled:bool,status:String,reason:String]
    BotRetried {ok:bool} [code:String,turn_id:String,input_id:String,delivery:String,status:String]
    ConversationCreated {ok:bool} [code:String,conversation_id:String,logical_conversation_id:String,previous_conversation_id:String,workspace_id:String,created:bool,segment_no:u64]
    RuntimeSelected {ok:bool} [code:String,message:String,conversation_id:String,workspace_id:String,runtime_binding:RuntimeBinding,runtime_candidate:RuntimeBinding,thread_runtime:crate::wire::ThreadRuntime,admission_code:String,admission_blockers:Vec<crate::runtime_harness::RuntimeAdmissionDiagnostic>]
    HandoffAction {ok:bool} [handled:bool,status:String,reason:String,promoted:bool,phase:String,code:String]
    ApprovalDecision {ok:bool} [code:String,approval:Approval,resumed:bool,decision_pending:bool,decision:String,already_resolved:bool]
    Approval {} [approval_id:String,id:String,workspace_id:String,session_id:String,turn_id:String,capability_id:String,status:String,decision:String,requested_at:String,decided_at:String,deadline_at:String,tool_call_id:String,reason:String]
    ObligationDecision {ok:bool} [code:String,grant_id:String,obligation_id:String,session_id:String,decision:String,operation_id:String,status:String,actions:Vec<String>,evidence_revision:WireRevision]
    MemoryList {ok:bool} [code:String,items:Vec<MemoryEntry>,policy:MemoryPolicy,memory_enabled:bool,managed_topics:ManagedTopicsOrFlag]
    MemoryEntry {} [id:String,memory_id:String,kind:String,scope:String,topic:String,content:String,text:String,summary:String,source:String,status:String,pinned:bool,created_at:String,updated_at:String,revision:WireRevision]
    MemoryTopic {} [id:String,topic:String,title:String,path:String,revision:WireRevision]
    MemoryPolicy {workspace_id:String} [settings_revision:String,profile_revision:String,policy_epoch:u64,global_enabled:bool,project_enabled:bool,raw_auto_curate:bool,raw_learn_preferences:bool,use_memory:bool,collect_episodes:bool,auto_curate:bool,learn_preferences:bool,reason_codes:Vec<String>,root_status:MemoryRoot]
    MemoryRoot {status:String,read_only:bool} [path:String,reason:String]
    MemorySwitches {ok:bool} [policy:MemoryPolicy,code:String,memory_enabled:bool]
    MemoryResolution {} [ok:bool,code:String,mutation_id:String,scope_key:String,id:String,revision:WireRevision,previous_revision:String,status:String,reason:String,item:MemoryEntry]
    MatterPreview {ok:bool} [code:String,version:u64,workspace_id:String,matter_id:String,revision:u64,brief_revision:u64,closing_blockers:Vec<Blocker>]
    MatterChanges {ok:bool} [lifecycle_state:String,code:String,version:u64,workspace_id:String,matter_id:String,latest_seq:i64,next_activity_seq:i64,next_after_seq:i64,events:Vec<MatterEvent>,activities:Vec<MatterEvent>,has_more:bool]
    #[derive(Default, PartialEq, Eq)] MatterEvent {} [operation_id:String,event_id:String,author_role:String,author_id:String,run_id:String,blocking:bool,artifact_path:String,artifact_sha256:String,seq:i64,id:String,activity_id:String,kind:String,actor_kind:String,actor_label:String,actor_id:String,session_id:String,body:String,summary:String,created_at:String,occurred_at:String,at:String,reply_to:String,evidence_refs:Vec<String>,closing_blockers:Vec<Blocker>,payload:EventDetail]
    MatterMutation {ok:bool} [deduped:bool,event_id:String,lifecycle_state:String,code:String,version:u64,workspace_id:String,matter_id:String,revision:u64,brief_revision:u64,status:String,operation_id:String,replayed:bool,session_id:String,run_id:String,activity_id:String,seq:i64,closing_blockers:Vec<Blocker>,recoverable:bool,field:String,bytes:u64,limit:u64,found:u64,supported:u64,cancel_settling:bool,force_reason:String,finalization_state:String,gate_id:String,decision_id:String,answered:bool,runtime_admission:RuntimeSelected]
    WorktreeResolution {ok:bool} [code:String,workspace_id:String,matter_id:String,operation_id:String,action:String,status:String,worktree_path:String,cleanup_worktree:bool,revision:u64,replayed:bool]
    RoutinePage {items:Vec<RoutineItem>} [snapshot_revision:String,globally_paused:bool,next_cursor:String,ok:bool]
    RoutineRun {id:String,routine_id:String,definition_revision:u64,scheduled_for:String,status:String} [snapshot:RunSnapshot,reason:String,summary:String,approval_id:String,conversation_id:String,message_id:String,page_id:String,page_revision:u64,retry_of:String]
    RunSnapshot {} [name:String,prompt:String,target_kind:String,target_id:String,output_mode:String,consume_once:bool,definition:crate::routine::RoutineDefinition]
    RoutineMutation {ok:bool} [routine:Routine,code:String,replayed:bool,definition:crate::routine::RoutineDefinition]
    RoutineLaunch {ok:bool} [code:String,run_id:String,status:String,run:RoutineRun,replayed:bool]
    RoutineState {} [ok:bool,code:String,globally_paused:bool,active_run_ids:Vec<String>,active_count:u64,recent_runs:Vec<RoutineRun>,updated_at:String]
    ProposalAction {ok:bool} [code:String,proposal:RoutineProposal,receipt:ProposalResult,routine:Routine,replayed:bool]
    ProposalResult {} [schema_version:u64,proposal_id:String,fingerprint:String,automation_id:String,automation_name:String,definition_version:u64,lifecycle_status:String,created_at:String,next_run_at:String]
    ProposalDefinition {name:String,prompt:String,workspace_path:String,schedule:ProposalSchedule} [enabled:bool]
    ProposalSchedule {timezone:String} [kind:String,cron:String,expression:String,every_minutes:u64,at:String]
    RoutineProposal {} [schema_version:u64,proposal_id:String,conversation_id:String,fingerprint:String,source:String,confidence:Confidence,status:String,definition:ProposalDefinition,replaces_proposal_id:String,created_at:String,updated_at:String]
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineItem {
    #[serde(flatten)]
    pub routine: Routine,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_run: Option<RoutineRun>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest_run: Option<RoutineRun>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Blocker {
    Code(String),
    Detail {
        code: Option<String>,
        kind: Option<String>,
        message: Option<String>,
    },
    Other(crate::responses::WorkerSegmentArg),
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ManagedTopicsOrFlag {
    Flag(bool),
    Topics(Vec<MemoryTopic>),
    Other(crate::responses::WorkerSegmentArg),
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Confidence {
    Score(Number),
    Level(String),
    Other(crate::responses::WorkerSegmentArg),
}

/// Artifact metadata pointer (`spec.md`, `report.md`, `diff.json`) attached to a Matter.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatterArtifactMeta {
    pub kind: Option<String>,
    pub run_id: Option<String>,
    #[serde(default, deserialize_with = "crate::lenient::null_string")]
    pub relative_path: String,
    #[serde(default, deserialize_with = "crate::lenient::lenient_u64")]
    pub bytes: u64,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

/// Aggregated diff summary attached to a Matter delivery.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatterDiffSummary {
    #[serde(default, deserialize_with = "crate::lenient::null_string")]
    pub diff_status: String,
    #[serde(default, deserialize_with = "crate::lenient::null_default")]
    pub files_changed: usize,
    #[serde(default, deserialize_with = "crate::lenient::null_default")]
    pub insertions: usize,
    #[serde(default, deserialize_with = "crate::lenient::null_default")]
    pub deletions: usize,
    #[serde(default)]
    pub base_ref: Option<String>,
    #[serde(default)]
    pub head_sha: Option<String>,
}

/// Isolated worktree facts backing a Matter delivery & integration review.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MatterWorktreeFacts {
    #[serde(default)]
    pub worktree_id: Option<String>,
    #[serde(default)]
    pub worktree_path: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub base_ref: Option<String>,
    #[serde(default)]
    pub base_sha: Option<String>,
    #[serde(default)]
    pub head_sha: Option<String>,
    #[serde(default, deserialize_with = "crate::lenient::null_default")]
    pub dirty_count: usize,
    #[serde(default, deserialize_with = "crate::lenient::null_default")]
    pub untracked_count: usize,
    #[serde(default, deserialize_with = "crate::lenient::null_default")]
    pub ahead_commits: usize,
    #[serde(default, deserialize_with = "crate::lenient::null_vec_string")]
    pub conflict_files: Vec<String>,
    #[serde(default, deserialize_with = "crate::lenient::lenient_bool")]
    pub has_conflicts: bool,
}

impl MatterWorktreeFacts {
    pub fn total_dirty(&self) -> usize {
        self.dirty_count.saturating_add(self.untracked_count)
    }

    pub fn is_merge_ready(&self) -> bool {
        !self.has_conflicts
            && self.conflict_files.is_empty()
            && self.total_dirty() == 0
            && self.ahead_commits > 0
    }
}

/// Compact, human-readable summary of one Worker execution thread belonging to a Matter (Item #735).
/// Zero generic `Value` fields — satisfies `scripts/check-peer-contract.mjs`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WorkerThreadSummary {
    #[serde(default, deserialize_with = "crate::lenient::null_string")]
    pub run_id: String,
    #[serde(default, deserialize_with = "crate::lenient::null_string")]
    pub session_id: String,
    #[serde(default, deserialize_with = "crate::lenient::lenient_u64")]
    pub follow_up_epoch: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worker_conversation_id: Option<String>,
    /// Cleaned, 10–28 display-width human-readable action title (never UUID / "执行现场").
    #[serde(default, deserialize_with = "crate::lenient::null_string")]
    pub title: String,
    /// Canonical lifecycle string: queued | running | waiting | awaiting_approval |
    /// waiting_agent | verifying | stopping | completed | result_ready | failed |
    /// cancelled | blocked | unknown.
    #[serde(default, deserialize_with = "crate::lenient::null_string")]
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_status: Option<String>,
    /// Canonical runtime/manifest id (e.g. "peer", "codex", "claude_code", "custom_acp").
    #[serde(default, deserialize_with = "crate::lenient::null_string")]
    pub runtime_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::lenient::opt_lenient_u64"
    )]
    pub duration_ms: Option<u64>,
    #[serde(default, deserialize_with = "crate::lenient::lenient_bool")]
    pub is_active: bool,
    #[serde(default, deserialize_with = "crate::lenient::lenient_bool")]
    pub is_read_only: bool,
}

records! {
    MatterView {ok:bool} [code:String,version:u64,matter:MatterDocument,active_run:RunView,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] runs:Vec<RunView>,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] worker_runs:Vec<WorkerThreadSummary>,next_run_offset:u64,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] activities:Vec<MatterEvent>,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] events:Vec<MatterEvent>,next_activity_seq:i64,last_activity_seq:i64,activity_page:ActivityPage,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] wait_links:Vec<WaitLink>,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] closing_blockers:Vec<Blocker>,presentation:crate::projection::MatterPresentationV1,current_failure:CurrentFailure]
    CurrentFailure {} [run_id:String,session_id:String,follow_up_epoch:u64,code:String,diagnostic_id:String]
    ActivityPage {} [items:Vec<MatterEvent>,snapshot_seq:i64,through_seq:i64,next_cursor:String,has_more:bool,watermarks:Watermarks]
    #[derive(Default, PartialEq, Eq)] ActivityCursorWire {} [seq:i64,id:String,cursor:String,thread:i64,coordination:i64,before:String]
    Watermarks {} [thread:i64,coordination:i64]
    MatterDocument {matter_id:String} [origin:MatterOrigin,origin_chat_id:String,origin_message_id:String,last_effective_change_at:String,delivery_contract:String,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] delivery_history:Vec<Delivery>,delivery:Delivery,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] attention_flags:Vec<crate::projection::AttentionFlag>,legacy_compat:bool,workspace_id:String,number:u64,title:String,goal:String,done_means:AcceptanceCriteria,constraints:AcceptanceCriteria,status:String,brief:Brief,revision:u64,brief_revision:u64,latest_seq:i64,created_at:String,updated_at:String,active_run_id:String,needs_you:bool,other_human_gate:bool,lifecycle_state:String,presentation:crate::projection::MatterPresentationV1,open_gate:GateView,needs_you_decision:GateView,last_gate:GateView,last_decision_receipt:GateView,spec_artifact:MatterArtifactMeta,latest_report_artifact:MatterArtifactMeta,spec_body:String,diff_summary:MatterDiffSummary,worktree_facts:MatterWorktreeFacts,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] runs:Vec<RunView>,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] worker_runs:Vec<WorkerThreadSummary>,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] wait_links:Vec<WaitLink>,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] closing_blockers:Vec<Blocker>,#[serde(deserialize_with = "crate::lenient::opt_null_vec_string")] evidence_refs:Vec<String>,cancel_reason:String,cancel_settling:bool,#[serde(deserialize_with = "crate::lenient::opt_null_vec_string")] fenced_sessions:Vec<String>,workspace_binding:String,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] deliverables:Vec<Deliverable>,actions:MatterActions,history_withheld:bool]
    #[derive(Default, PartialEq, Eq)] Delivery {} [summary:String,review_id:String,delivered_at:String,run_id:String,evidence_refs:Vec<String>,follow_up_epoch:u64,status:String,verified_count:u32,total_checks:u32,waived_count:u32,accepted:bool,integrated:bool,report_path:String]
    Criterion {id:String,text:String} [status:String,waiver_receipt_ref:String]
    Brief {} [goal:String,done_means:AcceptanceCriteria,constraints:AcceptanceCriteria]
    Deliverable {} [kind:String,run_id:String,relative_path:String,sha256:String,bytes:u64]
    MatterActions {} [send:bool,comment:bool,answer:bool,export:bool,cancel:bool,reopen:bool]
    #[derive(Default, PartialEq, Eq)] GateView {} [gate_id:String,request_id:String,source_event_id:String,question_id:String,prompt:String,question:String,title:String,status:String,options:Vec<GateChoice>,context_md:String,context:String,allow_free_text:bool,answered_summary:String,answered_at:String,created_at:String,updated_at:String,version:u64,revision:u64,linked_coordination_request_id:String,settled_at:String,answer_receipt_id:String,turn_id:String,source_turn_id:String,owner_reply_summary:String,answer_text:String,answer_option_id:String,questions:Vec<GateQuestion>,answers:Vec<GateAnswer>]
    #[derive(Default, PartialEq, Eq)] GateQuestion {} [question_id:String,prompt:String,question:String,title:String,context_md:String,context:String,allow_free_text:bool,options:Vec<GateChoice>]
    #[derive(Default, PartialEq, Eq)] GateAnswer {} [question_id:String,option_id:String,text:String]
    #[derive(Default, PartialEq, Eq)] GateChoice {id:String} [label:String,title:String,recommended:bool]
    DeliveryBindingWire {} [worktree_path:String,baseline_commit:String,base_commit:String]
    RunView {} [execution_mode:String,execution_contract:ExecutionContract,matter_id:String,attempt_no:u64,brief_revision:u64,delivery_contract:String,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] worker_events:Vec<MatterEvent>,live_isolation_lost:bool,run_id:String,id:String,session_id:String,approval_id:String,worker_conversation_id:String,plan_id:String,attempt_id:String,result_id:String,epoch:u64,reasoning_effort:String,runtime_identity:crate::events::ActivityRuntimeIdentity,delivery_binding:DeliveryBindingWire,role_label:String,role:String,title:String,executor_kind:String,runtime_kind:String,runtime:Executor,engine:String,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] steps:Vec<RunStep>,follow_up_epoch:u64,manifest_id:String,model:String,state:String,host_status:String,read_only:bool,is_read_only:bool,worktree_path:String,git:RunGit,base_sha:String,summary:String,report_path:String,#[serde(deserialize_with = "crate::lenient::opt_null_vec_string")] changed_files:Vec<String>,finalization_state:Finalization,failure_code:String,failure_message:String,diagnostic_id:String,elapsed_label:String,phase:String,effort:String,branch:String,isolation:String,started_at:String,created_at:String,settled_at:String,completed_at:String,ended_at:String,updated_at:String,failure_stage:String,failure_reason_code:String,delivery_reason_code:String,delivery_report_bytes:u64,failure_summary:String,block_reason:String,stop_reason:String,verification_status:String]
    Executor {} [kind:String,model:String,instance_id:String,manifest_id:String,effort:String]
    RunStep {} [id:String,tool_name:String,title:String,kind:String,args_summary:String,result_summary:String,summary:String,text:String,status:String,duration_ms:u64]
    RunGit {} [worktree_path:String,base_commit:String,base_sha:String,task_branch:String,isolation:String]
    Finalization {} [kind:String,can_retry:bool,summary:String]
    WaitLink {} [id:String,wait_id:String,kind:String,state:String,label:String,url:String,deadline_at:String]
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AcceptanceCriteria {
    Text(String),
    Items(Vec<String>),
    Criteria(Vec<Criterion>),
    Other(crate::responses::WorkerSegmentArg),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatterOrigin {
    pub kind: String,
    #[serde(rename = "ref")]
    pub reference: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventDetail {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<MatterOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer_receipt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_coordination_request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_reply_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer_option_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<GateChoice>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers: Option<Vec<GateAnswer>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub must_fix: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_host_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancel_settling: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_refs: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closing_blockers: Option<Vec<Blocker>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail_markdown: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub force_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_contract_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_run_id: Option<String>,
    #[serde(default, rename = "ref", skip_serializing_if = "Option::is_none")]
    pub result_ref: Option<String>,
}

/// The stored execution record predates the camelCase protocol. Its v2
/// extension adds camelCase keys alongside the original snake_case keys.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionContract {
    pub schema_version: Option<u8>,
    pub task_kind: Option<crate::projection::TaskKind>,
    pub access_mode: Option<crate::projection::AccessMode>,
    pub workspace_binding: Option<crate::projection::WorkspaceBinding>,
    pub legacy_compat: Option<bool>,
    pub delivery_contract: Option<crate::projection::DeliveryContract>,
    #[serde(rename = "execution_mode")]
    pub execution_mode: String,
    #[serde(rename = "read_only")]
    pub read_only: bool,
    pub kind: String,
    pub isolation: String,
    #[serde(rename = "target_repo")]
    pub target_repo: Option<String>,
    #[serde(rename = "base_ref")]
    pub base_ref: Option<String>,
    #[serde(rename = "capability_ceiling")]
    pub capability_ceiling: Vec<String>,
    #[serde(rename = "grant_origin")]
    pub grant_origin: String,
}

/// A single safely discovered local project candidate for first-run onboarding (Item #758).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DiscoveredLocalProject {
    #[serde(default, deserialize_with = "crate::lenient::null_string")]
    pub path: String,
    #[serde(default, deserialize_with = "crate::lenient::null_string")]
    pub display_path: String,
    #[serde(default, deserialize_with = "crate::lenient::null_string")]
    pub name: String,
    #[serde(default, deserialize_with = "crate::lenient::lenient_bool")]
    pub is_git_repo: bool,
    #[serde(default, deserialize_with = "crate::lenient::null_vec_string")]
    pub sources: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_active_ms: Option<u64>,
}

/// Bounded read-only result of `workspace.discover_local_projects` (Item #758).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WorkspaceDiscoveryResult {
    #[serde(default, deserialize_with = "crate::lenient::lenient_bool")]
    pub ok: bool,
    #[serde(default, deserialize_with = "crate::lenient::null_vec")]
    pub items: Vec<DiscoveredLocalProject>,
    #[serde(default, deserialize_with = "crate::lenient::lenient_bool")]
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped_bound_count: Option<u32>,
}

#[test]
fn polymorphic_shapes() {
    for raw in crate::lenient::SHAPES {
        assert!(
            serde_json::from_str::<Blocker>(raw).is_ok(),
            "Blocker {raw}"
        );
        assert!(
            serde_json::from_str::<ManagedTopicsOrFlag>(raw).is_ok(),
            "ManagedTopicsOrFlag {raw}"
        );
        assert!(
            serde_json::from_str::<Confidence>(raw).is_ok(),
            "Confidence {raw}"
        );
        assert!(
            serde_json::from_str::<AcceptanceCriteria>(raw).is_ok(),
            "AcceptanceCriteria {raw}"
        );
    }
}
