use crate::{
    ApprovalReceipt, ApprovalSubmission, ClientHandshake, D3Delta, D3Snapshot, DeviceGrant,
    DispatchReceipt, Error, Event, HandoffCommit, HandoffCommitReceipt, HandoffPreviewReceipt,
    HandoffTarget, HardwareKeyStore, HostEndpoint, HostSession, MAX_NOISE_PLAINTEXT, Mutation,
    MutationState, OfflineMirror, PairedDevice, PushEnvelope, PushSubscription, Rejection,
    RelayAccess, ReleaseRuntimeReceipt, ResolveApproval, Result, RevocationReceipt, SecureChannel,
    SendMessage, SyncCursor, attest_approval,
    pairing::{decode, encode},
    valid_id, validate_approval,
};
use futures_util::stream::{FuturesOrdered, StreamExt};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::HashMap,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::Mutex as AsyncMutex,
    time::{Instant, timeout, timeout_at},
};
use uuid::Uuid;

const PROBE_TIMEOUT: Duration = Duration::from_millis(300);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const CALL_TIMEOUT: Duration = Duration::from_secs(5);
const STOP_TIMEOUT: Duration = Duration::from_millis(500);
const MAX_WIRE_BYTES: usize = 5 * 1024 * 1024;

pub type TransportFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;

/// Platform adapters own mDNS discovery, TLS validation and socket lifetime.
/// Returning a socket only means the candidate is reachable.
pub trait HostConnector: Send + Sync {
    fn dial<'a>(
        &'a self,
        host_id: &'a str,
        endpoint: &'a HostEndpoint,
        relay_access: Option<&'a RelayAccess>,
    ) -> TransportFuture<'a, Box<dyn FrameTransport>>;
}

/// Daemon seam for retiring relay routes and push delivery after local revocation.
pub trait DeviceRevocationAdapter: Send + Sync {
    fn retire<'a>(&'a self, host_id: &'a str, device_id: &'a str) -> TransportFuture<'a, ()>;
}

