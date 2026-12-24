use super::*;
use crate::runtime_harness::{RuntimeAdmissionDiagnostic, RuntimeCapabilities};

records! {
    RoutingState {routing:RoutingConfig} [providers:Vec<Provider>,single_model:bool,runtimes:Vec<RoutingRuntime>]
    RoutingConfig {} [tiers:BTreeMap<String,RoutingChoice>,roles:BTreeMap<String,RoutingChoice>,new_bot_defaults:RoutingChoice,verifier_prefer_different_family:bool]
    RoutingChoice {} [model_provider_id:String,reasoning_effort:String,fast_mode:bool,mode:String,tier:String,primary:String,target:RouteDestination,primary_target:RouteDestination,fallbacks:Vec<String>,fallback_targets:Vec<RouteDestination>]
    RouteDestination {} [kind:String,runtime_id:String,model_id:String,reasoning_effort:String,fast_mode:bool,instance_id:String,provider_id:String,model:String,effort:String]
    RoutingRuntime {instance_id:String} [manifest_id:String,display_name:String,kind:String,ready:bool,probing:bool,supports_worker:bool,supports_direct:bool,subtitle:String,models:Vec<crate::model_routing::RoutingRuntimeModel>]
    ProbeResult {kind:String,instance_id:String,admitted:bool} [version:String,protocol:String,capabilities:RuntimeCapabilities,diagnostic:String,admission_blockers:Vec<RuntimeAdmissionDiagnostic>,admission_code:String,stage:String,diagnostic_code:String,elapsed_ms:u64,manifest_id:String,transport:crate::runtime_manifest::RuntimeTransport,installation_path:String,routing_models:Vec<crate::model_routing::RoutingRuntimeModel>,failure_stage:String,companion_version:String,configured:bool,status_diagnostic:String,resolved_path:String,display_path:String,effective_config_dir:String,config_dir_source:String,install_state:String,protocol_state:String,auth_state:String,catalog_source:String,state:String]
    InstallOutcome {ok:bool} [manifest_id:String,install_kind:String,installed_version:String,binary_path:String,launch_args:Vec<String>,env:BTreeMap<String,String>,managed_dir:String,already_installed:bool,code:String,message:String,missing_tool:String,detail:String]
    HookLayers {revision:u64,source:String,layers:Vec<HookLayer>} []
    HookLayer {source:String,rules:Vec<HookRule>} []
    HookRule {id:String,phase:String} [enabled:bool,action:String]
    #[derive(Default)] SandboxReport {platform:String,scope:String} [probe:SandboxProbe,managed_shell:ShellAvailability,claude_shell:ShellAvailability]
    Unavailable {reason:String} []
    ShellAvailability {} [enabled:bool,available:bool,denial_reason:String,checks:BTreeMap<String,SandboxCheck>]
    SandboxCheck {verified:bool} [denial_reason:String,credential_isolation:Box<SandboxCheck>,single_use_launch_ticket:Box<SandboxCheck>]
    PolicyResult {ok:bool} [revision:u64,policy:crate::params::DevicePolicy,emergency_stop_hotkey:String,hard_blacklist:HardBlacklist,helper:HelperStatus,code:String]
    HardBlacklist {bundle_prefixes:Vec<String>,protected_surfaces:Vec<String>} []
    HelperStatus {ready:bool,preflight:BTreeMap<String,String>} []
    EmergencyStopped {ok:bool,stop_generation:u64,quiesced:bool,elapsed_ms:f64,budget_met:bool} []
    VaultRules {ok:bool} [#[serde(deserialize_with = "crate::lenient::opt_null_vec")] items:Vec<crate::vault::VaultApprovalRuleView>,snapshot_revision:String,next_cursor:String,code:String]
    RuleRevocation {ok:bool} [rule:crate::vault::VaultApprovalRule,revision:WireRevision,code:String]
    GlobalRulesSaved {ok:bool} [revision:String,content:String,code:String]
    VaultOverview {ok:bool} [global_rules:RulesRevision,templates:Vec<crate::vault::VaultTemplateSummary>,memory_indexes:Vec<MemoryIndex>,approval_rules:ApprovalCounts,code:String]
    RulesRevision {} [revision:String,ok:bool,code:String]
    ApprovalCounts {active:u64,revoked:u64} []
    MemoryIndex {} [workspace_id:String,bot_id:String,display_name:String,revision:WireRevision,active_count:u64,count:u64,updated_at:String]
    RemoteStatus {enabled:bool} [ok:bool,revision:u64,host_id:String,lan_discovery_enabled:bool,lan_advertising:bool,relay_url:String,relay_routes_ready:u64,relay_cleanup_pending:u64,#[serde(deserialize_with = "crate::lenient::opt_null_vec_string")] direct_endpoints:Vec<String>,direct_bind_address:String,lan_listener:String,direct_listener:String,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] candidate_endpoints:Vec<HostRoute>,host_display_name:String,host_ed25519_pub_key:String,device_count:u64,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] active_connections:Vec<Connection>,#[serde(deserialize_with = "crate::lenient::opt_null_vec")] pending_confirmations:Vec<Confirmation>]
    HostRoute {kind:String} [uri:String,service:String]
    Confirmation {confirmation_id:String,pairing_id:String,fingerprint:String,channel:String} []
    Connection {device_id:String,channel:String,connected_at_ms:u64} []
    PairedDevice {device_id:String,device_name:String,paired_at_ms:u64,active_connections:u64} [last_active_at_ms:u64,channel:String]
    DeviceList {#[serde(default, deserialize_with = "crate::lenient::null_vec")] devices:Vec<PairedDevice>} [ok:bool,revision:u64,host_id:String]
    PairingOffer {ok:bool,pairing_id:String,expires_at_ms:u64,ttl_ms:u64,candidate_endpoints:Vec<HostRoute>,uri:String,qr:String} []
    DeviceRevoked {ok:bool,device_id:String,revoked:bool,relay_cleanup_pending:bool} []
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Availability {
    State(String),
    Partial { partial_or_unavailable: Unavailable },
    Unavailable { unavailable: Unavailable },
    Other(crate::responses::WorkerSegmentArg),
}

impl From<crate::runtime_manifest::RuntimeInstanceProbeResult> for ProbeResult {
    fn from(p: crate::runtime_manifest::RuntimeInstanceProbeResult) -> Self {
        use crate::runtime_harness::RuntimeKind::*;
        let observed = p.observed;
        Self {
            kind: match observed.kind {
                Peer => "peer",
                Codex => "codex",
                ClaudeCode => "claude_code",
                Acp => "acp",
            }
            .into(),
            instance_id: observed.instance_id,
            version: observed.version,
            protocol: observed.protocol,
            capabilities: observed.capabilities,
            diagnostic: observed.diagnostic,
            admission_blockers: Some(observed.admission_blockers),
            elapsed_ms: p.elapsed_ms,
            admission_code: p.admission_code,
            admitted: p.admitted,
            stage: p.failure_stage.clone(),
            diagnostic_code: None,
            manifest_id: Some(p.manifest_id),
            transport: Some(p.transport),
            installation_path: p.installation_path,
            routing_models: Some(p.routing_models),
            failure_stage: p.failure_stage,
            companion_version: p.companion_version,
            configured: Some(p.configured),
            status_diagnostic: p.status_diagnostic,
            resolved_path: p.resolved_path,
            display_path: p.display_path,
            effective_config_dir: p.effective_config_dir,
            config_dir_source: p.config_dir_source,
            install_state: (!p.install_state.is_empty()).then_some(p.install_state),
            protocol_state: (!p.protocol_state.is_empty()).then_some(p.protocol_state),
            auth_state: (!p.auth_state.is_empty()).then_some(p.auth_state),
            catalog_source: (!p.catalog_source.is_empty()).then_some(p.catalog_source),
            state: (!p.state.is_empty()).then_some(p.state),
        }
    }
}

// The sandbox host predates the camelCase convention for this measurement.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SandboxProbe {
    pub availability: Availability,
    #[serde(default, deserialize_with = "crate::lenient::opt_null_vec_string")]
    pub passed: Option<Vec<String>>,
    #[serde(default, deserialize_with = "crate::lenient::opt_null_vec_string")]
    pub failed: Option<Vec<String>>,
    #[serde(
        default,
        alias = "cancelStopMicros",
        deserialize_with = "crate::lenient::opt_lenient_u64"
    )]
    pub cancel_stop_micros: Option<u64>,
}

#[test]
fn polymorphic_shapes() {
    for raw in crate::lenient::SHAPES {
        assert!(
            serde_json::from_str::<Availability>(raw).is_ok(),
            "Availability {raw}"
        );
    }
}
