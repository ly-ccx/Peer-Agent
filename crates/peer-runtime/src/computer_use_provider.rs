//! ADR 157 joins the desktop driver gate to the runtime provider and ADR 151
//! store. Window identities and approvals are supplied by a trusted host.

use crate::{
    CancellationToken,
    capability::{CapabilityError, ProviderPermission},
    effect_admission::EffectAdmission,
    progress::ProgressFact,
    providers::{
        CapabilityProvider, EffectFuture, EffectOutcome, PreparedEffect, ProviderCall,
        ProviderProgress,
    },
};
use peer_computer_use::{
    ActionReceipt, CallBinding, CallId, CallRequest, Cancellation, DeliveryMode, DesktopAction,
    DriverAuthorizationHost, ForegroundLease, ForegroundLeases, Outcome, Owner, ReasonCode,
    WindowStamp,
};
use peer_protocol::ExecutionResourceScope;
use peer_store::bot_bus_store::{BotBusStore, StoredLease};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub const ALIAS: &str = "computer_use";
pub const CAPABILITY: &str = "local.computer_use.action";
pub const DISABLED: &str = "COMPUTER_USE_DISABLED";
const LEASE_TTL: Duration = Duration::from_secs(10);

/// A slot is persisted in the ADR 151 table. The adapter also binds that
/// stored identity to one verified window and one in-process stop generation.
pub struct DesktopForegroundLeaseAdapter {
    store: Arc<BotBusStore>,
    host: String,
    current: Mutex<Option<(ForegroundLease, StoredLease)>>,
}

impl DesktopForegroundLeaseAdapter {
    pub fn new(store: Arc<BotBusStore>, host: String) -> Self {
        Self {
            store,
            host,
            current: Mutex::new(None),
        }
    }
}

impl ForegroundLeases for DesktopForegroundLeaseAdapter {
    fn cleanup_pending(&self) -> Result<bool, ReasonCode> {
        self.store
            .transaction(|tx| tx.active_leases())
            .map(|leases| {
                leases.iter().any(|lease| {
                    lease.resource == peer_protocol::bot_bus::HostResourceKind::DesktopForeground
                })
            })
            .map_err(|_| ReasonCode::LeaseInvalid)
    }

    fn acquire(
        &self,
        owner: &Owner,
        target: &WindowStamp,
        epoch: u64,
        deadline: Instant,
    ) -> Result<ForegroundLease, ReasonCode> {
        let now = Instant::now();
        let expires = deadline.min(now + LEASE_TTL);
        let ttl = expires.saturating_duration_since(now).as_millis() as u64;
        if ttl == 0 {
            return Err(ReasonCode::Expired);
        }
        let mut current = self.current.lock().map_err(|_| ReasonCode::LeaseInvalid)?;
        if current.is_some() {
            return Err(ReasonCode::ForegroundBusy);
        }
        let stored = self
            .store
            .acquire_desktop_foreground(&owner.bot, &owner.run, &self.host, unix_ms(), ttl)
            .map_err(|error| match error {
                peer_store::bot_bus_store::BusError::Rejected("LEASE_STORAGE_BUSY") => {
                    ReasonCode::ForegroundBusy
                }
                _ => ReasonCode::LeaseInvalid,
            })?
            .ok_or(ReasonCode::ForegroundBusy)?;
        let lease = ForegroundLease {
            id: stored.id.clone(),
            fence: stored.token,
            epoch,
            owner: owner.clone(),
            target: target.clone(),
            expires,
        };
        *current = Some((lease.clone(), stored));
        Ok(lease)
    }

    fn check(&self, lease: &ForegroundLease, now: Instant) -> Result<(), ReasonCode> {
        let current = self.current.lock().map_err(|_| ReasonCode::LeaseInvalid)?;
        let (_, stored) = current
            .as_ref()
            .filter(|(active, _)| active == lease && lease.expires > now)
            .ok_or(ReasonCode::LeaseInvalid)?;
        match self.store.check_desktop_foreground(stored, unix_ms()) {
            Ok(true) if Instant::now() < lease.expires => Ok(()),
            _ => Err(ReasonCode::LeaseInvalid),
        }
    }