/// Ordered message transport. Dropping it must close/cancel the underlying connection.
pub trait FrameTransport: Send {
    fn send(&mut self, frame: Vec<u8>) -> TransportFuture<'_, ()>;
    fn receive(&mut self) -> TransportFuture<'_, Vec<u8>>;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StopTarget {
    pub request_id: Uuid,
    pub run_id: String,
    pub attempt_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "status",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum StopReceipt {
    Requested { request_id: Uuid },
    Stopped { request_id: Uuid },
    Unknown { request_id: Uuid },
}

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "payload",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum RemoteRequest {
    LogicalSnapshotV2 {
        workspace_id: String,
        sources: Vec<crate::LegacySource>,
        cursor: Option<String>,
    },
    Sync {
        after_seq: u64,
    },
    Dispatch {
        mutation: Mutation,
    },
    Reconcile {
        client_mutation_id: Uuid,
        dispatch_id: Uuid,
    },
    Approval(ApprovalSubmission),
    Stop(StopTarget),
    SyncSnapshot,
    SyncSnapshotPage {
        event_seq: u64,
        offset: u64,
    },
    SyncDelta {
        since_event_seq: u64,
    },
    SendMessage(SendMessage),
    ResolveApproval(ResolveApproval),
    ConversationHandoffPreview(HandoffTarget),
    ConversationHandoffCommit(HandoffCommit),
    ReleaseRuntimePool {
        instance_id: Option<String>,
    },
    ListPairedDevices,
    RevokePairedDevice {
        device_id: String,
    },
    RegisterPushSubscription(PushSubscription),
    UnregisterPushSubscription,
    PullPushEnvelopes {
        since_event_seq: u64,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "payload",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum RemoteResponse {
    LogicalSnapshotV2(Box<crate::LogicalSnapshotV2>),
    Sync { events: Vec<Event>, more: bool },
    Dispatch(DispatchReceipt),
    Approval(ApprovalReceipt),
    Stop(StopReceipt),
    Denied,
    Snapshot(D3Snapshot),
    Delta(D3Delta),
    HandoffPreview(HandoffPreviewReceipt),
    HandoffCommit(HandoffCommitReceipt),
    RuntimeReleased(ReleaseRuntimeReceipt),
    PairedDevices(Vec<PairedDevice>),
    DeviceRevocation(RevocationReceipt),
    PushSubscriptionChanged { changed: bool },
    PushEnvelopes(Vec<PushEnvelope>),
    Rejected(Rejection),
}

trait FrameCipher {
    fn seal_frame(&mut self, data: &[u8]) -> Result<Vec<u8>>;
    fn open_frame(&mut self, frame: &[u8]) -> Result<Vec<u8>>;
}

impl FrameCipher for SecureChannel {
    fn seal_frame(&mut self, data: &[u8]) -> Result<Vec<u8>> {
        self.seal(data)
    }
    fn open_frame(&mut self, frame: &[u8]) -> Result<Vec<u8>> {
        self.open(frame)
    }
}

impl FrameCipher for HostSession {
    fn seal_frame(&mut self, data: &[u8]) -> Result<Vec<u8>> {
        self.seal(data)
    }
    fn open_frame(&mut self, frame: &[u8]) -> Result<Vec<u8>> {
        self.open(frame)
    }
}

async fn send_record<T: Serialize>(
    cipher: &mut (impl FrameCipher + Send),
    wire: &mut dyn FrameTransport,
    record: &T,
) -> Result<()> {
    let bytes = encode(record)?;
    if bytes.len() > MAX_WIRE_BYTES {
        return Err(Error::Invalid);
    }
    let len = (bytes.len() as u32).to_be_bytes();
    wire.send(cipher.seal_frame(&len)?).await?;
    for chunk in bytes.chunks(MAX_NOISE_PLAINTEXT) {
        wire.send(cipher.seal_frame(chunk)?).await?;
    }
    Ok(())
}

async fn receive_record<T: DeserializeOwned>(
    cipher: &mut (impl FrameCipher + Send),
    wire: &mut dyn FrameTransport,
) -> Result<T> {
    let header = cipher.open_frame(&wire.receive().await?)?;
    let len = u32::from_be_bytes(header.try_into().map_err(|_| Error::Invalid)?) as usize;
    if len == 0 || len > MAX_WIRE_BYTES {
        return Err(Error::Invalid);
    }
    let mut bytes = Vec::new();
    while bytes.len() < len {
        let plaintext = cipher.open_frame(&wire.receive().await?)?;
        if plaintext.len() != (len - bytes.len()).min(MAX_NOISE_PLAINTEXT) {
            return Err(Error::Invalid);
        }
        bytes.extend_from_slice(&plaintext);
    }
    decode(&bytes)
}

impl HostSession {
    /// Drop the session on any read or write error. Each request contains one
    /// record from the authenticated device, scoped to the host's existing grant.
    pub async fn read_request(&mut self, wire: &mut dyn FrameTransport) -> Result<RemoteRequest> {
        receive_record(self, wire).await
    }

    pub async fn write_response(
        &mut self,
        wire: &mut dyn FrameTransport,
        response: RemoteResponse,
    ) -> Result<()> {
        send_record(self, wire, &response).await
    }
    /// The only reply permitted after the durable revocation has been published.
    pub async fn write_final_revocation(
        &mut self,
        wire: &mut dyn FrameTransport,
        receipt: RevocationReceipt,
    ) -> Result<()> {
        if !receipt.revoked {
            return Err(Error::Conflict);
        }
        let channel = self.revoked_channel(&receipt.device_id)?;
        send_record(channel, wire, &RemoteResponse::DeviceRevocation(receipt)).await
    }
}

#[cfg(feature = "test-fixtures")]
pub async fn request_over_noise(
    channel: &mut SecureChannel,
    wire: &mut dyn FrameTransport,
    request: RemoteRequest,
) -> Result<RemoteResponse> {
    send_record(channel, wire, &request).await?;
    receive_record(channel, wire).await
}

struct Route {
    endpoint: HostEndpoint,
    wire: Box<dyn FrameTransport>,
    channel: SecureChannel,
}

impl Route {
    async fn request(&mut self, request: RemoteRequest) -> Result<RemoteResponse> {
        send_record(&mut self.channel, &mut *self.wire, &request).await?;
        receive_record(&mut self.channel, &mut *self.wire).await
    }
}

struct PairedHost {
    grant: DeviceGrant,
    route: Option<Route>,
    retired: bool,
}

pub struct HostConnectionPool {
    mirror: Arc<OfflineMirror>,
    hosts: Mutex<HashMap<String, Arc<AsyncMutex<PairedHost>>>>,
}

impl HostConnectionPool {
    pub fn new(mirror: Arc<OfflineMirror>) -> Self {
        Self {
            mirror,
            hosts: Mutex::new(HashMap::new()),
        }
    }

    /// Idempotent for the existing credential. A new pairing must explicitly
    /// retire the old route before replacing it.
    pub async fn register(&self, grant: DeviceGrant) -> Result<()> {
        let existing = {
            let mut hosts = self.hosts.lock().map_err(|_| Error::Offline)?;
            if let Some(existing) = hosts.get(grant.host_id()) {
                existing.clone()
            } else {
                hosts.insert(
                    grant.host_id().into(),
                    Arc::new(AsyncMutex::new(PairedHost {
                        grant,
                        route: None,
                        retired: false,
                    })),
                );
                return Ok(());
            }
        };
        let existing = existing.lock().await;
        if existing.retired || existing.grant.id() != grant.id() {
            return Err(Error::Conflict);
        }
        Ok(())
    }

    pub async fn forget(&self, host_id: &str) -> Result<()> {
        let host = self.host(host_id)?;
        let mut paired = host.lock().await;
        paired.route = None;
        paired.retired = true;
        self.hosts
            .lock()
            .map_err(|_| Error::Offline)?
            .remove(host_id);
        Ok(())
    }

    fn host(&self, host_id: &str) -> Result<Arc<AsyncMutex<PairedHost>>> {
        self.hosts
            .lock()
            .map_err(|_| Error::Offline)?
            .get(host_id)
            .cloned()
            .ok_or(Error::Offline)
    }

    /// Called on initial connection and network changes. Probe all paths concurrently,
    /// then authenticate in priority order and catch up before exposing the new route.
    pub async fn refresh(
        &self,
        host_id: &str,
        key_store: &dyn HardwareKeyStore,
        connector: &dyn HostConnector,
        now_ms: u64,
    ) -> Result<HostEndpoint> {
        let host = self.host(host_id)?;
        let mut paired = host.lock().await;
        if paired.retired {
            return Err(Error::Revoked);
        }
        let mut endpoints = paired.grant.endpoints().to_vec();
        endpoints.sort_by_key(priority);
        let relay_access = paired.grant.relay_access()?;
        let active_endpoint = paired.route.as_ref().map(|route| route.endpoint.clone());
        let mut probes = endpoints
            .into_iter()
            .map(|endpoint| {
                let active = active_endpoint.as_ref() == Some(&endpoint);
                let relay = matches!(endpoint, HostEndpoint::Relay { .. }).then_some(&relay_access);
                async move {
                    let wire = if active {
                        None
                    } else {
                        Some(dial(connector, host_id, &endpoint, relay).await)
                    };
                    (endpoint, wire)
                }
            })
            .collect::<FuturesOrdered<_>>();
        let mut error = Error::Offline;
        while let Some((endpoint, probe)) = probes.next().await {
            let wire = if let Some(result) = probe {
                result
            } else {
                // Reuse the current path only after an authenticated sync.
                // A relay has a single peer socket slot for each device.
                if let Some(mut route) = paired.route.take()
                    && catch_up(&mut route, &self.mirror, host_id, now_ms)
                        .await
                        .is_ok()
                {
                    paired.route = Some(route);
                    self.drain_pending(&mut paired, host_id).await?;
                    return Ok(endpoint);
                }
                let relay = matches!(endpoint, HostEndpoint::Relay { .. }).then_some(&relay_access);
                dial(connector, host_id, &endpoint, relay).await
            };
            let Ok(wire) = wire else { continue };
            let connection = match timeout(
                CONNECT_TIMEOUT,
                authenticate(&paired.grant, key_store, endpoint.clone(), wire),
            )
            .await
            {
                Ok(Ok(route)) => route,
                Ok(Err(Error::Revoked)) => {
                    paired.route = None;
                    paired.retired = true;
                    return Err(Error::Revoked);
                }
                Ok(Err(failure)) => {
                    error = failure;
                    continue;
                }
                Err(_) => continue,
            };
            let mut route = connection;
            match catch_up(&mut route, &self.mirror, host_id, now_ms).await {
                Ok(_) => {
                    paired.route = Some(route);
                    self.drain_pending(&mut paired, host_id).await?;
                    return Ok(endpoint);
                }
                Err(failure) => error = failure,
            }
        }
        // A failed revalidation must never leave a stale authorization usable.
        paired.route = None;
        Err(error)
    }

    pub async fn sync(&self, host_id: &str, now_ms: u64) -> Result<SyncCursor> {
        let host = self.host(host_id)?;
        let mut paired = host.lock().await;
        let mut route = paired.route.take().ok_or(Error::Offline)?;
        let cursor = catch_up(&mut route, &self.mirror, host_id, now_ms).await?;
        paired.route = Some(route);
        Ok(cursor)
    }

    pub async fn flush_pending(&self, host_id: &str) -> Result<()> {
        let host = self.host(host_id)?;
        let mut paired = host.lock().await;
        if paired.route.is_none() {
            return Err(Error::Offline);
        }
        self.drain_pending(&mut paired, host_id).await
    }

    async fn drain_pending(&self, paired: &mut PairedHost, host_id: &str) -> Result<()> {
        for id in self.mirror.pending_mutations(host_id)? {
            let dispatch_id = Uuid::new_v4();
            let mutation = match self.mirror.begin_dispatch(host_id, id, dispatch_id) {
                Ok(mutation) => mutation,
                // A concurrent withdrawal can win the CAS before the dispatch.
                Err(Error::Conflict) => continue,
                Err(error) => return Err(error),
            };
            let RemoteResponse::Dispatch(receipt) =
                request(paired, RemoteRequest::Dispatch { mutation }).await?
            else {
                return Err(Error::Conflict);
            };
            self.mirror
                .reconcile_dispatch(host_id, id, dispatch_id, receipt)?;
        }
        Ok(())
    }

    pub async fn reconcile(&self, host_id: &str, id: Uuid, dispatch_id: Uuid) -> Result<Mutation> {
        let host = self.host(host_id)?;
        let mut paired = host.lock().await;
        let RemoteResponse::Dispatch(receipt) = request(
            &mut paired,
            RemoteRequest::Reconcile {
                client_mutation_id: id,
                dispatch_id,
            },
        )
        .await?
        else {
            return Err(Error::Conflict);
        };
        self.mirror
            .reconcile_dispatch(host_id, id, dispatch_id, receipt)
    }

    pub async fn submit_approval(
        &self,
        host_id: &str,
        submission: ApprovalSubmission,
        now_ms: u64,
    ) -> Result<ApprovalReceipt> {
        let host = self.host(host_id)?;
        let mut paired = host.lock().await;
        if paired.route.is_none() {
            return Err(Error::Offline);
        }
        let ticket = self
            .mirror
            .ticket(host_id, &submission.approval_ticket_id)?
            .ok_or(Error::Conflict)?;
        validate_approval(&paired.grant, &ticket, &submission, now_ms)?;
        let RemoteResponse::Approval(receipt) =
            request(&mut paired, RemoteRequest::Approval(submission)).await?
        else {
            return Err(Error::Conflict);
        };
        self.mirror
            .archive_approval(host_id, &ticket.approval_ticket_id, &receipt)?;
        Ok(receipt)
    }

    pub async fn biometric_attestation(
        &self,
        host_id: &str,
        ticket_id: &str,
        key_store: &dyn HardwareKeyStore,
        now_ms: u64,
    ) -> Result<crate::BiometricAttestation> {
        let host = self.host(host_id)?;
        let grant = {
            let paired = host.lock().await;
            if paired.route.is_none() {
                return Err(Error::Offline);
            }
            paired.grant.clone()
        };
        let ticket = self
            .mirror
            .ticket(host_id, ticket_id)?
            .ok_or(Error::Conflict)?;
        if now_ms >= ticket.expires_at_ms {
            return Err(Error::Expired);
        }
        attest_approval(&grant, &ticket, key_store).await
    }

    pub async fn request_remote_stop(
        &self,
        host_id: &str,
        target: StopTarget,
    ) -> Result<StopReceipt> {
        if target.request_id.is_nil() || !valid_id(&target.run_id) || !valid_id(&target.attempt_id)
        {
            return Err(Error::Invalid);
        }
        let deadline = Instant::now() + STOP_TIMEOUT;
        let host = self.host(host_id)?;
        let mut paired = timeout_at(deadline, host.lock())
            .await
            .map_err(|_| Error::Offline)?;
        if paired.route.is_none() {
            return Err(Error::Offline);
        }
        let request_id = target.request_id;
        let reply = timeout_at(deadline, request(&mut paired, RemoteRequest::Stop(target))).await;
        match reply {
            Ok(Ok(RemoteResponse::Stop(receipt))) if receipt.request_id() == request_id => {
                Ok(receipt)
            }
            Ok(Ok(RemoteResponse::Denied)) => Err(Error::Conflict),
            Ok(Err(error @ (Error::Revoked | Error::Rejected(_)))) => Err(error),
            _ => Ok(StopReceipt::Unknown { request_id }),
        }
    }

    /// Send a typed operation on the current authenticated route.
    pub async fn request_d3(
        &self,
        host_id: &str,
        command: RemoteRequest,
    ) -> Result<RemoteResponse> {
        let host = self.host(host_id)?;
        let mut paired = host.lock().await;
        request(&mut paired, command).await
    }

    pub async fn attest_d3(
        &self,
        host_id: &str,
        request: &ResolveApproval,
        key_store: &dyn HardwareKeyStore,
    ) -> Result<crate::ApprovalProof> {
        let host = self.host(host_id)?;
        let grant = {
            let paired = host.lock().await;
            if paired.route.is_none() {
                return Err(Error::Offline);
            }
            paired.grant.clone()
        };
        crate::sign_approval_proof(&grant, request, key_store).await
    }

    pub async fn endpoint(&self, host_id: &str) -> Result<HostEndpoint> {
        let host = self.host(host_id)?;
        let paired = host.lock().await;
        Ok(paired
            .route
            .as_ref()
            .ok_or(Error::Offline)?
            .endpoint
            .clone())
    }
}

impl StopReceipt {
    fn request_id(&self) -> Uuid {
        match self {
            Self::Requested { request_id }
            | Self::Stopped { request_id }
            | Self::Unknown { request_id } => *request_id,
        }
    }
}

fn priority(endpoint: &HostEndpoint) -> u8 {
    match endpoint {
        HostEndpoint::LanMdns { .. } => 1,
        HostEndpoint::DirectTls { .. } => 2,
        HostEndpoint::Relay { .. } => 3,
    }
}

async fn dial(
    connector: &dyn HostConnector,
    host_id: &str,
    endpoint: &HostEndpoint,
    relay: Option<&RelayAccess>,
) -> Result<Box<dyn FrameTransport>> {
    timeout(PROBE_TIMEOUT, connector.dial(host_id, endpoint, relay))
        .await
        .map_err(|_| Error::Offline)?
}

async fn authenticate(
    grant: &DeviceGrant,
    key_store: &dyn HardwareKeyStore,
    endpoint: HostEndpoint,
    mut wire: Box<dyn FrameTransport>,
) -> Result<Route> {
    let (handshake, hello) = ClientHandshake::reconnect(grant.clone())?;
    let first = if matches!(endpoint, HostEndpoint::Relay { .. }) {
        hello.frame
    } else {
        hello.to_frame()?
    };
    wire.send(first).await?;
    let confirm = handshake.receive(&wire.receive().await?)?;
    let (awaiting_grant, proof) = confirm.prove(key_store, None)?;
    wire.send(proof).await?;
    let (_, channel) = awaiting_grant.finish(&wire.receive().await?)?;
    Ok(Route {
        endpoint,
        wire,
        channel,
    })
}

async fn catch_up(
    route: &mut Route,
    mirror: &OfflineMirror,
    host_id: &str,
    now_ms: u64,
) -> Result<SyncCursor> {
    let mut cursor = mirror.cursor(host_id)?;
    // Bound one catch-up attempt. Every committed page can resume on a later call.
    for _ in 0..128 {
        let response = timeout(
            CALL_TIMEOUT,
            route.request(RemoteRequest::Sync {
                after_seq: cursor.last_seen_seq,
            }),
        )
        .await
        .map_err(|_| Error::Offline)??;
        let previous = cursor.last_seen_seq;
        let more;
        match response {
            RemoteResponse::Sync {
                events,
                more: pending,
            } => {
                cursor = mirror.apply_batch(host_id, &events, now_ms)?;
                more = pending;
            }
            RemoteResponse::Snapshot(mut snapshot) => {
                for _ in 0..512 {
                    let Some(offset) = snapshot.next_offset else {
                        return mirror.apply_d3_snapshot(host_id, snapshot, now_ms);
                    };
                    let response = timeout(
                        CALL_TIMEOUT,
                        route.request(RemoteRequest::SyncSnapshotPage {
                            event_seq: snapshot.event_seq,
                            offset,
                        }),
                    )
                    .await
                    .map_err(|_| Error::Offline)??;
                    let RemoteResponse::Snapshot(page) = response else {
                        return Err(Error::Conflict);
                    };
                    if page.event_seq != snapshot.event_seq
                        || page.next_offset.is_some_and(|next| next <= offset)
                    {
                        return Err(Error::Conflict);
                    }
                    snapshot.entities.extend(page.entities);
                    snapshot.next_offset = page.next_offset;
                }
                return Err(Error::Conflict);
            }
            RemoteResponse::Delta(delta) => {
                more = delta.more;
                cursor = mirror.apply_d3_delta(host_id, delta, now_ms)?;
            }
            RemoteResponse::Rejected(rejection) => {
                return Err(Error::Rejected(Box::new(rejection)));
            }
            _ => return Err(Error::Conflict),
        }
        if !more {
            return Ok(cursor);
        }
        if previous == cursor.last_seen_seq {
            return Err(Error::Conflict);
        }
    }
    Err(Error::Conflict)
}

async fn request(paired: &mut PairedHost, request: RemoteRequest) -> Result<RemoteResponse> {
    // A dropped future must never leave a partially-read Noise frame in the pool.
    let mut route = paired.route.take().ok_or(Error::Offline)?;
    let response = timeout(CALL_TIMEOUT, route.request(request))
        .await
        .map_err(|_| Error::Offline)??;
    match response {
        RemoteResponse::Rejected(rejection)
            if rejection.code == crate::RemoteErrorCode::DeviceRevoked =>
        {
            Err(Error::Revoked)
        }
        RemoteResponse::Rejected(rejection) => {
            paired.route = Some(route);
            Err(Error::Rejected(Box::new(rejection)))
        }
        RemoteResponse::DeviceRevocation(receipt)
            if receipt.revoked && receipt.device_id == paired.grant.device_id() =>
        {
            paired.retired = true;
            Ok(RemoteResponse::DeviceRevocation(receipt))
        }
        reply => {
            paired.route = Some(route);
            Ok(reply)
        }
    }
}

impl OfflineMirror {
    pub(crate) fn pending_mutations(&self, host_id: &str) -> Result<Vec<Uuid>> {
        self.mutations(host_id, &MutationState::PendingSend)
    }
}

use crate::{D3Entity, LegacySource, LogicalSnapshotV2};
impl HostConnectionPool {
    pub async fn sync_logical(
        &self,
        host: &str,
        w: &str,
        mut sources: Vec<LegacySource>,
    ) -> Result<LogicalSnapshotV2> {
        let mut all: Option<LogicalSnapshotV2> = None;
        if sources.len() > 1024 {
            return Err(Error::Invalid);
        }
        let requested = sources.clone();
        let mut cursor = None;
        for round in 0..128 {
            let batch = sources.drain(..sources.len().min(32)).collect();
            let request = RemoteRequest::LogicalSnapshotV2 {
                workspace_id: w.into(),
                sources: batch,
                cursor: cursor.clone(),
            };
            let RemoteResponse::LogicalSnapshotV2(mut page) =
                self.request_d3(host, request).await?
            else {
                return Err(Error::Invalid);
            };
            if page.workspace_id != w {
                return Err(Error::Conflict);
            }
            let next = page.projection.next_cursor.take();
            if let Some(s) = &mut all {
                let a = &mut s.projection;
                let b = &mut page.projection;
                if !same_logical_page(a, b) {
                    return Err(Error::Conflict);
                }
                if cursor.is_some() {
                    a.items.append(&mut b.items);
                    a.rail.append(&mut b.rail);
                    a.attempts.append(&mut b.attempts);
                }
                s.legacy_map.extend(page.legacy_map.into_iter().filter(|m| {
                    cursor.is_some() || matches!(m.source, LegacySource::Message { .. })
                }));
            } else {
                // Only physical histories need migration. Current logical messages
                // already have timeline identities and must not consume link batches.
                for row in self.mirror.structured_projection(Some(host))? {
                    if let D3Entity::Message(m) = row.value
                        && m.message.bot_id == w
                        && m.conversation_id != page.projection.logical_conversation_id
                    {
                        let source = LegacySource::Message {
                            conversation_id: m.conversation_id,
                            message_id: m.message.message_id,
                        };
                        if !requested.contains(&source) && !sources.contains(&source) {
                            sources.push(source)
                        }
                    }
                }
                all = Some(*page)
            }
            if cursor.is_some() || round == 0 {
                cursor = next;
            }
            if cursor.is_none() && sources.is_empty() {
                let s = all.ok_or(Error::Invalid)?;
                self.mirror.apply_logical_snapshot(host, &s)?;
                return Ok(s);
            }
        }
        Err(Error::Conflict)
    }
}

fn same_logical_page(
    a: &crate::LogicalConversationProjectionV2,
    b: &crate::LogicalConversationProjectionV2,
) -> bool {
    a.logical_conversation_id == b.logical_conversation_id
        && a.actions == b.actions
        && a.generation == b.generation
        && a.snapshot_seq == b.snapshot_seq
        && a.source_watermarks == b.source_watermarks
        && !a.reset_required
        && !b.reset_required
}

#[test]
fn logical_page_cannot_restore_a_stale_or_substituted_action() {
    let f: serde_json::Value = serde_json::from_str(include_str!(
        "../../../packages/protocol/fixtures/projection.json"
    ))
    .unwrap();
    let page: crate::LogicalConversationProjectionV2 =
        serde_json::from_value(f["response"].clone()).unwrap();
    assert!(!page.actions.is_empty());
    assert!(same_logical_page(&page, &page));
    let mut other = page.clone();
    other.actions[0].version += 1;
    assert!(!same_logical_page(&page, &other));
    other.discard_actions();
    assert!(!same_logical_page(&other, &page));
    let mut newer = page.clone();
    newer.snapshot_seq += 1;
    assert!(!same_logical_page(&newer, &page));
    newer = page.clone();
    newer.logical_conversation_id.push_str("-another");
    assert!(!same_logical_page(&page, &newer));
}
