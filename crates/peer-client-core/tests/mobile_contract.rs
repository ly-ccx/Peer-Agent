#![forbid(unsafe_code)]

use peer_client_core::*;
use peer_protocol::{DecimalAmount, model_pricing::CostBasis};
use std::{sync::Arc, time::Duration};
use tempfile::TempDir;
use tokio::sync::mpsc;
use uuid::Uuid;

const NOW: u64 = 1_000_000;
const HOST: &str = "mac-alpha";
const DEVICE: &str = "phone-alpha";

fn endpoints() -> Vec<HostEndpoint> {
    vec![
        HostEndpoint::Relay {
            uri: "wss://relay.example/relay".into(),
        },
        HostEndpoint::DirectTls {
            uri: "https://tailnet.example/peer".into(),
        },
        HostEndpoint::LanMdns {
            service: LAN_SERVICE.into(),
        },
    ]
}

fn hardware() -> InMemoryHardwareKeyStore {
    InMemoryHardwareKeyStore::new([3; 32], [4; 32])
}

fn registry(root: &TempDir, host: &str) -> HostPairingRegistry {
    HostPairingRegistry::open(
        root.path().join(format!("{host}.sqlite")),
        host.into(),
        HostIdentity::from_keys([1; 32], [2; 32]),
    )
    .unwrap()
}

fn offer(host: &HostPairingRegistry) -> PairingPayload {
    host.issue_offer("Mac".into(), endpoints(), NOW).unwrap()
}

fn pair(
    host: &HostPairingRegistry,
    key: &dyn HardwareKeyStore,
) -> (DeviceGrant, SecureChannel, HostSession) {
    let (client, hello) = ClientHandshake::pair(offer(host), DEVICE.into(), NOW).unwrap();
    let (host, response) = host.receive(hello, NOW).unwrap();
    let client = client.receive(&response).unwrap();
    let fingerprint = client.fingerprint();
    assert_eq!(fingerprint.len(), 6);
    assert_eq!(fingerprint, host.fingerprint());
    let (client, proof) = client.prove(key, Some(&fingerprint)).unwrap();
    let (server, receipt) = host.finish(&proof, Some(&fingerprint), NOW).unwrap();
    let (grant, channel) = client.finish(&receipt).unwrap();
    assert_eq!(grant.id(), server.grant().id());
    assert_eq!(&*grant.push_key(), &*server.grant().push_key());
    assert_eq!(
        &*grant.relay_access().unwrap().export_token(),
        &*server.grant().relay_access().unwrap().export_token()
    );
    (grant, channel, server)
}

#[test]
fn qr_uses_base64url_and_expires_at_five_minutes() {
    let temp = TempDir::new().unwrap();
    let offer = offer(&registry(&temp, HOST));
    let uri = offer.to_uri().unwrap();
    let parsed = PairingPayload::parse_uri(&uri, NOW + PAIRING_TTL_MS - 1).unwrap();
    assert_eq!(parsed.host_id, HOST);
    assert_eq!(parsed.candidate_endpoints, endpoints());
    assert_eq!(*parsed.to_uri().unwrap(), *uri);
    assert_eq!(
        &*parsed.relay_access().unwrap().export_token(),
        &*offer.relay_access().unwrap().export_token()
    );
    assert!(matches!(
        PairingPayload::parse_uri(&uri, NOW + PAIRING_TTL_MS),
        Err(Error::Expired)
    ));
    assert!(matches!(
        PairingPayload::parse_uri(&uri, NOW - 1),
        Err(Error::Invalid)
    ));
    let redacted = format!("{offer:?}");
    assert!(!redacted.contains("peer://pair/"));
    assert!(!redacted.contains("secret"));
    assert!(!redacted.contains("routing"));
    // Alter an otherwise syntactically valid offer and keep its original signature.
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    let mut qr: serde_json::Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD
            .decode(uri.strip_prefix("peer://pair/").unwrap())
            .unwrap(),
    )
    .unwrap();
    assert_eq!(qr["hostEd25519PubKey"].as_str().unwrap().len(), 43);
    assert_eq!(qr["oneTimePairingSecret"].as_str().unwrap().len(), 43);
    qr["hostEd25519PubKey"] = serde_json::Value::String(URL_SAFE_NO_PAD.encode([91; 32]));
    let altered = format!(
        "peer://pair/{}",
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&qr).unwrap())
    );
    assert!(matches!(
        PairingPayload::parse_uri(&altered, NOW),
        Err(Error::Authentication)
    ));
}