    fn release_quiesced(&self, lease: &ForegroundLease) -> Result<(), ReasonCode> {
        let mut current = self.current.lock().map_err(|_| ReasonCode::LeaseInvalid)?;
        let Some((active, stored)) = current.as_ref() else {
            return Ok(());
        };
        if active != lease {
            return Ok(());
        }
        self.store
            .release_desktop_foreground_quiesced(stored, unix_ms())
            .map_err(|_| ReasonCode::LeaseInvalid)?;
        *current = None;
        Ok(())
    }
}

fn unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_millis() as i64)
}

/// Only the Desktop host can bind an opaque selector to a live Bot/Run and a
/// verified window. Approval resolves an existing grant for the exact binding.
pub trait ComputerUseTargetScope: Send + Sync + 'static {
    fn resolve(&self, context: &str, target_ref: &str) -> Option<(Owner, WindowStamp)>;
    fn approval(&self, context: &str, binding: &CallBinding) -> Option<String>;
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionInput {
    pub target_ref: String,
    pub action: DesktopAction,
    #[serde(default)]
    pub delivery: DeliveryMode,
    pub observation_revision: Option<u64>,
}

pub struct ActionExecution {
    pub result: peer_computer_use::CallResult,
    pub progress: Option<ProgressFact>,
}

#[derive(Clone)]
pub struct ComputerUseToolProvider {
    host: Arc<DriverAuthorizationHost>,
    scope: Arc<dyn ComputerUseTargetScope>,
}

impl ComputerUseToolProvider {
    pub fn new(host: Arc<DriverAuthorizationHost>, scope: Arc<dyn ComputerUseTargetScope>) -> Self {
        Self { host, scope }
    }

    pub fn host(&self) -> &Arc<DriverAuthorizationHost> {
        &self.host
    }

    pub fn execute(
        &self,
        context: &str,
        id: String,
        input: ActionInput,
        cancel: Cancellation,
    ) -> Result<ActionExecution, ReasonCode> {
        self.execute_scoped(context, id, input, cancel, None)
    }

    fn execute_scoped(
        &self,
        context: &str,
        id: String,
        input: ActionInput,
        cancel: Cancellation,
        projected: Option<&(Owner, WindowStamp)>,
    ) -> Result<ActionExecution, ReasonCode> {
        if !self.host.policy_enabled() {
            return Err(ReasonCode::Disabled);
        }
        if cancel.cancelled() {
            return Err(ReasonCode::Cancelled);
        }
        if input.target_ref.is_empty() || input.target_ref.len() > 128 {
            return Err(ReasonCode::InvalidAction);
        }
        let resolved = self.scope.resolve(context, &input.target_ref);
        if projected.is_some() && projected != resolved.as_ref() {
            return Err(ReasonCode::StaleTarget);
        }
        let (owner, target) = resolved.ok_or(ReasonCode::StaleTarget)?;
        let call = CallId { owner, id };
        let action = input.action;
        if let Some(receipt) = self.host.retained_receipt(&call)? {
            return Ok(ActionExecution {
                result: peer_computer_use::CallResult::retained(receipt),
                progress: None,
            });
        }
        let prepared = self.host.prepare(CallRequest {
            call,
            target: target.clone(),
            action: action.clone(),
            delivery: input.delivery,
            observation_revision: input.observation_revision,
            deadline: Instant::now() + LEASE_TTL,
        })?;
        let approval = self
            .scope
            .approval(context, prepared.binding())
            .ok_or(ReasonCode::PermissionDenied)?;
        let result = self.host.execute(prepared, &approval, cancel);
        let progress = ProgressFact::computer_use(&result.receipt, &target, &action);
        Ok(ActionExecution { result, progress })
    }

