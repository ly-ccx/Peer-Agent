use super::*;

records! {
    ConversationMeta {id:String} [title:String,workspace_path:String,status:String,created_at:String,updated_at:String,message_count:u64,role:String,automation_create_context:ProposalContext,active_proposal:RoutineProposal,metadata:ProposalMetadata]
    ProposalMetadata {} [automation_create_context:ProposalContext,active_proposal:RoutineProposal]
    ProposalContext {} [schema_version:u64,status:String,active_proposal:RoutineProposal,last_settled_proposal:RoutineProposal,rejected_fingerprints:Vec<String>]
    Provider {#[serde(default, deserialize_with = "crate::lenient::null_string")] id:String} [account_usage_revision:WireRevision,#[serde(deserialize_with = "crate::lenient::opt_lenient_u64")] long_context_input_threshold:u64,long_context_input_price:crate::wire::Money,long_context_cache_read_price:crate::wire::Money,long_context_output_price:crate::wire::Money,#[serde(deserialize_with = "crate::lenient::opt_lenient_bool")] custom_headers_invalid:bool,last_checked_at:TimeStamp,last_success_at:TimeStamp,#[serde(deserialize_with = "crate::lenient::opt_lenient_string")] last_error_category:String,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] model_options:Vec<ModelOption>,#[serde(deserialize_with = "crate::lenient::opt_null_map")] model_option_values:BTreeMap<String,OptionValue>,#[serde(deserialize_with = "crate::lenient::opt_lenient_string")] group_id:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_string")] name:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_string")] display_name:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_string")] provider:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_string")] channel_id:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_string")] service_template_id:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_string")] auth_method:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_string")] wire_override:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_string")] resolved_wire:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_string")] kind:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_string")] protocol:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_string")] base_url:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_bool")] api_key_configured:bool,#[serde(deserialize_with = "crate::lenient::opt_lenient_string")] api_key_masked:String,oauth_status:LoginStatus,#[serde(deserialize_with = "crate::lenient::opt_lenient_bool")] oauth_configured:bool,oauth_expires:TimeStamp,#[serde(deserialize_with = "crate::lenient::opt_lenient_string")] oauth_account_id:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_string")] model:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_string")] model_label:String,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] models:Vec<ModelInfo>,#[serde(deserialize_with = "crate::lenient::opt_lenient_u64")] model_count:u64,#[serde(deserialize_with = "crate::lenient::opt_lenient_u64")] context_window:u64,#[serde(deserialize_with = "crate::lenient::opt_lenient_u64")] max_output_tokens:u64,#[serde(deserialize_with = "crate::lenient::opt_lenient_bool")] supports_vision:bool,#[serde(deserialize_with = "crate::lenient::opt_lenient_bool")] supports_reasoning:bool,#[serde(deserialize_with = "crate::lenient::opt_lenient_bool")] supports_prompt_caching:bool,#[serde(deserialize_with = "crate::lenient::opt_null_vec_string")] reasoning_effort_levels:Vec<String>,#[serde(deserialize_with = "crate::lenient::opt_null_vec_string")] reasoning_effort_values:Vec<String>,#[serde(deserialize_with = "crate::lenient::opt_lenient_string")] reasoning_default_effort:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_string")] reasoning_param_style:String,#[serde(deserialize_with = "crate::lenient::opt_null_map")] reasoning_effort_map:BTreeMap<String,EffortMapEntry>,#[serde(deserialize_with = "crate::lenient::opt_null_map")] custom_headers:BTreeMap<String,HeaderEntry>,#[serde(deserialize_with = "crate::lenient::opt_lenient_bool")] enabled:bool,#[serde(deserialize_with = "crate::lenient::opt_lenient_bool")] is_default:bool,#[serde(deserialize_with = "crate::lenient::opt_lenient_string")] connection_state:String,last_diagnostic:crate::responses::WorkerSegmentArg,created_at:TimeStamp,updated_at:TimeStamp,spend_budget:SpendConfig,#[serde(deserialize_with = "crate::lenient::opt_lenient_u64")] config_version:u64,#[serde(deserialize_with = "crate::lenient::opt_lenient_string")] metadata_source:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_string")] pricing_source:String,metadata_synced_at:TimeStamp,#[serde(deserialize_with = "crate::lenient::opt_lenient_string")] currency:String,input_price:crate::wire::Money,output_price:crate::wire::Money,cache_read_price:crate::wire::Money,cache_write_price:crate::wire::Money]
    ModelOption {#[serde(default, deserialize_with = "crate::lenient::null_string")] id:String,#[serde(default, deserialize_with = "crate::lenient::null_string")] kind:String,#[serde(default, deserialize_with = "crate::lenient::null_vec")] choices:Vec<ModelChoice>} [label:String,description:String,default:OptionValue]
    NamedChoice {} [label:String,value:OptionValue,id:String,description:String]
    ModelInfo {#[serde(default, deserialize_with = "crate::lenient::null_string")] id:String} [label:String,name:String,model:String,model_id:String,provider_id:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_u64")] context_window:u64,#[serde(deserialize_with = "crate::lenient::opt_lenient_u64")] max_output_tokens:u64,#[serde(deserialize_with = "crate::lenient::opt_lenient_bool")] supports_vision:bool,#[serde(deserialize_with = "crate::lenient::opt_lenient_bool")] supports_reasoning:bool,#[serde(deserialize_with = "crate::lenient::opt_null_vec_string")] reasoning_effort_levels:Vec<String>,#[serde(deserialize_with = "crate::lenient::opt_null_vec_string")] reasoning_effort_values:Vec<String>,default_reasoning_effort:String,created:TimeStamp,input_price:crate::wire::Money,output_price:crate::wire::Money,cache_read_price:crate::wire::Money,cache_write_price:crate::wire::Money,currency:String,metadata_source:String,pricing_source:String]
    ProviderTest {success:bool} [latency_ms:u64,error:String,error_category:String,retry_after_ms:u64]
    ModelsResult {success:bool} [models:Vec<ModelInfo>,error:String,model_provider_id:String,source:String]
    OAuthCancelResult {success:bool} []
    McpFinish {ok:bool} [success:bool]
    McpConnection {ok:bool} [state:String,success:bool,tool_count:u64,view:McpServer,manifest:McpManifest,health:McpHealth,tools_count:u64,resources_count:u64,prompts_count:u64,errors:Vec<McpError>,message:String,auth:McpAuth]
    McpServer {id:String} [mcp_id:String,name:String,display_name:String,reported_name:String,reported_title:String,reported_version:String,enabled:bool,transport:String,command_preview:String,url_preview:String,server_url:String,auth:McpAuth,tools_count:u64,visible_tools_count:u64,resources_count:u64,prompts_count:u64,tools:Vec<McpTool>,resources:Vec<McpResource>,prompts:Vec<McpPrompt>,health:McpHealth,manifest_updated_at:TimeStamp,last_error:String,policy:McpPolicy,created_at:TimeStamp,updated_at:TimeStamp]
    McpError {kind:String,message:String} [code:String]
    McpAuth {} [message:String,configured:bool,mode:String,header_name:String,env_name:String,has_credential:bool,kind:String,r#type:String]
    McpTool {name:String} [description:String,visible:bool,input_schema:crate::RawVendorPayload]
    McpResource {uri:String} [name:String,description:String,mime_type:String]
    McpPrompt {name:String} [description:String,arguments:Vec<McpArgument>]
    McpArgument {name:String} [description:String,required:bool]
    McpHealth {status:String} [checked_at:TimeStamp,message:String]
    McpPolicy {} [trusted:bool,require_permission:bool,visible_by_default:bool,max_risk_level:String]
    McpManifest {} [server_info:McpServerInfo,health:McpHealth,errors:Vec<McpError>,name:String,version:String,title:String,tools:Vec<McpTool>,resources:Vec<McpResource>,prompts:Vec<McpPrompt>]
    McpServerInfo {} [name:String,title:String,version:String]
    McpCapability {capability_id:String,name:String} [display_name:String,description:String,source:String,locality:String,health:String,provider_id:String,provider_label:String,risk_level:String,data_level:String,input_schema:crate::RawVendorPayload,permission_policy:McpPermission,runtime:McpExecutor,origin:McpOrigin]
    McpPermission {kind:String} [required:bool]
    McpExecutor {executor:String} [executor_capability_id:String]
    McpOrigin {} [provider_id:String,transport:String,tool_name:String,auth_mode:String,has_credential:bool]
    InstalledSkill {} [when_to_use:String,body:String,markdown:String,workspace_id:String,summary:String,id:String,skill_id:String,name:String,display_name:String,version:String,description:String,enabled:bool,scope:String,source:String,path:String,source_path:String,workspace_path:String,installed_at:TimeStamp,updated_at:TimeStamp]
    SkillPage {items:Vec<MarketSkill>} [page:u64,current_page:u64,next_page:u64,last_page:u64,page_size:u64,total:u64,total_size:u64,sync:CatalogSync]
    CatalogSync {} [status:String,total:u64,indexed:u64,updated_at:TimeStamp,error:String,skipped:u64,skipped_reasons:BTreeMap<String,u64>]
    MarketSkill {} [skill_id:String,id:String,name:String,display_name:String,title:String,slug:String,namespace:String,version:String,author:String,owner_name:String,description:String,summary:String,category:String,marketplace:String,download_url:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_u64")] install_count:u64,#[serde(deserialize_with = "crate::lenient::opt_lenient_u64")] downloads:u64,source:String,#[serde(deserialize_with = "crate::lenient::opt_null_vec_string")] tags:Vec<String>]
    SkillInstallation {ok:bool} [installed_skill_id:String,skill_id:String,scope:String,error:String,partial:bool,succeeded_count:u64,failed_count:u64,results:Vec<SkillDestination>]
    SkillDestination {ok:bool} [installed_skill_id:String,scope:String,error:String,target_id:String,bot_id:String,path:String]
    SpendConfig {} [#[serde(deserialize_with = "crate::lenient::opt_lenient_bool")] enabled:bool,monthly_limit_usd:crate::wire::Money,#[serde(deserialize_with = "crate::lenient::opt_lenient_string")] reset_timezone:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_vec_f64")] warn_thresholds:Vec<f64>,#[serde(deserialize_with = "crate::lenient::opt_lenient_string")] policy:String,#[serde(deserialize_with = "crate::lenient::opt_lenient_string")] shared_project_key:String,anchor:SpendAnchor]
    SpendAnchor {#[serde(default, deserialize_with = "crate::lenient::null_string")] period_key:String,#[serde(default, deserialize_with = "crate::lenient::null_string")] amount_usd:String,#[serde(default, deserialize_with = "crate::lenient::null_string")] captured_at_utc:String,#[serde(default, deserialize_with = "crate::lenient::null_string")] source:String} [monthly_limit_usd:crate::wire::Money,project_label:String]
    BudgetView {revision:String,period_key:String} [config:SpendConfig,local_budget:LocalBudget]
    LocalBudget {group_id:String,period_key:String} [reset_timezone:String,window_start_utc:String,window_end_utc:String,next_reset_at_utc:String,effective_limit_usd:String,limit_source:String,estimated_spend_usd:String,local_delta_spend_usd:String,anchor:SpendAnchor,anchor_active:bool,anchor_expired:bool,source_kind:String,scope_label:String,coverage:String,unpriced_request_count:u64,truncated:bool,percent_used:f64,alert_level:String,pricing_note:String]
    BudgetSaved {revision:String} []
    #[derive(PartialEq,Eq)] LocalOllamaProbe {reachable:bool,endpoint:String} [models:Vec<LocalOllamaModel>,error_code:String]
    #[derive(PartialEq,Eq)] LocalOllamaModel {id:String,label:String} [size_bytes:u64,parameter_size:String]
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum LoginStatus {
    Name(String),
    Info {
        #[serde(default, deserialize_with = "crate::lenient::null_string")]
        status: String,
        #[serde(rename = "accountId", default, skip_serializing_if = "Option::is_none")]
        account_id: Option<String>,
        #[serde(rename = "expiresAt", default, skip_serializing_if = "Option::is_none")]
        expires_at: Option<TimeStamp>,
    },
    Other(crate::responses::WorkerSegmentArg),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum EffortMapEntry {
    Text(String),
    Number(Number),
    Flag(bool),
    List(Vec<crate::responses::WorkerSegmentArg>),
    Object(BTreeMap<String, crate::responses::WorkerSegmentArg>),
    Null,
}

impl PartialEq for EffortMapEntry {
    fn eq(&self, other: &Self) -> bool {
        serde_json::to_string(self).ok() == serde_json::to_string(other).ok()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum HeaderEntry {
    Text(String),
    Number(Number),
    Flag(bool),
    List(Vec<crate::responses::WorkerSegmentArg>),
    Object(BTreeMap<String, crate::responses::WorkerSegmentArg>),
    Null,
}

impl PartialEq for HeaderEntry {
    fn eq(&self, other: &Self) -> bool {
        serde_json::to_string(self).ok() == serde_json::to_string(other).ok()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum OptionValue {
    Text(String),
    List(Vec<crate::responses::WorkerSegmentArg>),
    Object(BTreeMap<String, crate::responses::WorkerSegmentArg>),
    Number(Number),
    Flag(bool),
    Reset,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ModelChoice {
    Scalar(OptionValue),
    Named(NamedChoice),
}

#[test]
fn polymorphic_shapes() {
    for raw in crate::lenient::SHAPES {
        assert!(
            serde_json::from_str::<LoginStatus>(raw).is_ok(),
            "LoginStatus {raw}"
        );
        assert!(
            serde_json::from_str::<EffortMapEntry>(raw).is_ok(),
            "EffortMapEntry {raw}"
        );
        assert!(
            serde_json::from_str::<HeaderEntry>(raw).is_ok(),
            "HeaderEntry {raw}"
        );
        assert!(
            serde_json::from_str::<OptionValue>(raw).is_ok(),
            "OptionValue {raw}"
        );
        assert!(
            serde_json::from_str::<ModelChoice>(raw).is_ok(),
            "ModelChoice {raw}"
        );
    }
}
