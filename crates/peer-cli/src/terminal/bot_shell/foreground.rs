//! The TUI lends its foreground permit only while a durable direct approval
//! is outstanding. The original tick and stop token remain live.
use super::{Arc, CancellationToken, NativeProjectHost, PermissionPort};
use peer_runtime::session_host::{LocalPermissionDecision, PermissionInput};
use serde_json::Value;
use std::{cell::RefCell, future::Future, pin::Pin, rc::Rc};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

tokio::task_local! {
    static FOREGROUND: Rc<ForegroundTick>;
}

pub(super) struct ForegroundTick {
    gate: Arc<AsyncMutex<()>>,
    state: RefCell<Option<String>>,
    guard: RefCell<Option<OwnedMutexGuard<()>>>,
    host: Arc<NativeProjectHost>,
    workspace: String,
}

impl ForegroundTick {
    pub(super) fn new(
        host: Arc<NativeProjectHost>,
        workspace: String,
        gate: Arc<AsyncMutex<()>>,
    ) -> Self {
        Self {
            gate,
            state: RefCell::new(None),
            guard: RefCell::new(None),
            host,
            workspace,
        }
    }

    pub(super) async fn run<F: Future>(self: Rc<Self>, future: F) -> F::Output {
        self.acquire().await;
        let _release = Release(Rc::clone(&self));
        FOREGROUND.scope(self, future).await
    }

    async fn acquire(&self) {
        let permit = Arc::clone(&self.gate).lock_owned().await;
        *self.guard.borrow_mut() = Some(permit);
        if let Some(turn) = self.state.borrow_mut().take() {
            self.host.runner().select_activity(&self.workspace, &turn);
        }
    }

    pub(super) fn parked_turn(&self) -> Option<String> {
        self.state.borrow().clone()
    }

    pub(super) fn holds_permit(&self) -> bool {
        self.guard.borrow().is_some()
    }

    fn park(&self, approval: &Value) {
        if approval["workspaceId"] == self.workspace
            && let Some(turn) = approval["turnId"].as_str()
        {
            // An external process waiting on a hook still owns the lane.
            // Only a durable parked foreground attempt can lend its permit.
            let Some(l) = approval["conversationId"].as_str() else {
                return;
            };
            let Some(profile) = self.host.profiles().read(&self.workspace) else {
                return;
            };
            let Ok(main) = self.host.logical_main(&profile) else {
                return;
            };
            if main == l
                && !peer_store::matter::v10::MatterKernelV10::open_live(self.host.data_home())
                    .and_then(|k| k.foreground_lent(l))
                    .unwrap_or(false)
            {
                return;
            }
            *self.state.borrow_mut() = Some(turn.to_owned());
            self.guard.borrow_mut().take();
        }
    }
}

struct Release(Rc<ForegroundTick>);

impl Drop for Release {
    fn drop(&mut self) {
        self.0.guard.borrow_mut().take();
    }
}

pub(super) struct DirectPermission(pub PermissionPort);

impl PermissionInput for DirectPermission {
    fn supports_project_creation_review(&self) -> bool {
        true
    }

    fn decide<'a>(
        &'a mut self,
        prompt: Value,
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = LocalPermissionDecision> + 'a>> {
        let _ = FOREGROUND.try_with(|tick| tick.park(&prompt["approval"]));
        self.0.decide(prompt, cancel)
    }

    fn resume_after_decision(&mut self) -> Pin<Box<dyn Future<Output = ()> + '_>> {
        Box::pin(async {
            if let Ok(tick) = FOREGROUND.try_with(Rc::clone)
                && tick.parked_turn().is_some()
            {
                tick.acquire().await;
            }
        })
    }
}
