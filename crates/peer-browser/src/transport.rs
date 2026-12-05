//! A connection owns a single writer and its pending calls. The model cannot supply a CDP method.
use crate::{BrowserError, CancellationToken};
use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    net::TcpStream,
    sync::{mpsc, oneshot, watch},
    time::{Instant, timeout_at},
};
use tokio_tungstenite::{
    client_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};

type Result<T> = std::result::Result<T, BrowserError>;
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);
pub(crate) fn new_generation() -> u64 {
    NEXT_GENERATION.fetch_add(1, Ordering::Relaxed)
}
const CAPACITY: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CdpTarget {
    Browser,
    Page {
        target_id: String,
        session_id: String,
    },
    ElectronGuest {
        target_id: String,
        session_id: String,
    },
}
impl CdpTarget {
    fn session(&self) -> Option<&str> {
        match self {
            Self::Browser => None,
            Self::Page { session_id, .. } | Self::ElectronGuest { session_id, .. } => {
                Some(session_id)
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Version,
    Targets,
    Close,
    CreateTarget,
    CreateContext,
    Attach,
    AutoAttach,
    FrameTree,
    EnablePage,
    Navigate,
    AxTree,
    BoxModel,
    Snapshot,
    CaptureScreenshot,
    Mouse,
    Key,
    InsertText,
    HandleDialog,
    EnableFetch,
    FailRequest,
    ContinueRequest,
    AnswerAuth,
    EnableDom,
    IsolatedWorld,
    Evaluate,
    CallOn,
    Resolve,
    Release,
    EnableNetwork,
    EnableLog,
    SetDownload,
    CancelDownload,
    SetFiles,
    FrameOwner,
    DescribeNode,
    HitTest,
    ScrollIntoView,
    LayoutMetrics,
    ScriptDisabled,
}
impl Method {
    pub(crate) fn name(self) -> &'static str {
        use Method::*;
        match self {
            Targets => "Target.getTargets",
            Version => "Browser.getVersion",
            Close => "Browser.close",
            CreateTarget => "Target.createTarget",
            CreateContext => "Target.createBrowserContext",
            Attach => "Target.attachToTarget",
            AutoAttach => "Target.setAutoAttach",
            FrameTree => "Page.getFrameTree",
            EnablePage => "Page.enable",
            Navigate => "Page.navigate",
            AxTree => "Accessibility.getFullAXTree",
            BoxModel => "DOM.getBoxModel",
            Snapshot => "DOMSnapshot.captureSnapshot",
            CaptureScreenshot => "Page.captureScreenshot",
            Mouse => "Input.dispatchMouseEvent",
            Key => "Input.dispatchKeyEvent",
            InsertText => "Input.insertText",
            HandleDialog => "Page.handleJavaScriptDialog",
            EnableFetch => "Fetch.enable",
            FailRequest => "Fetch.failRequest",
            AnswerAuth => "Fetch.continueWithAuth",
            IsolatedWorld => "Page.createIsolatedWorld",
            Evaluate => "Runtime.evaluate",
            CallOn => "Runtime.callFunctionOn",
            Resolve => "DOM.resolveNode",
            Release => "Runtime.releaseObject",
            EnableDom => "DOM.enable",
            ContinueRequest => "Fetch.continueRequest",
            EnableLog => "Log.enable",
            EnableNetwork => "Network.enable",
            CancelDownload => "Browser.cancelDownload",
            SetDownload => "Browser.setDownloadBehavior",
            SetFiles => "DOM.setFileInputFiles",
            FrameOwner => "DOM.getFrameOwner",
            DescribeNode => "DOM.describeNode",
            HitTest => "DOM.getNodeForLocation",
            ScrollIntoView => "DOM.scrollIntoViewIfNeeded",
            ScriptDisabled => "Emulation.setScriptExecutionDisabled",
            LayoutMetrics => "Page.getLayoutMetrics",
        }
    }
    pub(crate) fn write(self) -> bool {
        !matches!(
            self,
            Self::Version
                | Self::Targets
                | Self::FrameTree
                | Self::AxTree
                | Self::BoxModel
                | Self::Snapshot
                | Self::CaptureScreenshot
                | Self::FrameOwner
                | Self::DescribeNode
                | Self::HitTest
                | Self::LayoutMetrics
        )
    }
    pub(crate) fn supports(self, target: &CdpTarget) -> bool {
        match self {
            Self::Version
            | Self::Targets
            | Self::Close
            | Self::CreateContext
            | Self::CreateTarget
            | Self::Attach
            | Self::SetDownload
            | Self::CancelDownload => {
                matches!(target, CdpTarget::Browser)
            }
            Self::AutoAttach
            | Self::EnableFetch
            | Self::AnswerAuth
            | Self::FailRequest
            | Self::ContinueRequest => true,
            _ => !matches!(target, CdpTarget::Browser),
        }
    }
}

pub struct CdpEvent {
    pub epoch: u64,
    pub method: String,
    pub session: Option<String>,
    pub params: Value,
}
/// Correlation captured at send time on a governed input call.
#[derive(Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DialogInputReceipt {
    pub tool_call_id: String,
    pub connection_generation: u64,
    pub request_id: u64,
    pub target_id: String,
    pub session_id: String,
}
tokio::task_local! { pub(crate) static FINAL_CLICK_CALL: String; }

struct Pending {
    dialog_input_call: Option<String>,
    epoch: u64,
    target: CdpTarget,
    method: Method,
    dispatched: bool,
    cancel: CancellationToken,
    deadline: Instant,
    reply: oneshot::Sender<Result<Value>>,
}
struct State {
    pending: HashMap<u64, Pending>,
    events: mpsc::Sender<CdpEvent>,
    epoch: u64,
    continuity: bool,
    accepting: bool,
    connected: bool,
}
type Shared = Arc<Mutex<State>>;
struct Outbound {
    id: u64,
    params: Value,
}

#[async_trait]
pub trait CdpTransport: Send + Sync {
    fn generation(&self) -> u64;
    fn guest_generation(&self) -> Option<&str> {
        None
    }
    fn desktop_connection(&self) -> Option<&str> {
        None
    }
    async fn begin_observation(&self, _cancel: &CancellationToken) -> Result<Option<String>> {
        Ok(None)
    }
    async fn finish_observation(
        &self,
        _token: &str,
        _tool_call: &str,
        _epoch: u64,
        _goal: Option<&Value>,
        _cancel: &CancellationToken,
    ) -> Result<Option<String>> {
        Ok(None)
    }
    async fn unbind(&self) -> Result<()> {
        Err(BrowserError::UnsupportedCapability)
    }
    fn subscribe(&self) -> (u64, mpsc::Receiver<CdpEvent>);
    fn pending_dialog_input(&self, _target: &CdpTarget) -> Option<DialogInputReceipt> {
        None
    }
    fn check_observation(&self, epoch: u64) -> Result<()>;
    async fn disconnected(&self);
    async fn call(
        &self,
        target: &CdpTarget,
        method: Method,
        params: Value,
        cancel: &CancellationToken,
        limit: Duration,
    ) -> Result<Value>;
    async fn pause_and_drain(&self, limit: Duration) -> Result<()>;
}

pub struct WebSocketCdpTransport {
    // A user-owned connection can enumerate pages and attach only to its selected page.
    external: bool,
    selected: std::sync::OnceLock<String>,
    generation: u64,
    next: AtomicU64,
    state: Shared,
    commands: mpsc::Sender<Outbound>,
    changed: watch::Receiver<u64>,
    stop: CancellationToken,
}

impl WebSocketCdpTransport {
    /// The manager supplies only the port/path read from its own new profile.
    pub(crate) async fn connect(port: u16, path: &str) -> Result<Self> {
        Self::connect_endpoint(port, path, false).await
    }

