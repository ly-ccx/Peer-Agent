//! Observe the admitted frame sessions and handle browser-owned events outside of the action slot.
use crate::{
    BrowserError, CancellationToken,
    egress::Proxy,
    transport::{CdpEvent, CdpTarget, CdpTransport, Method},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{mpsc, watch};

type Result<T> = std::result::Result<T, BrowserError>;
const CALL_LIMIT: Duration = Duration::from_secs(5);
#[derive(Clone)]
pub(crate) struct Document {
    pub target: CdpTarget,
    pub url: String,
    pub main: bool,
    loader: Option<String>,
    loaded: bool,
}
#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DialogNotice {
    pub dialog_id: String,
    pub kind: String,
    pub origin: String,
}
#[derive(Clone)]
struct OpenDialog {
    target: CdpTarget,
    origin: String,
    notice: DialogNotice,
    input: Option<crate::DialogInputReceipt>,
}
#[derive(Default)]
struct State {
    subscription: u64,
    documents: BTreeMap<String, Document>,
    root: Option<String>,
    epoch: u64,
    dialog: Option<OpenDialog>,
    network_errors: u32,
    console_errors: u32,
    requests: std::collections::HashSet<(String, String)>,
    last_network_event: Option<tokio::time::Instant>,
    download: Option<mpsc::Sender<Value>>,
}
pub(crate) struct DownloadWatch(Arc<Mutex<State>>);
impl Drop for DownloadWatch {
    fn drop(&mut self) {
        self.0.lock().expect("browser state").download.take();
    }
}
pub struct CdpSupervisor {
    transport: Arc<dyn CdpTransport>,
    proxy: Arc<Proxy>,
    state: Arc<Mutex<State>>,
    changed: watch::Receiver<u64>,
    stop: CancellationToken,
    pub(crate) context_id: String,
    pub context_creation_time: Duration,
}
impl Drop for CdpSupervisor {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}
pub(crate) async fn command(
    transport: &Arc<dyn CdpTransport>,
    target: &CdpTarget,
    method: Method,
    params: Value,
    stop: &CancellationToken,
) -> Result<Value> {
    transport
        .call(target, method, params, stop, CALL_LIMIT)
        .await
}
impl CdpSupervisor {
    pub(crate) async fn start(transport: Arc<dyn CdpTransport>, proxy: Arc<Proxy>) -> Result<Self> {
        let stop = CancellationToken::new();
        // The default profile's startup tab is never selected. Only this owned
        // browser context and its explicitly created page can become the root.
        let began = tokio::time::Instant::now();
        let context_id = command(&transport, &CdpTarget::Browser, Method::CreateContext,
            json!({"disposeOnDetach":true,"proxyServer":format!("http://{}",proxy.address.ok_or(BrowserError::TargetKindUnavailable)?),"proxyBypassList":"<-loopback>"}), &stop)
            .await?["browserContextId"].as_str().ok_or(BrowserError::Protocol)?.to_owned();
        let context_creation_time = began.elapsed();
        command(
            &transport,
            &CdpTarget::Browser,
            Method::SetDownload,
            json!({"behavior":"deny","browserContextId":context_id,"eventsEnabled":true}),
            &stop,
        )
        .await?;
        let root_target = command(
            &transport,
            &CdpTarget::Browser,
            Method::CreateTarget,
            json!({"url":"about:blank","browserContextId":context_id}),
            &stop,
        )
        .await?["targetId"]
            .as_str()
            .ok_or(BrowserError::Protocol)?
            .to_owned();
        Self::watch(
            transport,
            proxy,
            root_target,
            context_id,
            context_creation_time,
            stop,
        )
        .await
    }

