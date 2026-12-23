//! Bounded Host control port. An async Provider cannot mint a permission fact.
use crate::{CancellationToken, capability::CapabilityError as HostError, recorder::Recorder};
use serde_json::Value;
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, OnceLock},
};
use tokio::sync::{mpsc, oneshot};
pub(crate) type ConnectionDriver = Pin<Box<dyn Future<Output = Result<(), ()>> + Send>>;
pub(crate) enum AdmissionRequest {
    Check(oneshot::Sender<Result<(), HostError>>),
    GoalPublication(oneshot::Sender<Result<(), HostError>>),
    ReadScope {
        path: std::path::PathBuf,
        reply: oneshot::Sender<Result<(), HostError>>,
    },
    /// A configuration source of the repository that one `git_query` observes.
    /// The Host decides whether the query's existing read decision covers it.
    GitConfigSource {
        path: std::path::PathBuf,
        repository: std::path::PathBuf,
        reply: oneshot::Sender<Result<(), HostError>>,
    },
    CommandStarting(oneshot::Sender<Result<(), HostError>>),
    CommandStarted {
        recorder: Recorder,
        reply: oneshot::Sender<Result<(), HostError>>,
    },
    #[cfg_attr(
        windows,
        expect(
            dead_code,
            reason = "Host handles all requests, but the foreground shell producer is Unix-only"
        )
    )]
    ForegroundShellOpen {
        handle: String,
        cancel: CancellationToken,
        driver: ConnectionDriver,
        reply: oneshot::Sender<Result<(), HostError>>,
    },
    #[cfg_attr(
        windows,
        expect(
            dead_code,
            reason = "Host handles all requests, but the foreground shell producer is Unix-only"
        )
    )]
    ForegroundShellBind {
        handle: String,
        reply: oneshot::Sender<Result<(), HostError>>,
    },
    BackgroundShellStarted {
        observation: crate::providers::EffectOutcome,
        reply: oneshot::Sender<Result<(), HostError>>,
    },
    StopBackgroundShell {
        task_id: String,
        reply: oneshot::Sender<Result<crate::providers::EffectOutcome, HostError>>,
    },
    Child {
        handle: String,
        recorder: Recorder,
        reply: oneshot::Sender<Result<(), HostError>>,
    },
    Connection {
        handle: String,
        metadata: Value,
        cancel: CancellationToken,
        driver: ConnectionDriver,
        reply: oneshot::Sender<Result<(), HostError>>,
    },
}
// The current Host records its actual validation failure before cancelling
// the owned effect. The provider uses it only to describe the interruption.
#[derive(Clone, Default)]
pub(crate) struct EffectRevocation(Arc<OnceLock<HostError>>);

impl EffectRevocation {
    pub(crate) fn record(&self, reason: HostError) {
        let _ = self.0.set(reason);
    }
}

/// Shared across all lanes and traversals of one effect.
pub(crate) struct ScanBudget {
    pub private: std::sync::atomic::AtomicBool,
    pub partial: std::sync::atomic::AtomicBool,
    entries: std::sync::atomic::AtomicUsize,
    bytes: std::sync::atomic::AtomicUsize,
    deadline: std::time::Instant,
}
impl Default for ScanBudget {
    fn default() -> Self {
        Self {
            private: Default::default(),
            partial: Default::default(),
            entries: std::sync::atomic::AtomicUsize::new(50_000),
            bytes: std::sync::atomic::AtomicUsize::new(64 * 1024 * 1024),
            deadline: std::time::Instant::now() + std::time::Duration::from_secs(10),
        }
    }
}
impl ScanBudget {
    pub fn take(&self, bytes: Option<usize>) -> bool {
        use std::sync::atomic::Ordering::Relaxed;
        let budget = if bytes.is_some() {
            &self.bytes
        } else {
            &self.entries
        };
        if std::time::Instant::now() >= self.deadline
            || budget
                .fetch_update(Relaxed, Relaxed, |n| n.checked_sub(bytes.unwrap_or(1)))
                .is_err()
        {
            self.partial.store(true, Relaxed);
            return false;
        }
        true
    }
    pub fn annotate(&self, value: &mut serde_json::Value) {
        use std::sync::atomic::Ordering::Relaxed;
        if self.private.load(Relaxed) {
            value["privacyNotice"] = "已自动跳过系统隐私目录".into();
        }
        if self.partial.load(Relaxed) {
            value["truncated"] = true.into();
        }
    }
}
#[derive(Clone)]
pub struct EffectAdmission {
    pub(crate) sender: mpsc::Sender<AdmissionRequest>,
    cancel: CancellationToken,
    revocation: Option<EffectRevocation>,
    pub(crate) owner: Option<Recorder>,
    pub(crate) data_root: Option<std::path::PathBuf>,
    pub(crate) scan: Arc<ScanBudget>,
    pub(crate) confined_reads: bool,
    pub(crate) project_search: bool,
}
impl EffectAdmission {
    /// Narrow host-only project search to confined, bounded partial reads.
    pub fn for_project_search(mut self) -> Self {
        self.confined_reads = true;
        self.project_search = true;
        self
    }

