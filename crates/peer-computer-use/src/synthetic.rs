//! Deterministic, offline test adapters. Never use them for production projection.

use crate::*;
use std::{
    collections::HashMap,
    sync::{Condvar, Mutex},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Counters {
    pub probes: usize,
    pub prompts: usize,
    pub identities: usize,
    pub labels_read: usize,
    pub sensitive_values_read: usize,
    pub captures: usize,
    pub inputs: usize,
    pub activations: usize,
    pub key_ups: usize,
    pub button_ups: usize,
    pub old_epoch_inputs: usize,
    pub closes: usize,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Pause {
    #[default]
    None,
    BeforeDispatch,
    AfterDispatch,
}

pub struct FixtureWindow {
    pub facts: WindowFacts,
    pub layout: ScreenLayout,
    pub layout_after: Option<ScreenLayout>,
    pub labels: HashMap<u64, String>,
    pub pixels: Vec<u8>,
    pub focus_token: Option<u64>,
}

pub struct SyntheticDesktopDriver {
    state: Mutex<State>,
    changed: Condvar,
}

struct State {
    window: FixtureWindow,
    counters: Counters,
    preflight: Preflight,
    ready: bool,
    effect: Effect,
    mode: Pause,
    paused: bool,
    wait_for_stop: bool,
    hang_on_stop: bool,
    stopped_epoch: u64,
    input_down: bool,
}

impl SyntheticDesktopDriver {
    pub fn new(window: FixtureWindow) -> Self {
        Self {
            state: Mutex::new(State {
                window,
                counters: Counters::default(),
                preflight: Preflight {
                    accessibility: ProbeFact::Granted,
                    screen_capture: ProbeFact::Granted,
                },
                ready: true,
                effect: Effect::Acknowledged,
                mode: Pause::None,
                paused: false,
                wait_for_stop: false,
                hang_on_stop: false,
                stopped_epoch: 0,
                input_down: false,
            }),
            changed: Condvar::new(),
        }
    }

    pub fn counters(&self) -> Counters {
        self.state.lock().unwrap().counters
    }

    pub fn set_preflight(&self, preflight: Preflight) {
        self.state.lock().unwrap().preflight = preflight;
    }

    pub fn set_effect(&self, effect: Effect) {
        self.state.lock().unwrap().effect = effect;
    }

    pub fn set_ready(&self, ready: bool) {
        self.state.lock().unwrap().ready = ready;
    }

    pub fn mutate_window(&self, f: impl FnOnce(&mut FixtureWindow)) {
        f(&mut self.state.lock().unwrap().window);
    }

    pub fn pause_at(&self, phase: Pause, hang_on_stop: bool) {
        let mut state = self.state.lock().unwrap();
        state.mode = phase;
        state.wait_for_stop = phase != Pause::None;
        state.hang_on_stop = hang_on_stop;
    }

    pub fn wait_paused(&self, timeout: Duration) -> bool {
        let state = self.state.lock().unwrap();
        let (state, _) = self
            .changed
            .wait_timeout_while(state, timeout, |state| !state.paused)
            .unwrap();
        state.paused
    }

    pub fn resume(&self) {
        let mut state = self.state.lock().unwrap();
        state.wait_for_stop = false;
        self.changed.notify_all();
    }

    fn pause<'a>(
        &self,
        mut state: std::sync::MutexGuard<'a, State>,
        phase: Pause,
        deadline: Instant,
    ) -> std::sync::MutexGuard<'a, State> {
        if state.mode != phase {
            return state;
        }
        state.paused = true;
        self.changed.notify_all();
        let timeout = deadline.saturating_duration_since(Instant::now());
        let (mut state, _) = self
            .changed
            .wait_timeout_while(state, timeout, |state| state.wait_for_stop)
            .unwrap();
        state.paused = false;
        state
    }
}

impl DesktopOsDriver for SyntheticDesktopDriver {
    fn ready(&self) -> bool {
        self.state.lock().unwrap().ready
    }

    fn probe(&self, deadline: Instant) -> Result<Preflight, ReasonCode> {
        let mut state = self.state.lock().unwrap();
        if Instant::now() >= deadline {
            return Err(ReasonCode::Expired);
        }
        state.counters.probes += 1;
        Ok(state.preflight)
    }

    fn identify(
        &self,
        _target: &WindowStamp,
        deadline: Instant,
    ) -> Result<WindowFacts, ReasonCode> {
        let mut state = self.state.lock().unwrap();
        if !state.ready {
            return Err(ReasonCode::HelperDetached);
        }
        if Instant::now() >= deadline {
            return Err(ReasonCode::Expired);
        }
        state.counters.identities += 1;
        Ok(WindowFacts {
            stamp: state.window.facts.stamp.clone(),
            safety: state.window.facts.safety,
        })
    }

    fn supports(&self, _action: ActionKind, _delivery: DeliveryMode) -> bool {
        true
    }