#[test]
fn proof_replay_expiry_and_channel_tampering_fail_closed() {
    let temp = TempDir::new().unwrap();
    let registry = registry(&temp, HOST);
    let offer = offer(&registry);
    let (first, hello) = ClientHandshake::pair(offer.clone(), DEVICE.into(), NOW).unwrap();
    let (used, response) = registry.receive(hello, NOW).unwrap();
    let (second, hello) = ClientHandshake::pair(offer.clone(), DEVICE.into(), NOW).unwrap();
    let (racing, response2) = registry.receive(hello, NOW).unwrap();
    let confirm = first.receive(&response).unwrap();
    let fingerprint = confirm.fingerprint();
    let (client, proof) = confirm.prove(&hardware(), Some(&fingerprint)).unwrap();
    let (mut active, receipt) = used.finish(&proof, Some(&fingerprint), NOW).unwrap();
    let (grant, mut channel) = client.finish(&receipt).unwrap();
    let confirm = second.receive(&response2).unwrap();
    let fingerprint2 = confirm.fingerprint();
    let (_, proof2) = confirm.prove(&hardware(), Some(&fingerprint2)).unwrap();
    assert!(matches!(
        racing.finish(&proof2, Some(&fingerprint2), NOW),
        Err(Error::PairingUnavailable)
    ));
    let (_, replay) = ClientHandshake::pair(offer, DEVICE.into(), NOW).unwrap();
    assert!(matches!(
        registry.receive(replay, NOW),
        Err(Error::PairingUnavailable)
    ));

    let (client, hello) = ClientHandshake::reconnect(grant.clone()).unwrap();
    let (server, mut response) = registry.receive(hello, NOW).unwrap();
    response[55] ^= 1;
    assert!(matches!(
        client.receive(&response),
        Err(Error::Authentication)
    ));
    assert!(matches!(
        server.finish(&proof, None, NOW),
        Err(Error::Authentication)
    ));

    let mut frame = channel.seal(b"authentic mobile request").unwrap();
    frame[0] ^= 1;
    assert!(matches!(active.open(&frame), Err(Error::Authentication)));
    assert!(matches!(
        active.open(&channel.seal(b"new request").unwrap()),
        Err(Error::Offline)
    ));

    let expiring = registry
        .issue_offer("Mac".into(), endpoints(), NOW)
        .unwrap();
    let (client, hello) = ClientHandshake::pair(expiring, "phone-beta".into(), NOW).unwrap();
    let (server, response) = registry.receive(hello, NOW).unwrap();
    let confirmation = client.receive(&response).unwrap();
    let finger = confirmation.fingerprint();
    let (_, proof) = confirmation.prove(&hardware(), Some(&finger)).unwrap();
    assert!(matches!(
        server.finish(&proof, Some(&finger), NOW + PAIRING_TTL_MS),
        Err(Error::Expired)
    ));
}

#[test]
fn absent_hardware_proof_wrong_host_and_unconfirmed_pairing_are_rejected() {
    struct NoSigner;
    impl HardwareKeyStore for NoSigner {
        fn public_key(&self) -> Result<HardwarePublicKey> {
            hardware().public_key()
        }
        fn sign(&self, _: &[u8]) -> Result<Vec<u8>> {
            Ok(vec![])
        }
        fn biometric_public_key(&self) -> Result<Option<HardwarePublicKey>> {
            Ok(None)
        }
        fn sign_with_biometrics<'a>(&'a self, _: &'a [u8]) -> TransportFuture<'a, Vec<u8>> {
            Box::pin(async { Err(Error::Authentication) })
        }
    }
    let temp = TempDir::new().unwrap();
    let host = registry(&temp, HOST);
    let other = registry(&temp, "mac-beta");
    let (client, hello) = ClientHandshake::pair(offer(&host), DEVICE.into(), NOW).unwrap();
    let (_, response) = host.receive(hello, NOW).unwrap();
    let confirm = client.receive(&response).unwrap();
    let finger = confirm.fingerprint();
    assert!(matches!(
        confirm.prove(&NoSigner, Some(&finger)),
        Err(Error::Authentication)
    ));
    let (client, hello) = ClientHandshake::pair(offer(&host), DEVICE.into(), NOW).unwrap();
    let (_, response) = host.receive(hello, NOW).unwrap();
    let confirm = client.receive(&response).unwrap();
    assert!(matches!(
        confirm.prove(&hardware(), None),
        Err(Error::Authentication)
    ));
    let (grant, _, _) = pair(&host, &hardware());
    let (_, hello) = ClientHandshake::reconnect(grant).unwrap();
    assert!(matches!(other.receive(hello, NOW), Err(Error::Revoked)));
}