    /// Bounded read-only Host admission port for `project_agent` turns:
    /// allows `Check`, `ReadScope`, and fixed read-only `git_query` command
    /// observation while `cancel` is active and `still_admitted()` returns true;
    /// denies all shell/MCP write handles and connection drivers.
    pub fn spawn_read_only_host<F>(
        cancel: CancellationToken,
        still_admitted: F,
    ) -> (Self, tokio::task::JoinHandle<()>)
    where
        F: Fn() -> bool + Send + 'static,
    {
        let (sender, mut rx) = mpsc::channel::<AdmissionRequest>(64);
        let loop_cancel = cancel.clone();
        let handle = tokio::spawn(async move {
            while let Some(req) = rx.recv().await {
                let ok = if loop_cancel.is_cancelled() {
                    Err(HostError("CANCELLED"))
                } else if !still_admitted() {
                    Err(HostError("lease_unavailable"))
                } else {
                    Ok(())
                };
                match req {
                    AdmissionRequest::Check(reply)
                    | AdmissionRequest::ReadScope { reply, .. }
                    | AdmissionRequest::GitConfigSource { reply, .. }
                    | AdmissionRequest::CommandStarting(reply)
                    | AdmissionRequest::CommandStarted { reply, .. } => {
                        let _ = reply.send(ok);
                    }
                    AdmissionRequest::GoalPublication(reply)
                    | AdmissionRequest::ForegroundShellOpen { reply, .. }
                    | AdmissionRequest::ForegroundShellBind { reply, .. }
                    | AdmissionRequest::BackgroundShellStarted { reply, .. }
                    | AdmissionRequest::Child { reply, .. }
                    | AdmissionRequest::Connection { reply, .. } => {
                        let _ = reply.send(Err(HostError("read_only_host_denied")));
                    }
                    AdmissionRequest::StopBackgroundShell { reply, .. } => {
                        let _ = reply.send(Err(HostError("read_only_host_denied")));
                    }
                }
            }
        });
        (
            Self {
                sender,
                cancel,
                revocation: None,
                owner: None,
                data_root: None,
                scan: Default::default(),
                confined_reads: false,
                project_search: false,
            },
            handle,
        )
    }

    /// Attach a verified host process recorder to enable owned read-only subprocess
    /// commands (such as `git_query`) inside this `EffectAdmission` handle.
    pub fn execution_owner(&self) -> Option<&Recorder> {
        self.owner.as_ref()
    }

    pub fn with_owner(mut self, owner: Recorder) -> Self {
        self.owner = Some(owner);
        self
    }
    pub(crate) fn blocking_guard(&self) -> BlockingAdmission {
        BlockingAdmission {
            port: self.clone(),
            runtime: tokio::runtime::Handle::current(),
            next: std::cell::Cell::new(std::time::Instant::now()),
            error: std::cell::Cell::new(None),
        }
    }

