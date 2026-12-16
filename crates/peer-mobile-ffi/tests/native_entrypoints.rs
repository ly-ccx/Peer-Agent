#![forbid(unsafe_code)]

use peer_client_core as core;
use peer_client_core::HardwareKeyStore;
use peer_mobile_ffi as ffi;
use std::time::{SystemTime, UNIX_EPOCH};

struct Keys(core::InMemoryHardwareKeyStore);

#[async_trait::async_trait]
impl ffi::ForeignHardwareKeyStore for Keys {
    fn public_key(&self) -> Result<ffi::HardwarePublicKey, ffi::MobileError> {
        let core::HardwarePublicKey::Ed25519(bytes) = self.0.public_key()? else {
            unreachable!()
        };
        Ok(ffi::HardwarePublicKey::Ed25519 {
            bytes: bytes.to_vec(),
        })
    }

    fn sign(&self, challenge: Vec<u8>) -> Result<Vec<u8>, ffi::MobileError> {
        Ok(self.0.sign(&challenge)?)
    }

    fn biometric_public_key(&self) -> Result<Option<ffi::HardwarePublicKey>, ffi::MobileError> {
        Ok(None)
    }

    async fn sign_with_biometrics(&self, _: Vec<u8>) -> Result<Vec<u8>, ffi::MobileError> {
        Err(ffi::MobileError::Authentication)
    }
}

#[test]
fn native_pairing_with_hardware_callback_and_typed_push_decoder() {
    let data = tempfile::tempdir().unwrap();
    let now = u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap();
    let registry = core::HostPairingRegistry::open(
        data.path().join("host.sqlite"),
        "host".into(),
        core::HostIdentity::from_keys([20; 32], [21; 32]),
    )
    .unwrap();
    let core_offer = registry
        .issue_offer(
            "Host".into(),
            vec![core::HostEndpoint::LanMdns {
                service: core::LAN_SERVICE.into(),
            }],
            now,
        )
        .unwrap();
    let uri = core_offer.to_uri().unwrap();
    let offer = ffi::parse_pairing_uri(uri.to_string()).unwrap();
    let mobile = ffi::MobileCoreHandle::open(
        data.path().join("device.sqlite").to_str().unwrap().into(),
        Box::new(Keys(core::InMemoryHardwareKeyStore::new(
            [31; 32], [32; 32],
        ))),
    )
    .unwrap();
    let exchange = mobile.begin_pairing(offer, "device".into()).unwrap();
    let hello = core::HandshakeRequest::from_frame(&exchange.hello_frame(false).unwrap()).unwrap();
    let (host, response) = registry.receive(hello, now).unwrap();
    let fingerprint = exchange.receive_host_hello(response).unwrap();
    assert_eq!(fingerprint, host.fingerprint());
    let proof = exchange.confirm_fingerprint(fingerprint.clone()).unwrap();
    let (host, receipt) = host.finish(&proof, Some(&fingerprint), now).unwrap();
    let grant = exchange.finish(receipt).unwrap();
    assert_eq!(grant.host_id(), "host");
    assert_eq!(
        ffi::import_device_grant(grant.export_credential().unwrap())
            .unwrap()
            .device_id(),
        "device"
    );
    let envelope = core::encrypt_push_envelope(
        &host.grant().push_key(),
        &core::PushSummary::HighRiskApproval {
            host_id: "host".into(),
            ticket_id: "ticket".into(),
        },
    )
    .unwrap();
    assert!(
        matches!(ffi::decrypt_push_envelope_ffi(grant.export_push_key(), envelope), Ok(ffi::PushSummary::HighRiskApproval { host_id, ticket_id }) if host_id == "host" && ticket_id == "ticket")
    );
}

#[test]
fn native_offline_input_is_idempotent_and_withdrawable() {
    let data = tempfile::tempdir().unwrap();
    let core = ffi::MobileCoreHandle::open(
        data.path().join("device.sqlite").to_str().unwrap().into(),
        Box::new(Keys(core::InMemoryHardwareKeyStore::new(
            [31; 32], [32; 32],
        ))),
    )
    .unwrap();
    let text = || ffi::MessageInput::Text {
        text: "draft".into(),
    };
    let first = core
        .enqueue_message("host".into(), "bot".into(), text(), None)
        .unwrap();
    let repeated = core
        .enqueue_message(
            "host".into(),
            "bot".into(),
            text(),
            Some(first.client_mutation_id.clone()),
        )
        .unwrap();
    assert_eq!(repeated.client_mutation_id, first.client_mutation_id);
    core.withdraw_mutation("host".into(), first.client_mutation_id)
        .unwrap();
    let snapshot = core.snapshot(None).unwrap();
    assert_eq!(snapshot.conversation.outbox.len(), 1);
    assert!(matches!(
        snapshot.conversation.outbox[0].status,
        ffi::MutationStatus::Withdrawn
    ));
}

#[test]
fn e03_binding_isolates_legacy_links_and_local_receipts() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("device.sqlite");
    let db = core::OfflineMirror::open(&path).unwrap();
    for (host, seq) in [("host-a", 3), ("host-b", 7)] {
        let s:core::LogicalSnapshotV2=serde_json::from_value(serde_json::json!({
 "workspaceId":"w","projection":{"schemaVersion":1,"generation":1,"snapshotSeq":seq,"logicalConversationId":"L","segmentNo":1,"sourceWatermarks":{},"items":[],"attempts":[],"rail":[],"actions":[],"tombstones":[],"resetRequired":false},
 "legacyMap":[{"source":{"kind":"message","conversationId":"sibling","messageId":"same"},"target":{"kind":"timeline","seq":seq,"anchor":host}},
 {"source":{"kind":"message","conversationId":"hidden","messageId":"same"},"target":{"kind":"archive","matterId":"m"}}]})).unwrap();
        db.apply_logical_snapshot(host, &s).unwrap();
    }
    drop(db);
    let handle = ffi::MobileCoreHandle::open(
        path.to_str().unwrap().into(),
        Box::new(Keys(core::InMemoryHardwareKeyStore::new(
            [31; 32], [32; 32],
        ))),
    )
    .unwrap();
    for (host, seq) in [("host-a", 3), ("host-b", 7)] {
        assert_eq!(
            handle
                .logical_snapshot_v2(host.into(), "w".into(), "L".into())
                .unwrap()
                .unwrap()
                .snapshot_seq,
            seq
        );
        let resolve = |id: &str| {
            handle
                .resolve_legacy_v2(
                    host.into(),
                    ffi::LegacySourceV2::Message {
                        conversation_id: id.into(),
                        message_id: "same".into(),
                    },
                )
                .unwrap()
                .unwrap()
        };
        assert_eq!(resolve("sibling").anchor, host);
        assert!(resolve("hidden").archive_only);
        for id in ["decision_gate", "retry_attempt"] {
            let enqueue = || {
                handle
                    .enqueue_logical_v2(
                        host.into(),
                        "w".into(),
                        "L".into(),
                        ffi::OfflineMutationV2 {
                            operation_id: id.into(),
                            action_id: id.into(),
                            expected_version: 1,
                            answers_json: (id == "decision_gate").then(|| "[]".into()),
                        },
                    )
                    .unwrap()
                    .newly_queued
            };
            assert!(enqueue());
            assert!(!enqueue());
        }
        handle.snapshot(Some(host.into())).unwrap();
    }
}