#[tokio::test]
async fn durable_revoke_covers_live_session_and_in_flight_reconnect() {
    let temp = TempDir::new().unwrap();
    let host = registry(&temp, HOST);
    let (grant, _, mut live) = pair(&host, &hardware());
    let mut cancelled = live.revocation();
    let (client, hello) = ClientHandshake::reconnect(grant.clone()).unwrap();
    let (in_flight, response) = host.receive(hello, NOW).unwrap();
    let (_, proof) = client
        .receive(&response)
        .unwrap()
        .prove(&hardware(), None)
        .unwrap();
    assert!(host.revoke_device(DEVICE).unwrap());
    tokio::time::timeout(Duration::from_millis(100), cancelled.changed())
        .await
        .unwrap()
        .unwrap();
    assert!(*cancelled.borrow());
    assert!(matches!(live.seal(b"stale"), Err(Error::Revoked)));
    assert!(matches!(
        in_flight.finish(&proof, None, NOW),
        Err(Error::Revoked)
    ));
    drop(live);
    drop(host);
    let reopened = registry(&temp, HOST);
    let (_, hello) = ClientHandshake::reconnect(grant).unwrap();
    assert!(matches!(reopened.receive(hello, NOW), Err(Error::Revoked)));
}

fn message(id: u64) -> Event {
    Event {
        event_seq: id,
        change: ProjectionEvent::Message(Message {
            bot_id: "bot-a".into(),
            message_id: format!("m-{id}"),
            author: "peer".into(),
            text: format!("text {id}"),
        }),
    }
}

#[test]
fn wal_cursor_and_projections_are_atomic_and_scoped_to_host_and_bot() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("offline.sqlite");
    let mirror = OfflineMirror::open(&path).unwrap();
    let check = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(
        check
            .query_row("PRAGMA journal_mode", [], |row| row.get::<_, String>(0))
            .unwrap(),
        "wal"
    );
    mirror
        .apply_batch(HOST, &(1..=505).map(message).collect::<Vec<_>>(), NOW)
        .unwrap();
    mirror
        .apply_batch(HOST, &[message(500), message(503), message(505)], NOW - 1)
        .unwrap();
    assert!(matches!(
        mirror.apply_batch(HOST, &[message(506), message(508)], NOW + 1),
        Err(Error::SyncGap { expected: 507 })
    ));
    assert_eq!(mirror.cursor(HOST).unwrap().last_seen_seq, 505);
    assert_eq!(mirror.cursor(HOST).unwrap().last_synced_at_ms, Some(NOW));
    let mut second_bot = message(506);
    if let ProjectionEvent::Message(ref mut value) = second_bot.change {
        value.bot_id = "bot-b".into();
    }
    mirror
        .apply_batch(HOST, &[second_bot, message(507)], NOW + 2)
        .unwrap();
    mirror.apply_batch("mac-beta", &[message(1)], NOW).unwrap();
    drop(mirror);
    let mirror = OfflineMirror::open(&path).unwrap();
    let snapshot = mirror.snapshot(Some(HOST)).unwrap();
    let messages = snapshot.conversation.messages;
    assert_eq!(messages.len(), 501);
    assert_eq!(messages[0].value.message_id, "m-7");
    assert_eq!(messages[499].value.message_id, "m-507");
    assert_eq!(messages[500].value.bot_id, "bot-b");
    assert_eq!(mirror.cursor(HOST).unwrap().last_seen_seq, 507);
    assert_eq!(
        mirror.snapshot(None).unwrap().conversation.messages.len(),
        502
    );
}

