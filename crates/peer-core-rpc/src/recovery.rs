//! The lifetime writer lock spans all three recovery jobs, including drain.
//! Control and first-paint reads do not acquire business-domain authority.
use crate::{protocol::RpcError, server::CoreEngine};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::watch;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Phase {
    Recovering,
    Ready,
    Failed,
}
struct Domain(watch::Sender<Phase>);
impl Domain {
    fn new() -> Self {
        Self(watch::channel(Phase::Recovering).0)
    }
    fn launch(&self, job: impl FnOnce() -> bool + Send + 'static) {
        let sender = self.0.clone();
        tokio::spawn(async move {
            let ready = tokio::task::spawn_blocking(job).await.unwrap_or(false);
            sender.send_replace(if ready { Phase::Ready } else { Phase::Failed });
        });
    }
    async fn wait(&self) -> Result<(), RpcError> {
        let mut rx = self.0.subscribe();
        let result = rx.wait_for(|v| *v != Phase::Recovering).await;
        if result.is_ok_and(|v| *v == Phase::Ready) {
            Ok(())
        } else {
            Err(RpcError::internal_error("本地数据恢复失败，请重试。"))
        }
    }
}
pub(crate) struct Recovery {
    workers: Domain,
    groups: Domain,
    remote: Domain,
    tasks: std::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>,
}
impl Recovery {
    pub(crate) fn new() -> Self {
        Self {
            workers: Domain::new(),
            groups: Domain::new(),
            remote: Domain::new(),
            tasks: Default::default(),
        }
    }
    pub(crate) fn begin(&self, engine: &Arc<CoreEngine>) {
        let host = engine.project_host.clone();
        let stop = engine.shutdown.clone();
        self.workers.launch(move || {
            host.host().recover_resources().is_ok()
                && !stop.is_cancelled()
                && host.start_bot_bus().is_ok()
        });
        let core = engine.clone();
        let task = tokio::spawn(async move {
            if core.recovery.workers.wait().await.is_err() || core.shutdown.is_cancelled() {
                core.recovery.groups.0.send_replace(Phase::Failed);
                return;
            }
            let host = core.project_host.clone();
            core.recovery
                .groups
                .launch(move || host.start_groups().is_ok());
            if core.recovery.groups.wait().await.is_ok() && !core.shutdown.is_cancelled() {
                core.project_host.start_routines(core.routine_wake.clone())
            }
        });
        let core = engine.clone();
        let remote = tokio::spawn(async move {
            let home = core.config.data_home.clone();
            let stop = core.shutdown.clone();
            let access = tokio::task::spawn_blocking(move || {
                crate::remote_access_rpc::RemoteAccess::open(&home, stop)
            })
            .await;
            let Ok(Ok(access)) = access else {
                core.recovery.remote.0.send_replace(Phase::Failed);
                return;
            };
            if core.recovery.groups.wait().await.is_err() || core.shutdown.is_cancelled() {
                core.recovery.remote.0.send_replace(Phase::Failed);
                return;
            }
            access.bind_core(Arc::downgrade(&core));
            let _ = core.remote_access.set(access.clone());
            let task = access.start().await;
            core.recovery.remote.0.send_replace(Phase::Ready);
            drop(core);
            let _ = task.await;
        });
        self.tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend([task, remote]);
    }
    pub(crate) fn ready_for_exit(&self) -> bool {
        [&self.workers, &self.groups, &self.remote]
            .iter()
            .all(|d| *d.0.borrow() == Phase::Ready)
    }
    pub(crate) fn progress(&self) -> Value {
        json!({"workers":format!("{:?}",*self.workers.0.borrow()),"groups":format!("{:?}",*self.groups.0.borrow()),"remote":format!("{:?}",*self.remote.0.borrow())})
    }
    pub(crate) async fn admit(&self, method: &str, params: &Value) -> Result<(), RpcError> {
        if matches!(
            method,
            "core.ping"
                | "core.daemon.status"
                | "project.bot.ensureGlobal"
                | "project.bot.globalPreferences.get"
                | "settings.get"
                | "workspace.list"
        ) || method == "project.bot.list"
            && params["initialRoster"] == true
            && params.get("query").is_none()
            && params["needsYouOnly"] != true
        {
            return Ok(());
        }
        self.workers.wait().await?;
        if method.starts_with("remoteAccess.") {
            self.remote.wait().await?
        }
        if method.starts_with("group.")
            || method.starts_with("routine.")
            || method.starts_with("project.")
        {
            self.groups.wait().await?
        }
        Ok(())
    }
    pub(crate) async fn drain(&self) {
        let tasks = std::mem::take(&mut *self.tasks.lock().unwrap_or_else(|e| e.into_inner()));
        for task in tasks {
            let _ = task.await;
        }
    }
}
