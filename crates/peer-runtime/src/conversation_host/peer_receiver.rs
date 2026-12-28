//! Bind only after the native claim is published, before the initial append.
//! This observes the local execution, not model delivery or a follow-up grant.
use super::*;

impl NativeConversationRuntime {
    pub fn with_claimed_turn(mut self, turn: peer_store::matter::v10::StartedTurn) -> Self {
        self.claimed_turn = Some(turn.previous().clone());
        self
    }
    pub fn with_standalone_turn(mut self, turn: &peer_store::matter::v10::StandaloneStart) -> Self {
        self.claimed_turn = turn.previous().cloned();
        self
    }

    pub(super) fn matches_opening_predecessor(&self, options: &ConversationOptions<'_>) -> bool {
        match (&self.claimed_turn, options.resume_from) {
            (None, None) => true,
            (Some(ticket), Some(run)) => run.permits_new_run() && ticket == &json!(run.identity),
            _ => false,
        }
    }

    pub(super) fn bind_peer_receiver(
        &self,
        host: &Host<'_>,
        options: &ConversationOptions<'_>,
        model: &NativeModel,
    ) -> Result<(), HostError> {
        let Some(start) = self.peer_start.as_ref() else {
            return Ok(());
        };
        let lost = HostError("worker_delivery_unconfirmed");
        let (runtime, workspace, matter) = self.worker_runtime.as_ref().ok_or(lost)?;
        let contract = host.delegated_contract.as_ref().ok_or(lost)?;
        if host.surface != ExecutionSurface::DelegatedWork
            || !self.matches_opening_predecessor(options)
            || options.conversation_id != Some(host.identity.conversation_id.as_str())
            || contract.matter_id != *matter
            || runtime.model_provider_id.as_deref() != Some(model.provider_id())
            || runtime.model.as_deref() != Some(model.model_id())
            || runtime.effort.as_deref() != model.reasoning_effort()
            || runtime.fast_mode.unwrap_or(false) != model.fast_mode()
        {
            return Err(lost);
        }
        host.source_current()?;
        let receiver = host
            .attempt
            .as_ref()
            .ok_or(lost)?
            .peer_receiver(&host.run, &host.external)
            .ok_or(lost)?;
        if receiver.observe(&host.store) != Some(&host.identity) {
            return Err(lost);
        }
        start
            .bind_peer_receiver(
                &crate::manifest::RuntimeInstanceStore::new(&self.home),
                workspace,
                contract,
                runtime,
                receiver,
            )
            .map_err(|_| lost)?;

        Ok(())
    }
}

/// Only the active native Host constructs a destination. The sender keeps the
/// body until the recipient has obtained a committed, single-use decision.
pub trait PeerOpening: Send + Sync {
    fn deliver(&self, destination: OpeningDestination<'_, '_>) -> Result<(), HostError>;
}

pub struct OpeningDestination<'a, 'h> {
    host: &'a mut Host<'h>,
    start: &'a crate::manifest::WorkerStart,
    message: &'a mut Value,
}

impl NativeConversationRuntime {
    pub fn with_peer_opening(mut self, opening: impl PeerOpening + 'static) -> Self {
        self.opening = Some(Box::new(opening));
        self
    }

    pub(super) fn receive_peer_opening(
        &self,
        host: &mut Host<'_>,
        message: &mut Value,
    ) -> Result<(), HostError> {
        let lost = HostError("worker_delivery_unconfirmed");
        let source = self.opening.as_ref().ok_or(lost)?;
        let start = self.peer_start.as_ref().ok_or(lost)?;
        source.deliver(OpeningDestination {
            host,
            start,
            message,
        })?;
        if !message["content"].is_string() {
            return Err(lost);
        }
        Ok(())
    }
}

impl OpeningDestination<'_, '_> {
    pub fn identity(&self) -> &ConversationExecutionIdentity {
        &self.host.identity
    }

