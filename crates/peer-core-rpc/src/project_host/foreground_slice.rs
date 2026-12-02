//! A parked approval keeps its turn token and lends only the workspace's
//! foreground permit. The same future must reacquire it before settlement.
use super::{ActiveTurnEntry, ProjectHostRuntime};
use peer_runtime::CancellationToken;
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio::sync::{Mutex as AsyncMutex, Notify, OwnedMutexGuard};
use uuid::Uuid;

tokio::task_local! {
    pub(super) static FOREGROUND_SLICE: Arc<ForegroundSlice>;
}

#[derive(Default)]
pub(super) struct ParkedTurns {
    entries: Mutex<HashMap<(String, String), CancellationToken>>,
    changed: Notify,
}

impl ParkedTurns {
    pub(super) fn cancel_turn(&self, workspace: &str, turn: &str) -> bool {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(workspace.to_owned(), turn.to_owned()))
            .is_some_and(|token| {
                token.cancel();
                true
            })
    }

    pub(super) fn cancel_workspace(&self, workspace: Option<&str>) {
        for ((ws, _), token) in self
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
        {
            if workspace.is_none_or(|scope| ws == scope) {
                token.cancel();
            }
        }
    }

    pub(super) fn contains(&self, workspace: &str) -> bool {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .any(|(ws, _)| ws == workspace)
    }

    pub(super) async fn wait_for_resume(&self, workspace: &str) {
        let resumed = self.changed.notified();
        if self.contains(workspace) {
            resumed.await;
        }
    }

    fn remove(&self, workspace: &str, turn: String) {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(workspace.to_owned(), turn));
        self.changed.notify_waiters();
    }
}

pub(super) struct ForegroundSlice {
    runtime: Arc<ProjectHostRuntime>,
    workspace: String,
    wake_generation: Option<u64>,
    tick_id: Uuid,
    lock: Arc<AsyncMutex<()>>,
    permit: Mutex<Option<OwnedMutexGuard<()>>>,
    parked: Mutex<Option<(String, ActiveTurnEntry)>>,
}

impl ForegroundSlice {
    pub(super) fn new(
        runtime: Arc<ProjectHostRuntime>,
        workspace: &str,
        wake_generation: Option<u64>,
        tick_id: Uuid,
        lock: Arc<AsyncMutex<()>>,
        permit: OwnedMutexGuard<()>,
    ) -> Self {
        Self {
            runtime,
            workspace: workspace.to_owned(),
            wake_generation,
            tick_id,
            lock,
            permit: Mutex::new(Some(permit)),
            parked: Mutex::new(None),
        }
    }

    pub(super) fn park(&self, approval: &Value) {
        let Some(turn) = approval["turnId"].as_str() else {
            return;
        };
        if approval["workspaceId"] != self.workspace {
            return;
        }
        let mut active = self
            .runtime
            .active_turns
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if active
            .get(&self.workspace)
            .is_none_or(|entry| entry.tick_id != self.tick_id)
        {
            return;
        }
        let entry = active
            .remove(&self.workspace)
            .expect("matched foreground tick");
        self.runtime
            .parked_turns
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                (self.workspace.clone(), turn.to_owned()),
                entry.cancel.clone(),
            );
        *self.parked.lock().unwrap_or_else(|e| e.into_inner()) = Some((turn.to_owned(), entry));
        drop(active);
        {
            let mut wakes = self.runtime.wakes.lock().unwrap_or_else(|e| e.into_inner());
            if self.wake_generation.is_some()
                && wakes.active.get(&self.workspace).copied() == self.wake_generation
            {
                wakes.active.remove(&self.workspace);
            }
        }
        self.permit.lock().unwrap_or_else(|e| e.into_inner()).take();
        self.runtime.wake_workspace(&self.workspace);
    }

    pub(super) async fn resume(&self) {
        if self
            .parked
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_none()
        {
            return;
        }
        let permit = Arc::clone(&self.lock).lock_owned().await;
        if let Some((turn, entry)) = self.parked.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let mut active = self
                .runtime
                .active_turns
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            active.insert(self.workspace.clone(), entry);
            self.runtime
                .host
                .runner()
                .select_activity(&self.workspace, &turn);
            self.runtime.parked_turns.remove(&self.workspace, turn);
            *self.permit.lock().unwrap_or_else(|e| e.into_inner()) = Some(permit);
        }
    }
}

impl Drop for ForegroundSlice {
    fn drop(&mut self) {
        if let Some((turn, entry)) = self
            .parked
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            entry.cancel.cancel();
            self.runtime.parked_turns.remove(&self.workspace, turn);
        }
    }
}