#[test]
fn outbox_retries_original_id_and_only_authoritative_non_admission_requeues() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("offline.sqlite");
    let mirror = OfflineMirror::open(&path).unwrap();
    let id = Uuid::new_v4();
    let text = MessageInput::Text("same input".into());
    let queued = mirror.enqueue(HOST, id, "bot-a", text.clone()).unwrap();
    assert_eq!(
        mirror.enqueue(HOST, id, "bot-a", text.clone()).unwrap(),
        queued
    );
    assert!(matches!(
        mirror.enqueue(HOST, id, "bot-b", text.clone()),
        Err(Error::Conflict)
    ));
    let dispatch = Uuid::new_v4();
    mirror.begin_dispatch(HOST, id, dispatch).unwrap();
    drop(mirror);
    let mirror = OfflineMirror::open(&path).unwrap();
    assert!(matches!(
        mirror.begin_dispatch(HOST, id, Uuid::new_v4()),
        Err(Error::Conflict)
    ));
    assert!(matches!(
        mirror.withdraw_pending_mutation(HOST, id),
        Err(Error::Conflict)
    ));
    assert!(matches!(
        mirror.reconcile_dispatch(HOST, id, Uuid::new_v4(), DispatchReceipt::NeverAdmitted),
        Err(Error::Conflict)
    ));
    let queued = mirror
        .reconcile_dispatch(HOST, id, dispatch, DispatchReceipt::NeverAdmitted)
        .unwrap();
    assert_eq!(queued.client_mutation_id, id);
    assert_eq!(queued.state, MutationState::PendingSend);
    mirror.withdraw_pending_mutation(HOST, id).unwrap();
    assert_eq!(
        mirror.enqueue(HOST, id, "bot-a", text).unwrap().state,
        MutationState::Withdrawn
    );
    assert!(matches!(
        mirror.begin_dispatch(HOST, id, Uuid::new_v4()),
        Err(Error::Conflict)
    ));
}

fn high_risk_ticket() -> ApprovalTicket {
    ApprovalTicket {
        approval_ticket_id: "ticket-42".into(),
        risk_level: RiskLevel::High,
        param_hash: [31; 32],
        eligible_for_standing_grant: true,
        expires_at_ms: NOW + 60_000,
        summary: "Review the requested high-risk action".into(),
    }
}

#[tokio::test]
async fn high_risk_verifies_biometric_binding_at_both_boundaries_and_resolved_archives() {
    let temp = TempDir::new().unwrap();
    let host = registry(&temp, HOST);
    let (grant, _, session) = pair(&host, &hardware());
    let ticket = high_risk_ticket();
    let mut submission = ApprovalSubmission {
        approval_ticket_id: ticket.approval_ticket_id.clone(),
        param_hash: ticket.param_hash,
        decision: ApprovalDecision::AllowOnce,
        biometric_attestation: None,
    };
    assert!(matches!(
        validate_approval(&grant, &ticket, &submission, NOW),
        Err(Error::Authentication)
    ));
    assert!(matches!(
        session.submit_approval(&ticket, &submission, NOW, |_| panic!(
            "CAS must remain untouched"
        )),
        Err(Error::Authentication)
    ));
    submission.biometric_attestation =
        Some(attest_approval(&grant, &ticket, &hardware()).await.unwrap());
    submission.biometric_attestation.as_mut().unwrap().signature[1] ^= 1;
    assert!(matches!(
        validate_approval(&grant, &ticket, &submission, NOW),
        Err(Error::Authentication)
    ));
    submission.biometric_attestation =
        Some(attest_approval(&grant, &ticket, &hardware()).await.unwrap());
    submission.decision = ApprovalDecision::AllowWorkspace;
    assert!(matches!(
        validate_approval(&grant, &ticket, &submission, NOW),
        Err(Error::Authentication)
    ));
    submission.decision = ApprovalDecision::AllowOnce;
    assert!(matches!(
        validate_approval(&grant, &ticket, &submission, ticket.expires_at_ms),
        Err(Error::Expired)
    ));

    let mirror = OfflineMirror::open(temp.path().join("offline.sqlite")).unwrap();
    let opened = Event {
        event_seq: 1,
        change: ProjectionEvent::ApprovalOpened(ticket.clone()),
    };
    mirror.apply_batch(HOST, &[opened], NOW).unwrap();
    let receipt = ApprovalReceipt::AlreadyResolved {
        resolved_by: "desktop".into(),
        resolved_at_ms: NOW,
    };
    let returned = session
        .submit_approval(&ticket, &submission, NOW, |_| Ok(receipt.clone()))
        .unwrap();
    mirror
        .archive_approval(HOST, &ticket.approval_ticket_id, &returned)
        .unwrap();
    mirror
        .apply_batch(
            HOST,
            &[Event {
                event_seq: 2,
                change: ProjectionEvent::ApprovalOpened(ticket),
            }],
            NOW,
        )
        .unwrap();
    let view = mirror.snapshot(Some(HOST)).unwrap().approvals;
    assert!(view.pending.is_empty());
    assert_eq!(view.resolved[0].value.receipt, receipt);
    host.revoke_device(DEVICE).unwrap();
    assert!(matches!(
        session.submit_approval(&high_risk_ticket(), &submission, NOW, |_| panic!("revoked")),
        Err(Error::Revoked)
    ));
}

