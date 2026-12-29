//! Tray operations are not admission or launch authority. Only a new,
//! committed resume may return a single claim to the existing Host.
use super::*;
use peer_contract::delivery_receipt::{TrayAction, TrayChange, TrayKey, TrayReceipt};
use peer_contract::worker_delivery::WorkerDeliveryTargetKind as Target;
use peer_store::matter::v11::WorkerDeliveryRow;

impl SessionSupervisor {
    pub fn read_tray_change(&self, key: &TrayKey) -> Stored<Option<TrayReceipt>> {
        worker_store(&self.data_home).require(
            &key.workspace_id,
            MatterQuery::original_tray_change(key.clone()),
        )
    }

    pub fn submit_tray_change<G>(
        &self,
        req: &TrayChange,
        epoch: &str,
        sender: impl FnOnce() -> Option<G>,
    ) -> Stored<(TrayReceipt, Option<WorkerDeliveryRow>)> {
        let home = &self.data_home;
        let key = &req.key;
        let ws = &key.workspace_id;
        if !req.valid()
            || !self.uses_scoped_queue(key.target_kind)
                .map_err(|_| E::SessionOwned)?
        {
            return Err(E::SessionOwned);
        }
        if let Some(answer) = self.read_tray_change(key)? {
            return if answer.original == *req {
                Ok((answer, None))
            } else {
                Err(E::OperationConflict)
            };
        }
        let store = worker_store(home);
        if key.target_kind == Target::MainChat || req.active_turn_id.is_none() {
            if key.action == TrayAction::ResumeQueue && key.target_kind != Target::MainChat {
                return Err(E::SessionOwned);
            }
            return store.change_tray(req, epoch, || {
                let (bot, _, profile) =
                    crate::BotProfileStore::new(home).try_hold_worker_registration(ws)?;
                if bot != key.registration_id {
                    return None;
                }
                Some((profile, sender()?))
            });
        }
        let episode = self
            .followup_episode(&key.target_id, req.epoch)
            .ok_or(E::SessionOwned)?;
        let observed = episode.peer_receiver(self, ws).ok_or(E::SessionOwned)?;
        if Some(&observed.execution.stream_id) != req.active_turn_id.as_ref() {
            return Err(E::SessionOwned);
        }
        store.change_tray(req, epoch, || {
            Some((episode.try_hold_policy(home, ws, true)?, sender()?))
        })
    }
}
