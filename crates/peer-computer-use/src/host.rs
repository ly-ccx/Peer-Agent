use crate::*;
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

const STOP_BUDGET: Duration = Duration::from_millis(75);
const MAX_CALL_LIFETIME: Duration = Duration::from_secs(30);
const STOP_BIT: u64 = 1 << 63;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CallBinding {
    pub call: CallId,
    pub args_digest: Sha256Digest,
    pub target: WindowStamp,
    pub action: ActionKind,
    pub delivery: DeliveryMode,
    pub observation_revision: Option<u64>,
    pub policy_revision: u64,
    pub preflight_revision: u64,
    pub epoch: u64,
    pub core_instance: Sha256Digest,
    pub deadline: Instant,
}

pub struct PreparedCall {
    request: CallRequest,
    binding: CallBinding,
    route: Route,
}

impl PreparedCall {
    pub fn binding(&self) -> &CallBinding {
        &self.binding
    }
}

/// The existing PermissionGrant owner checks the exact binding, including
/// revocation and expiration, both at admission and at the final input gate.
pub trait PermissionAuthority: Send + Sync + 'static {
    fn verify(&self, reference: &str, binding: &CallBinding) -> bool;
}

/// A CDP adapter must independently prove the browser registration and run
/// the existing Browser permission gate. It never uses an OS fallback path.
pub trait BrowserRouteGuard: Send + Sync + 'static {
    fn resolve(&self, target: &WindowStamp) -> Result<Arc<dyn DesktopOsDriver>, ReasonCode>;
}

pub struct DriverAuthorizationHost {
    instance: Sha256Digest,
    native: Option<Arc<dyn DesktopOsDriver>>,
    browser: Option<Arc<dyn BrowserRouteGuard>>,
    authority: Arc<dyn PermissionAuthority>,
    leases: Arc<dyn ForegroundLeases>,
    journal: Arc<dyn DispatchJournal>,
    emergency: EmergencyKillSwitch,
    stop_lock: Mutex<()>,
    state: Mutex<State>,
}

pub struct HostDependencies {
    pub native: Option<Arc<dyn DesktopOsDriver>>,
    pub browser: Option<Arc<dyn BrowserRouteGuard>>,
    pub authority: Arc<dyn PermissionAuthority>,
    pub leases: Arc<dyn ForegroundLeases>,
    pub journal: Arc<dyn DispatchJournal>,
}

struct State {
    policy: ComputerUsePolicy,
    policy_revision: u64,
    preflight: Preflight,
    preflight_revision: u64,
    trusted_interactive_desktop: bool,
    hotkey_registered: bool,
    quarantined: bool,
    cleaned_epoch: Option<u64>,
    sequence: u64,
    active: Option<ActiveCall>,
    snapshots: HashMap<Owner, Snapshot>,
    progress: HashMap<Owner, StallState>,
}

struct ActiveCall {
    intent: IncompleteDispatch,
    cancellation: Cancellation,
    entered: bool,
    observation_grant: Option<String>,
    driver: Arc<dyn DesktopOsDriver>,
}

struct Snapshot {
    target: WindowStamp,
    revision: u64,
    tokens: Vec<u64>,
    media: Option<Arc<RedactedFrame>>,
    handed_off: bool,
    binding: CallBinding,
    grant: String,
}

pub struct Observation {
    pub revision: u64,
    pub tree: UntrustedScreenContent,
    pub preview: Option<Arc<RedactedFrame>>,
}

pub struct CallResult {
    pub receipt: ActionReceipt,
    pub observation: Option<Observation>,
    pub progress: ProgressDecision,
}