    pub(crate) async fn connect_endpoint(port: u16, path: &str, external: bool) -> Result<Self> {
        let instance_path = path
            .strip_prefix("/devtools/browser/")
            .is_some_and(|token| {
                !token.is_empty()
                    && token.len() <= 128
                    && token
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            });
        // Chrome's interactive consent endpoint has no instance token.
        if port == 0 || !(instance_path || external && path == "/devtools/browser") {
            return Err(BrowserError::Protocol);
        }
        let socket = TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port))
            .await
            .map_err(|_| BrowserError::Disconnected)?;
        let config = WebSocketConfig::default()
            .max_message_size(Some(16 * 1024 * 1024))
            .max_frame_size(Some(16 * 1024 * 1024));
        let (ws, _) =
            client_async_with_config(format!("ws://127.0.0.1:{port}{path}"), socket, Some(config))
                .await
                .map_err(|_| BrowserError::Disconnected)?;
        let (mut sink, mut stream) = ws.split();
        let (commands, mut queue) = mpsc::channel::<Outbound>(CAPACITY);
        let (events, _) = mpsc::channel(CAPACITY);
        let (changes, changed) = watch::channel(0u64);
        let state = Arc::new(Mutex::new(State {
            pending: HashMap::new(),
            events,
            epoch: 0,
            continuity: true,
            accepting: true,
            connected: true,
        }));
        let stop = CancellationToken::new();
        let reader = state.clone();
        let done = stop.clone();
        let receipt = changes.clone();
        tokio::spawn(async move {
            loop {
                let message =
                    tokio::select! {biased; _=done.cancelled()=>break, value=stream.next()=>value};
                let Some(Ok(frame)) = message else { break };
                let raw = match frame {
                    Message::Close(_) => break,
                    Message::Text(text) => text,
                    Message::Ping(_) | Message::Pong(_) => continue,
                    _ => break,
                };
                let Ok(mut frame) = serde_json::from_str::<Value>(&raw) else {
                    break;
                };
                let mut s = reader.lock().expect("transport state");
                if let Some(id) = frame["id"].as_u64() {
                    if let Some(call) = s.pending.remove(&id) {
                        let result = if call.epoch != s.epoch {
                            Err(if call.method.write() {
                                BrowserError::Unknown
                            } else {
                                BrowserError::EventContinuityLost
                            })
                        } else if call.target.session() != frame["sessionId"].as_str() {
                            Err(if call.method.write() {
                                BrowserError::Unknown
                            } else {
                                BrowserError::Protocol
                            })
                        } else if frame["error"]["code"] == -32601 {
                            Err(BrowserError::UnsupportedCapability)
                        } else if frame.get("error").is_some() {
                            Err(BrowserError::Protocol)
                        } else {
                            Ok(frame["result"].take())
                        };
                        let _ = call.reply.send(result);
                        receipt.send_modify(|n| *n = n.wrapping_add(1));
                    }
                } else if let Some(method) = frame["method"].as_str()
                    && s.continuity
                    && s.events
                        .try_send(CdpEvent {
                            epoch: s.epoch,
                            method: method.into(),
                            session: frame["sessionId"].as_str().map(str::to_owned),
                            params: frame["params"].take(),
                        })
                        .is_err()
                {
                    s.continuity = false;
                    s.epoch += 1;
                    receipt.send_modify(|n| *n = n.wrapping_add(1));
                }
            }
            done.cancel();
            disconnect(&reader);
            receipt.send_modify(|n| *n = n.wrapping_add(1));
        });
        let writer = state.clone();
        let done = stop.clone();
        tokio::spawn(async move {
            loop {
                let cmd =
                    tokio::select! {biased; _=done.cancelled()=>break, value=queue.recv()=>value};
                let Some(cmd) = cmd else { break };
                let prepared = {
                    let mut s = writer.lock().expect("transport state");
                    let accepting = s.accepting;
                    let continuous = s.continuity;
                    let epoch = s.epoch;
                    let Some(call) = s.pending.get_mut(&cmd.id) else {
                        continue;
                    };
                    let error = if call.cancel.is_cancelled() {
                        Some(BrowserError::Cancelled)
                    } else if Instant::now() >= call.deadline {
                        Some(BrowserError::Timeout)
                    } else if call.method.write() && !accepting {
                        Some(BrowserError::Paused)
                    } else if !continuous || epoch != call.epoch {
                        Some(BrowserError::EventContinuityLost)
                    } else {
                        None
                    };
                    if let Some(error) = error {
                        let _ = s
                            .pending
                            .remove(&cmd.id)
                            .expect("pending call")
                            .reply
                            .send(Err(error));
                        continue;
                    }
                    let mut frame =
                        json!({"id":cmd.id,"method":call.method.name(),"params":cmd.params});
                    if let Some(session) = call.target.session() {
                        frame["sessionId"] = json!(session);
                    }
                    call.dispatched = true;
                    (Message::Text(frame.to_string().into()), call.deadline)
                };
                if !matches!(
                    timeout_at(prepared.1, sink.send(prepared.0)).await,
                    Ok(Ok(()))
                ) {
                    break;
                }
            }
            done.cancel();
            disconnect(&writer);
            changes.send_modify(|n| *n = n.wrapping_add(1));
        });
        Ok(Self {
            external,
            selected: Default::default(),
            generation: NEXT_GENERATION.fetch_add(1, Ordering::Relaxed),
            next: AtomicU64::new(1),
            state,
            commands,
            changed,
            stop,
        })
    }
}
fn disconnect(state: &Shared) {
    let mut s = state.lock().expect("transport state");
    s.connected = false;
    s.accepting = false;
    for (_, call) in s.pending.drain() {
        let e = if call.dispatched && call.method.write() {
            BrowserError::Unknown
        } else {
            BrowserError::Disconnected
        };
        let _ = call.reply.send(Err(e));
    }
}

