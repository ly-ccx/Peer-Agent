use crate::common::*;
use serde::{Deserialize, Serialize};
macro_rules! wire {
    ($($name:ident { $( $(#[$attr:meta])* $field:ident:$ty:ty),* $(,)? })*) => {$(
        #[derive(Debug,Clone,PartialEq,Eq,Serialize,Deserialize)]
        #[serde(rename_all="camelCase")]
        pub struct $name {$( $(#[$attr])* pub $field:$ty,)*}
    )*};
}
wire! {
    Empty{}
    Workspace{workspace_id:String}
    Ping{probe_host:bool}
    MatterChanged{workspace_id:String,matter_id:String,revision:u64,seq:Option<u64>}
    GroupWindowRequest{group_chat_id:String,limit:usize,before_cursor:Option<String>,after_seq:Option<u64>}
    GroupWindow{ok:bool,events:Vec<GroupEvent>,snapshot_seq:u64,next_before_cursor:Option<String>,latest_seq:u64}
    EventPayload{author_name:Option<String>,author_status:Option<String>,meta:Option<GroupChatMeta>,attachments:Option<Vec<GroupImage>>,state:Option<String>,question:Option<GroupQuestion>,approval_id:Option<String>,text:Option<String>,summary:Option<String>,mentions:Option<Vec<GroupMentionSpan>>,streaming:Option<bool>}
    GroupQuestion{question_id:Option<String>,text:Option<String>}
    ConversationPage{ok:bool,code:Option<String>,active_reply_question_id:Option<String>,logical_conversation_id:Option<String>,conversation_id:Option<String>,source_version:Option<String>,delta_cursor:Option<String>,next_cursor:Option<String>,next_before:Option<String>,before:Option<String>,has_more:Option<bool>,has_older:Option<bool>,thread_runtime:Option<ThreadRuntime>,#[serde(default,deserialize_with="crate::lenient::opt_null_vec")] messages:Option<Vec<Interaction>>,#[serde(default,deserialize_with="crate::lenient::opt_null_vec")] items:Option<Vec<Interaction>>,delivery_blocker:Option<crate::events::DeliveryBlockerWire>,pending_inputs:Option<Vec<crate::events::PendingInputWire>>}
    ThreadRuntime{runtime_candidate:Option<RuntimeBinding>,runtime_binding:Option<RuntimeBinding>,locked_runtime:Option<RuntimeBinding>,kind:Option<String>,model:Option<String>,effort:Option<String>,instance_id:Option<String>,acp_product_id:Option<String>}
    Update{text:Option<String>,summary:Option<String>}
    InteractionMeta{model_label:Option<String>,model_id:Option<String>,effort:Option<String>,runtime_kind:Option<String>,duration_ms:Option<u64>,error_code:Option<String>,usage:Option<crate::events::UsageTelemetryWire>,runtime_context_usage:Option<crate::events::ContextUsageWire>,diagnostic_timing:Option<DiagnosticTimingWire>,trace_summary:Option<TraceSummaryWire>,diagnostic:Option<InteractionDiagnosticWire>,model_rounds:Option<Vec<SpanWire>>}
    DiagnosticTimingWire{started_at:Option<String>,duration_ms:Option<u64>,model_spans:Option<Vec<SpanWire>>}
    TraceSummaryWire{total_duration_ms:Option<u64>}
    InteractionDiagnosticWire{cause_code:Option<String>,failure_stage:Option<String>,diagnostic_id:Option<String>,user_safe_message:Option<String>,retryable:Option<bool>,#[serde(skip_serializing_if="Option::is_none")] tool_steps:Option<crate::projection::ToolStepCounts>,#[serde(skip_serializing_if="Option::is_none")] command_block:Option<crate::projection::CommandBlockDetail>,#[serde(skip_serializing_if="Option::is_none")] handoff_issue:Option<crate::projection::HandoffIssue>}
    SpanWire{#[serde(skip_serializing_if="Option::is_none")] timing_source:Option<String>,started_at_ms:Option<u64>,started_at:Option<String>,ended_at_ms:Option<u64>,finished_at_ms:Option<u64>,finished_at:Option<String>,ended_at:Option<String>,offset_ms:Option<u64>,duration_ms:Option<u64>,in_progress:Option<bool>,failed:Option<bool>,status:Option<String>,#[serde(default,deserialize_with="crate::lenient::opt_lenient_string")] id:Option<String>,tool_call_id:Option<String>}
    DirectStepWire{tool_call_id:Option<String>,action:Option<String>,status:Option<String>,target:Option<String>,result_summary:Option<String>,duration_ms:Option<u64>,trace:Option<crate::reply_trace::ReplyTraceTool>,started_at_ms:Option<u64>,started_at:Option<String>,ended_at_ms:Option<u64>,finished_at_ms:Option<u64>,finished_at:Option<String>,ended_at:Option<String>,offset_ms:Option<u64>,in_progress:Option<bool>,failed:Option<bool>}
    InteractionCardWire{kind:Option<String>,meta:Option<InteractionMeta>,actions:Option<Vec<InteractionActionWire>>,refs:Option<InteractionRefsWire>}
    InteractionActionWire{id:Option<String>,payload:Option<InteractionActionPayloadWire>}
    InteractionActionPayloadWire{turn_id:Option<String>}
    InteractionRefsWire{turn_id:Option<String>}
    Interaction{id:Option<String>,message_id:Option<String>,input_id:Option<String>,turn_id:Option<String>,role:Option<String>,kind:Option<String>,card:Option<String>,content:Option<String>,text:Option<String>,at:Option<String>,created_at:Option<String>,duration_ms:Option<u64>,elapsed_ms:Option<u64>,reply_to:Option<Vec<String>>,quote_refs:Option<Vec<Quote>>,pending:Option<String>,state:Option<String>,error_code:Option<String>,failure:Option<InteractionDiagnosticWire>,public_updates:Option<Vec<Update>>,attachments:Option<Vec<Attachment>>,meta:Option<InteractionMeta>,runtime_identity:Option<crate::events::ActivityRuntimeIdentity>,direct_steps:Option<Vec<DirectStepWire>>,cards:Option<Vec<InteractionCardWire>>,model_spans:Option<Vec<SpanWire>>,trace_model_spans:Option<Vec<SpanWire>>}
    QuoteObject{message_id:Option<String>,id:Option<String>,excerpt:Option<String>,text:Option<String>,sender_name:Option<String>}
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Quote {
    Id(String),
    Object(QuoteObject),
    Other(crate::responses::WorkerSegmentArg),
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    pub id: String,
    pub name: String,
    pub mime_type: Option<String>,
    pub kind: Option<String>,
    #[serde(
        default,
        alias = "size",
        skip_serializing_if = "crate::AttachmentByteSize::unknown"
    )]
    pub size_bytes: crate::AttachmentByteSize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_blob_digest: Option<String>,
    #[serde(alias = "path")]
    pub local_path: Option<String>,
    pub data_url: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupEvent {
    #[serde(alias = "groupId")]
    pub group_chat_id: String,
    pub seq: u64,
    pub event_id: String,
    pub turn_id: Option<String>,
    pub author_kind: GroupEventAuthorKind,
    pub author_bot_id: Option<String>,
    pub message_id: Option<String>,
    pub at: String,
    #[serde(rename = "type")]
    pub kind: GroupEventKind,
    pub payload: EventPayload,
}
/// Group event author kind (`GroupAuthorKind` 1:1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupEventAuthorKind {
    User,
    #[default]
    Bot,
    System,
}

/// Group event discriminator (`GroupEventKind` 1:1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupEventKind {
    MemberChanged,
    ContextBoundary,
    UserInput,
    #[default]
    BotMessage,
    Handoff,
    ApprovalRef,
    MatterRef,
    PageRef,
    TurnState,
}

wire! {
    WorkspaceRecord{id:String,path:String,name:Option<String>}

    MatterRef{matter_id:String,number:Option<u64>,title:Option<String>,revision:Option<u64>,presentation:Option<crate::projection::MatterPresentationV1>}

}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationChanged {
    pub workspace_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateBot {
    pub kind: String,
    pub display_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_familiarize: Option<bool>,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Instance {
    #[serde(default, deserialize_with = "crate::lenient::opt_null_vec_string")]
    pub launch_args: Option<Vec<String>>,
    pub auth_mode: Option<String>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    #[serde(alias = "runtimeKind")]
    pub kind: Option<String>,
    pub instance_id: Option<String>,
    pub manifest_id: Option<String>,
    pub acp_product_id: Option<String>,
    pub display_name: Option<String>,
    pub name: Option<String>,
    #[serde(default, deserialize_with = "crate::lenient::opt_lenient_bool")]
    pub enabled: Option<bool>,
    #[serde(default, deserialize_with = "crate::lenient::opt_lenient_bool")]
    pub admitted: Option<bool>,
    #[serde(
        default,
        alias = "builtIn",
        deserialize_with = "crate::lenient::opt_lenient_bool"
    )]
    pub builtin: Option<bool>,
    pub version: Option<String>,
    pub binary_path: Option<String>,
    pub command: Option<String>,
    pub config_dir: Option<String>,
    pub idle_release_minutes: Option<u32>,
    pub protocol: Option<String>,
    #[serde(default, deserialize_with = "crate::lenient::opt_lenient_bool")]
    pub default: Option<bool>,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Instances {
    pub schema_version: Option<u32>,
    pub revision: Option<u64>,
    pub default_instance_id: Option<String>,
    #[serde(default, deserialize_with = "crate::lenient::null_vec")]
    pub instances: Vec<Instance>,
    #[serde(default, deserialize_with = "crate::lenient::null_vec")]
    pub discovered_instances: Vec<Instance>,
}
use crate::runtime_manifest::{
    RuntimeAcpPolicy, RuntimeAuthModeSpec, RuntimeDeclaredCapabilities, RuntimeDiscoverySpec,
    RuntimePermissionProjection, RuntimeSettingFieldSpec,
};
records! {
    ManifestCatalog {#[serde(default, deserialize_with = "crate::lenient::null_vec")] manifests:Vec<Manifest>} [schema_version:u32]
    MatterList {#[serde(default, deserialize_with = "crate::lenient::lenient_bool")] ok:bool} [code:String,version:u64,workspace_id:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_u64")] active_count:u64,#[serde(deserialize_with = "crate::lenient::opt_lenient_u64")] cancelled_count:u64,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] needs_you:Vec<MatterSummary>,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] active:Vec<MatterSummary>,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] delivered:Vec<MatterSummary>,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] cancelled:Vec<MatterSummary>,needs_you_cursor:String,active_cursor:String,delivered_cursor:String,cancelled_cursor:String,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] items:Vec<MatterRef>]
    MatterSummary {matter_id:String} [number:u64,title:String,revision:u64,brief_revision:u64,presentation:crate::projection::MatterPresentationV1,status:String,needs_you:bool,wait_reason:String,cancel_reason:String,cancel_settling:bool,last_effective_change_at:String,updated_at:String,active_run_id:String,delivered_at:String,pending_decision:bool,decision_question:String,open_gate:crate::responses::GateView,run_count:u64,latest_run_host_status:String,lifecycle_state:String]
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Manifest {
    pub manifest_version: Option<u32>,
    pub short_description: Option<String>,
    pub icon: Option<String>,
    pub discovery: Option<RuntimeDiscoverySpec>,
    pub auth_modes: Option<Vec<RuntimeAuthModeSpec>>,
    pub acp_policy: Option<RuntimeAcpPolicy>,
    pub permission_mapping: Option<RuntimePermissionProjection>,
    pub capabilities: Option<RuntimeDeclaredCapabilities>,
    pub settings_schema: Option<Vec<RuntimeSettingFieldSpec>>,
    #[serde(
        default,
        alias = "manifestId",
        deserialize_with = "crate::lenient::null_string"
    )]
    pub id: String,
    pub display_name: Option<String>,
    pub name: Option<String>,
    pub kind: Option<String>,
    pub transport: Option<String>,
    pub category: Option<String>,
    pub managed_install: Option<InstallSummary>,
    pub install_spec: Option<InstallSummary>,
}
wire! {
    InstallSummary{kind:Option<String>,supported:Option<bool>,version:Option<String>,label:Option<String>,website:Option<String>,login_hint:Option<String>,manual_command:Option<String>}

    RuntimeCatalog{schema_version:Option<u32>,kinds:Vec<String>,instances:Vec<Instance>}
    AccessLevel{ok:bool,code:Option<String>,access_level:Option<String>,level:Option<String>,policy:Option<AccessPolicy>,inherited:Option<bool>,bot_name:Option<String>}
    AccessPolicy{workspace_id:Option<String>,conversation_id:Option<String>,revision:Option<u64>,updated_at:Option<String>,source:Option<String>,access_level:Option<String>}
    Prediction{candidate:Option<Suggestion>,status:Option<String>,kind:Option<String>,text:Option<String>,suffix:Option<String>}
    Suggestion{kind:String,text:Option<String>,suffix:Option<String>}
    Settings{locale:Option<String>,reply_language:Option<String>,appearance:Option<Appearance>,local_access_level:Option<String>,git:Option<GitDefaults>,memory:Option<Memory>,update_channel:Option<String>,updates:Option<Updates>}
    Appearance{mode:Option<String>,glass_opacity:Option<i64>,body_font_size:Option<i64>,code_font_size:Option<i64>,diff_style:Option<String>,chat_ambient_style:Option<String>,chat_ambient_flow:Option<bool>}
    GitDefaults{default_worktree_base:Option<String>,default_base_branch:Option<String>,branch_prefix:Option<String>}
    Memory{auto_curate:Option<LenientBool>,auto_organize:Option<LenientBool>,learn_preferences:Option<LenientBool>,preference_learning:Option<LenientBool>,markdown_dir:Option<String>}
    Updates{channel:Option<String>}
    GlobalRules{ok:Option<bool>,code:Option<String>,content:Option<String>,revision:Option<String>}
}

use serde_json::Number;
wire! {

    Channels{channels:Option<Vec<Channel>>}
    Channel{id:Option<String>,channel_id:Option<String>,source_kind:Option<String>,display_name:Option<String>,name:Option<String>,channel_name:Option<String>,runtime:Option<String>,runtime_kind:Option<String>,plan_tier:Option<String>,freshness:Option<String>,balance_display:Option<String>,balances:Option<Vec<CurrencyTotal>>,spend:Option<Vec<CurrencyTotal>>,currency:Option<String>,summary:Option<String>,windows:Option<Vec<QuotaWindow>>,effective_availability_percent:Option<Number>}
    CurrencyTotal{currency:Option<String>,total:Option<Money>}
    QuotaWindow{id:Option<String>,label:Option<String>,kind:Option<String>,window:Option<String>,remaining_pct:Option<Number>,remaining_percent:Option<Number>,used_percent:Option<Number>,reset_countdown:Option<String>,resets_at:Option<String>,reset_at:Option<String>,detail:Option<String>,note:Option<String>}
    UsageRow{key:Option<String>,period:Option<String>,group_id:Option<String>,day_count:Option<u64>,active_day_count:Option<u64>,max_tokens:Option<Number>,priced_request_count:Option<u64>,priced_conversation_count:Option<u64>,provider_id:Option<String>,provider_name:Option<String>,role:Option<String>,model:Option<String>,label:Option<String>,provider:Option<String>,channel_id:Option<String>,date:Option<String>,runtime:Option<String>,input_tokens:Option<Number>,output_tokens:Option<Number>,cache_read_tokens:Option<Number>,cache_write_tokens:Option<Number>,cached_input_tokens:Option<Number>,cached_read_tokens:Option<Number>,accounting_mode:Option<crate::AccountingMode>,total_tokens:Option<Number>,tokens:Option<Number>,request_count:Option<Number>,provider_request_count:Option<Number>,total_calls:Option<Number>,calls:Option<Number>,conversation_count:Option<Number>,estimated_cost_usd:Option<Number>,cost_usd:Option<Number>,missing_prices:Option<u64>,cost_by_currency:Option<BTreeMap<String,Money>>}
    UsageStats{generated_at:Option<String>,notes:Option<UsageNotes>,by_provider:Option<Vec<UsageRow>>,by_role:Option<Vec<UsageRow>>,totals:Option<UsageRow>,by_model:Option<Vec<UsageRow>>}
    UsageNotes{request_count:Option<u64>,empty_log:Option<bool>,scope:Option<String>,pricing_unit:Option<String>,unpriced_conversation_count:Option<u64>,missing_provider_count:Option<u64>}
    UsageDays{range:Option<String>,start_date:Option<String>,end_date:Option<String>,source:Option<String>,notes:Option<UsageNotes>,totals:Option<UsageRow>,days:Option<Vec<UsageRow>>,items:Option<Vec<UsageRow>>}
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum DailyUsage {
    Rows(Vec<UsageRow>),
    Window(Box<UsageDays>),
    Other(crate::responses::WorkerSegmentArg),
}

wire! {
    ArtifactRead{ok:Option<bool>,version:Option<u64>,matter_id:Option<String>,sha256:Option<String>,total_bytes:Option<u64>,code:Option<String>,text:Option<String>,truncated:Option<bool>,relative_path:Option<String>,offset:Option<u64>}
    MarkdownExport{ok:Option<bool>,code:Option<String>,markdown:Option<String>}
    FileIdentity{resource_id:Option<String>,content_version:Option<String>}
    FileContent{ok:Option<bool>,status:Option<String>,content:Option<String>,resolved_path:Option<String>,identity:Option<FileIdentity>,observation:Option<FileIdentity>,content_version:Option<String>,truncated:Option<bool>,is_binary:Option<bool>}
    DirectoryEntry{name:String,is_dir:Option<bool>,abs_path:Option<String>}
    Directory{ok:Option<bool>,status:Option<String>,entries:Option<Vec<DirectoryEntry>>,truncated:Option<bool>,resolved_path:Option<String>,resolved_from:Option<String>}
    PageIndex{ok:Option<bool>,code:Option<String>,snapshot_revision:Option<String>,next_cursor:Option<String>,pages:Option<Vec<PageSummary>>,items:Option<Vec<PageSummary>>}
    PageSummary{archived:Option<bool>,id:String,title:Option<String>,format:Option<String>,revision:Option<u64>,updated_at:Option<String>,pinned:Option<bool>}
}

use std::collections::BTreeMap;
records! {
    #[derive(Default)] UsageSnapshot {} [schema_version:u64,observed_at:String,catalog_version:String,account:AccountGeneration,quota_channels:Vec<Channel>,l1:UsageLayer,l2:LocalUsage,l3:UsageLayer,l4:UsageLayer,quota:Channels,refresh_in_progress:bool,interruptions:Vec<UsageInterruption>,classic:UsageStats,activity:UsageActivity]
    UsageActivity {} [interval:String,totals:LedgerTotals,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] by_runtime:Vec<UsageRow>,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] by_channel:Vec<UsageRow>,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] by_role:Vec<UsageRow>,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] by_model:Vec<UsageRow>,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] trend:Vec<UsageRow>]
    AccountGeneration {} [group_id:String,provider_id:String,channel_id:String,revision:String,account_usage_revision:String]
    UsageLayer {} [source:String,status:String,missing_reason:String,freshness:String,observed_at:String,coverage:LedgerCoverage,page:LedgerPage,unit:String,pending_settlement:PendingSettlement,channel_id:String,plan_tier:String,windows:Vec<QuotaWindow>,effective_availability_percent:Number,channels:Vec<Channel>]
    LedgerCoverage {} [files:u64,scanned_bytes:u64,damaged_lines:u64,oversized_non_usage_lines:u64,gaps:u64,partial:bool]
    LedgerPage {} [rows:Vec<UsageRow>,totals:LedgerTotals,next_offset:u64]
    LedgerTotals {} [observations:u64,turns:u64,provider_request_count:u64,unknown_request_counts:u64,detail_count:u64,missing_prices:u64,input_tokens:Number,output_tokens:Number,cache_read_tokens:Number,cache_write_tokens:Number,total_tokens:Number,from:String,until:String,cost_by_currency:BTreeMap<String,Money>,api_actual_by_currency:BTreeMap<String,Money>,subscription_equivalent_by_currency:BTreeMap<String,Money>]
    PendingSettlement {} [status:String,count:u64,coverage_gaps:u64,oldest_ended_at_ms:i64]
    UsageInterruption {} [kind:String,status:String,at:String,reason:String,source:String,message:String]
    LocalLayer {source:String,observation:UsageLayer} []
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum LenientBool {
    Flag(bool),
    Text(String),
    Other(crate::responses::WorkerSegmentArg),
}
impl LenientBool {
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Flag(b) => Some(*b),
            Self::Other(_) => None,
            Self::Text(s) => match s.trim().to_ascii_lowercase().as_str() {
                "true" | "yes" | "1" | "on" => Some(true),
                "false" | "no" | "0" | "off" => Some(false),
                _ => None,
            },
        }
    }
}
impl From<bool> for LenientBool {
    fn from(b: bool) -> Self {
        Self::Flag(b)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum LocalUsage {
    Layers(Vec<LocalLayer>),
    Legacy(Channels),
    Other(crate::responses::WorkerSegmentArg),
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Money {
    Decimal(String),
    Numeric(Number),
    Other(crate::responses::WorkerSegmentArg),
}

#[test]
fn polymorphic_shapes() {
    for raw in crate::lenient::SHAPES {
        assert!(serde_json::from_str::<Quote>(raw).is_ok(), "Quote {raw}");
        assert!(
            serde_json::from_str::<DailyUsage>(raw).is_ok(),
            "DailyUsage {raw}"
        );
        assert!(
            serde_json::from_str::<LenientBool>(raw).is_ok(),
            "LenientBool {raw}"
        );
        assert!(
            serde_json::from_str::<LocalUsage>(raw).is_ok(),
            "LocalUsage {raw}"
        );
        assert!(serde_json::from_str::<Money>(raw).is_ok(), "Money {raw}");
    }
}