#[test]
fn ledger_keeps_each_currency_and_subscription_reference_separate() {
    let temp = TempDir::new().unwrap();
    let mirror = OfflineMirror::open(temp.path().join("offline.sqlite")).unwrap();
    let entry = |currency: &str, amount, cost_basis| LedgerEntry {
        currency: currency.into(),
        amount: DecimalAmount::parse(amount).unwrap(),
        cost_basis,
    };
    for (host, amount) in [(HOST, "0.1"), ("mac-beta", "0.2")] {
        mirror
            .apply_batch(
                host,
                &[Event {
                    event_seq: 1,
                    change: ProjectionEvent::Ledger(LedgerSnapshot {
                        today: vec![
                            entry("USD", amount, CostBasis::ApiActual),
                            entry("CNY", "1.5", CostBasis::ApiActual),
                            entry("USD", "2.75", CostBasis::SubscriptionEquivalent),
                        ],
                        trailing_30_days: vec![entry("USD", "10", CostBasis::ApiActual)],
                    }),
                }],
                NOW,
            )
            .unwrap();
    }
    let snapshot = mirror.snapshot(None).unwrap().hosts_engines;
    assert_eq!(snapshot.host_ledgers.len(), 2);
    assert_eq!(
        snapshot.aggregate.today,
        vec![
            entry("CNY", "3", CostBasis::ApiActual),
            entry("USD", "0.3", CostBasis::ApiActual),
            entry("USD", "5.5", CostBasis::SubscriptionEquivalent)
        ]
    );
    assert_eq!(
        snapshot.aggregate.trailing_30_days,
        vec![entry("USD", "20", CostBasis::ApiActual)]
    );
    assert_eq!(
        mirror
            .snapshot(Some(HOST))
            .unwrap()
            .hosts_engines
            .host_ledgers
            .len(),
        1
    );
}

#[test]
fn push_is_bounded_authenticated_and_high_risk_has_no_body() {
    let summary = PushSummary::HighRiskApproval {
        host_id: HOST.into(),
        ticket_id: "ticket-42".into(),
    };
    let key = [9; 32];
    let mut envelope = encrypt_push_envelope(&key, &summary).unwrap();
    assert!(envelope.len() < 2048);
    assert_ne!(envelope, encrypt_push_envelope(&key, &summary).unwrap());
    assert_eq!(decrypt_push_envelope(&key, &envelope).unwrap(), summary);
    assert!(matches!(
        decrypt_push_envelope(&[10; 32], &envelope),
        Err(Error::Authentication)
    ));
    envelope[14] ^= 1;
    assert!(matches!(
        decrypt_push_envelope(&key, &envelope),
        Err(Error::Authentication)
    ));
    assert!(matches!(
        decrypt_push_envelope(&key, &[0; 2048]),
        Err(Error::Invalid)
    ));
    let excessive = PushSummary::Budget {
        host_id: HOST.into(),
        summary: "\n".repeat(1490),
    };
    assert!(matches!(
        encrypt_push_envelope(&key, &excessive),
        Err(Error::Invalid)
    ));
    let data = serde_json::to_string(&summary).unwrap();
    let with_body = data.replacen('{', "{\"summary\":\"hidden command\",", 1);
    assert!(serde_json::from_str::<PushSummary>(&with_body).is_err());
}