impl WebSocketCdpTransport {
    pub(crate) fn select_tab(&self, id: &str) -> Result<()> {
        self.selected
            .set(id.to_owned())
            .map_err(|_| BrowserError::Protocol)
    }
    pub(crate) fn connection_cancel(&self) -> CancellationToken {
        self.stop.clone()
    }
    pub(crate) fn disconnect(&self) {
        self.stop.cancel();
    }
}

impl Drop for WebSocketCdpTransport {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

#[async_trait]
impl CdpTransport for WebSocketCdpTransport {
    async fn unbind(&self) -> Result<()> {
        if !self.external {
            return Err(BrowserError::UnsupportedCapability);
        }
        self.disconnect();
        self.disconnected().await;
        Ok(())
    }
    fn pending_dialog_input(&self, target: &CdpTarget) -> Option<DialogInputReceipt> {
        let CdpTarget::Page {
            target_id,
            session_id,
        } = target
        else {
            return None;
        };
        let state = self.state.lock().ok()?;
        if !state.connected || !state.continuity || !state.accepting {
            return None;
        }
        let mut pending = state.pending.iter().filter(|(_, p)| {
            p.dispatched
                && p.epoch == state.epoch
                && &p.target == target
                && p.dialog_input_call.is_some()
                && !p.cancel.is_cancelled()
                && p.deadline > Instant::now()
        });
        let (id, write) = pending.next()?;
        if pending.next().is_some() {
            return None;
        }
        Some(DialogInputReceipt {
            connection_generation: self.generation,
            request_id: *id,
            tool_call_id: write.dialog_input_call.clone()?,
            target_id: target_id.clone(),
            session_id: session_id.clone(),
        })
    }
    fn subscribe(&self) -> (u64, mpsc::Receiver<CdpEvent>) {
        let (tx, rx) = mpsc::channel(CAPACITY);
        let mut s = self.state.lock().expect("transport state");
        s.events = tx;
        s.epoch += 1;
        s.continuity = true;
        (s.epoch, rx)
    }
    fn check_observation(&self, epoch: u64) -> Result<()> {
        let s = self.state.lock().expect("transport state");
        if !s.connected {
            Err(BrowserError::Disconnected)
        } else if !s.continuity || epoch != s.epoch {
            Err(BrowserError::EventContinuityLost)
        } else {
            Ok(())
        }
    }
    async fn disconnected(&self) {
        self.stop.cancelled().await;
    }
    fn generation(&self) -> u64 {
        self.generation
    }
    async fn call(
        &self,
        target: &CdpTarget,
        method: Method,
        params: Value,
        cancel: &CancellationToken,
        limit: Duration,
    ) -> Result<Value> {
        if self.external {
            let allowed = match target {
                CdpTarget::Browser => match method {
                    Method::Targets | Method::Version => true,
                    Method::Attach => self
                        .selected
                        .get()
                        .is_some_and(|id| params["targetId"].as_str() == Some(id)),
                    _ => false,
                },
                CdpTarget::Page { .. } => self.selected.get().is_some(),
                CdpTarget::ElectronGuest { .. } => false,
            };
            if !allowed {
                return Err(BrowserError::UnsupportedCapability);
            }
        }
        if !method.supports(target) {
            return Err(BrowserError::UnsupportedCapability);
        }
        if cancel.is_cancelled() {
            return Err(BrowserError::Cancelled);
        }
        let dialog_input_call = (method == Method::Mouse && params["type"] == "mouseReleased")
            .then(|| FINAL_CLICK_CALL.try_with(Clone::clone).ok())
            .flatten();
        let deadline = Instant::now()
            + if dialog_input_call.is_some() {
                Duration::from_secs(30)
            } else {
                limit.min(Duration::from_secs(30))
            };
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        {
            let mut s = self.state.lock().expect("transport state");
            if !s.connected {
                return Err(BrowserError::Disconnected);
            }
            if !s.continuity {
                return Err(BrowserError::EventContinuityLost);
            }
            if method.write() && !s.accepting {
                return Err(BrowserError::Paused);
            }
            if s.pending.len() >= CAPACITY {
                return Err(BrowserError::Busy);
            }
            let epoch = s.epoch;
            s.pending.insert(
                id,
                Pending {
                    dialog_input_call,
                    epoch,
                    target: target.clone(),
                    method,
                    dispatched: false,
                    cancel: cancel.clone(),
                    deadline,
                    reply: tx,
                },
            );
            if self.commands.try_send(Outbound { id, params }).is_err() {
                s.pending.remove(&id);
                return Err(BrowserError::Busy);
            }
        }
        let abandoned = tokio::select! { biased;
            reply=rx=>return reply.unwrap_or(Err(BrowserError::Disconnected)),
            _=cancel.cancelled()=>BrowserError::Cancelled,
            _=tokio::time::sleep_until(deadline)=>BrowserError::Timeout,
        };
        let mut s = self.state.lock().expect("transport state");
        if s.pending
            .get(&id)
            .is_some_and(|call| call.dispatched && call.method.write())
        {
            // Keep the original receipt in the drain set. Never submit another command for this call.
            return Err(BrowserError::Unknown);
        }
        s.pending.remove(&id);
        Err(abandoned)
    }
    async fn pause_and_drain(&self, limit: Duration) -> Result<()> {
        let deadline = Instant::now() + limit.min(Duration::from_millis(300));
        let mut changed = self.changed.clone();
        loop {
            {
                let mut s = self.state.lock().expect("transport state");
                s.accepting = false;
                if !s.connected {
                    return Err(BrowserError::Disconnected);
                }
                if !s.pending.values().any(|c| c.dispatched && c.method.write()) {
                    return Ok(());
                }
            }
            if !matches!(timeout_at(deadline, changed.changed()).await, Ok(Ok(()))) {
                return Err(BrowserError::Unknown);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;

    async fn pair() -> (
        WebSocketCdpTransport,
        tokio_tungstenite::WebSocketStream<TcpStream>,
    ) {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let (client, server) = tokio::join!(
            WebSocketCdpTransport::connect(port, "/devtools/browser/fixture"),
            async {
                accept_async(listener.accept().await.unwrap().0)
                    .await
                    .unwrap()
            }
        );
        (client.unwrap(), server)
    }
    async fn next(socket: &mut tokio_tungstenite::WebSocketStream<TcpStream>) -> Value {
        serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap()).unwrap()
    }
    async fn send(socket: &mut tokio_tungstenite::WebSocketStream<TcpStream>, data: Value) {
        socket.send(Message::text(data.to_string())).await.unwrap();
    }

    #[tokio::test]
    async fn cancelled_write_is_unknown_until_late_original_receipt_drains() {
        let (transport, mut fixture) = pair().await;
        let stop = CancellationToken::new();
        let limit = Duration::from_secs(1);
        let command = transport.call(
            &CdpTarget::Browser,
            Method::CreateTarget,
            json!({"url":"about:blank"}),
            &stop,
            limit,
        );
        let cancel = async {
            let call = next(&mut fixture).await;
            stop.cancel();
            call["id"].clone()
        };
        let (result, id) = tokio::join!(command, cancel);
        assert_eq!(result, Err(BrowserError::Unknown));
        assert_eq!(
            transport.pause_and_drain(Duration::from_millis(5)).await,
            Err(BrowserError::Unknown)
        );
        send(
            &mut fixture,
            json!({"id":id,"result":{"targetId":"original"}}),
        )
        .await;
        transport.pause_and_drain(limit).await.unwrap();
        assert_eq!(
            transport
                .call(
                    &CdpTarget::Browser,
                    Method::CreateTarget,
                    json!({}),
                    &CancellationToken::new(),
                    limit
                )
                .await,
            Err(BrowserError::Paused)
        );
    }
    #[tokio::test]
    async fn read_timeout_late_reply_and_wrong_session_are_isolated() {
        let (transport, mut fixture) = pair().await;
        let stop = CancellationToken::new();
        let target = CdpTarget::Page {
            target_id: "p".into(),
            session_id: "a".into(),
        };
        let (result, first) = tokio::join!(
            transport.call(
                &target,
                Method::FrameTree,
                json!({}),
                &stop,
                Duration::from_millis(25)
            ),
            next(&mut fixture)
        );
        assert_eq!(result, Err(BrowserError::Timeout));
        let (result, ()) = tokio::join!(
            transport.call(
                &target,
                Method::FrameTree,
                json!({}),
                &stop,
                Duration::from_secs(1)
            ),
            async {
                let second = next(&mut fixture).await;
                assert_ne!(first["id"], second["id"]);
                send(
                    &mut fixture,
                    json!({"id":first["id"],"sessionId":"a","result":{"stale":true}}),
                )
                .await;
                send(
                    &mut fixture,
                    json!({"id":second["id"],"sessionId":"wrong","result":{}}),
                )
                .await;
            }
        );
        assert_eq!(result, Err(BrowserError::Protocol));
    }
    #[tokio::test]
    async fn receipt_after_resubscription_cannot_validate_an_old_observation() {
        let (transport, mut fixture) = pair().await;
        let stop = CancellationToken::new();
        let (result, ()) = tokio::join!(
            transport.call(
                &CdpTarget::Browser,
                Method::Version,
                json!({}),
                &stop,
                Duration::from_secs(1)
            ),
            async {
                let old = next(&mut fixture).await;
                let (_generation, _fresh) = transport.subscribe();
                send(
                    &mut fixture,
                    json!({"id":old["id"],"result":{"ignored":"old receipt"}}),
                )
                .await;
            }
        );
        assert_eq!(result, Err(BrowserError::EventContinuityLost));
    }
    #[tokio::test]
    async fn event_overrun_invalidates_old_observations_and_disconnect_wakes_pending_calls() {
        let (transport, mut fixture) = pair().await;
        let (epoch, _slow) = transport.subscribe();
        for _ in 0..=CAPACITY {
            send(
                &mut fixture,
                json!({"method":"Page.frameNavigated","params":{}}),
            )
            .await;
        }
        tokio::time::timeout(Duration::from_secs(1), async {
            while transport.check_observation(epoch).is_ok() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let (fresh, _receiver) = transport.subscribe();
        assert_eq!(
            transport.check_observation(epoch),
            Err(BrowserError::EventContinuityLost)
        );
        transport.check_observation(fresh).unwrap();
        let stop = CancellationToken::new();
        let (outcome, ()) = tokio::join!(
            transport.call(
                &CdpTarget::Browser,
                Method::CreateTarget,
                json!({}),
                &stop,
                Duration::from_secs(1)
            ),
            async {
                let _ = next(&mut fixture).await;
                fixture.close(None).await.unwrap();
            }
        );
        assert_eq!(outcome, Err(BrowserError::Unknown));
    }
}
