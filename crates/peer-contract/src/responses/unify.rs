//! Typed contracts for unified r15–r44 RPC endpoints added alongside W2.5.
use super::*;
use crate::common::BotListItem;
use crate::conversation::ComposerAttachmentPayload;

records! {
    BotHostConfigureParams {enabled:bool} [proactivity:String,concurrency:usize,heartbeat_interval_ms:u64,interactive_results:bool]
    BotHostStatusResult {enabled:bool} [ok:bool,error_code:String,code:String,message:String,error:String]
    BotDetailResult {ok:bool} [code:String,item:BotListItem,path:String,path_exists:bool,profile:BotProfileSummary]
    IngestAttachmentParams {workspace_id:String,path:String} [id:String,name:String,mime_type:String]
    IngestAttachmentResult {ok:bool} [code:String,error:String,attachment:ComposerAttachmentPayload]
    ReadInputImageParams {workspace_id:String,blob_digest:String,mime_type:String} []
    ReadInputImageResult {ok:bool} [code:String,data_url:String]
    OwnerRemoveCheckoutParams {workspace_id:String,worktree_id:String,owner_confirmed_no_live_process:bool,allow_dirty:bool,remove_directory:bool} []
    FencedCheckoutCandidate {worktree_id:String} [short_id:String,worktree_path:String,workspace_id:String,path:String,branch:String,dirty:bool,reason:String,session_id:String,matter_id:String,matter_number:u64,matter_title:String,matter_status:String,matter_ids:Vec<String>,fence_session_ids:Vec<String>,fence_count:usize,legacy_missing_proof:bool,fence_reason_code:String,clear_mode:String,can_owner_manual_clear:bool,active_run_present:bool,live_process_detected:bool,listening_ports:Vec<u16>,blocked_reason:String,directory_exists:bool,ahead_count:u64,uncommitted_count:u64,directory_blocked_reason:String,git_state_unknown:bool,port_scan_unavailable:bool]
    FencedCheckoutsResult {ok:bool} [code:String,candidates:Vec<FencedCheckoutCandidate>,items:Vec<FencedCheckoutCandidate>]
    OwnerCheckoutResult {ok:bool} [code:String,audit_ref:String,removed:bool,cleared:bool]
    RequestClaimClosureParams {workspace_id:String,session_id:String} [claim_id:String]
    ClaimClosureResult {ok:bool} [code:String,status:String,session_id:String,claim_id:String,reason:String]
    RebindFolderParams {workspace_id:String,workspace_path:String} []
    RebindFolderResult {ok:bool} [code:String,workspace_id:String,path:String,profile:BotProfileSummary]
    MemoryCandidateRow {} [candidate_id:String,id:String,action:String,text:String,topic:String,summary:String,confidence:String,confidence_label:String,revision:u64,status:String]
    MemoryCandidatesResult {ok:bool} [code:String,items:Vec<MemoryCandidateRow>,candidates:Vec<MemoryCandidateRow>]
    UninstallSkillParams {skill_id:String} [workspace_path:String,active_workspace:String]
    UninstallSkillResult {} [ok:bool,code:String,removed:bool,skill_id:String]
    UploadSkillZipParams {zip_base64:String,scope:String} [workspace_path:String]
    UninstallMcpParams {server_id:String} []
    UninstallMcpResult {} [ok:bool,code:String,servers:Vec<McpServer>,bound_credential_ref:String,credential_deleted:bool]
    RoutineRunsParams {routine_id:String} [limit:u64]
    RoutineRunsResult {} [ok:bool,code:String,items:Vec<RoutineRun>,runs:Vec<RoutineRun>]
    GetSessionParams {session_id:String} [detail:String]
    WorkerModelSlot {} [model_id:String,reasoning_effort:String]
    WorkerModelSelection {} [worker:WorkerModelSlot]
    WorkerSessionOrigin {} [model_selection:WorkerModelSelection]
    WorkerPlanStep {} [title:String,status:String,check:String,note:String]
    WorkerWorkingPlan {} [epoch:u64,revision:u64,updated_at:String,summary:String,invariants:Vec<String>,completed:u64,total:u64,blocked:u64,steps:Vec<WorkerPlanStep>]
    WorkerClaimClosure {} [closure_id:String,proof:String,at:String,reason:String,unknown_calls:Vec<String>]
    WorkerRetainedUnknown {} [closure_id:String,proof:String,at:String,unknown_calls:Vec<String>]
    WorkerCoordinationInfo {} [operation_id:String,action:String,phase:String,reason:String,goal_revision:u64]
    WorkerVerificationProgress {} [continuation_id:String,started_at:String,last_progress_at:String,observation_count:u64,phase:String]
    WorkerDeliveryBinding {} [worktree_path:String,baseline_commit:String,base_commit:String,target_branch:String,task_branch:String,target_workspace_path:String,requested_isolation:String,effective_isolation:String,repo_key:String,repo_common_dir:String,repo_root:String,base_ref:String,base_sha:String,execution_root:String,expected_target_tip:String,main_tree_dirty:bool]
    WorkerSessionView {session_id:String,workspace_id:String} [conversation_id:String,follow_up_epoch:u64,code:String,result_id:String,review_revision:i64,status:String,phase:String,worker_phase:String,title:String,summary:String,matter_id:String,runtime_identity:crate::events::ActivityRuntimeIdentity,origin:WorkerSessionOrigin,working_plan:WorkerWorkingPlan,execution_claim_closure:WorkerClaimClosure,retained_unknowns:Vec<WorkerRetainedUnknown>,delivery_binding:WorkerDeliveryBinding,coordination:WorkerCoordinationInfo,verification_progress:WorkerVerificationProgress]
    BotSessionDetailResult {ok:bool} [code:String,session:WorkerSessionView]
    WorkerStreamFailure {} [cause_code:String,code:String,diagnostic_id:String,message:String]
    WorkerSegmentError {} [code:String,message:String,recoverable:bool,detail:String,reason:String]
    WorkerSegmentOutput {} [dispatched:bool,code:String,reason:String,stdout:String,stderr:String]
    WorkerSegmentEvidence {} [dispatch_outcome:String]
    WorkerSegmentResult {} [code:String,error:WorkerSegmentErrorOrText,status:String,reason:String,summary:String,tool:String,exit_code:i64,output_preview:String,touched_paths:Vec<String>,failed:bool,dispatched:bool,output:WorkerSegmentOutputOrText,evidence:WorkerSegmentEvidence]
    WorkerSegment {} [r#type:String,id:String,tool_call_id:String,tool:String,display_name:String,content:String,status:String,read_only:bool,failed:bool,retried:bool,duration_ms:u64,offset_ms:u64,args:BTreeMap<String,WorkerSegmentArg>,result:WorkerSegmentResultOrText,trace:crate::reply_trace::ReplyTraceTool]
    ClassicConversationGetParams {id:String} [limit:u64,before:String,full:bool]
    ClassicConversationWindowMeta {id:String} [title:String,status:String,workspace_path:String]
    ClassicConversationMessage {id:String,role:String} [turn_id:String,content:String,created_at:crate::events::TimeStamp,at:crate::events::TimeStamp,duration_ms:u64,status:String,live:bool,sender_role:String,sender_kind:String,interrupted:bool,stream_failure:WorkerStreamFailure,segments:Vec<WorkerSegment>,model_spans:Vec<crate::wire::SpanWire>,trace_model_spans:Vec<crate::wire::SpanWire>]
    ClassicConversationWindow {} [meta:ClassicConversationWindowMeta,window:Vec<ClassicConversationMessage>,has_more:bool,cursor:String]
    ClassicChatReattachParams {} [conversation_id:String,stream_id:String]
    ClassicChatReattachResult {} [conversation_id:String,stream_id:String,is_streaming:bool,assistant_message_id:String,turn_id:String,started_at:i64,created_at:i64,stream_revision:u64,accumulated_text:String,accumulated_thinking:String,segments:Vec<WorkerSegment>,terminal_status:String,interrupted:bool,stream_failure:WorkerStreamFailure,usage:crate::events::UsageTelemetryWire,lifetime_usage:crate::events::UsageTelemetryWire,error:String]
    LoginPlanParams {instance_id:String,expected_revision:u64} []
    LoginPlanResult {instance_id:String,manifest_id:String,revision:u64,program:String} [args:Vec<String>,env:BTreeMap<String,String>]
    OpenLoginTerminalResult {opened:bool,revision:u64,requires_reprobe:bool} []
    MemoryForgetParams {workspace_id:String,id:String} [reason:String,explicit_governance:bool]
    ConfirmPairingParams {pairing_id:String,confirmation_id:String,fingerprint:String,approve:bool} []
    ConfirmPairingResult {ok:bool} [confirmation_id:String,approved:bool]
    PendingConfirmationsResult {pending_confirmations:Vec<Confirmation>} []
    GroupGetParams {group_chat_id:String} []
    GroupEffectiveMember {bot_id:String} [name:String]
    GroupGetResult {ok:bool} [meta:crate::common::GroupChatMeta,latest_seq:u64,preview:String,unread:u32,bot_receipt:crate::common::GroupBotReceipt,effective_members:Vec<GroupEffectiveMember>,code:String]
    RosterItemRow {id:String} [display_name:String,name:String,description:String,role:String,enabled:bool,kind:String,instance_id:String,acp_product_id:String,manifest_id:String,model:String,effort:String,access_mode:String,workspace_binding:String]
    RosterViewResult {ok:bool} [workspace_id:String,registration_id:String,revision:u64,allow_chat_roster_edit:bool,items:Vec<RosterItemRow>,code:String]
    RosterPatchParams {workspace_id:String} [expected_revision:u64,registration_id:String,operation_id:String,input_id:String,items:Vec<RosterItemRow>,allow_chat_roster_edit:bool]
    RosterPatchResult {ok:bool} [changed:bool,replayed:bool,workspace_id:String,registration_id:String,roster_revision:u64,profile_id:String,input_id:String,operation_id:String,code:String]
    ListApprovalsParams {} [workspace_id:String,conversation_id:String,direct_turn:bool,state:String,stream_id:String]
    ApprovalRefsWire {approval_id:String,capability_id:String} [conversation_id:String,session_id:String]
    ApprovalReviewGroupMember {bot_id:String,name:String} []
    ApprovalReviewGroupWire {} [version:u64,action:String,digest:String,actor_bot_id:String,title:String,text:String,reply_to_bot_id:String,members:Vec<ApprovalReviewGroupMember>]
    ApprovalReviewFileItem {path:String} []
    ApprovalReviewFileWire {} [version:u64,method:String,digest:String,directory:String,items:Vec<ApprovalReviewFileItem>]
    ApprovalReviewWire {} [action:String,group_review:ApprovalReviewGroupWire,file_review:ApprovalReviewFileWire]
    ApprovalScopeWire {} [kind:String,path:String]
    ApprovalCardWire {} [refs:ApprovalRefsWire,resolved_state:String,workspace_id:String,state:String,approval_id:String,session_id:String,capability_id:String,policy_revision:WireRevision,approval_review:ApprovalReviewOrText,allowed_decisions:Vec<String>,suggested_rule_scope:ApprovalScopeWire,persistent_rule_blocked_reason:String,summary:String,created_at:String]
    ListApprovalsResult {ok:bool} [code:String,direct_cards:Vec<ApprovalCardWire>,approvals:Vec<ApprovalCardWire>]
    ListObligationGrantsParams {workspace_id:String} [parent_conversation_id:String]
    ObligationPrincipalWire {} [parent_conversation_id:String]
    ObligationGrantWire {grant_id:String} [status:String,created_at:String,title:String,items:Vec<String>,principal:ObligationPrincipalWire]
    ListObligationGrantsResult {ok:bool} [code:String,grants:Vec<ObligationGrantWire>]
    BotHostStatusParams {} [workspace_id:String]
    BotHostStatusFullResult {enabled:bool} [ok:bool,owned_workspaces:Vec<String>,input_delivery_blockers:BTreeMap<String,crate::events::DeliveryBlockerWire>,code:String,message:String]
    ProjectionActionParams {workspace_id:String,bot_id:String,logical_conversation_id:String,operation_id:String,action_id:String,expected_version:u64} [attempt_id:String,confirmed:bool,answers:Vec<GateAnswer>]
    ProjectionActionResult {} [ok:bool,status:String,reason:String,code:String,projection_seq:u64,actions:Vec<crate::projection::NeedsYouActionProjection>,matter_summary:crate::projection::MatterProjectionV2,gate:GateView]
    VerifySessionParams {workspace_id:String,session_id:String,operation_id:String,expected_version:i64,expected_result_id:String} [focus:String]
    VerifySessionResult {ok:bool} [session_id:String,code:String,message:String]
    MatterCommentParams {workspace_id:String,matter_id:String,operation_id:String,version:u64,body:String} []
    CoordinationLogParams {workspace_id:String} [matter_id:String,session_id:String,before_cursor:String,limit:u64]
    CoordinationLogItem {request_id:String} [kind:String,revision:u64,status:String,summary:String,question:String,created_at:String,updated_at:String,session_id:String,matter_id:String]
    CoordinationLogResult {} [ok:bool,code:String,items:Vec<CoordinationLogItem>,next_cursor:String]
    SubmitCoordinationDecisionParams {workspace_id:String,request_id:String,expected_revision:u64,action_kind:String,actor_ref:String,input_id:String} [free_text:String]
    CoordinationDecisionOutcome {request_id:String,input_id:String} []
    SubmitCoordinationDecisionResult {ok:bool} [code:String,receipt:CoordinationDecisionOutcome]
    DocumentRefLookupParams {} [reference:crate::params::DocumentRefInput,document_reference:crate::params::DocumentRefInput]
    ResolveDocumentResult {ok:bool} [target:String,root:String,code:String,status:String]
    ReadImageDataUrlResult {ok:bool} [status:String,data_url:String,code:String]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WorkerSegmentArg {
    Text(String),
    List(Vec<String>),
    Number(serde_json::Number),
    Flag(bool),
    Null,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WorkerSegmentOutputOrText {
    Text(String),
    List(Vec<String>),
    Object(WorkerSegmentOutput),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WorkerSegmentErrorOrText {
    Text(String),
    Object(WorkerSegmentError),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WorkerSegmentResultOrText {
    Text(String),
    Object(Box<WorkerSegmentResult>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ApprovalReviewOrText {
    Text(String),
    Object(Box<ApprovalReviewWire>),
}