impl CallResult {
    pub fn retained(receipt: ActionReceipt) -> Self {
        Self {
            receipt,
            observation: None,
            progress: ProgressDecision::Continue,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImageWire {
    TextOnly,
    OpenAiChatVerified,
    OpenAiResponses,
    AnthropicMessages,
    Gemini,
}

/// Handoff to the existing model-wire encoder. Carries the original tool
/// result identity and at most one safe image. Support is a host decision.
pub struct VisualHandoff {
    pub original_call: CallId,
    pub wire: ImageWire,
    pub frame: Arc<RedactedFrame>,
}

pub struct EmergencyKillSwitch(AtomicU64);

impl EmergencyKillSwitch {
    fn epoch(&self) -> u64 {
        self.0.load(Ordering::Acquire) & !STOP_BIT
    }

    fn stopped(&self) -> bool {
        self.0.load(Ordering::Acquire) & STOP_BIT != 0
    }

    fn trip(&self) -> u64 {
        // Publish the stop bit and new generation atomically on the workspace MSRV.
        let mut previous = self.0.load(Ordering::Acquire);
        loop {
            let epoch = ((previous & !STOP_BIT) + 1).min(STOP_BIT - 1);
            match self.0.compare_exchange_weak(
                previous,
                STOP_BIT | epoch,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return epoch,
                Err(current) => previous = current,
            }
        }
    }

    fn rearm(&self, stopped_epoch: u64) -> bool {
        stopped_epoch < STOP_BIT - 1
            && self
                .0
                .compare_exchange(
                    STOP_BIT | stopped_epoch,
                    stopped_epoch,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_ok()
    }
}

#[derive(Clone, Copy, Debug)]
pub struct StopReceipt {
    pub epoch: u64,
    pub quiesced: bool,
    pub elapsed: Duration,
}

impl DriverAuthorizationHost {
    pub fn new(
        dependencies: HostDependencies,
        policy: ComputerUsePolicy,
        policy_revision: u64,
        trusted_interactive_desktop: bool,
        hotkey_registered: bool,
    ) -> Result<Self, ReasonCode> {
        let mut instance = [0; 32];
        getrandom::getrandom(&mut instance).map_err(|_| ReasonCode::HelperIdentity)?;
        let orphans = dependencies.journal.unclean()?;
        for orphan in &orphans {
            let mut receipt = orphan.intent.clone();
            unknown(&mut receipt);
            dependencies.journal.settle_once(receipt)?;
        }
        let quarantined = !orphans.is_empty() || dependencies.leases.cleanup_pending()?;
        Ok(Self {
            instance,
            native: dependencies.native,
            browser: dependencies.browser,
            authority: dependencies.authority,
            leases: dependencies.leases,
            journal: dependencies.journal,
            emergency: EmergencyKillSwitch(AtomicU64::new(if quarantined {
                1 | STOP_BIT
            } else {
                1
            })),
            stop_lock: Mutex::new(()),
            state: Mutex::new(State {
                policy: if policy.valid() {
                    policy
                } else {
                    ComputerUsePolicy::default()
                },
                policy_revision,
                preflight: Preflight::default(),
                preflight_revision: 0,
                trusted_interactive_desktop,
                hotkey_registered,
                quarantined,
                cleaned_epoch: None,
                sequence: 0,
                active: None,
                snapshots: HashMap::new(),
                progress: HashMap::new(),
            }),
        })
    }

    /// Projection is advisory. Prepare and execute both recheck current truth.
    pub fn projected(&self, owner: &Owner, target: &WindowStamp) -> bool {
        let Ok(route) = route(target) else {
            return false;
        };
        let admitted = {
            let state = self.state.lock().unwrap();
            self.check_admission(&state, owner, target).is_ok()
                && self
                    .check_preflight(&state, route, ActionKind::InspectTree)
                    .is_ok()
        };
        admitted
            && self.adapter(route, target).is_ok_and(|driver| {
                driver.supports(ActionKind::InspectTree, DeliveryMode::Background)
            })
    }

    pub fn policy_enabled(&self) -> bool {
        self.state.lock().unwrap().policy.enabled
    }

    pub fn helper_ready(&self) -> bool {
        self.native.as_ref().is_some_and(|driver| driver.ready())
    }

    pub fn preflight(&self) -> Preflight {
        self.state.lock().unwrap().preflight
    }

    /// Host-only explicit user intent. This never requests OS grants.
    pub fn user_recheck(&self, deadline: Instant) -> Result<Preflight, ReasonCode> {
        let (revision, active) = {
            let mut state = self.state.lock().unwrap();
            if !state.trusted_interactive_desktop {
                return Err(ReasonCode::UntrustedHost);
            }
            state.preflight_revision = state
                .preflight_revision
                .checked_add(1)
                .ok_or(ReasonCode::Quarantined)?;
            state.preflight = Preflight::default();
            state.snapshots.clear();
            if let Some(active) = &state.active {
                active.cancellation.cancel();
            }
            (state.preflight_revision, state.active.is_some())
        };
        if active {
            self.emergency_stop();
        }
        let driver = self
            .native
            .as_ref()
            .filter(|driver| driver.ready())
            .ok_or(ReasonCode::HelperDetached)?;
        let fact = driver.probe(deadline)?;
        let mut state = self.state.lock().unwrap();
        if state.preflight_revision != revision || Instant::now() >= deadline {
            return Err(ReasonCode::Expired);
        }
        state.preflight = fact;
        Ok(fact)
    }

    /// Host-only CAS edit. The caller keeps its draft on every conflict.
    pub fn user_save_policy(&self, draft: &PolicyDraft) -> Result<u64, PolicyConflict> {
        self.commit_policy(draft, |_| Ok(()))
    }

    pub fn commit_policy(
        &self,
        draft: &PolicyDraft,
        persist: impl FnOnce(u64) -> Result<(), PolicyConflict>,
    ) -> Result<u64, PolicyConflict> {
        let mut state = self.state.lock().unwrap();
        if !state.trusted_interactive_desktop || !draft.policy.valid() {
            return Err(PolicyConflict::Invalid);
        }
        if draft.expected_revision != state.policy_revision {
            return Err(PolicyConflict::Changed);
        }
        let revision = state
            .policy_revision
            .checked_add(1)
            .ok_or(PolicyConflict::Exhausted)?;
        persist(revision)?;
        state.policy_revision = revision;
        state.policy.clone_from(&draft.policy);
        state.snapshots.clear();
        if let Some(active) = &state.active {
            active.cancellation.cancel();
        }
        let active = state.active.is_some();
        drop(state);
        if active {
            self.emergency_stop();
        }
        Ok(revision)
    }

    /// The trusted host revokes in its grant store first, then promptly
    /// interrupts any call using that grant and discards its observations.
    pub fn grant_revoked(&self, reference: &str) {
        let mut state = self.state.lock().unwrap();
        state.snapshots.retain(|_, view| view.grant != reference);
        let active = state.active.as_ref().is_some_and(|active| {
            if active.intent.intent.approval_ref.as_deref() == Some(reference)
                || active.observation_grant.as_deref() == Some(reference)
            {
                active.cancellation.cancel();
                true
            } else {
                false
            }
        });
        drop(state);
        if active {
            self.emergency_stop();
        }
    }

    /// Read only the original settlement for an already verified owner.
    pub fn retained_receipt(&self, call: &CallId) -> Result<Option<ActionReceipt>, ReasonCode> {
        self.journal.settled(call)
    }

    pub fn prepare(&self, request: CallRequest) -> Result<PreparedCall, ReasonCode> {
        let now = Instant::now();
        if request.deadline <= now {
            return Err(ReasonCode::Expired);
        }
        if request.deadline > now + MAX_CALL_LIFETIME
            || request.call.id.is_empty()
            || request.call.id.len() > 256
            || !request.action.valid()
            || (request.action.kind() == ActionKind::ActivateForeground
                && request.delivery != DeliveryMode::Foreground)
            || (!request.action.kind().writes() && request.delivery != DeliveryMode::Background)
        {
            return Err(ReasonCode::InvalidAction);
        }
        let route = route(&request.target)?;
        let binding = {
            let state = self.state.lock().unwrap();
            self.check_admission(&state, &request.call.owner, &request.target)?;
            self.check_preflight(&state, route, request.action.kind())?;
            self.resolve_observation(&state, &request)?;
            CallBinding {
                call: request.call.clone(),
                args_digest: sha256(
                    &serde_json::to_vec(&request.action).expect("serialize action"),
                ),
                target: request.target.clone(),
                action: request.action.kind(),
                delivery: request.delivery,
                observation_revision: request.observation_revision,
                policy_revision: state.policy_revision,
                preflight_revision: state.preflight_revision,
                epoch: self.emergency.epoch(),
                core_instance: self.instance,
                deadline: request.deadline,
            }
        };
        if self.journal.settled(&request.call)?.is_some() {
            return Err(ReasonCode::AlreadyAdmitted);
        }
        if binding.action.writes() && self.journal.unresolved(&binding.call.owner)? {
            return Err(ReasonCode::AwaitingReconciliation);
        }
        let driver = self.adapter(route, &request.target)?;
        if !driver.supports(binding.action, binding.delivery) {
            return Err(ReasonCode::UnsupportedAction);
        }
        self.identify(driver.as_ref(), &binding)?;
        Ok(PreparedCall {
            request,
            binding,
            route,
        })
    }

    pub fn execute(
        &self,
        prepared: PreparedCall,
        grant: &str,
        cancellation: Cancellation,
    ) -> CallResult {
        let mut receipt = new_receipt(&prepared);
        if let Err(reason) =
            self.current(&self.state.lock().unwrap(), &prepared, grant, &cancellation)
        {
            return receipt.refuse(reason);
        }
        let result = self.journal.settled(&prepared.binding.call);
        match result {
            Ok(Some(original)) => return CallResult::retained(original),
            Err(reason) => return receipt.refuse(reason),
            _ => {}
        }
        let driver = match self.adapter(prepared.route, &prepared.request.target) {
            Ok(driver) => driver,
            Err(reason) => return receipt.refuse(reason),
        };
        if !driver.supports(prepared.binding.action, prepared.binding.delivery) {
            return receipt.refuse(ReasonCode::UnsupportedAction);
        }
        if let Err(reason) = self.identify(driver.as_ref(), &prepared.binding) {
            return receipt.refuse(reason);
        }
        let admitted = self.admit(
            &prepared,
            grant,
            cancellation.clone(),
            Arc::clone(&driver),
            &mut receipt,
        );
        let (element_token, lease) = match admitted {
            Ok(value) => value,
            Err(reason) => return receipt.refuse(reason),
        };
        let binding = &prepared.binding;
        let primitive = Primitive {
            target: &binding.target,
            action: &prepared.request.action,
            delivery: binding.delivery,
            element_token,
            fence: lease.as_ref().map(|lease| lease.fence),
            epoch: binding.epoch,
            deadline: binding.deadline,
        };
        let mut entered = false;
        let mut guard = || {
            let mut state = self.state.lock().unwrap();
            self.current(&state, &prepared, grant, &cancellation)?;
            self.resolve_observation(&state, &prepared.request)?;
            if let Some(lease) = &lease {
                self.leases.check(lease, Instant::now())?;
            }
            let active = state
                .active
                .as_mut()
                .filter(|active| active.intent.intent.call == binding.call)
                .ok_or(ReasonCode::Stopped)?;
            if active.entered {
                return Err(ReasonCode::AlreadyAdmitted);
            }
            if self.emergency.stopped() || binding.epoch != self.emergency.epoch() {
                return Err(ReasonCode::Stopped);
            }
            if cancellation.cancelled() {
                return Err(ReasonCode::Cancelled);
            }
            active.entered = true;
            entered = true;
            if binding.action.writes() {
                state.snapshots.clear();
            }
            Ok(())
        };
        let result = if binding.action.writes() {
            driver
                .dispatch(&primitive, &mut guard)
                .map(Completed::Write)
        } else {
            driver.observe(&primitive, &mut guard).map(Completed::Read)
        };
        let identity_ok = entered && self.identify(driver.as_ref(), binding).is_ok();
        self.finish(
            prepared,
            grant,
            cancellation,
            receipt,
            Finished {
                entered,
                identity_ok,
                result,
            },
        )
    }

    fn admit(
        &self,
        prepared: &PreparedCall,
        grant: &str,
        cancellation: Cancellation,
        driver: Arc<dyn DesktopOsDriver>,
        receipt: &mut ActionReceipt,
    ) -> Result<(Option<u64>, Option<ForegroundLease>), ReasonCode> {
        let mut state = self.state.lock().unwrap();
        self.current(&state, prepared, grant, &cancellation)?;
        let binding = &prepared.binding;
        if state.active.is_some() {
            return Err(ReasonCode::ForegroundBusy);
        }
        if binding.action.writes() && self.journal.unresolved(&binding.call.owner)? {
            return Err(ReasonCode::AwaitingReconciliation);
        }
        let token = self.resolve_observation(&state, &prepared.request)?;
        let observation_grant =
            observation_snapshot(&state, &prepared.request)?.map(|snapshot| snapshot.grant.clone());
        let lease = if binding.delivery == DeliveryMode::Foreground {
            let lease = self.leases.acquire(
                &binding.call.owner,
                &binding.target,
                binding.epoch,
                binding.deadline,
            )?;
            if lease.owner != binding.call.owner
                || lease.target != binding.target
                || lease.epoch != binding.epoch
                || lease.fence == 0
                || lease.expires > binding.deadline
            {
                self.leases.release_quiesced(&lease)?;
                return Err(ReasonCode::LeaseInvalid);
            }
            Some(lease)
        } else {
            None
        };
        receipt.lease_fencing_token = lease.as_ref().map(|lease| lease.fence);
        receipt.approval_ref = Some(grant.to_owned());
        let intent = IncompleteDispatch {
            intent: receipt.clone(),
            lease: lease.clone(),
        };
        if let Err(reason) = self.journal.reserve(&intent) {
            if let Some(lease) = &lease {
                self.leases.release_quiesced(lease)?;
            }
            return Err(reason);
        }
        state.active = Some(ActiveCall {
            intent,
            cancellation,
            entered: false,
            observation_grant,
            driver,
        });
        Ok((token, lease))
    }

    fn resolve_observation(
        &self,
        state: &State,
        request: &CallRequest,
    ) -> Result<Option<u64>, ReasonCode> {
        let Some(snapshot) = observation_snapshot(state, request)? else {
            return Ok(None);
        };
        if !self.authority.verify(&snapshot.grant, &snapshot.binding) {
            return Err(ReasonCode::PermissionDenied);
        }
        let Some(element) = request.action.element() else {
            return Ok(None);
        };
        let index = element
            .strip_prefix("@e")
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|index| element == format!("@e{index}"))
            .and_then(|index| index.checked_sub(1))
            .ok_or(ReasonCode::StaleElementRef)?;
        snapshot
            .tokens
            .get(index)
            .copied()
            .map(Some)
            .ok_or(ReasonCode::StaleElementRef)
    }

    fn current(
        &self,
        state: &State,
        prepared: &PreparedCall,
        grant: &str,
        cancellation: &Cancellation,
    ) -> Result<(), ReasonCode> {
        let binding = &prepared.binding;
        self.check_admission(state, &binding.call.owner, &binding.target)?;
        if binding.core_instance != self.instance || binding.epoch != self.emergency.epoch() {
            return Err(ReasonCode::Stopped);
        }
        if binding.deadline <= Instant::now() {
            return Err(ReasonCode::Expired);
        }
        if binding.policy_revision != state.policy_revision
            || binding.preflight_revision != state.preflight_revision
        {
            return Err(ReasonCode::PolicyChanged);
        }
        if cancellation.cancelled() {
            return Err(ReasonCode::Cancelled);
        }
        self.check_preflight(state, prepared.route, binding.action)?;
        if grant.is_empty() || grant.len() > 256 || !self.authority.verify(grant, binding) {
            return Err(ReasonCode::PermissionDenied);
        }
        Ok(())
    }

    fn check_admission(
        &self,
        state: &State,
        owner: &Owner,
        target: &WindowStamp,
    ) -> Result<(), ReasonCode> {
        if state.quarantined {
            return Err(ReasonCode::Quarantined);
        }
        if self.emergency.stopped() {
            return Err(ReasonCode::Stopped);
        }
        if !state.trusted_interactive_desktop
            || !state.hotkey_registered
            || owner.bot.is_empty()
            || owner.run.is_empty()
        {
            return Err(ReasonCode::UntrustedHost);
        }
        crate::policy::check_binding(&state.policy, owner, target)?;
        if state.progress.get(owner).is_some_and(StallState::stalled) {
            return Err(ReasonCode::ExecutionStalled);
        }
        Ok(())
    }

    fn check_preflight(
        &self,
        state: &State,
        route: Route,
        action: ActionKind,
    ) -> Result<(), ReasonCode> {
        if route == Route::OsAccessibility && !state.preflight.allows(action) {
            return Err(ReasonCode::TccUnavailable);
        }
        Ok(())
    }

    fn adapter(
        &self,
        route: Route,
        target: &WindowStamp,
    ) -> Result<Arc<dyn DesktopOsDriver>, ReasonCode> {
        match route {
            Route::OsAccessibility => self
                .native
                .clone()
                .filter(|driver| driver.ready())
                .ok_or(ReasonCode::HelperDetached),
            Route::BrowserCdp => {
                let driver = self
                    .browser
                    .as_ref()
                    .ok_or(ReasonCode::BrowserUnavailable)?
                    .resolve(target)?;
                if !driver.ready() {
                    return Err(ReasonCode::BrowserUnavailable);
                }
                Ok(driver)
            }
        }
    }

    fn identify(
        &self,
        driver: &dyn DesktopOsDriver,
        binding: &CallBinding,
    ) -> Result<(), ReasonCode> {
        let facts = driver.identify(&binding.target, binding.deadline)?;
        if binding.target != facts.stamp {
            return Err(ReasonCode::StaleTarget);
        }
        SensitiveSurfaceGuard::check_surface(facts.safety)
    }

    fn finish(
        &self,
        prepared: PreparedCall,
        grant: &str,
        cancellation: Cancellation,
        mut receipt: ActionReceipt,
        finished: Finished,
    ) -> CallResult {
        let mut state = self.state.lock().unwrap();
        let binding = &prepared.binding;
        let owns_slot = state
            .active
            .as_ref()
            .is_some_and(|active| active.intent.intent.call == binding.call);
        if !owns_slot {
            return match self.journal.settled(&binding.call) {
                Ok(Some(original)) => CallResult::retained(original),
                _ => {
                    unknown(&mut receipt);
                    CallResult::retained(receipt)
                }
            };
        }
        let fresh = finished.identity_ok
            && self
                .current(&state, &prepared, grant, &cancellation)
                .is_ok();
        receipt.dispatch_unknown = false;
        receipt.quiesced = !finished.entered
            || !binding.action.writes()
            || matches!(&finished.result, Ok(Completed::Write(result)) if result.completion == DriverCompletion::Quiesced);
        let mut observation = None;
        let mut progress = ProgressDecision::Continue;
        match finished.result {
            Ok(Completed::Read(read)) if fresh => {
                if binding.action == ActionKind::CaptureWindow && read.frame.is_none() {
                    receipt.reason_code = ReasonCode::MaskUnproven;
                } else if let Some(revision) = state.sequence.checked_add(1) {
                    state.sequence = revision;
                    let preview = read.frame.map(Arc::new);
                    receipt.outcome = Outcome::Confirmed;
                    receipt.reason_code = ReasonCode::Observed;
                    receipt.redacted_preview = preview.as_ref().map(|_| revision);
                    let tree = UntrustedScreenContent::new(
                        binding.call.id.clone(),
                        binding.target.generation,
                        revision,
                        read.tree.lines,
                        read.tree.truncated,
                    );
                    observation = Some(Observation {
                        revision,
                        tree,
                        preview: preview.clone(),
                    });
                    state.snapshots.insert(
                        binding.call.owner.clone(),
                        Snapshot {
                            target: binding.target.clone(),
                            revision,
                            tokens: read.tree.tokens,
                            media: preview,
                            handed_off: false,
                            binding: binding.clone(),
                            grant: grant.to_owned(),
                        },
                    );
                }
            }
            Ok(Completed::Write(write)) if fresh && receipt.quiesced => {
                match write.effect {
                    Effect::VerifiedChange(hash) => {
                        receipt.outcome = Outcome::Confirmed;
                        receipt.reason_code = ReasonCode::ChangeVerified;
                        receipt.observed_change_hash = Some(hash);
                    }
                    Effect::VerifiedUnchanged => {
                        receipt.outcome = Outcome::SuspectedNoop;
                        receipt.reason_code = ReasonCode::Unchanged;
                    }
                    Effect::Acknowledged => {
                        receipt.outcome = Outcome::Unverifiable;
                        receipt.reason_code = ReasonCode::EffectNotVerified;
                    }
                    Effect::Unknown => unknown(&mut receipt),
                }
                let stable_target = sha256(
                    &serde_json::to_vec(&(
                        &binding.target.device,
                        &binding.target.login_session,
                        &binding.target.app.bundle_id,
                        binding.target.app.executable_sha256,
                        binding.target.window,
                    ))
                    .expect("serialize stable target"),
                );
                progress = state
                    .progress
                    .entry(binding.call.owner.clone())
                    .or_default()
                    .settle(
                        stable_target,
                        binding.action,
                        stable_intent(&prepared.request.action),
                        &write.effect,
                    );
            }
            Err(reason) if !finished.entered || !binding.action.writes() => {
                receipt.reason_code = reason
            }
            _ if finished.entered && binding.action.writes() => unknown(&mut receipt),
            _ => receipt.reason_code = ReasonCode::StaleTarget,
        }

        let result = self.journal.settle_once(receipt.clone());
        if receipt.quiesced
            && let Ok(original) = &result
            && self.cleanup_slot(&mut state).is_ok()
        {
            let original = original.clone();
            if original == receipt {
                return CallResult {
                    receipt: original,
                    observation,
                    progress,
                };
            }
            state.snapshots.remove(&binding.call.owner);
            return CallResult::retained(original);
        }
        state.snapshots.clear();
        state.quarantined = true;
        state.cleaned_epoch = None;
        self.emergency.trip();
        CallResult::retained(result.unwrap_or_else(|_| {
            receipt.reason_code = ReasonCode::JournalUnavailable;
            if finished.entered && binding.action.writes() {
                unknown(&mut receipt);
            }
            receipt
        }))
    }

    fn cleanup_slot(&self, state: &mut State) -> Result<(), ReasonCode> {
        if let Some(active) = &state.active {
            self.cleanup(&active.intent)?;
        }
        state.active = None;
        Ok(())
    }

    fn cleanup(&self, intent: &IncompleteDispatch) -> Result<(), ReasonCode> {
        if let Some(lease) = &intent.lease {
            self.leases.release_quiesced(lease)?;
        }
        self.journal.mark_quiesced(&intent.intent.call)
    }

    /// Host cancellation for a call which has reached the device slot.
    /// Pending calls still use their scoped Cancellation token.
    pub fn cancel_call(&self, call: &CallId) -> Option<StopReceipt> {
        let state = self.state.lock().unwrap();
        let active = state
            .active
            .as_ref()
            .filter(|active| &active.intent.intent.call == call)?;
        active.cancellation.cancel();
        drop(state);
        Some(self.emergency_stop())
    }

    /// Shared entry for global hotkey and status bar. Gate closes before
    /// waiting on adapter cleanup. A missing stop proof keeps the lease held.
    pub fn emergency_stop(&self) -> StopReceipt {
        let start = Instant::now();
        let epoch = self.emergency.trip();
        self.settle_stop(start, epoch)
    }

    /// Close the input gate synchronously. Journal IO and cleanup may take
    /// longer than the stop budget, in which case the caller observes pending.
    pub fn emergency_stop_bounded(self: &Arc<Self>) -> StopReceipt {
        let start = Instant::now();
        let epoch = self.emergency.trip();
        let host = Arc::clone(self);
        let (send, receive) = mpsc::sync_channel(1);
        let worker = std::thread::Builder::new()
            .name("computer-use-drain".into())
            .spawn(move || {
                let _ = send.send(host.settle_stop(start, epoch));
            });
        let deadline = start + Duration::from_millis(90);
        if worker.is_ok()
            && let Ok(receipt) =
                receive.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            return receipt;
        }
        StopReceipt {
            epoch,
            quiesced: false,
            elapsed: start.elapsed(),
        }
    }

    fn settle_stop(&self, start: Instant, epoch: u64) -> StopReceipt {
        let Ok(_stop) = self.stop_lock.try_lock() else {
            return StopReceipt {
                epoch,
                elapsed: start.elapsed(),
                quiesced: false,
            };
        };
        let driver = {
            let mut state = self.state.lock().unwrap();
            state.snapshots.clear();
            state.cleaned_epoch = None;
            let active = state.active.as_ref();
            if let Some(active) = active {
                active.cancellation.cancel();
                let mut receipt = active.intent.intent.clone();
                if active.entered && receipt.dispatch_unknown {
                    unknown(&mut receipt);
                } else {
                    receipt.outcome = Outcome::Refused;
                    receipt.reason_code = ReasonCode::Stopped;
                    receipt.dispatch_unknown = false;
                }
                receipt.quiesced = false;
                if self.journal.settle_once(receipt).is_err() {
                    state.quarantined = true;
                }
            }
            state
                .active
                .as_ref()
                .map(|active| Arc::clone(&active.driver))
        };
        let deadline = start + STOP_BUDGET;
        let stopped = driver.is_none_or(|driver| stop_adapter(driver, epoch, deadline));
        let mut state = self.state.lock().unwrap();
        // An orphan left by an earlier Core generation needs independent
        // host reconciliation. An empty slot is not proof of its cleanup.
        if stopped
            && state.active.is_some()
            && self.journal.unclean().is_ok_and(|unclean| {
                unclean.iter().all(|entry| {
                    self.journal
                        .settled(&entry.intent.call)
                        .is_ok_and(|receipt| receipt.is_some())
                })
            })
            && self.cleanup_slot(&mut state).is_ok()
        {
            state.quarantined = false;
        }
        let quiesced = stopped && !state.quarantined && state.active.is_none();
        state.quarantined = !quiesced;
        state.cleaned_epoch = quiesced.then_some(epoch);
        StopReceipt {
            epoch,
            elapsed: start.elapsed(),
            quiesced,
        }
    }

    /// The enclosing Desktop supervisor supplies independent quiescence
    /// proof for each orphan. Process exit alone does not satisfy it.
    pub fn reconcile_cleanup(
        &self,
        mut prove: impl FnMut(&IncompleteDispatch) -> DriverCompletion,
    ) -> Result<(), ReasonCode> {
        let _stop = self
            .stop_lock
            .try_lock()
            .map_err(|_| ReasonCode::Quarantined)?;
        if !self.emergency.stopped() {
            return Err(ReasonCode::PermissionDenied);
        }
        let epoch = self.emergency.epoch();
        let unclean = self.journal.unclean()?;
        let mut state = self.state.lock().unwrap();
        if !state.quarantined {
            return Err(ReasonCode::PermissionDenied);
        }
        for entry in unclean {
            drop(state);
            if prove(&entry) != DriverCompletion::Quiesced {
                return Err(ReasonCode::Quarantined);
            }
            let mut receipt = entry.intent.clone();
            unknown(&mut receipt);
            self.journal.settle_once(receipt)?;
            self.cleanup(&entry)?;
            state = self.state.lock().unwrap();
            if state
                .active
                .as_ref()
                .is_some_and(|active| active.intent.intent.call == entry.intent.call)
            {
                state.active = None;
            }
        }
        if state.active.is_some() || self.leases.cleanup_pending()? {
            return Err(ReasonCode::Quarantined);
        }
        state.quarantined = false;
        state.cleaned_epoch = Some(epoch);
        Ok(())
    }

    pub fn user_rearm(&self) -> Result<(), ReasonCode> {
        let _stop = self
            .stop_lock
            .try_lock()
            .map_err(|_| ReasonCode::Quarantined)?;
        let state = self.state.lock().unwrap();
        if !state.trusted_interactive_desktop || !state.hotkey_registered {
            return Err(ReasonCode::UntrustedHost);
        }
        let Some(epoch) = state.cleaned_epoch.filter(|_| !state.quarantined) else {
            return Err(ReasonCode::Quarantined);
        };
        if !self.emergency.rearm(epoch) {
            return Err(ReasonCode::Stopped);
        }
        Ok(())
    }

    pub fn take_visual(
        &self,
        owner: &Owner,
        revision: u64,
        wire: ImageWire,
        deadline: Instant,
    ) -> Result<Option<VisualHandoff>, ReasonCode> {
        let (binding, route) = {
            let state = self.state.lock().unwrap();
            let snapshot = state
                .snapshots
                .get(owner)
                .filter(|snapshot| snapshot.revision == revision)
                .ok_or(ReasonCode::StaleObservation)?;
            (snapshot.binding.clone(), route(&snapshot.target)?)
        };
        if wire == ImageWire::TextOnly {
            return Ok(None);
        }
        let driver = self.adapter(route, &binding.target)?;
        let mut check = binding.clone();
        check.deadline = deadline.min(binding.deadline);
        self.identify(driver.as_ref(), &check)?;
        let mut state = self.state.lock().unwrap();
        self.check_admission(&state, owner, &binding.target)?;
        self.check_preflight(&state, route, ActionKind::CaptureWindow)?;
        if check.deadline <= Instant::now() || self.emergency.epoch() != binding.epoch {
            return Err(ReasonCode::StaleObservation);
        }
        let snapshot = state
            .snapshots
            .get_mut(owner)
            .filter(|snapshot| snapshot.revision == revision)
            .ok_or(ReasonCode::StaleObservation)?;
        if !self.authority.verify(&snapshot.grant, &binding) {
            return Err(ReasonCode::PermissionDenied);
        }
        if snapshot.handed_off {
            return Ok(None);
        }
        snapshot.handed_off = true;
        Ok(snapshot.media.as_ref().map(|frame| VisualHandoff {
            original_call: binding.call,
            wire,
            frame: Arc::clone(frame),
        }))
    }
}

struct Finished {
    entered: bool,
    identity_ok: bool,
    result: Result<Completed, ReasonCode>,
}

enum Completed {
    Read(DriverObservation),
    Write(DispatchResult),
}

fn route(target: &WindowStamp) -> Result<Route, ReasonCode> {
    match target.surface {
        Surface::Native => Ok(Route::OsAccessibility),
        Surface::Browser | Surface::Electron | Surface::WebView => Ok(Route::BrowserCdp),
        Surface::Ambiguous => Err(ReasonCode::BrowserUnavailable),
    }
}

fn observation_snapshot<'a>(
    state: &'a State,
    request: &CallRequest,
) -> Result<Option<&'a Snapshot>, ReasonCode> {
    let coordinate = match request.action {
        DesktopAction::ClickCoord { frame, .. } => Some(frame),
        _ => None,
    };
    if let Some(frame) = coordinate
        && request.observation_revision != Some(frame)
    {
        return Err(ReasonCode::StaleObservation);
    }
    if request.action.element().is_none() && coordinate.is_none() {
        return Ok(None);
    }
    state
        .snapshots
        .get(&request.call.owner)
        .filter(|snapshot| {
            request.observation_revision == Some(snapshot.revision)
                && snapshot.target == request.target
                && snapshot.binding.deadline > Instant::now()
                && (coordinate.is_none() || snapshot.media.is_some())
        })
        .map(Some)
        .ok_or(ReasonCode::StaleObservation)
}

