//! A Desktop connection is selected once. Its reverse calls never fail over to
//! another renderer or reconnect to a replacement guest under the original grant.
use crate::{
    BrowserError, CancellationToken, CdpEvent, CdpTarget, CdpTransport, Method, managed::Owner,
};
use async_trait::async_trait;
pub use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, Mutex, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Semaphore, mpsc};

type Result<T> = std::result::Result<T, BrowserError>;
pub trait DesktopPort: Send + Sync {
    fn request<'a>(
        &'a self,
        method: &'static str,
        params: Value,
        cancel: &'a CancellationToken,
        limit: Duration,
    ) -> BoxFuture<'a, Result<Value>>;
}

struct Connection {
    port: Arc<dyn DesktopPort>,
    generation: String,
    closed: CancellationToken,
}
type Hosts = HashMap<PathBuf, Vec<Weak<Connection>>>;
static HOSTS: LazyLock<Mutex<Hosts>> = LazyLock::new(Mutex::default);

pub struct DesktopRegistration(Arc<Connection>);
impl Drop for DesktopRegistration {
    fn drop(&mut self) {
        self.0.closed.cancel();
    }
}
impl DesktopRegistration {
    pub fn install(home: &Path, port: Arc<dyn DesktopPort>) -> Self {
        let connection = Arc::new(Connection {
            port,
            generation: uuid::Uuid::new_v4().to_string(),
            closed: CancellationToken::new(),
        });
        let mut hosts = HOSTS.lock().expect("desktop connections");
        hosts.retain(|_, list| {
            list.retain(|entry| entry.upgrade().is_some_and(|c| !c.closed.is_cancelled()));
            !list.is_empty()
        });
        hosts
            .entry(home.into())
            .or_default()
            .push(Arc::downgrade(&connection));
        Self(connection)
    }
    fn connection(home: &Path) -> Option<Arc<Connection>> {
        let hosts = HOSTS.lock().ok()?;
        let mut live = hosts
            .get(home)?
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|c| !c.closed.is_cancelled());
        let first = live.next()?;
        live.next().is_none().then_some(first)
    }
    pub fn available(home: &Path) -> bool {
        Self::connection(home).is_some()
    }
    pub async fn is_foreground(
        home: &Path,
        owner: &Owner,
        cancel: &CancellationToken,
    ) -> Result<bool> {
        let Some(connection) = Self::connection(home) else {
            return Ok(false);
        };
        let address = json!({"connection":connection.generation, "bot":owner.bot, "conversation":owner.conversation, "targetKey":owner.target_key});
        let result = connection
            .port
            .request(
                "host.browser.foreground",
                address.clone(),
                cancel,
                Duration::from_secs(2),
            )
            .await?;
        if result["owner"] != address {
            return Err(BrowserError::Protocol);
        }
        result["foreground"].as_bool().ok_or(BrowserError::Protocol)
    }
    pub fn generation(&self) -> &str {
        &self.0.generation
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GuestLease {
    connection: String,
    bot: String,
    conversation: String,
    target_key: String,
    tab: String,
    guest: u32,
    generation: String,
}
struct Endpoint {
    connection: Arc<Connection>,
    lease: GuestLease,
    next: AtomicU64,
    closed: CancellationToken,
}
impl Endpoint {
    async fn request(
        &self,
        operation: &'static str,
        session: Option<&str>,
        payload: Value,
        cancel: &CancellationToken,
        limit: Duration,
    ) -> Result<Value> {
        let id = self.next.fetch_add(1, Ordering::Relaxed).to_string();
        let address = json!({"lease":self.lease,"requestId":id,"sessionId":session});
        let params = json!({"address":address,"payload":payload});
        let response = tokio::select! {biased;
            _=self.closed.cancelled()=>return Err(BrowserError::Disconnected),
            _=self.connection.closed.cancelled()=>return Err(BrowserError::Disconnected),
            _=cancel.cancelled()=>return Err(BrowserError::Cancelled),
            r=self.connection.port.request(operation,params,cancel,limit)=>r?
        };
        if response.get("address") != Some(&address) {
            return Err(BrowserError::Protocol);
        }
        match response["error"].as_str() {
            Some("PAUSED") => Err(BrowserError::Paused),
            Some("UNSUPPORTED") => Err(BrowserError::UnsupportedCapability),
            Some("CLOSED") => Err(BrowserError::Disconnected),
            Some("STALE") => Err(BrowserError::EventContinuityLost),
            Some("UNKNOWN") => Err(BrowserError::Unknown),
            Some(_) => Err(BrowserError::Protocol),
            None => response
                .get("result")
                .cloned()
                .ok_or(BrowserError::Protocol),
        }
    }
}
pub struct HostBridgeCdpTransport {
    endpoint: Arc<Endpoint>,
    slots: Semaphore,
    accepting: AtomicBool,
    epoch: Arc<AtomicU64>,
    subscription: Mutex<CancellationToken>,
    generation: u64,
}
impl HostBridgeCdpTransport {
    pub async fn attach(
        home: &Path,
        owner: &Owner,
        profile: &str,
        stop: &CancellationToken,
    ) -> Result<Self> {
        let connection =
            DesktopRegistration::connection(home).ok_or(BrowserError::TargetKindUnavailable)?;
        let request = json!({"connection":connection.generation,"bot":owner.bot,"conversation":owner.conversation,"targetKey":owner.target_key,"stagingProfile":profile});
        let response = connection
            .port
            .request(
                "host.browser.attach",
                request,
                stop,
                Duration::from_secs(10),
            )
            .await?;
        let lease: GuestLease = serde_json::from_value(response["lease"].clone())
            .map_err(|_| BrowserError::TargetKindUnavailable)?;
        if lease.connection != connection.generation
            || lease.bot != owner.bot
            || lease.conversation != owner.conversation
            || lease.target_key != owner.target_key
            || lease.guest == 0
            || lease.tab.is_empty()
            || lease.generation.is_empty()
            || response["visible"] != true
        {
            return Err(BrowserError::Protocol);
        }
        let closed = connection.closed.child_token();
        Ok(Self {
            endpoint: Arc::new(Endpoint {
                connection,
                lease,
                next: AtomicU64::new(1),
                closed,
            }),
            slots: Semaphore::new(128),
            accepting: AtomicBool::new(true),
            epoch: Arc::new(AtomicU64::new(0)),
            subscription: Mutex::default(),
            generation: super::transport::new_generation(),
        })
    }
    pub fn root_id(&self) -> &str {
        &self.endpoint.lease.generation
    }
    pub async fn unbind(&self) -> Result<()> {
        self.accepting.store(false, Ordering::SeqCst);
        let result = self
            .endpoint
            .request(
                "host.browser.unbind",
                None,
                Value::Null,
                &CancellationToken::new(),
                Duration::from_secs(2),
            )
            .await;
        self.endpoint.closed.cancel();
        result.map(|_| ())
    }
}
impl Drop for HostBridgeCdpTransport {
    fn drop(&mut self) {
        self.subscription.lock().expect("desktop events").cancel();
        let endpoint = self.endpoint.clone();
        if !endpoint.closed.is_cancelled()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn(async move {
                let _ = endpoint
                    .request(
                        "host.browser.unbind",
                        None,
                        Value::Null,
                        &CancellationToken::new(),
                        Duration::from_secs(2),
                    )
                    .await;
                endpoint.closed.cancel();
            });
        }
    }
}
#[async_trait]
impl CdpTransport for HostBridgeCdpTransport {
    fn guest_generation(&self) -> Option<&str> {
        Some(&self.endpoint.lease.generation)
    }
    fn desktop_connection(&self) -> Option<&str> {
        Some(&self.endpoint.lease.connection)
    }
    async fn begin_observation(&self, cancel: &CancellationToken) -> Result<Option<String>> {
        let receipt = self
            .endpoint
            .request(
                "host.browser.observeBegin",
                None,
                Value::Null,
                cancel,
                Duration::from_secs(2),
            )
            .await?;
        let token = receipt["token"].as_str().ok_or(BrowserError::Protocol)?;
        self.accepting.store(true, Ordering::SeqCst);
        Ok(Some(token.to_owned()))
    }
    async fn finish_observation(
        &self,
        token: &str,
        tool_call: &str,
        epoch: u64,
        goal: Option<&Value>,
        cancel: &CancellationToken,
    ) -> Result<Option<String>> {
        let receipt = self
            .endpoint
            .request(
                "host.browser.observeEnd",
                None,
                json!({"token":token,"toolCallId":tool_call,"documentEpoch":epoch,"goal":goal}),
                cancel,
                Duration::from_secs(2),
            )
            .await?;
        if receipt["observed"] != true {
            return Err(BrowserError::StaleElementRef);
        }
        if goal.is_some() {
            let reference = receipt["artifactRef"]
                .as_str()
                .ok_or(BrowserError::Unknown)?;
            let id = reference
                .strip_prefix("local-web-ui-artifact://")
                .and_then(|id| uuid::Uuid::parse_str(id).ok())
                .ok_or(BrowserError::Protocol)?;
            return Ok(Some(format!("local-web-ui-artifact://{id}")));
        }
        Ok(None)
    }
    async fn unbind(&self) -> Result<()> {
        HostBridgeCdpTransport::unbind(self).await
    }
    fn generation(&self) -> u64 {
        self.generation
    }
    fn subscribe(&self) -> (u64, mpsc::Receiver<CdpEvent>) {
        let epoch = self.epoch.fetch_add(1, Ordering::SeqCst) + 1;
        let stop = self.endpoint.closed.child_token();
        std::mem::replace(
            &mut *self.subscription.lock().expect("desktop events"),
            stop.clone(),
        )
        .cancel();
        let endpoint = self.endpoint.clone();
        let current = self.epoch.clone();
        let (tx, rx) = mpsc::channel(128);
        tokio::spawn(async move {
            let mut cursor = 0u64;
            loop {
                let reply = endpoint
                    .request(
                        "host.browser.events",
                        None,
                        json!({"subscription":epoch,"cursor":cursor}),
                        &stop,
                        Duration::from_secs(5),
                    )
                    .await;
                if stop.is_cancelled() {
                    break;
                }
                let Ok(batch) = reply else {
                    endpoint.closed.cancel();
                    break;
                };
                if batch["lost"] == true {
                    current
                        .compare_exchange(epoch, epoch + 1, Ordering::SeqCst, Ordering::SeqCst)
                        .ok();
                    let _ = tx
                        .send(CdpEvent {
                            epoch,
                            method: String::new(),
                            session: None,
                            params: Value::Null,
                        })
                        .await;
                    break;
                }
                let Some(events) = batch["events"]
                    .as_array()
                    .filter(|events| events.len() <= 64)
                else {
                    endpoint.closed.cancel();
                    break;
                };
                for event in events {
                    let Some(seq) = event["seq"].as_u64().filter(|seq| *seq == cursor + 1) else {
                        endpoint.closed.cancel();
                        return;
                    };
                    let Some(method) = event["method"].as_str() else {
                        endpoint.closed.cancel();
                        return;
                    };
                    let message = CdpEvent {
                        epoch,
                        method: method.into(),
                        session: event["sessionId"].as_str().map(String::from),
                        params: event["params"].clone(),
                    };
                    tokio::select! {biased; _=stop.cancelled()=>return, result=tx.send(message)=>if result.is_err(){return;}}
                    cursor = seq;
                }
            }
        });
        (epoch, rx)
    }
    fn check_observation(&self, epoch: u64) -> Result<()> {
        if self.endpoint.closed.is_cancelled() {
            Err(BrowserError::Disconnected)
        } else if self.epoch.load(Ordering::SeqCst) != epoch {
            Err(BrowserError::EventContinuityLost)
        } else {
            Ok(())
        }
    }
    async fn disconnected(&self) {
        self.endpoint.closed.cancelled().await
    }
    async fn call(
        &self,
        target: &CdpTarget,
        method: Method,
        params: Value,
        cancel: &CancellationToken,
        limit: Duration,
    ) -> Result<Value> {
        let _slot = self.slots.try_acquire().map_err(|_| BrowserError::Busy)?;
        if cancel.is_cancelled() {
            return Err(BrowserError::Cancelled);
        }
        // Core can initiate the drain, but the human hands back at the guest.
        // Its phase gate owns Fetch settlement across that transition.
        if !self.accepting.load(Ordering::SeqCst)
            && !matches!(
                method,
                Method::ContinueRequest | Method::FailRequest | Method::AnswerAuth
            )
        {
            return Err(BrowserError::Paused);
        }
        if !method.supports(target) {
            return Err(BrowserError::UnsupportedCapability);
        }
        let (id, session) = match target {
            CdpTarget::Browser => (None, None),
            CdpTarget::Page {
                target_id,
                session_id,
            }
            | CdpTarget::ElectronGuest {
                target_id,
                session_id,
            } => (Some(target_id), Some(session_id.as_str())),
        };
        let result = self
            .endpoint
            .request(
                "host.browser.command",
                session,
                json!({"targetId":id,"method":method.name(),"params":params}),
                cancel,
                limit,
            )
            .await;
        match result {
            Err(
                BrowserError::Disconnected
                | BrowserError::Protocol
                | BrowserError::Cancelled
                | BrowserError::Timeout,
            ) if method.write() => Err(BrowserError::Unknown),
            result => result,
        }
    }
    async fn pause_and_drain(&self, limit: Duration) -> Result<()> {
        self.accepting.store(false, Ordering::SeqCst);
        match self
            .endpoint
            .request(
                "host.browser.drain",
                None,
                Value::Null,
                &CancellationToken::new(),
                limit,
            )
            .await
        {
            Ok(receipt) if receipt["settled"] == true => Ok(()),
            _ => Err(BrowserError::Unknown),
        }
    }
}
