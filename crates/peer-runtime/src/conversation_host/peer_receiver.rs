//! Bind only after the native claim is published, before the initial append.
//! This observes the local execution, not model delivery or a follow-up grant.
use super::*;

impl NativeConversationRuntime {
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
            || options.resume_from.is_some()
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
