use super::{Active, Channel, Pending, RemoteAccess, SessionGuard};
use peer_client_core::{Error, FrameTransport, HandshakeRequest, RemoteRequest, Result};
use peer_runtime::CancellationToken;
use std::time::Duration;
use tokio::{sync::oneshot, time::timeout};
use uuid::Uuid;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
// Leave room for TLS and queued relay writes while keeping the normal
// cleanup attempt (750 ms) inside the one-second revocation budget.
const RELAY_FINAL_RECEIPT_TIMEOUT: Duration = Duration::from_millis(150);

impl RemoteAccess {
    pub(super) async fn serve(
        &self,
        mut wire: impl FrameTransport,
        channel: Channel,
        relay_id: Option<&str>,
        generation: CancellationToken,
    ) -> Result<()> {
        tokio::select! {
            biased;
            _ = generation.cancelled() => Err(Error::Revoked),
            result = self.complete_handshake(&mut wire, channel, relay_id, &generation) => result,
        }
    }

    async fn complete_handshake(
        &self,
        wire: &mut dyn FrameTransport,
        channel: Channel,
        relay_id: Option<&str>,
        generation: &CancellationToken,
    ) -> Result<()> {
        // A relay host socket can wait for a phone to dial. Once the phone
        // starts Noise, every subsequent handshake step has a bounded wait.
        let hello = if relay_id.is_some() {
            wire.receive().await?
        } else {
            timeout(HANDSHAKE_TIMEOUT, wire.receive())
                .await
                .map_err(|_| Error::Offline)??
        };
        let direct = relay_id
            .is_none()
            .then(|| HandshakeRequest::from_frame(&hello))
            .transpose()?;
        let received = {
            let _admission = self.admission.lock().map_err(|_| Error::Offline)?;
            if generation.is_cancelled() || !self.config()?.enabled {
                return Err(Error::Revoked);
            }
            if let Some(route) = relay_id {
                self.registry.receive_on_relay(route, hello, self.now())
            } else {
                // Keep the direct hello available to bind a signed refusal to this attempt.
                self.registry
                    .receive(direct.clone().ok_or(Error::Invalid)?, self.now())
            }
        };
        let (confirmation, reply) = match received {
            Ok(accept) => accept,
            Err(Error::Revoked) => {
                if let Some(direct) = direct
                    && let Ok(refusal) = self.registry.reconnect_rejection(&direct)
                {
                    let _ = timeout(Duration::from_millis(10), wire.send(refusal)).await;
                }
                return Err(Error::Revoked);
            }
            Err(error) => return Err(error),
        };
        let id = Uuid::new_v4();
        let session_guard = SessionGuard {
            sessions: &self.sessions,
            id,
        };
        let fingerprint = confirmation.fingerprint();
        let consent = if let Some(pairing_id) = confirmation.pairing_id() {
            let (confirm, consent) = oneshot::channel();
            self.sessions
                .lock()
                .map_err(|_| Error::Offline)?
                .pending
                .insert(
                    id,
                    Pending {
                        pairing_id,
                        fingerprint: fingerprint.clone(),
                        channel,
                        confirm: Some(confirm),
                    },
                );
            Some(consent)
        } else {
            None
        };
        wire.send(reply).await?;
        let is_pairing = consent.is_some();
        let (proof, approved) = if let Some(consent) = consent {
            let expire = Duration::from_millis(
                confirmation
                    .pairing_expires_at_ms()
                    .ok_or(Error::Invalid)?
                    .saturating_sub(self.now()),
            );
            let wait = async {
                let proof = wire.receive().await?;
                consent.await.map_err(|_| Error::PairingUnavailable)?;
                Ok::<_, Error>((proof, Some(fingerprint.as_str())))
            };
            timeout(expire, wait).await.map_err(|_| Error::Expired)??
        } else {
            (
                timeout(HANDSHAKE_TIMEOUT, wire.receive())
                    .await
                    .map_err(|_| Error::Offline)??,
                None,
            )
        };
        let (mut session, receipt) = {
            let _admission = self.admission.lock().map_err(|_| Error::Offline)?;
            if generation.is_cancelled() {
                return Err(Error::Revoked);
            }
            confirmation.finish(&proof, approved, self.now())?
        };
        let device_id = session.grant().device_id().to_owned();
        let connected_at_ms = self.now();
        self.store.update(|state| {
            let device = state
                .devices
                .iter_mut()
                .find(|device| device.grant.id() == session.grant().id())
                .ok_or(Error::Revoked)?;
            device.last_active_at_ms = connected_at_ms;
            device.channel = Some(channel);
            Ok(())
        })?;
        let mut revocation = session.revocation();
        let bootstrap = async {
            wire.send(receipt).await?;
            self.sessions
                .lock()
                .map_err(|_| Error::Offline)?
                .active
                .insert(
                    id,
                    Active {
                        device_id: device_id.clone(),
                        channel,
                        connected_at_ms,
                        sending_final_revocation: false,
                    },
                );
            self.wake.notify_one();
            Ok::<_, Error>(())
        };
        tokio::select! {
            biased;
            _ = revoked(&mut revocation) => return Err(Error::Revoked),
            result = bootstrap => result?,
        }
        // The temporary pairing relay route has served its purpose.
        if is_pairing && relay_id.is_some() {
            tokio::select! {
                biased;
                _ = revoked(&mut revocation) => return Err(Error::Revoked),
                _ = timeout(Duration::from_secs(1), wire.receive()) => return Ok(()),
            }
        }
        loop {
            let request = tokio::select! {
                biased;
                _ = revoked(&mut revocation) => return Err(Error::Revoked),
                request = session.read_request(wire) => request?,
            };
            if let RemoteRequest::RevokePairedDevice { device_id: target } = &request
                && target == &device_id
            {
                if relay_id.is_some() {
                    let mut sessions = self.sessions.lock().map_err(|_| Error::Offline)?;
                    let active = sessions.active.get_mut(&id).ok_or(Error::Offline)?;
                    active.sending_final_revocation = true;
                }
                let input = super::RevokeDevice { device_id };
                let changed = self.revoke_local(&input)?;
                let receipt = serde_json::from_value(self.revoke_receipt(&input, changed)?)
                    .map_err(|_| Error::Invalid)?;
                let egress = if relay_id.is_some() {
                    RELAY_FINAL_RECEIPT_TIMEOUT
                } else {
                    Duration::from_millis(10)
                };
                let _ = timeout(egress, async {
                    session.write_final_revocation(wire, receipt).await?;
                    if relay_id.is_some() {
                        // Wait for the phone to close after its final receipt.
                        // A revoked peer can no longer dispatch any requests.
                        while wire.receive().await.is_ok() {}
                    }
                    Ok::<_, Error>(())
                })
                .await;
                // Clear the egress reservation before maintenance observes the wake.
                drop(session_guard);
                self.wake.notify_one();
                return Err(Error::Revoked);
            }
            tokio::select! {
                biased;
                _ = revoked(&mut revocation) => return Err(Error::Revoked),
                reply = async {
                    let response = self.dispatch(session.grant(), request).await;
                    session.write_response(wire, response).await
                } => reply?,
            }
        }
    }
}

async fn revoked(watch: &mut tokio::sync::watch::Receiver<bool>) {
    if !*watch.borrow() {
        let _ = watch.changed().await;
    }
}
