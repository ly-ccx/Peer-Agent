//! Event payloads. Stream identity and the worker revision travel with each frame.
use crate::reply_trace::{ReplyTraceModelSpan, WorkReplyTrace};
use crate::responses::{ModelInfo, Provider, UserSettings, WorkspaceInfo};
use serde::{Deserialize, Serialize};

records! {
    AuditEvent {seq:u64, at:i64, kind:String, subject:String, bot:String} []
    StreamIdentity {stream_id:String, conversation_id:String} [started_at:i64, stream_revision:u64, error:String]
    ActiveStreams {conversation_ids:Vec<String>, streams:Vec<StreamIdentity>} [stream_id:String, conversation_id:String]
    Compaction {stream_id:String,conversation_id:String,stage:String} [manual:bool,method:String,before_tokens:u64,after_tokens:u64,old_message_count:u64,kept_message_count:u64,error_code:String,message:String]
    TextDelta {stream_id:String,content:String} [conversation_id:String,stream_revision:u64,kind:String,reset_preview:bool]
    StreamFailure {code:String} [retry_after_ms:u64]
    StreamError {stream_id:String,error:String} [conversation_id:String,stream_revision:u64,stream_failure:StreamFailure,usage:TokenTotals,lifetime_usage:TokenTotals]
    StreamDone {stream_id:String} [conversation_id:String,stream_revision:u64,message_id:String,reason:String,error:String,usage:TokenTotals,lifetime_usage:TokenTotals,context_accounting:AccountingSnapshot]
    PermissionRequest {stream_id:String,call:ToolIdentity} [deadline_at:String]
    ToolIdentity {} [tool_call_id:String,name:String,tool:String,capability_id:String,display_name:String,reason:String,arguments:crate::RawVendorPayload,arguments_preview:crate::RawVendorPayload,risk_level:String,data_level:String,requested_at:String]
    PermissionSettled {stream_id:String,tool_call_ids:Vec<String>,granted:bool} [conversation_id:String,stream_revision:u64,reason:String]
    ToolCall {stream_id:String,tool_call_id:String,display_name:String,tool:String,started_at_ms:i64} [conversation_id:String,stream_revision:u64,args:crate::RawVendorPayload]
    ToolResult {stream_id:String,tool_call_id:String,ended_at_ms:i64} [conversation_id:String,stream_revision:u64,result:String,started_at_ms:i64,duration_ms:i64,evidence_refs:Vec<String>]
    StreamUsage {stream_id:String,usage:TokenTotals} [conversation_id:String,stream_revision:u64]
    TokenTotals {} [input_tokens:serde_json::Number,output_tokens:serde_json::Number,cache_read_tokens:serde_json::Number,cache_write_tokens:serde_json::Number,total_tokens:serde_json::Number]
    AccountingSnapshot {} [version:u64,model:String,provider_id:String,context_window:u64,total_tokens:u64,input_tokens:u64,output_tokens:u64,estimated_tokens:u64,system_tokens:u64,tool_tokens:u64,history_tokens:u64,generated_at:String]
    ClassicChange {conversation_id:String,change_type:String,revision:String,writer_pid:u32,changed_at:String} [workspace_path:String]
    DirectoryChanged {dir_path:String} [sender_id:Sender,workspace_id:String]
    #[derive(Default)] OAuthEvent {session_id:String} [provider_id:String,server_id:String,auth_method:String,flow:String,authorization_url:String,user_code:String,expires_at:TimeStamp,state:String,oauth:String,provider:Provider,models:Vec<ModelInfo>,error:String,code:String,message:String,status:String,redirected:bool]
    McpCompletion {session_id:String,server_id:String,oauth:String,ok:bool} [success:bool,state:String,tool_count:u64,tools_count:u64,resources_count:u64,prompts_count:u64,manifest:crate::responses::McpManifest,view:crate::responses::McpServer,health:crate::responses::McpHealth,auth:crate::responses::McpAuth,message:String,errors:Vec<crate::responses::McpError>]
    Refreshed {provider_id:String,refreshed:usize} []
    ProvidersChanged {reason:String} [id:String,provider_id:String,updated:u64,refreshed:usize]
    #[derive(Default)] BotChanged {workspace_ids:Vec<String>} [memory_policy_changed:bool,change_kind:String,registration_id:String,roster_revision:u64,operation_id:String,roster_receipt:RosterCommit]
    RosterProfile {id:String,name:String,model_id:String,runtime_instance_id:String,description:String} [reasoning_effort:String]
    RosterCommit {ok:bool,workspace_id:String,registration_id:String,operation_id:String,roster_revision:u64,action:String,changed:bool,replayed:bool,allow_chat_roster_edit:bool} [profile_id:String,item:RosterProfile,state:String,conversation_id:String,input_id:String]
    Grants {workspace_id:String} [turn_id:String,grant_id:String,session_id:String,decision:String]
    #[derive(Default)] EditChanged {workspace_id:String,sender_ids:Vec<Sender>} [kind:String,writer_view_id:String,draft_id:String,request_id:String,view_id:String,revision:u64]
    RoutineNotice {} [r#type:String,routine_id:String,revision:u64,globally_paused:bool,run_id:String,status:String]
    SettingsChanged {settings:UserSettings,partial:UserSettings} [mirror:UserSettings]
    #[derive(Default)] TaskChanged {reason:String,changed_at:String} [conversation_id:String,plan_id:String,workspace_path:String,conversation_ids:Vec<String>,stream_id:String,task_id:String,workspace_id:String,routine_id:String,revision:u64]
    VaultChanged {r#type:String,scope:crate::vault::VaultBotScope,revision:WireRevision} []
    Revision {revision:u64} []
    WorkspacesChanged {workspaces:Vec<WorkspaceInfo>} [active_workspace:String]
    RuntimeEventPayload {r#type:String,session_id:String} [conversation_id:String,mode:String,workspace_path:String,provider_id:String,model:String,effort:String,snapshot:AccountingSnapshot]

    GoalProgress {} [total:u64,completed:u64,failed:u64,blocked:u64,percent:serde_json::Number]
    HostNotification {title:String,body:String} [id:String,route_payload:NotificationRoute]
    NotificationRoute {kind:String,source:String} [task_id:String,conversation_id:String,workspace_path:String,message_id:String,attention_version:u64,event_id:String,workspace_id:String]
    ActivityEnvelope {workspace_id:String,activity:Activity,status:String} []
    #[derive(Default)] Activity {turn_id:String,conversation_id:String,revision:u64,phase:String,reply_text:String,reply_to:Vec<String>} [workspace_id:String,work_id:String,started_at:String,started_at_ms:i64,prior_work_trace:WorkReplyTrace,finished_at:String,segments:Vec<Segment>,model_spans:Vec<ReplyTraceModelSpan>,trace_model_spans:Vec<ReplyTraceModelSpan>,seq:u64,reply_text_base_len:usize,text_delta:String,elapsed_ms:i64,runtime_identity:ActivityRuntimeIdentity,runtime:ActivityRuntimeBinding,runtime_binding:ActivityRuntimeBinding,runtime_kind:String,acp_product_id:String,manifest_id:String,runtime_instance_id:String,runtime_context_usage:ContextUsageWire,usage:UsageTelemetryWire,reported_usage:UsageTelemetryWire]
    #[derive(PartialEq, Eq)] ActivityRuntimeIdentity {} [manifest_id:String,acp_product_id:String,run_runtime_kind:String,runtime_instance_id:String,model:String,effort:String]
    #[derive(PartialEq, Eq)] ActivityRuntimeBinding {} [kind:String,runtime_kind:String,acp_product_id:String,manifest_id:String,instance_id:String]
    #[derive(PartialEq, Eq)] ContextUsageWire {} [used:u64,size:u64,input_tokens:u64,output_tokens:u64,cache_read_tokens:u64,cached_read_tokens:u64,cached_input_tokens:u64]
    #[derive(PartialEq, Eq)] UsageTelemetryWire {} [input_tokens:u64,output_tokens:u64,cache_read_tokens:u64,cached_read_tokens:u64,cached_input_tokens:u64,cache_write_tokens:u64,cached_write_tokens:u64,estimated_cost:String,currency:String,estimated_cost_usd:serde_json::Number,cost_source:String,cost_unavailable_reason:String]
    #[derive(PartialEq, Eq)] DeliveryBlockerWire {} [held_by_other_host:bool,stage:String,error_code:String,suggested_actions:Vec<String>]
    #[derive(PartialEq, Eq)] PendingInputWire {input_id:String} [text:String,created_at:TimeStamp]
    ToolPreview {} [text:String,redacted:bool,truncated:bool,status:String,exit_code:i64,error:crate::RawVendorPayload]
    Segment {} [started_at:String,finished_at:String,input:ToolPreview,result:ToolPreview,trace:crate::reply_trace::ReplyTraceTool,received_chars:u64,id:String,tool_name:String,name:String,label:String,args_summary:String,summary:String,result_summary:String,status:String,duration_ms:u64,r#type:String,kind:String,text:String,tool_call_id:String,started_at_ms:i64,ended_at_ms:i64,tool:crate::reply_trace::ReplyTraceTool]
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Sender {
    Name(String),
    Id(u64),
    Other(crate::responses::WorkerSegmentArg),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TimeStamp {
    Iso(String),
    Epoch(u64),
    Numeric(serde_json::Number),
    Other(crate::responses::WorkerSegmentArg),
}

impl TimeStamp {
    pub fn as_display_string(&self) -> String {
        match self {
            Self::Iso(s) => s.clone(),
            Self::Other(_) => String::new(),
            Self::Epoch(n) => n.to_string(),
            Self::Numeric(n) => n.as_i64().map_or_else(
                || {
                    n.as_f64()
                        .filter(|f| f.is_finite())
                        .map_or_else(|| n.to_string(), |f| (f.round() as i64).to_string())
                },
                |i| i.to_string(),
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WireRevision {
    Digest(String),
    Counter(u64),
    Other(crate::responses::WorkerSegmentArg),
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalChanged {
    pub r#type: String,
    pub plan_id: String,
    #[serde(flatten)]
    pub report: GoalReport,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_number: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assistant_message_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}
records! {
    #[derive(Default)] GoalReport {} [verifier_run_id:String,runner_status:String,plan_status:String,exit_reason:String,blocked_reason:String,waiting_question:String,pending_manual_do_d:Vec<String>,progress:GoalProgress]
}

#[test]
fn polymorphic_shapes() {
    for raw in crate::lenient::SHAPES {
        assert!(serde_json::from_str::<Sender>(raw).is_ok(), "Sender {raw}");
        assert!(
            serde_json::from_str::<TimeStamp>(raw).is_ok(),
            "TimeStamp {raw}"
        );
        assert!(
            serde_json::from_str::<WireRevision>(raw).is_ok(),
            "WireRevision {raw}"
        );
    }
}