    fn observe(
        &self,
        primitive: &Primitive<'_>,
        guard: &mut dyn FnMut() -> Result<(), ReasonCode>,
    ) -> Result<DriverObservation, ReasonCode> {
        let mut state = self.state.lock().unwrap();
        verify_target(&state, primitive)?;
        guard()?;
        let State {
            window, counters, ..
        } = &mut *state;
        let tree = window.layout.filtered_tree(|element| {
            if element.sensitive() {
                counters.sensitive_values_read += 1;
                return Err(ReasonCode::SensitiveElement);
            }
            counters.labels_read += 1;
            Ok(window
                .labels
                .get(&element.token)
                .cloned()
                .unwrap_or_default())
        })?;
        let frame = if primitive.action.kind() == ActionKind::CaptureWindow {
            counters.captures += 1;
            Some(WindowMaskRedactor::redact(
                &window.layout,
                window.layout_after.as_ref().unwrap_or(&window.layout),
                window.pixels.clone(),
            )?)
        } else {
            None
        };
        Ok(DriverObservation { tree, frame })
    }

    fn dispatch(
        &self,
        primitive: &Primitive<'_>,
        guard: &mut dyn FnMut() -> Result<(), ReasonCode>,
    ) -> Result<DispatchResult, ReasonCode> {
        let mut state = self.pause(
            self.state.lock().unwrap(),
            Pause::BeforeDispatch,
            primitive.deadline,
        );
        verify_target(&state, primitive)?;
        let window = &state.window;
        match primitive.action {
            DesktopAction::ClickCoord { x, y, .. } if !window.layout.safe_point(*x, *y) => {
                return Err(ReasonCode::SensitiveElement);
            }
            DesktopAction::TypeText { .. } | DesktopAction::PressKey { .. }
                if primitive.element_token != window.focus_token =>
            {
                return Err(ReasonCode::SensitiveElement);
            }
            DesktopAction::ActivateForeground
                if primitive.delivery != DeliveryMode::Foreground || primitive.fence.is_none() =>
            {
                return Err(ReasonCode::LeaseInvalid);
            }
            _ => {}
        }
        if primitive
            .element_token
            .is_some_and(|token| !window.layout.admits(token))
        {
            return Err(ReasonCode::SensitiveElement);
        }
        guard()?;
        if primitive.epoch < state.stopped_epoch {
            state.counters.old_epoch_inputs += 1;
            return Err(ReasonCode::Stopped);
        }
        state.counters.inputs += 1;
        state.counters.activations +=
            usize::from(primitive.action.kind() == ActionKind::ActivateForeground);
        state.input_down = state.mode == Pause::AfterDispatch;
        state = self.pause(state, Pause::AfterDispatch, primitive.deadline);
        if primitive.epoch < state.stopped_epoch || !state.ready {
            return Ok(DispatchResult {
                effect: Effect::Unknown,
                completion: if state.input_down {
                    DriverCompletion::Unconfirmed
                } else {
                    DriverCompletion::Quiesced
                },
            });
        }
        state.input_down = false;
        Ok(DispatchResult {
            effect: state.effect.clone(),
            completion: DriverCompletion::Quiesced,
        })
    }

    fn stop(&self, epoch: u64, _deadline: Instant) -> DriverCompletion {
        let mut state = self.state.lock().unwrap();
        state.stopped_epoch = state.stopped_epoch.max(epoch);
        if state.hang_on_stop {
            // A wedged stop must outlive the host deadline. Release it only
            // when the host closes the adapter, regardless of scheduling.
            drop(self.changed.wait_while(state, |state| state.ready).unwrap());
            return DriverCompletion::Unconfirmed;
        }
        if state.input_down {
            state.input_down = false;
            state.counters.key_ups += 1;
            state.counters.button_ups += 1;
        }
        state.wait_for_stop = false;
        self.changed.notify_all();
        DriverCompletion::Quiesced
    }

    fn close(&self) {
        let mut state = self.state.lock().unwrap();
        state.counters.closes += 1;
        state.ready = false;
        state.wait_for_stop = false;
        self.changed.notify_all();
    }
}

fn verify_target(state: &State, primitive: &Primitive<'_>) -> Result<(), ReasonCode> {
    if !state.ready {
        return Err(ReasonCode::HelperDetached);
    }
    if primitive.epoch < state.stopped_epoch {
        return Err(ReasonCode::Stopped);
    }
    if Instant::now() >= primitive.deadline {
        return Err(ReasonCode::Expired);
    }
    if &state.window.facts.stamp != primitive.target
        || state.window.layout.geometry != primitive.target.geometry
    {
        return Err(ReasonCode::StaleTarget);
    }
    SensitiveSurfaceGuard::check_surface(state.window.facts.safety)
}

#[derive(Default)]
pub struct MemoryJournal(Mutex<HashMap<CallId, Entry>>);

struct Entry {
    intent: IncompleteDispatch,
    receipt: Option<ActionReceipt>,
    clean: bool,
    reconciled: bool,
}