    pub(crate) async fn admit_goal_publication(&self) -> Result<(), HostError> {
        self.request(AdmissionRequest::GoalPublication).await
    }
    pub(crate) fn channel(cancel: &CancellationToken) -> (Self, mpsc::Receiver<AdmissionRequest>) {
        let (sender, receiver) = mpsc::channel(8);
        (
            Self {
                sender,
                cancel: cancel.clone(),
                revocation: None,
                owner: None,
                data_root: None,
                scan: Default::default(),
                confined_reads: false,
                project_search: false,
            },
            receiver,
        )
    }
    async fn request(
        &self,
        make: impl FnOnce(oneshot::Sender<Result<(), HostError>>) -> AdmissionRequest,
    ) -> Result<(), HostError> {
        self.exchange(make).await
    }
    async fn exchange<T>(
        &self,
        make: impl FnOnce(oneshot::Sender<Result<T, HostError>>) -> AdmissionRequest,
    ) -> Result<T, HostError> {
        let (send, receive) = oneshot::channel();
        tokio::select! {biased;_=self.cancel.cancelled()=>return Err(HostError("CANCELLED")),result=self.sender.send(make(send))=>result.map_err(|_|HostError("execution_admission_closed"))?};
        tokio::select! {biased;_=self.cancel.cancelled()=>Err(HostError("CANCELLED")),result=receive=>result.map_err(|_|HostError("execution_admission_closed"))?}
    }
    pub(crate) fn observe_revocations(&mut self) -> EffectRevocation {
        let observation = EffectRevocation::default();
        self.revocation = Some(observation.clone());
        observation
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn revocation_reason(&self) -> Option<HostError> {
        self.revocation
            .as_ref()
            .and_then(|observation| observation.0.get().copied())
    }

    pub async fn check(&self) -> Result<(), HostError> {
        self.request(AdmissionRequest::Check).await
    }
    pub(crate) async fn read_scope(&self, path: std::path::PathBuf) -> Result<(), HostError> {
        if !path.is_absolute() || path.as_os_str().len() > 8192 {
            return Err(HostError("read_scope_invalid"));
        }
        self.request(|reply| AdmissionRequest::ReadScope { path, reply })
            .await
    }
    pub(crate) async fn git_config_source(
        &self,
        path: std::path::PathBuf,
        repository: std::path::PathBuf,
    ) -> Result<(), HostError> {
        if [path.as_os_str(), repository.as_os_str()]
            .into_iter()
            .any(|part| !std::path::Path::new(part).is_absolute() || part.len() > 8192)
        {
            return Err(HostError("read_scope_invalid"));
        }
        self.request(|reply| AdmissionRequest::GitConfigSource {
            path,
            repository,
            reply,
        })
        .await
    }
    pub(crate) async fn command_starting(&self) -> Result<(), HostError> {
        self.request(AdmissionRequest::CommandStarting).await
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) async fn foreground_shell_open(
        &self,
        handle: String,
        cancel: CancellationToken,
        driver: ConnectionDriver,
    ) -> Result<(), HostError> {
        self.request(|reply| AdmissionRequest::ForegroundShellOpen {
            handle,
            cancel,
            driver,
            reply,
        })
        .await
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) async fn foreground_shell_bind(&self, handle: String) -> Result<(), HostError> {
        self.request(|reply| AdmissionRequest::ForegroundShellBind { handle, reply })
            .await
    }
    pub(crate) async fn background_shell_started(
        &self,
        observation: crate::providers::EffectOutcome,
    ) -> Result<(), HostError> {
        self.request(|reply| AdmissionRequest::BackgroundShellStarted { observation, reply })
            .await
    }
    pub(crate) async fn stop_background_shell(
        &self,
        task_id: String,
    ) -> Result<crate::providers::EffectOutcome, HostError> {
        self.exchange(|reply| AdmissionRequest::StopBackgroundShell { task_id, reply })
            .await
    }
    pub(crate) async fn command_started(&self, pid: u32) -> Result<(), HostError> {
        let owner = self
            .owner
            .as_ref()
            .ok_or(HostError("native_process_owner_unknown"))?;
        let recorder = crate::recorder::process_recorder(pid, &owner.host_id, &owner.acquired_at)
            .await
            .ok_or(HostError("native_process_recorder_unavailable"))?;
        // Recording a real child is a cleanup/accountability action even after
        // cancellation. It cannot authorize another spawn. The original owner
        // still kills and joins its child if this bounded acknowledgement fails.
        let (send, receive) = oneshot::channel();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            self.sender
                .send(AdmissionRequest::CommandStarted {
                    recorder,
                    reply: send,
                })
                .await
                .map_err(|_| HostError("execution_admission_closed"))?;
            receive
                .await
                .map_err(|_| HostError("execution_admission_closed"))?
        })
        .await
        .map_err(|_| HostError("native_process_record_timeout"))?
    }
    pub(crate) async fn child(&self, handle: String, recorder: Recorder) -> Result<(), HostError> {
        self.request(|reply| AdmissionRequest::Child {
            handle,
            recorder,
            reply,
        })
        .await
    }
    /// An unpolled transport belongs to the Host only after durable handle and
    /// live-owner registration. A rejected/dropped request cannot start it.
    pub(crate) async fn connection(
        &self,
        handle: String,
        metadata: Value,
        cancel: CancellationToken,
        driver: ConnectionDriver,
    ) -> Result<(), HostError> {
        if handle.is_empty()
            || handle.len() > 512
            || serde_json::to_vec(&metadata)
                .map_err(|_| HostError("mcp_handle_invalid"))?
                .len()
                > 64 * 1024
        {
            return Err(HostError("mcp_handle_invalid"));
        }
        self.request(|reply| AdmissionRequest::Connection {
            handle,
            metadata,
            cancel,
            driver,
            reply,
        })
        .await
    }
}
/// Fresh Host checks for a real owned blocking worker, with bounded polling.
/// An observed authority failure is retained through Store cancellation errors.
pub(crate) struct BlockingAdmission {
    port: EffectAdmission,
    runtime: tokio::runtime::Handle,
    next: std::cell::Cell<std::time::Instant>,
    error: std::cell::Cell<Option<HostError>>,
}
impl BlockingAdmission {
    pub(crate) fn check(&self) -> Result<(), HostError> {
        let result = self.runtime.block_on(self.port.check());
        if let Err(error) = result {
            self.error.set(Some(error))
        }
        result
    }
    pub(crate) fn error(&self) -> Option<&'static str> {
        self.error.get().map(|e| e.0)
    }
    pub(crate) fn interrupted(&self) -> bool {
        if self.error.get().is_some() {
            return true;
        }
        if self.port.cancel.is_cancelled() {
            self.error.set(Some(HostError("CANCELLED")));
            return true;
        }
        if std::time::Instant::now() >= self.next.get() {
            let failed = self.check().is_err();
            // Authority I/O itself may take over one interval. Start the next
            // poll after its acknowledgement, otherwise serde's many tiny
            // writes immediately repeat that expensive check without progress.
            self.next
                .set(std::time::Instant::now() + std::time::Duration::from_millis(100));
            return failed;
        }
        false
    }
}
pub(crate) fn native_mcp_metadata(
    transport: &str,
    revision: &str,
    owner: &Value,
    role: &str,
) -> Value {
    serde_json::json!({"schemaVersion":1,"role":role,"transport":transport,"registryRevision":revision,"ownerRecorder":owner})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test(flavor = "current_thread")]
    async fn slow_currentness_ack_does_not_make_every_json_write_another_host_check() {
        let cancel = CancellationToken::new();
        let (port, mut requests) = EffectAdmission::channel(&cancel);
        let guard = port.blocking_guard();
        drop(port);
        let worker = tokio::task::spawn_blocking(move || {
            assert!(!guard.interrupted());
            for _ in 0..100 {
                assert!(!guard.interrupted());
            }
            std::thread::sleep(std::time::Duration::from_millis(110));
            assert!(!guard.interrupted());
        });
        let serve = async {
            let mut count = 0;
            while let Some(AdmissionRequest::Check(reply)) = requests.recv().await {
                count += 1;
                tokio::time::sleep(std::time::Duration::from_millis(120)).await;
                reply.send(Ok(())).unwrap();
            }
            count
        };
        let (worker, count) = tokio::join!(worker, serve);
        worker.unwrap();
        assert_eq!(count, 2);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn spawn_read_only_host_with_owner_records_owned_git_commands() {
        let cancel = CancellationToken::new();
        let owner = crate::recorder::local_recorder("test-host", "2026-11-23T00:00:00.000Z")
            .await
            .expect("local recorder available on host");
        let (admission, handle) = EffectAdmission::spawn_read_only_host(cancel.clone(), || true);
        let admission = admission.with_owner(owner);
        admission.command_starting().await.unwrap();
        admission.command_started(std::process::id()).await.unwrap();
        drop(admission);
        let _ = handle.await;
    }
}
