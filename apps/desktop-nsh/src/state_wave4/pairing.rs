use super::*;

pub(super) async fn refresh(
    rpc: &PeerRpcClient,
    b: &RuntimeBridge,
    id: String,
    choice: Option<(String, String, bool)>,
) {
    let snapshot = b.snapshot().remote_access;
    let Some(session) = snapshot
        .active_pairing
        .filter(|p| p.pairing_id == id && snapshot.enabled)
    else {
        return;
    };
    if snapshot
        .expires
        .is_none_or(|deadline| deadline <= std::time::Instant::now())
    {
        b.update_snapshot(|s| {
            if s.remote_access
                .active_pairing
                .as_ref()
                .is_some_and(|p| p.pairing_id == id)
            {
                s.remote_access.active_pairing = None;
                s.remote_access.confirmation = None;
            }
        });
        return;
    }
    if let Some((cid, fingerprint, approve)) = choice {
        if snapshot.confirmation.as_ref() != Some(&cid) || session.fingerprint_6digit != fingerprint
        {
            return;
        }
        let result = rpc
            .call::<peer_contract::registry::RemoteAccessConfirmPairing>(
                &peer_contract::responses::ConfirmPairingParams {
                    pairing_id: id.clone(),
                    confirmation_id: cid.clone(),
                    fingerprint: fingerprint.clone(),
                    approve,
                },
            )
            .await;
        if !result.is_ok_and(|v| v.ok && v.confirmation_id.as_deref() == Some(cid.as_str())) {
            b.update_snapshot(|s| {
                s.command_error = Some(
                    if s.locale.starts_with("zh") {
                        "配对请求已失效或未完成，请重新扫码"
                    } else {
                        "Pairing expired or incomplete. Scan again."
                    }
                    .into(),
                )
            });
        } else {
            b.update_snapshot(|s| {
                s.remote_access.active_pairing = None;
                s.remote_access.confirmation = None;
            });
            if approve {
                for delay in [80, 300, 900] {
                    tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                    if let Ok(devices) = rpc.remote_access_list_devices().await {
                        let updated = decode_remote_access_state(None, Some(&devices)).devices;
                        let changed = updated != snapshot.devices;
                        b.update_snapshot(|s| s.remote_access.devices = updated);
                        if changed {
                            break;
                        }
                    }
                }
            }
            return;
        }
    }
    let pending = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        rpc.call::<peer_contract::registry::RemoteAccessPendingConfirmations>(
            &peer_contract::wire::Empty {},
        ),
    )
    .await;
    b.update_snapshot(|s| {
        let remote = &mut s.remote_access;
        let Some(p) = remote
            .active_pairing
            .as_mut()
            .filter(|p| p.pairing_id == id)
        else {
            return;
        };
        let list = pending
            .as_ref()
            .ok()
            .and_then(|r| r.as_ref().ok())
            .map(|v| v.pending_confirmations.as_slice());
        remote.unavailable = list.is_none();
        let target = list.and_then(|rows| rows.iter().find(|r| r.pairing_id == id));
        remote.confirmation = target.map(|r| r.confirmation_id.clone());
        p.fingerprint_6digit = target.map(|r| r.fingerprint.clone()).unwrap_or_default();
    });
}