impl MemoryJournal {
    pub fn settlements(&self) -> usize {
        self.0
            .lock()
            .unwrap()
            .values()
            .filter(|entry| entry.receipt.is_some())
            .count()
    }

    /// Synthetic authority for user reconciliation. History is retained.
    pub fn reconcile(&self, call: &CallId) {
        if let Some(entry) = self.0.lock().unwrap().get_mut(call)
            && entry.clean
            && entry
                .receipt
                .as_ref()
                .is_some_and(|receipt| receipt.dispatch_unknown)
        {
            entry.reconciled = true;
        }
    }
}

impl DispatchJournal for MemoryJournal {
    fn reserve(&self, intent: &IncompleteDispatch) -> Result<(), ReasonCode> {
        let mut records = self.0.lock().unwrap();
        match records.entry(intent.intent.call.clone()) {
            std::collections::hash_map::Entry::Occupied(_) => Err(ReasonCode::AlreadyAdmitted),
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(Entry {
                    intent: intent.clone(),
                    receipt: None,
                    clean: false,
                    reconciled: false,
                });
                Ok(())
            }
        }
    }

    fn settled(&self, call: &CallId) -> Result<Option<ActionReceipt>, ReasonCode> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .get(call)
            .and_then(|entry| entry.receipt.clone()))
    }

    fn settle_once(&self, receipt: ActionReceipt) -> Result<ActionReceipt, ReasonCode> {
        let mut records = self.0.lock().unwrap();
        let entry = records
            .get_mut(&receipt.call)
            .ok_or(ReasonCode::JournalUnavailable)?;
        Ok(entry.receipt.get_or_insert(receipt).clone())
    }

    fn unclean(&self) -> Result<Vec<IncompleteDispatch>, ReasonCode> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .values()
            .filter(|entry| !entry.clean)
            .map(|entry| entry.intent.clone())
            .collect())
    }

    fn mark_quiesced(&self, call: &CallId) -> Result<(), ReasonCode> {
        let mut records = self.0.lock().unwrap();
        let entry = records
            .get_mut(call)
            .ok_or(ReasonCode::JournalUnavailable)?;
        entry.clean = true;
        Ok(())
    }

    fn unresolved(&self, owner: &Owner) -> Result<bool, ReasonCode> {
        Ok(self.0.lock().unwrap().iter().any(|(call, entry)| {
            &call.owner == owner
                && !entry.reconciled
                && entry
                    .receipt
                    .as_ref()
                    .is_some_and(|receipt| receipt.dispatch_unknown)
        }))
    }
}

#[derive(Default)]
pub struct ForegroundLeaseGate(Mutex<LeaseSlot>);

#[derive(Default)]
struct LeaseSlot {
    last_fence: u64,
    current: Option<(ForegroundLease, LeaseState)>,
}

impl ForegroundLeaseGate {
    /// Synthetic lease-store adapter for the standalone control plane.
    pub fn set_draining(&self, lease: &ForegroundLease) {
        if let Some((current, state)) = self.0.lock().unwrap().current.as_mut()
            && current == lease
        {
            *state = LeaseState::Draining;
        }
    }

    pub fn current(&self) -> Option<ForegroundLease> {
        self.0
            .lock()
            .unwrap()
            .current
            .as_ref()
            .map(|(lease, _)| lease.clone())
    }
}

impl ForegroundLeases for ForegroundLeaseGate {
    fn acquire(
        &self,
        owner: &Owner,
        target: &WindowStamp,
        epoch: u64,
        expires: Instant,
    ) -> Result<ForegroundLease, ReasonCode> {
        let now = Instant::now();
        if expires <= now {
            return Err(ReasonCode::LeaseInvalid);
        }
        let mut slot = self.0.lock().unwrap();
        if slot.current.is_some() {
            return Err(ReasonCode::ForegroundBusy);
        }
        let next = slot
            .last_fence
            .checked_add(1)
            .ok_or(ReasonCode::LeaseInvalid)?;
        slot.last_fence = next;
        let lease = ForegroundLease {
            id: next.to_string(),
            fence: next,
            epoch,
            owner: owner.clone(),
            target: target.clone(),
            expires: expires.min(now + Duration::from_secs(10)),
        };
        slot.current = Some((lease.clone(), LeaseState::Active));
        Ok(lease)
    }

    fn check(&self, lease: &ForegroundLease, now: Instant) -> Result<(), ReasonCode> {
        let slot = self.0.lock().unwrap();
        if lease.expires <= now
            || slot.current.as_ref() != Some(&(lease.clone(), LeaseState::Active))
        {
            return Err(ReasonCode::LeaseInvalid);
        }
        Ok(())
    }

    fn release_quiesced(&self, lease: &ForegroundLease) -> Result<(), ReasonCode> {
        let mut slot = self.0.lock().unwrap();
        if slot
            .current
            .as_ref()
            .is_some_and(|(current, _)| current == lease)
        {
            slot.current = None;
        }
        Ok(())
    }
}