    /// Register only a target already bound to the current conversational host.
    pub fn scoped(self, context: String, target_ref: String) -> impl CapabilityProvider {
        let target = self.scope.resolve(&context, &target_ref);
        ScopedProvider {
            provider: self,
            context,
            target_ref,
            target,
        }
    }
}

struct ScopedProvider {
    provider: ComputerUseToolProvider,
    context: String,
    target_ref: String,
    target: Option<(Owner, WindowStamp)>,
}

impl CapabilityProvider for ScopedProvider {
    fn manifests(&self) -> Vec<(String, Value)> {
        if !self.provider.host.policy_enabled()
            || !self
                .target
                .as_ref()
                .is_some_and(|(owner, target)| self.provider.host.projected(owner, target))
        {
            return Vec::new();
        }
        vec![(
            ALIAS.into(),
            json!({
                "capabilityId": CAPABILITY,
                "displayName": "Computer Use",
                "description": "Observe or act on the single Desktop window selected by the user.",
                "sideEffectLevel": "L3",
                "modeScopes": ["chat", "project_agent"],
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "action": {"type":"object","properties":{"action":{"enum":["inspect_tree","capture_window","click_ref","click_coord","type_text","press_key","scroll","activate_foreground"]},"element":{"type":"string"},"frame":{"type":"integer"},"x":{"type":"integer"},"y":{"type":"integer"},"text":{"type":"string"},"key":{"enum":["escape","enter","arrow_up","arrow_down","arrow_left","arrow_right"]},"lines":{"type":"integer"}},"required":["action"],"additionalProperties":false},
                        "delivery": {"enum": ["background", "foreground"]},
                        "observationRevision": {"type": "integer"}
                    },
                    "required": ["action"],
                    "additionalProperties": false
                }
            }),
        )]
    }

    fn prepare(
        &mut self,
        capability: &str,
        args: Value,
        _workspace: &Path,
        _home: &Path,
    ) -> Result<Box<dyn PreparedEffect>, CapabilityError> {
        if !self.provider.host.policy_enabled() {
            return Err(CapabilityError(DISABLED));
        }
        if capability != CAPABILITY {
            return Err(CapabilityError("tool_not_projected"));
        }
        let mut input = args.clone();
        let fields = input
            .as_object_mut()
            .ok_or(CapabilityError("invalid_input"))?;
        if fields
            .insert("targetRef".into(), json!(self.target_ref))
            .is_some()
        {
            return Err(CapabilityError("invalid_input"));
        }
        let input: ActionInput =
            serde_json::from_value(input).map_err(|_| CapabilityError("invalid_input"))?;
        let target = self
            .target
            .clone()
            .ok_or(CapabilityError("tool_not_projected"))?;
        let mut recorded = args;
        if let DesktopAction::TypeText { text, .. } = &input.action {
            let action = recorded["action"]
                .as_object_mut()
                .ok_or(CapabilityError("invalid_input"))?;
            action.remove("text");
            action.insert(
                "textDigest".into(),
                json!(peer_computer_use::sha256(text.as_bytes())),
            );
        }
        Ok(Box::new(DesktopEffect {
            provider: self.provider.clone(),
            context: self.context.clone(),
            args: recorded,
            input,
            target,
            admission: None,
            progress: Arc::new(OnceLock::new()),
        }))
    }
}

struct DesktopEffect {
    provider: ComputerUseToolProvider,
    context: String,
    args: Value,
    input: ActionInput,
    target: (Owner, WindowStamp),
    admission: Option<EffectAdmission>,
    progress: ProviderProgress,
}

impl PreparedEffect for DesktopEffect {
    fn args(&self) -> &Value {
        &self.args
    }

    fn permission(&self) -> ProviderPermission {
        ProviderPermission::External
    }

    fn requires_once_approval(&self) -> bool {
        true
    }

    fn scopes(&self) -> Result<Vec<ExecutionResourceScope>, CapabilityError> {
        Ok(vec![])
    }