struct Pipe {
    outgoing: mpsc::Sender<Vec<u8>>,
    incoming: mpsc::Receiver<Vec<u8>>,
}

impl FrameTransport for Pipe {
    fn send(&mut self, frame: Vec<u8>) -> TransportFuture<'_, ()> {
        Box::pin(async { self.outgoing.send(frame).await.map_err(|_| Error::Offline) })
    }

    fn receive(&mut self) -> TransportFuture<'_, Vec<u8>> {
        Box::pin(async { self.incoming.recv().await.ok_or(Error::Offline) })
    }
}

struct Connector {
    registry: HostPairingRegistry,
    lan: bool,
    direct: bool,
    host_events: Vec<Event>,
    cursors: Arc<std::sync::Mutex<Vec<u64>>>,
}

impl HostConnector for Connector {
    fn dial<'a>(
        &'a self,
        _: &'a str,
        endpoint: &'a HostEndpoint,
        relay: Option<&'a RelayAccess>,
    ) -> TransportFuture<'a, Box<dyn FrameTransport>> {
        Box::pin(async move {
            match endpoint {
                HostEndpoint::LanMdns { .. } if !self.lan => return Err(Error::Offline),
                HostEndpoint::DirectTls { .. } if !self.direct => return Err(Error::Offline),
                HostEndpoint::Relay { .. } => assert_eq!(relay.unwrap().route_id(), DEVICE),
                _ => assert!(relay.is_none()),
            }
            let (to_host, from_mobile) = mpsc::channel(4);
            let (to_mobile, from_host) = mpsc::channel(4);
            let relay = relay.is_some();
            let registry = self.registry.clone();
            let events = self.host_events.clone();
            let cursors = self.cursors.clone();
            tokio::spawn(async move {
                let mut host_wire = Pipe {
                    outgoing: to_mobile,
                    incoming: from_mobile,
                };
                let _ = run_host(registry, &mut host_wire, events, cursors, relay).await;
            });
            Ok(Box::new(Pipe {
                outgoing: to_host,
                incoming: from_host,
            }) as Box<dyn FrameTransport>)
        })
    }
}

async fn run_host(
    registry: HostPairingRegistry,
    wire: &mut Pipe,
    events: Vec<Event>,
    cursors: Arc<std::sync::Mutex<Vec<u64>>>,
    relay: bool,
) -> Result<()> {
    let frame = wire.receive().await?;
    let (confirmation, reply) = if relay {
        registry.receive_on_relay(DEVICE, frame, NOW)?
    } else {
        registry.receive(HandshakeRequest::from_frame(&frame)?, NOW)?
    };
    wire.send(reply).await?;
    let (mut session, receipt) = confirmation.finish(&wire.receive().await?, None, NOW)?;
    wire.send(receipt).await?;
    loop {
        let response = match session.read_request(wire).await? {
            RemoteRequest::Sync { after_seq } => {
                cursors.lock().unwrap().push(after_seq);
                RemoteResponse::Sync {
                    events: events
                        .iter()
                        .filter(|e| e.event_seq > after_seq)
                        .cloned()
                        .collect(),
                    more: false,
                }
            }
            RemoteRequest::Dispatch { .. } => {
                RemoteResponse::Dispatch(DispatchReceipt::Acknowledged {
                    attempt_id: "attempt-1".into(),
                })
            }
            RemoteRequest::Stop(target) => RemoteResponse::Stop(StopReceipt::Stopped {
                request_id: target.request_id,
            }),
            _ => RemoteResponse::Denied,
        };
        session.write_response(wire, response).await?;
    }
}

