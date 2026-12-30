//! Typed contracts for unified r15–r44 RPC endpoints added alongside W2.5.
use super::*;
use crate::common::BotListItem;
use crate::conversation::ComposerAttachmentPayload;

/// The owner supplies a single operation. A projection is never a replacement list.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
pub enum RosterEdit {
    Upsert { item: crate::events::RosterProfile },
    Remove { id: String },
    SetEditAllowed { allowed: bool },
}

/// A successful owner patch and the corresponding notification share one receipt.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RosterPatchResult {
    Committed(Box<crate::events::RosterCommit>),
    Rejected {
        ok: bool,
        code: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
}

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
    WorkerDeliveryBinding {} [worktree_path:String,baseline_commit:String,base_commit:String,target_branch:TargetBranchOrFlag,task_branch:String,target_workspace_path:String,requested_isolation:String,effective_isolation:String,repo_key:String,repo_common_dir:String,repo_root:String,base_ref:String,base_sha:String,execution_root:String,expected_target_tip:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_bool")] main_tree_dirty:bool]
    #[derive(PartialEq, Eq)] WorkerPhaseDetail {#[serde(default, deserialize_with = "crate::lenient::null_string")] phase:String} [#[serde(deserialize_with = "crate::lenient::opt_lenient_u64")] attempt:u64,#[serde(deserialize_with = "crate::lenient::opt_lenient_u64")] delay_ms:u64,#[serde(deserialize_with = "crate::lenient::opt_lenient_bool")] timeout:bool,#[serde(deserialize_with = "crate::lenient::opt_lenient_u64")] chars:u64,#[serde(deserialize_with = "crate::lenient::opt_lenient_u64")] elapsed_ms:u64]
    WorkerSessionView {#[serde(default, deserialize_with = "crate::lenient::null_string")] session_id:String,#[serde(default, deserialize_with = "crate::lenient::null_string")] workspace_id:String} [conversation_id:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_u64")] follow_up_epoch:u64,code:String,result_id:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_i64")] review_revision:i64,status:String,phase:String,worker_phase:WorkerPhaseOrText,title:String,summary:String,matter_id:String,runtime_identity:crate::events::ActivityRuntimeIdentity,worker_effort:crate::worker_delivery::WorkerEffortView,origin:WorkerSessionOrigin,working_plan:WorkerWorkingPlan,execution_claim_closure:WorkerClaimClosure,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] retained_unknowns:Vec<WorkerRetainedUnknown>,delivery_binding:WorkerDeliveryBinding,coordination:WorkerCoordinationInfo,verification_progress:WorkerVerificationProgress]
    BotSessionDetailResult {#[serde(default, deserialize_with = "crate::lenient::lenient_bool")] ok:bool} [code:String,session:WorkerSessionView]
    WorkerStreamFailure {} [cause_code:String,code:String,diagnostic_id:String,message:String]
    #[serde(deny_unknown_fields)]
    WorkerSegmentError {} [code:String,message:String,recoverable:bool,detail:String,reason:String]
    #[serde(deny_unknown_fields)]
    WorkerSegmentOutput {} [dispatched:bool,code:String,reason:String,stdout:String,stderr:String]
    #[serde(deny_unknown_fields)]
    WorkerSegmentEvidence {} [dispatch_outcome:String]
    #[serde(deny_unknown_fields)]
    WorkerSegmentResult {} [code:String,error:WorkerSegmentErrorOrText,status:String,reason:String,summary:String,tool:String,exit_code:i64,output_preview:String,touched_paths:Vec<String>,failed:bool,dispatched:bool,output:WorkerSegmentOutputOrText,evidence:WorkerSegmentEvidence]
    WorkerSegment {} [r#type:String,id:String,tool_call_id:String,tool:String,display_name:String,content:String,status:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_bool")] read_only:bool,#[serde(deserialize_with = "crate::lenient::opt_lenient_bool")] failed:bool,#[serde(deserialize_with = "crate::lenient::opt_lenient_bool")] retried:bool,#[serde(deserialize_with = "crate::lenient::opt_lenient_u64")] duration_ms:u64,#[serde(deserialize_with = "crate::lenient::opt_lenient_u64")] offset_ms:u64,args:WorkerSegmentArg,output:WorkerSegmentArg,error:WorkerSegmentArg,metadata:WorkerSegmentArg,payload:WorkerSegmentArg,result:WorkerSegmentResultOrText,trace:crate::reply_trace::ReplyTraceTool,#[serde(deserialize_with = "crate::lenient::opt_lenient_u64")] started_at_ms:u64,#[serde(deserialize_with = "crate::lenient::opt_lenient_u64")] ended_at_ms:u64]
    ClassicConversationGetParams {id:String} [limit:u64,before:String,full:bool]
    ClassicConversationWindowMeta {id:String} [title:String,status:String,workspace_path:String]
    ClassicConversationMessage {#[serde(default, deserialize_with = "crate::lenient::null_string")] id:String,#[serde(default, deserialize_with = "crate::lenient::null_string")] role:String} [turn_id:String,content:WorkerSegmentArg,parts:WorkerSegmentArg,tool_calls:WorkerSegmentArg,attachments:WorkerSegmentArg,meta:WorkerSegmentArg,usage:WorkerSegmentArg,stream_id:String,created_at:crate::events::TimeStamp,at:crate::events::TimeStamp,#[serde(deserialize_with = "crate::lenient::opt_lenient_u64")] duration_ms:u64,status:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_bool")] live:bool,sender_role:String,sender_kind:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_bool")] interrupted:bool,stream_failure:WorkerStreamFailure,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] segments:Vec<WorkerSegment>,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] model_spans:Vec<crate::wire::SpanWire>,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] trace_model_spans:Vec<crate::wire::SpanWire>,worker_timing:crate::reply_trace::WorkerTiming]
    ClassicConversationWindow {} [meta:ClassicConversationWindowMeta,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] window:Vec<ClassicConversationMessage>,#[serde(deserialize_with = "crate::lenient::opt_lenient_bool")] has_more:bool,cursor:String]
    ClassicChatReattachParams {} [conversation_id:String,stream_id:String]
    ClassicChatReattachResult {} [conversation_id:String,stream_id:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_bool")] is_streaming:bool,assistant_message_id:String,turn_id:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_i64")] started_at:i64,#[serde(deserialize_with = "crate::lenient::opt_lenient_i64")] created_at:i64,#[serde(deserialize_with = "crate::lenient::opt_lenient_u64")] stream_revision:u64,accumulated_text:String,accumulated_thinking:String,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] segments:Vec<WorkerSegment>,terminal_status:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_bool")] interrupted:bool,stream_failure:WorkerStreamFailure,usage:WorkerSegmentArg,lifetime_usage:WorkerSegmentArg,error:WorkerSegmentArg,metadata:WorkerSegmentArg,payload:WorkerSegmentArg,worker_timing:crate::reply_trace::WorkerTiming]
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
    RosterItemRow {id:String,name:String,description:String} [runtime_instance_id:String,model_id:String,reasoning_effort:String,state:String,available:bool]
    RosterViewResult {ok:bool} [workspace_id:String,registration_id:String,revision:u64,allow_chat_roster_edit:bool,items:Vec<RosterItemRow>,code:String]
    #[serde(deny_unknown_fields)] RosterPatchParams {workspace_id:String,registration_id:String,operation_id:String,expected_revision:u64,edit:RosterEdit} []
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
    ObligationPrincipalWire {} [workspace_id:String,parent_conversation_id:String]
    ObligationReconciliation {} [eligible:bool,verdict:String,evidence_digest:String,reason:String]
    ObligationOutcome {} [policy_tier:String,reconciliation:ObligationReconciliation]
    ObligationItem {session_id:String,actions:Vec<String>} [operation_id:String,title:String,display_title:String,short_id:String,gaps:Vec<String>,evidence_revision:WireRevision,control_revision:WireRevision,claim_revision:WireRevision,unknown_call_ids:Vec<String>,resource_ref:String,unknown_outcome:ObligationOutcome]
    ObligationGrantWire {grant_id:String} [status:String,created_at:String,title:String,items:Vec<ObligationItemWire>,principal:ObligationPrincipalWire]
    ListObligationGrantsResult {ok:bool} [code:String,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] grants:Vec<ObligationGrantWire>]
    BotHostStatusParams {} [workspace_id:String]
    BotHostStatusFullResult {enabled:bool} [ok:bool,owned_workspaces:Vec<String>,input_delivery_blockers:BTreeMap<String,crate::events::DeliveryBlockerWire>,code:String,message:String]
    ProjectionActionParams {workspace_id:String,bot_id:String,logical_conversation_id:String,operation_id:String,action_id:String,expected_version:u64} [attempt_id:String,confirmed:bool,retry_input:bool,answers:Vec<GateAnswer>]
    ProjectionActionResult {} [receipt:String,projection:crate::projection::ReadProjectionV1Response,ok:bool,status:String,reason:String,code:String,projection_seq:u64,actions:Vec<crate::projection::NeedsYouActionProjection>,matter_summary:crate::projection::MatterProjectionV2,gate:GateView]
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WorkerPhaseOrText {
    Text(String),
    Object(WorkerPhaseDetail),
    Other(WorkerSegmentArg),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TargetBranchOrFlag {
    Text(String),
    Flag(bool),
    Other(WorkerSegmentArg),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WorkerSegmentArg {
    Text(String),
    Int(i64),
    Uint(u64),
    Number(serde_json::Number),
    Flag(bool),
    List(Vec<WorkerSegmentArg>),
    Object(BTreeMap<String, WorkerSegmentArg>),
    Null,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WorkerSegmentOutputOrText {
    Text(String),
    List(Vec<WorkerSegmentArg>),
    Object(WorkerSegmentOutput),
    Other(WorkerSegmentArg),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WorkerSegmentErrorOrText {
    Text(String),
    Object(WorkerSegmentError),
    Other(WorkerSegmentArg),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WorkerSegmentResultOrText {
    Text(String),
    Object(Box<WorkerSegmentResult>),
    Other(WorkerSegmentArg),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ApprovalReviewOrText {
    Text(String),
    Object(Box<ApprovalReviewWire>),
    Other(WorkerSegmentArg),
}

#[test]
fn worker_window_keeps_valid_rows_and_nested_vendor_values() {
    let mut rows:Vec<_>=(0..50).map(|i|serde_json::json!({"id":i.to_string(),"role":"assistant","segments":[
        {"type":"text","content":"hello"}, {"type":{"invalid":1}}, {"type":"tool-call","args":[false,1,-1,0.25,null,{"a":"b"}],"result":{"output":{"stdout":[{}]},"error":[1,true]}}
    ]})).collect();
    rows.insert(10, serde_json::json!("bad"));
    let page: ClassicConversationWindow =
        serde_json::from_value(serde_json::json!({"window":rows})).unwrap();
    let window = page.window.unwrap();
    assert_eq!(window.len(), 50);
    for row in window {
        let segments = row.segments.unwrap();
        assert_eq!(segments.len(), 2);
        assert_eq!(
            serde_json::to_value(&segments[1]).unwrap()["result"]["error"][1],
            true
        );
    }
}

#[test]
fn polymorphic_shapes() {
    for raw in crate::lenient::SHAPES {
        assert!(
            serde_json::from_str::<WorkerPhaseOrText>(raw).is_ok(),
            "WorkerPhaseOrText {raw}"
        );
        assert!(
            serde_json::from_str::<TargetBranchOrFlag>(raw).is_ok(),
            "TargetBranchOrFlag {raw}"
        );
        assert!(
            serde_json::from_str::<WorkerSegmentArg>(raw).is_ok(),
            "WorkerSegmentArg {raw}"
        );
        assert!(
            serde_json::from_str::<WorkerSegmentOutputOrText>(raw).is_ok(),
            "WorkerSegmentOutputOrText {raw}"
        );
        assert!(
            serde_json::from_str::<WorkerSegmentErrorOrText>(raw).is_ok(),
            "WorkerSegmentErrorOrText {raw}"
        );
        assert!(
            serde_json::from_str::<WorkerSegmentResultOrText>(raw).is_ok(),
            "WorkerSegmentResultOrText {raw}"
        );
        assert!(
            serde_json::from_str::<ApprovalReviewOrText>(raw).is_ok(),
            "ApprovalReviewOrText {raw}"
        );
    }
}

#[test]
fn unexpected_result_fields_survive_round_trip() {
    for raw in [
        r#"{"exitCode":[]}"#,
        r#"{"output":{"stdout":false}}"#,
        r#"{"details":[1,null,true]}"#,
    ] {
        let result = serde_json::from_str::<WorkerSegmentResultOrText>(raw).unwrap();
        // A valid outer result may itself carry an unrecognised output.
        match &result {
            WorkerSegmentResultOrText::Other(_) => {}
            WorkerSegmentResultOrText::Object(obj) => {
                assert!(matches!(
                    obj.output,
                    Some(WorkerSegmentOutputOrText::Other(_))
                ));
            }
            WorkerSegmentResultOrText::Text(_) => panic!("object decoded as text: {raw}"),
        }
        assert_eq!(serde_json::to_string(&result).unwrap(), raw);
    }
}

/// A malformed item invalidates its entire grant, never a subset of its actions.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ObligationItemWire {
    Legacy(String),
    Review(Box<ObligationItem>),
}

#[test]
fn obligation_reviews_keep_complete_grants_and_isolate_invalid_siblings() {
    let wire = serde_json::json!({"ok":true,"grants":[
        {"grantId":"g","items":[{"sessionId":"s","actions":["close_claim"],"displayTitle":"review","shortId":null,"evidenceRevision":"r","controlRevision":1,"unknownCallIds":["u"]}]},
        {"grantId":"broken","items":["valid",null]},
        null,
        {"grantId":"old","items":["review"]}
    ]});
    let decoded: ListObligationGrantsResult = serde_json::from_value(wire).unwrap();
    let saved = serde_json::to_value(decoded).unwrap();
    assert_eq!(saved["grants"].as_array().unwrap().len(), 2);
    assert_eq!(saved["grants"][0]["items"][0]["unknownCallIds"][0], "u");
    assert_eq!(saved["grants"][1]["grantId"], "old");
}