    fn admission(&mut self, port: EffectAdmission) {
        self.admission = Some(port);
    }

    fn progress(&self) -> Option<ProviderProgress> {
        Some(self.progress.clone())
    }

    fn start(
        self: Box<Self>,
        call: ProviderCall,
        cancel: CancellationToken,
    ) -> Result<EffectFuture, CapabilityError> {
        let admission = self
            .admission
            .clone()
            .ok_or(CapabilityError("permission_denied"))?;
        if call.conversation_id() != self.context {
            return Err(CapabilityError("permission_denied"));
        }
        Ok(Box::pin(async move {
            if let Err(error) = admission.check().await {
                return EffectOutcome::not_dispatched(error.0);
            }
            let id = call.tool_call_id().to_owned();
            let action_cancel = Cancellation::default();
            let worker_cancel = action_cancel.clone();
            let stop = self.provider.clone();
            let stop_call_id = id.clone();
            let stop_owner = self.target.0.clone();
            let mut worker = tokio::task::spawn_blocking(move || {
                self.provider
                    .execute_scoped(
                        &self.context,
                        id,
                        self.input,
                        worker_cancel,
                        Some(&self.target),
                    )
                    .map(|execution| {
                        let _ = self.progress.set(execution.progress);
                        execution.result
                    })
            });
            let result = tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    action_cancel.cancel();
                    let _ = tokio::task::spawn_blocking(move || {
                        stop.host.cancel_call(&CallId { owner: stop_owner, id: stop_call_id });
                    }).await;
                    worker.await
                }
                result = &mut worker => result,
            };
            match result {
                Ok(Ok(result)) => {
                    let receipt = &result.receipt;
                    let mut outcome = if receipt.dispatch_unknown || !receipt.quiesced {
                        let mut unknown = EffectOutcome::failed("execution_outcome_unknown");
                        unknown.ended = false;
                        unknown
                    } else if receipt.outcome == Outcome::Refused {
                        EffectOutcome::not_dispatched(reason_code(receipt.reason_code))
                    } else {
                        let mut observed = EffectOutcome::failed("COMPUTER_USE_EFFECT_UNVERIFIED");
                        if receipt.outcome == Outcome::Confirmed {
                            observed.status = "success";
                            observed.error = None;
                        }
                        observed
                    };
                    outcome.output = public_receipt(receipt);
                    if let Some(observation) = &result.observation {
                        outcome.output["observation"] = public_observation(observation);
                    }
                    outcome
                }
                Ok(Err(reason)) => EffectOutcome::not_dispatched(reason_code(reason)),
                Err(_) => {
                    let mut outcome = EffectOutcome::failed("execution_outcome_unknown");
                    outcome.ended = false;
                    outcome
                }
            }
        }))
    }
}

pub fn reason_code(reason: ReasonCode) -> &'static str {
    match reason {
        ReasonCode::Disabled => DISABLED,
        ReasonCode::Cancelled => "CANCELLED",
        ReasonCode::DispatchUnknown => "execution_outcome_unknown",
        _ => "COMPUTER_USE_REFUSED",
    }
}

pub fn public_receipt(receipt: &ActionReceipt) -> Value {
    json!({
        "callId": receipt.call.id,
        "owner": receipt.call.owner,
        "outcome": receipt.outcome,
        "reasonCode": receipt.reason_code,
        "stopGeneration": receipt.epoch,
        "route": receipt.route,
        "delivery": receipt.delivery,
        "approvalRef": receipt.approval_ref,
        "dispatchOutcome": if receipt.dispatch_unknown { "unknown" } else if receipt.outcome == Outcome::Refused { "not_dispatched" } else { "settled" },
        "quiesced": receipt.quiesced
    })
}

pub fn public_observation(observation: &peer_computer_use::Observation) -> Value {
    json!({
        "revision":observation.revision,
        "tree":observation.tree,
        "redactedPreviewAvailable":observation.preview.is_some()
    })
}