    pub fn issue<G>(
        &self,
        store: &peer_store::matter::MatterStore,
        workspace: &str,
        original: peer_store::matter::v10::WorkerFollowup,
        prompt: &peer_store::matter::v10::OpeningBody,
        pin: impl Fn() -> Option<G>,
    ) -> Result<peer_store::matter::v10::OpeningIssue, HostError> {
        let lost = HostError("worker_delivery_unconfirmed");
        self.host.source_current()?;
        store
            .issue_peer_opening(
                workspace,
                original,
                &self.host.run,
                self.message["id"].as_str().ok_or(lost)?,
                prompt,
                || Some((pin()?, self.start.try_hold_peer()?)),
            )
            .map_err(|_| lost)
    }

    pub fn issue_standalone<G>(
        &self,
        store: &peer_store::matter::MatterStore,
        workspace: &str,
        start: peer_store::matter::v10::StandaloneStart,
        prompt: &peer_store::matter::v10::OpeningBody,
        pin: impl Fn() -> Option<G>,
    ) -> Result<peer_store::matter::v10::OpeningIssue, HostError> {
        let lost = HostError("worker_delivery_unconfirmed");
        self.host.source_current()?;
        store
            .issue_standalone(
                workspace,
                start,
                &self.host.run,
                self.message["id"].as_str().ok_or(lost)?,
                prompt,
                || Some((pin()?, self.start.try_hold_peer()?)),
            )
            .map_err(|_| lost)
    }

    pub fn consume<G>(
        &self,
        store: &peer_store::matter::MatterStore,
        workspace: &str,
        issue: peer_store::matter::v10::OpeningIssue,
        pin: impl Fn() -> Option<G>,
    ) -> Result<peer_store::matter::v10::OpeningUse, HostError> {
        let lost = HostError("worker_delivery_unconfirmed");
        if self.host.external.is_cancelled() || self.host.owned.is_cancelled() {
            issue
                .return_unused(store, workspace, &self.host.run)
                .map_err(|_| lost)?;
            return Err(HostError("CANCELLED"));
        }
        self.host.source_current()?;
        issue
            .consume(store, workspace, &self.host.run, || {
                Some((pin()?, self.start.try_hold_peer()?))
            })
            .map_err(|_| lost)
    }

    pub fn receive<G>(
        self,
        store: &peer_store::matter::MatterStore,
        workspace: &str,
        consumed: peer_store::matter::v10::OpeningUse,
        prompt: peer_store::matter::v10::OpeningBody,
        pin: impl Fn() -> Option<G>,
    ) -> Result<(), HostError> {
        let lost = HostError("worker_delivery_unconfirmed");
        self.host.source_current()?;
        let hold = || Some((pin()?, self.start.try_hold_peer()?));
        let received = consumed
            .transfer(
                store,
                workspace,
                &self.host.run,
                hold,
                prompt,
                self.host.delegated_contract.as_mut().ok_or(lost)?,
                self.message,
                || self.host.external.is_cancelled() || self.host.owned.is_cancelled(),
            )
            .map_err(|_| lost)?;
        // No actor, catalog or attempt lock across conversation I/O.
        self.host.append(self.message)?;
        let (copies, snapshot) = self.host.store.fold_committed(
            &self.host.identity.conversation_id,
            || 0usize,
            |count, row, _| {
                if row["id"] == self.message["id"] {
                    if row != *self.message {
                        return Err(peer_store::StoreError::VersionChanged);
                    }
                    *count += 1;
                }
                Ok(())
            },
        )?;
        if copies != 1 || snapshot.source_revision != self.host.expected.source_revision {
            return Err(lost);
        }
        self.host.source_current()?;
        #[cfg(feature = "test-fixtures")]
        execution_fixture::at(
            "before_opening_ack",
            &self.host.identity.conversation_id,
            "",
        )?;
        received
            .local_append(store, workspace, &self.host.run, hold)
            .map_err(|_| lost)
    }
}