fn new_receipt(prepared: &PreparedCall) -> ActionReceipt {
    let binding = &prepared.binding;
    ActionReceipt {
        call: binding.call.clone(),
        outcome: Outcome::Refused,
        reason_code: ReasonCode::InvalidAction,
        epoch: binding.epoch,
        lease_fencing_token: None,
        redacted_preview: None,
        observed_change_hash: None,
        dispatch_unknown: binding.action.writes(),
        quiesced: true,
        route: prepared.route,
        delivery: binding.delivery,
        approval_ref: None,
    }
}

impl ActionReceipt {
    fn refuse(mut self, reason: ReasonCode) -> CallResult {
        self.reason_code = reason;
        self.dispatch_unknown = false;
        CallResult::retained(self)
    }
}

fn unknown(receipt: &mut ActionReceipt) {
    receipt.outcome = Outcome::Unverifiable;
    receipt.reason_code = ReasonCode::DispatchUnknown;
    receipt.dispatch_unknown = true;
    receipt.observed_change_hash = None;
    receipt.redacted_preview = None;
}

fn stable_intent(action: &DesktopAction) -> Sha256Digest {
    // Driver refs and frame/point jitter are intentionally excluded. Semantic
    // effect hashes are the only source of successful progress.
    match action {
        DesktopAction::TypeText { text, .. } => sha256(text.as_bytes()),
        DesktopAction::PressKey { key, .. } => sha256(&[*key as u8]),
        DesktopAction::Scroll { lines, .. } => sha256(&lines.signum().to_le_bytes()),
        _ => [0; 32],
    }
}

fn stop_adapter(driver: Arc<dyn DesktopOsDriver>, epoch: u64, deadline: Instant) -> bool {
    let (send, recv) = mpsc::sync_channel(1);
    let stopping = Arc::clone(&driver);
    let claimed_close = Arc::new(AtomicBool::new(false));
    let worker_close = Arc::clone(&claimed_close);
    let worker = std::thread::Builder::new()
        .name("computer-use-stop".into())
        .spawn(move || {
            let proof = stopping.stop(epoch, deadline);
            let quiesced = proof == DriverCompletion::Quiesced && Instant::now() < deadline;
            let _ = send.send(quiesced);
            if !quiesced && !worker_close.swap(true, Ordering::AcqRel) {
                stopping.close();
            }
        });
    let quiesced = worker.is_ok()
        && matches!(
            recv.recv_timeout(deadline.saturating_duration_since(Instant::now())),
            Ok(true)
        );
    if !quiesced && !claimed_close.swap(true, Ordering::AcqRel) {
        let _ = std::thread::Builder::new()
            .name("computer-use-close".into())
            .spawn(move || driver.close());
    }
    quiesced
}