#[tokio::test]
async fn routes_upgrade_reauthenticate_resume_and_drain_original_outbox() {
    let temp = TempDir::new().unwrap();
    let host = registry(&temp, HOST);
    let (grant, _, _) = pair(&host, &hardware());
    let mirror = Arc::new(OfflineMirror::open(temp.path().join("offline.sqlite")).unwrap());
    let pool = HostConnectionPool::new(mirror.clone());
    pool.register(grant.clone()).await.unwrap();
    let cursors = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut connector = Connector {
        registry: host.clone(),
        lan: false,
        direct: false,
        cursors: cursors.clone(),
        host_events: vec![message(1)],
    };
    assert!(matches!(
        pool.refresh(HOST, &hardware(), &connector, NOW)
            .await
            .unwrap(),
        HostEndpoint::Relay { .. }
    ));
    connector.direct = true;
    connector.host_events.push(message(2));
    assert!(matches!(
        pool.refresh(HOST, &hardware(), &connector, NOW)
            .await
            .unwrap(),
        HostEndpoint::DirectTls { .. }
    ));
    connector.lan = true;
    let mut large = message(3);
    if let ProjectionEvent::Message(value) = &mut large.change {
        value.text = "large encrypted sync ".repeat(800);
    }
    connector.host_events.push(large);
    assert!(matches!(
        pool.refresh(HOST, &hardware(), &connector, NOW)
            .await
            .unwrap(),
        HostEndpoint::LanMdns { .. }
    ));
    assert_eq!(*cursors.lock().unwrap(), vec![0, 1, 2]);
    assert_eq!(mirror.cursor(HOST).unwrap().last_seen_seq, 3);
    assert_eq!(
        mirror
            .snapshot(Some(HOST))
            .unwrap()
            .conversation
            .messages
            .len(),
        3
    );
    let id = Uuid::new_v4();
    mirror
        .enqueue(HOST, id, "bot-a", MessageInput::Voice(vec![14; 6000]))
        .unwrap();
    pool.flush_pending(HOST).await.unwrap();
    let snapshot = mirror.snapshot(Some(HOST)).unwrap();
    assert_eq!(snapshot.conversation.outbox[0].value.client_mutation_id, id);
    assert_eq!(
        snapshot.conversation.outbox[0].value.state,
        MutationState::Acknowledged {
            attempt_id: "attempt-1".into()
        }
    );
    let request_id = Uuid::new_v4();
    let target = StopTarget {
        request_id,
        run_id: "run".into(),
        attempt_id: "attempt-1".into(),
    };
    assert_eq!(
        pool.request_remote_stop(HOST, target.clone())
            .await
            .unwrap(),
        StopReceipt::Stopped { request_id }
    );
    assert!(matches!(
        pool.request_remote_stop("mac-beta", target).await,
        Err(Error::Offline)
    ));
    host.revoke_device(DEVICE).unwrap();
    assert!(
        pool.refresh(HOST, &hardware(), &connector, NOW)
            .await
            .is_err()
    );
    assert!(matches!(pool.endpoint(HOST).await, Err(Error::Offline)));
}

#[test]
fn platform_p256_uses_sec1_public_keys_and_der_signatures() {
    use p256::ecdsa::{Signature, SigningKey, signature::Signer};
    let key = SigningKey::from_slice(&[17; 32]).unwrap();
    let public = HardwarePublicKey::P256(
        key.verifying_key()
            .to_encoded_point(false)
            .as_bytes()
            .to_vec(),
    );
    let challenge = b"peer device or approval challenge";
    let signature: Signature = key.sign(challenge);
    assert!(
        public
            .verify(challenge, signature.to_der().as_bytes())
            .is_ok()
    );
    assert!(matches!(
        public.verify(b"different challenge", signature.to_der().as_bytes()),
        Err(Error::Authentication)
    ));
    assert!(matches!(
        public.verify(challenge, &signature.to_bytes()),
        Err(Error::Authentication)
    ));
}

#[tokio::test]
async fn snapshot_wakeup_follows_commit_and_ignores_rolled_back_batches() {
    let dir = TempDir::new().unwrap();
    let mirror = OfflineMirror::open(dir.path().join("db")).unwrap();
    let mut latest = mirror.subscribe();
    assert!(
        mirror
            .apply_batch(HOST, &[message(1), message(3)], NOW)
            .is_err()
    );
    assert!(!latest.has_changed().unwrap());
    mirror.apply_batch(HOST, &[message(1)], NOW).unwrap();
    latest.changed().await.unwrap();
    assert_eq!(*latest.borrow_and_update(), 1);
    assert_eq!(
        mirror.snapshot(None).unwrap().hosts_engines.hosts[0].last_seen_seq,
        1
    );
}
