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
        let enqueue = |answers: Option<&str>, op: &str| {
            handle.enqueue_logical_v2(
                host.into(),
                "w".into(),
                "L".into(),
                ffi::OfflineMutationV2 {
                    operation_id: op.into(),
                    action_id: "review".into(),
                    expected_version: 7,
                    answers_json: answers.map(String::from),
                },
            )
        };
        assert!(
            enqueue(Some(r#"{"a":[{"x":1,"y":2}],"b":null}"#), "order")
                .unwrap()
                .newly_queued
        );
        let repeat = enqueue(Some(r#"{"b":null,"a":[{"y":2,"x":1}]}"#), "order").unwrap();
        assert_eq!(repeat.operation_id, "order");
        assert!(!repeat.newly_queued);
        assert!(enqueue(Some(r#"{"a":[{"x":1,"y":2}]}"#), "order").is_err());
        assert!(enqueue(None, "empty").unwrap().newly_queued);
        assert!(!enqueue(Some("null"), "empty").unwrap().newly_queued);
        for raw in [
            r#"{"a":[{"x":0,"\u0078":1}]}"#,
            "[",
            "1e999",
            "18446744073709551616",
        ] {
            assert!(matches!(
                enqueue(Some(raw), "invalid"),
                Err(ffi::RemoteOperationError::InvalidInput)
            ));
        }
        handle.snapshot(Some(host.into())).unwrap();
    }
}

#[test]
fn adr164_wave_b_s12_mobile_ffi_preserves_matter_presentation_v1() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("device.sqlite");
    let db = core::OfflineMirror::open(&path).unwrap();
    let pres_json = serde_json::json!({
        "phase": "needs_user",
        "tone": "warn",
        "badgeLabel": { "zh": "有未提交改动", "en": "Uncommitted changes" },
        "detailLine": { "zh": "工作树有 2 处未提交改动，暂不能合回", "en": "Worktree has 2 uncommitted changes; cannot merge yet" },
        "attentionFlags": ["uncommitted_worktree_changes"],
        "durationMs": 12500,
        "actions": [{
            "actionId": "merge_worktree-m58",
            "kind": "merge_worktree",
            "label": { "zh": "合回分支", "en": "Merge branch" },
            "enabled": false,
            "blockedReason": { "zh": "工作树有 2 处未提交改动，暂不能合回", "en": "Worktree has 2 uncommitted changes; cannot merge yet" },
            "priority": 15
        }]
    });
    let matter: core::MatterProjection = serde_json::from_value(serde_json::json!({
        "workspaceId": "w",
        "matterId": "m58",
        "title": "Dirty worktree check",
        "status": "delivered",
        "revision": 3,
        "waitingReason": null,
        "blockers": [],
        "externalLinks": [],
        "activeSessionId": null,
        "activeAttemptId": null,
        "presentation": pres_json,
    }))
    .unwrap();
    db.apply_d3_snapshot(
        "host-a",
        core::D3Snapshot {
            event_seq: 1,
            next_offset: None,
            entities: vec![core::D3Entity::Matter(matter)],
        },
        1,
    )
    .unwrap();
    let logical: core::LogicalSnapshotV2 = serde_json::from_value(serde_json::json!({
        "workspaceId": "w",
        "projection": {
            "schemaVersion": 1,
            "generation": 1,
            "snapshotSeq": 4,
            "logicalConversationId": "L",
            "segmentNo": 1,
            "sourceWatermarks": {},
            "items": [{
                "matterId": "m58",
                "number": 58,
                "briefRevision": 1,
                "version": 3,
                "executionOutcome": "completed",
                "verification": {
                    "status": "passed",
                    "deliveryValidity": "valid",
                    "l1": "passed",
                    "l2": "skipped",
                    "reasonCodes": []
                },
                "finalization": { "status": "completed" },
                "timeline": { "status": "acked", "messageId": "msg-58" },
                "resourceAvailability": "available",
                "actionIds": [],
                "semanticCode": "delivered",
                "display": { "zh": "#58 有未提交改动", "en": "#58 Uncommitted changes" },
                "presentation": pres_json
            }],
            "attempts": [],
            "rail": [],
            "actions": [],
            "tombstones": [],
            "resetRequired": false
        },
        "legacyMap": []
    }))
    .unwrap();
    db.apply_logical_snapshot("host-a", &logical).unwrap();
    drop(db);

    let handle = ffi::MobileCoreHandle::open(
        path.to_str().unwrap().into(),
        Box::new(Keys(core::InMemoryHardwareKeyStore::new(
            [31; 32], [32; 32],
        ))),
    )
    .unwrap();

    // 1. Legacy MobileSnapshot Projection carries full MatterPresentationV1 & clean detail.
    let snap = handle.snapshot(Some("host-a".into())).unwrap();
    assert_eq!(snap.colleagues.matters.len(), 1);
    let m = &snap.colleagues.matters[0];
    assert_eq!(m.detail, "有未提交改动");
    let mp = m.presentation.as_ref().expect("presentation on Projection");
    assert_eq!(mp.phase, "needs_user");
    assert_eq!(mp.tone, "warn");
    assert_eq!(mp.badge_label.zh, "有未提交改动");
    assert_eq!(mp.duration_ms, Some(12500));
    assert_eq!(mp.attention_flags, vec!["uncommitted_worktree_changes"]);
    assert_eq!(mp.actions.len(), 1);
    assert_eq!(mp.actions[0].kind, "merge_worktree");
    assert!(!mp.actions[0].enabled);

    // 2. Structured D3 snapshot carries identical MatterPresentationV1.
    let structured = handle.structured_snapshot(Some("host-a".into())).unwrap();
    let d3_pres = structured
        .iter()
        .find_map(|row| match &row.projection {
            ffi::StructuredProjection::Matter { item } => item.presentation.as_ref(),
            _ => None,
        })
        .expect("presentation on D3 MatterProjection");
    assert_eq!(d3_pres.phase, mp.phase);
    assert_eq!(d3_pres.tone, mp.tone);
    assert_eq!(d3_pres.badge_label.zh, mp.badge_label.zh);
    assert_eq!(d3_pres.duration_ms, mp.duration_ms);

    // 3. LogicalSnapshotV2 carries identical MatterPresentationV1.
    let v2 = handle
        .logical_snapshot_v2("host-a".into(), "w".into(), "L".into())
        .unwrap()
        .unwrap();
    let v2_pres = v2.items[0]
        .presentation
        .as_ref()
        .expect("presentation on MatterProjectionV2");
    assert_eq!(v2_pres.phase, mp.phase);
    assert_eq!(v2_pres.tone, mp.tone);
    assert_eq!(v2_pres.badge_label.zh, mp.badge_label.zh);
    assert_eq!(v2_pres.duration_ms, mp.duration_ms);
}