    pub(crate) async fn start_persistent(
        transport: Arc<dyn CdpTransport>,
        proxy: Arc<Proxy>,
    ) -> Result<Self> {
        let stop = CancellationToken::new();
        let began = tokio::time::Instant::now();
        let page = command(
            &transport,
            &CdpTarget::Browser,
            Method::CreateTarget,
            json!({"url":"about:blank"}),
            &stop,
        )
        .await?;
        let root = page["targetId"]
            .as_str()
            .ok_or(BrowserError::Protocol)?
            .to_owned();
        Self::watch(transport, proxy, root, String::new(), began.elapsed(), stop).await
    }
    pub(crate) async fn start_embedded(
        transport: Arc<dyn CdpTransport>,
        proxy: Arc<Proxy>,
        root_target: String,
        elapsed: Duration,
    ) -> Result<Self> {
        Self::watch(
            transport,
            proxy,
            root_target,
            String::new(),
            elapsed,
            CancellationToken::new(),
        )
        .await
    }

    async fn watch(
        transport: Arc<dyn CdpTransport>,
        proxy: Arc<Proxy>,
        root_target: String,
        context_id: String,
        context_creation_time: Duration,
        stop: CancellationToken,
    ) -> Result<Self> {
        let kind = proxy.kind();
        let external_root = root_target.clone();
        let (event_epoch, mut events) = transport.subscribe();
        let state = Arc::new(Mutex::new(State {
            subscription: event_epoch,
            ..State::default()
        }));
        let (tx, mut rx) = watch::channel(0u64);
        let router = Router {
            root_target,
            transport: transport.clone(),
            proxy: proxy.clone(),
            state: state.clone(),
            stop: stop.clone(),
            changed: tx,
        };
        tokio::spawn(async move {
            let mut subscription = event_epoch;
            let mut recovering = false;
            loop {
                let event = tokio::select! {biased;_=router.stop.cancelled()=>break,_=router.transport.disconnected()=>break,e=events.recv()=>e};
                let Some(event) = event else { break };
                let status = router.transport.check_observation(subscription);
                if matches!(status, Err(BrowserError::EventContinuityLost)) {
                    router.proxy.suspend();
                    router.invalidate();
                    if recovering {
                        break;
                    }
                    recovering = true;
                    (subscription, events) = router.transport.subscribe();
                    // Reattach only to the original managed page. Fetch stays enabled;
                    // lost or interrupted requests never acquire a replacement grant.
                    if kind == crate::TargetKind::ExplicitAttach {
                        break;
                    }
                    if kind == crate::TargetKind::ManagedIsolated
                        && command(
                            &router.transport,
                            &CdpTarget::Browser,
                            Method::Attach,
                            json!({"targetId":router.root_target,"flatten":true}),
                            &router.stop,
                        )
                        .await
                        .is_err()
                    {
                        break;
                    }
                    continue;
                }
                if status.is_err() || event.epoch != subscription {
                    break;
                }
                if let Err(error) = router.event(event).await {
                    if error == BrowserError::EventContinuityLost {
                        continue;
                    }
                    break;
                }
                if recovering {
                    let mut state = router.state.lock().expect("browser state");
                    if state.root.is_some() {
                        state.subscription = subscription;
                        router.proxy.resume_without_grant();
                        recovering = false;
                    }
                }
            }
            router.proxy.suspend();
            router.invalidate();
            if kind == crate::TargetKind::ExplicitAttach {
                let _ = router.transport.unbind().await;
            }
            router.proxy.close().await;
        });
        if kind == crate::TargetKind::ExplicitAttach {
            command(
                &transport,
                &CdpTarget::Browser,
                Method::Attach,
                json!({"targetId":external_root,"flatten":true}),
                &stop,
            )
            .await?;
        }
        if kind == crate::TargetKind::ManagedIsolated {
            command(
                &transport,
                &CdpTarget::Browser,
                Method::SetDownload,
                json!({"behavior":"deny","eventsEnabled":true}),
                &stop,
            )
            .await?;
            // Register network admission at the browser root before any untrusted document.
            // Child attachment is asynchronous and cannot by itself guard its first request.
            command(
                &transport,
                &CdpTarget::Browser,
                Method::EnableFetch,
                json!({"handleAuthRequests":true}),
                &stop,
            )
            .await?;
            command(
                &transport,
                &CdpTarget::Browser,
                Method::AutoAttach,
                attach_args(),
                &stop,
            )
            .await?;
        }
        tokio::time::timeout(CALL_LIMIT, async {
            loop {
                if state.lock().expect("browser state").root.is_some() {
                    return Ok(());
                }
                rx.changed().await.map_err(|_| BrowserError::Disconnected)?;
            }
        })
        .await
        .map_err(|_| BrowserError::Timeout)??;
        Ok(Self {
            transport,
            proxy,
            state,
            changed: rx,
            stop,
            context_id,
            context_creation_time,
        })
    }
    pub(crate) fn watch_download(&self, tx: mpsc::Sender<Value>) -> Result<DownloadWatch> {
        let mut state = self.state.lock().expect("browser state");
        if state.download.is_some() {
            return Err(BrowserError::Busy);
        }
        state.download = Some(tx);
        Ok(DownloadWatch(self.state.clone()))
    }
    pub fn document_epoch(&self) -> Result<u64> {
        let state = self.state.lock().expect("browser state");
        self.transport.check_observation(state.subscription)?;
        Ok(state.epoch)
    }
    pub fn main_origin(&self) -> Result<String> {
        let document = self
            .documents()?
            .into_iter()
            .find(|doc| doc.main)
            .ok_or(BrowserError::Disconnected)?;
        let url = url::Url::parse(&document.url).map_err(|_| BrowserError::OriginDenied)?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(BrowserError::OriginDenied);
        }
        Ok(url.origin().ascii_serialization())
    }
    pub(crate) fn documents(&self) -> Result<Vec<Document>> {
        self.document_epoch()?;
        Ok(self
            .state
            .lock()
            .expect("browser state")
            .documents
            .values()
            .cloned()
            .collect())
    }
    fn main(&self) -> Result<CdpTarget> {
        self.documents()?
            .into_iter()
            .find(|d| d.main)
            .map(|d| d.target)
            .ok_or(BrowserError::Disconnected)
    }
    pub(crate) fn network_idle(
        &self,
        since: tokio::time::Instant,
        quiet: Duration,
    ) -> Result<bool> {
        self.document_epoch()?;
        let state = self.state.lock().expect("browser state");
        Ok(state.requests.is_empty()
            && state
                .last_network_event
                .unwrap_or(since)
                .max(since)
                .elapsed()
                >= quiet)
    }

    pub(crate) fn navigation_complete(&self) -> Result<bool> {
        Ok(self
            .documents()?
            .iter()
            .any(|d| d.main && d.loaded && d.loader.is_some()))
    }

    pub fn error_counts(&self) -> Result<(u32, u32)> {
        self.document_epoch()?;
        let s = self.state.lock().expect("browser state");
        Ok((s.network_errors, s.console_errors))
    }
    pub async fn navigate(&self, url: &str, cancel: &CancellationToken) -> Result<()> {
        self.proxy.check_request(url, "GET").await?;
        let target = self.main()?;
        let mut changed = self.changed.clone();
        // Page.navigate can withhold its receipt until Chrome receives HTTP response
        // headers. Share the two original five-second budgets across receipt and load.
        let deadline = tokio::time::Instant::now() + CALL_LIMIT * 2;
        let result = self
            .transport
            .call(
                &target,
                Method::Navigate,
                json!({"url":url}),
                cancel,
                deadline.saturating_duration_since(tokio::time::Instant::now()),
            )
            .await?;
        if let Some(error) = result["errorText"].as_str() {
            return Err(
                if matches!(
                    error,
                    "net::ERR_BLOCKED_BY_CLIENT" | "net::ERR_ACCESS_DENIED"
                ) {
                    BrowserError::OriginDenied
                } else {
                    BrowserError::NavigationFailed
                },
            );
        }
        let Some(loader) = result["loaderId"].as_str() else {
            // Chromium omits the loader for a successful same-document navigation.
            return Ok(());
        };
        let wait = async {
            loop {
                if self
                    .documents()?
                    .iter()
                    .any(|d| d.main && d.loaded && d.loader.as_deref() == Some(loader))
                {
                    return Ok(());
                }
                changed
                    .changed()
                    .await
                    .map_err(|_| BrowserError::Disconnected)?;
            }
        };
        tokio::select! {biased;_=cancel.cancelled()=>Err(BrowserError::Cancelled),r=tokio::time::timeout_at(deadline,wait)=>r.map_err(|_|BrowserError::Timeout)?}
    }
    async fn admitted_dialog(&self) -> Result<Option<OpenDialog>> {
        let pending = {
            let s = self.state.lock().expect("browser state");
            self.transport.check_observation(s.subscription)?;
            s.dialog.clone()
        };
        let Some(pending) = pending else {
            return Ok(None);
        };
        self.proxy.check_request(&pending.origin, "GET").await?;
        let state = self.state.lock().expect("browser state");
        self.transport.check_observation(state.subscription)?;
        if state.dialog.as_ref().map(|d| &d.notice.dialog_id) != Some(&pending.notice.dialog_id) {
            return Err(BrowserError::StaleElementRef);
        }
        Ok(Some(pending))
    }

    /// Only a real opening on the session still awaiting this exact input can yield the call.
    pub async fn wait_for_input_dialog(
        &self,
        call: &str,
    ) -> Option<(DialogNotice, crate::DialogInputReceipt)> {
        let mut changed = self.changed.clone();
        loop {
            {
                let state = self.state.lock().ok()?;
                self.transport.check_observation(state.subscription).ok()?;
                if let Some(dialog) = &state.dialog
                    && let Some(receipt) = &dialog.input
                    && receipt.tool_call_id == call
                    && self.transport.pending_dialog_input(&dialog.target).as_ref() == Some(receipt)
                {
                    return Some((dialog.notice.clone(), receipt.clone()));
                }
            }
            tokio::select! {
                _ = self.transport.disconnected() => return None,
                event = changed.changed() => { event.ok()?; }
            }
        }
    }
    pub async fn pending_dialog(&self) -> Result<Option<DialogNotice>> {
        Ok(self.admitted_dialog().await?.map(|d| d.notice))
    }

    pub async fn dialog(
        &self,
        dialog_id: &str,
        accept: bool,
        prompt: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let pending = self
            .admitted_dialog()
            .await?
            .ok_or(BrowserError::StaleElementRef)?;
        if dialog_id != pending.notice.dialog_id
            || pending.input.as_ref().is_some_and(|write| {
                self.transport
                    .pending_dialog_input(&pending.target)
                    .as_ref()
                    != Some(write)
            })
        {
            return Err(BrowserError::StaleElementRef);
        }
        if prompt.is_some() && (!accept || pending.notice.kind != "prompt") {
            return Err(BrowserError::Protocol);
        }
        let mut params = json!({"accept":accept});
        if let Some(input) = prompt {
            params["promptText"] = json!(input);
        }
        command(
            &self.transport,
            &pending.target,
            Method::HandleDialog,
            params,
            cancel,
        )
        .await
        .map(|_| ())
    }
}
fn attach_args() -> Value {
    json!({"autoAttach":true,"waitForDebuggerOnStart":false,"flatten":true})
}

struct Router {
    root_target: String,
    transport: Arc<dyn CdpTransport>,
    proxy: Arc<Proxy>,
    state: Arc<Mutex<State>>,
    stop: CancellationToken,
    changed: watch::Sender<u64>,
}
impl Router {
    fn invalidate(&self) {
        let mut s = self.state.lock().expect("browser state");
        let epoch = s.epoch + 1;
        *s = State {
            epoch,
            ..State::default()
        };
        self.changed.send_modify(|n| *n = n.wrapping_add(1));
    }
    async fn event(&self, e: CdpEvent) -> Result<()> {
        let p = e.params;
        if e.session.is_none()
            && matches!(
                e.method.as_str(),
                "Browser.downloadWillBegin" | "Browser.downloadProgress"
            )
        {
            let mut state = self.state.lock().expect("browser state");
            if state
                .download
                .as_ref()
                .is_some_and(|tx| tx.try_send(p).is_err())
            {
                state.download.take();
            }
            return Ok(());
        }
        if e.method.starts_with("Fetch.") {
            let target = if let Some(session) = &e.session {
                let state = self.state.lock().expect("browser state");
                let Some(doc) = state.documents.get(session) else {
                    return Ok(());
                };
                doc.target.clone()
            } else {
                CdpTarget::Browser
            };
            let (method, params) = match e.method.as_str() {
                "Fetch.authRequired" => (
                    Method::AnswerAuth,
                    json!({"requestId":p["requestId"],"authChallengeResponse":self.proxy.credentials(&p["authChallenge"])}),
                ),
                "Fetch.requestPaused" => {
                    let request = &p["request"];
                    let allowed = match (request["url"].as_str(), request["method"].as_str()) {
                        (Some(url), Some(method)) => {
                            self.proxy.check_request(url, method).await.is_ok()
                        }
                        _ => false,
                    };
                    if allowed {
                        (Method::ContinueRequest, json!({"requestId":p["requestId"]}))
                    } else {
                        (
                            Method::FailRequest,
                            json!({"requestId":p["requestId"],"errorReason":"BlockedByClient"}),
                        )
                    }
                }
                _ => return Ok(()),
            };
            return match command(&self.transport, &target, method, params, &self.stop).await {
                // The guest closes interception during drain. A late settlement
                // is refused before CDP dispatch; keep watching the same lease.
                Err(BrowserError::Paused) if matches!(target, CdpTarget::ElectronGuest { .. }) => {
                    Ok(())
                }
                result => result.map(|_| ()),
            };
        }
        if e.method == "Target.attachedToTarget" {
            let info = &p["targetInfo"];
            let Some(kind) = info["type"].as_str() else {
                return Ok(());
            };
            if !matches!(kind, "page" | "iframe") {
                return Ok(());
            }
            let session = p["sessionId"]
                .as_str()
                .ok_or(BrowserError::Protocol)?
                .to_owned();
            let id = info["targetId"]
                .as_str()
                .ok_or(BrowserError::Protocol)?
                .to_owned();
            if kind == "iframe"
                && e.session.as_ref().is_none_or(|parent| {
                    !self
                        .state
                        .lock()
                        .expect("browser state")
                        .documents
                        .contains_key(parent)
                })
            {
                return Ok(());
            }
            if kind == "page" && id != self.root_target {
                return Ok(());
            }
            let target = if self.proxy.kind() == crate::TargetKind::EmbeddedWorkbench {
                let target = CdpTarget::ElectronGuest {
                    target_id: id,
                    session_id: session.clone(),
                };
                command(
                    &self.transport,
                    &target,
                    Method::EnableFetch,
                    json!({"handleAuthRequests":true}),
                    &self.stop,
                )
                .await?;
                target
            } else {
                CdpTarget::Page {
                    target_id: id,
                    session_id: session.clone(),
                }
            };
            if self.proxy.kind() == crate::TargetKind::ExplicitAttach {
                command(
                    &self.transport,
                    &target,
                    Method::EnableFetch,
                    json!({}),
                    &self.stop,
                )
                .await?;
            }
            for (method, params) in [
                (Method::EnablePage, json!({})),
                (Method::EnableDom, json!({})),
                (Method::EnableNetwork, json!({})),
                (Method::EnableLog, json!({})),
                (Method::AutoAttach, attach_args()),
            ] {
                command(&self.transport, &target, method, params, &self.stop).await?;
            }
            let mut s = self.state.lock().expect("browser state");
            let main = kind == "page" && s.root.is_none();
            if main {
                s.root = Some(session.clone());
            }
            s.documents.insert(
                session,
                Document {
                    main,
                    loader: None,
                    loaded: false,
                    target,
                    url: info["url"].as_str().unwrap_or("").into(),
                },
            );
            s.epoch += 1;
        } else if e.method == "Target.detachedFromTarget" {
            let mut s = self.state.lock().expect("browser state");
            if let Some(id) = p["sessionId"].as_str() {
                s.documents.remove(id);
                s.requests.retain(|(session, _)| session != id);
            }
            s.epoch += 1;
        } else if let Some(session) = e.session {
            let doc = self
                .state
                .lock()
                .expect("browser state")
                .documents
                .get(&session)
                .cloned();
            let Some(doc) = doc else { return Ok(()) };
            match e.method.as_str() {
                "Page.frameNavigated" => {
                    let mut s = self.state.lock().expect("browser state");
                    s.epoch += 1;
                    let is_root = p["frame"]["parentId"].is_null()
                        || matches!(&doc.target, CdpTarget::Page {target_id,..} | CdpTarget::ElectronGuest {target_id,..} if Some(target_id.as_str()) == p["frame"]["id"].as_str());
                    if is_root && let Some(doc) = s.documents.get_mut(&session) {
                        doc.loader = p["frame"]["loaderId"].as_str().map(str::to_owned);
                        doc.loaded = false;
                        doc.url = p["frame"]["url"].as_str().unwrap_or("").into();
                    }
                }
                "Page.loadEventFired" => {
                    if let Some(doc) = self
                        .state
                        .lock()
                        .expect("browser state")
                        .documents
                        .get_mut(&session)
                    {
                        doc.loaded = true;
                    }
                }
                "Page.navigatedWithinDocument" => {
                    self.state.lock().expect("browser state").epoch += 1;
                }
                "Peer.forceReobserve"
                | "DOM.documentUpdated"
                | "Page.frameDetached"
                | "Page.frameResized" => {
                    self.state.lock().expect("browser state").epoch += 1;
                }
                "Page.javascriptDialogOpening" => {
                    let kind = p["type"].as_str().unwrap_or("");
                    if kind == "beforeunload" {
                        command(
                            &self.transport,
                            &doc.target,
                            Method::HandleDialog,
                            json!({"accept":false}),
                            &self.stop,
                        )
                        .await?;
                    } else if matches!(kind, "alert" | "confirm" | "prompt") {
                        let dialog = OpenDialog {
                            input: self.transport.pending_dialog_input(&doc.target),
                            target: doc.target,
                            origin: p["url"].as_str().unwrap_or("").to_owned(),
                            notice: DialogNotice {
                                dialog_id: uuid::Uuid::new_v4().to_string(),
                                kind: kind.to_owned(),
                                origin: url::Url::parse(p["url"].as_str().unwrap_or(""))
                                    .ok()
                                    .filter(|u| matches!(u.scheme(), "http" | "https"))
                                    .map(|u| u.origin().ascii_serialization())
                                    .unwrap_or_default(),
                            },
                        };
                        self.state.lock().expect("browser state").dialog = Some(dialog);
                    }
                }
                "Page.javascriptDialogClosed" => {
                    let mut state = self.state.lock().expect("browser state");
                    if state
                        .dialog
                        .as_ref()
                        .is_some_and(|d| d.target == doc.target)
                    {
                        state.dialog = None;
                    }
                }
                "Network.requestWillBeSent"
                | "Network.loadingFinished"
                | "Network.loadingFailed" => {
                    let id = p["requestId"]
                        .as_str()
                        .filter(|s| s.len() <= 128)
                        .ok_or(BrowserError::Protocol)?;
                    let mut s = self.state.lock().expect("browser state");
                    let key = (session, id.to_owned());
                    if e.method == "Network.requestWillBeSent" {
                        if s.requests.len() >= 2048 && !s.requests.contains(&key) {
                            return Err(BrowserError::EventContinuityLost);
                        }
                        s.requests.insert(key);
                    } else {
                        s.requests.remove(&key);
                        if e.method == "Network.loadingFailed" {
                            s.network_errors = s.network_errors.saturating_add(1);
                        }
                    }
                    s.last_network_event = Some(tokio::time::Instant::now());
                }
                "Log.entryAdded" if p["entry"]["level"] == "error" => {
                    let mut s = self.state.lock().expect("browser state");
                    s.console_errors = s.console_errors.saturating_add(1);
                }
                _ => return Ok(()),
            }
        }
        self.changed.send_modify(|n| *n = n.wrapping_add(1));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::managed::Owner;
    struct Subscription {
        epoch: u64,
        events: Option<mpsc::Sender<CdpEvent>>,
        reattachments: usize,
    }
    struct FixtureTransport(Mutex<Subscription>);
    impl FixtureTransport {
        fn attach(s: &Subscription, session: &str) {
            s.events.as_ref().unwrap().try_send(CdpEvent {epoch:s.epoch, method:"Target.attachedToTarget".into(), session:None,
                params:json!({"sessionId":session,"targetInfo":{"targetId":"original","type":"page","url":"about:blank"}})}).unwrap();
        }
        fn lose_event(&self) {
            let mut s = self.0.lock().unwrap();
            // Match the real transport's overflow transition after an older event queued.
            Self::attach(&s, "invalid");
            s.epoch += 1;
        }
    }
    #[async_trait::async_trait]
    impl CdpTransport for FixtureTransport {
        fn generation(&self) -> u64 {
            1
        }
        fn subscribe(&self) -> (u64, mpsc::Receiver<CdpEvent>) {
            let (tx, rx) = mpsc::channel(2);
            let mut s = self.0.lock().unwrap();
            s.epoch += 1;
            s.events = Some(tx);
            (s.epoch, rx)
        }
        fn check_observation(&self, epoch: u64) -> Result<()> {
            if self.0.lock().unwrap().epoch == epoch {
                Ok(())
            } else {
                Err(BrowserError::EventContinuityLost)
            }
        }
        async fn disconnected(&self) {
            std::future::pending().await
        }
        async fn pause_and_drain(&self, _: Duration) -> Result<()> {
            Ok(())
        }
        async fn call(
            &self,
            target: &CdpTarget,
            method: Method,
            params: Value,
            _: &CancellationToken,
            _: Duration,
        ) -> Result<Value> {
            let mut s = self.0.lock().unwrap();
            match method {
                Method::CreateContext => Ok(json!({"browserContextId":"owned"})),
                Method::CreateTarget => Ok(json!({"targetId":"original"})),
                Method::AutoAttach if *target == CdpTarget::Browser => {
                    Self::attach(&s, "first");
                    Ok(json!({}))
                }
                Method::Attach => {
                    assert_eq!(params["targetId"], "original");
                    s.reattachments += 1;
                    Self::attach(&s, "new-session");
                    Ok(json!({"sessionId":"new-session"}))
                }
                Method::SetDownload
                | Method::EnableFetch
                | Method::EnablePage
                | Method::EnableDom
                | Method::EnableNetwork
                | Method::EnableLog
                | Method::AutoAttach => Ok(json!({})),
                _ => panic!("unexpected command while recovering observation"),
            }
        }
    }
    #[tokio::test]
    async fn lost_events_rebind_same_page_and_discard_old_documents() {
        let fixture = Arc::new(FixtureTransport(Mutex::new(Subscription {
            epoch: 0,
            events: None,
            reattachments: 0,
        })));
        let proxy = Arc::new(
            Proxy::bind(
                Owner {
                    bot: "bot".into(),
                    conversation: "conv".into(),
                    target_key: "tab".into(),
                },
                "owned".into(),
            )
            .await
            .unwrap(),
        );
        let supervisor = CdpSupervisor::start(fixture.clone(), proxy.clone())
            .await
            .unwrap();
        let first = supervisor.document_epoch().unwrap();
        fixture.lose_event();
        assert_eq!(
            supervisor.document_epoch(),
            Err(BrowserError::EventContinuityLost)
        );
        tokio::time::timeout(Duration::from_secs(1), async {
            while supervisor.document_epoch().is_err() {
                tokio::task::yield_now().await
            }
        })
        .await
        .unwrap();
        assert!(supervisor.document_epoch().unwrap() > first);
        let documents = supervisor.documents().unwrap();
        assert_eq!(documents.len(), 1);
        assert!(
            matches!(&documents[0].target,CdpTarget::Page{session_id,target_id} if session_id=="new-session" && target_id=="original")
        );
        assert_eq!(fixture.0.lock().unwrap().reattachments, 1);
        assert_eq!(
            proxy.check_request("https://example.test", "GET").await,
            Err(BrowserError::OriginDenied)
        );
        drop(supervisor);
        proxy.close().await;
    }
}
