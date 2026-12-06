use super::{Active, Channel, Pending, RemoteAccess, SessionGuard};
use peer_client_core::{Error, FrameTransport, HandshakeRequest, RemoteResponse, Result};
use peer_runtime::CancellationToken;
use std::time::Duration;
use tokio::{sync::oneshot, time::timeout};
use uuid::Uuid;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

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
        let (confirmation, reply) = {
            let _admission = self.admission.lock().map_err(|_| Error::Offline)?;
            if generation.is_cancelled() || !self.config()?.enabled {
                return Err(Error::Revoked);
            }
            if let Some(route) = relay_id {
                self.registry.receive_on_relay(route, hello, self.now())?
            } else {
                self.registry
                    .receive(HandshakeRequest::from_frame(&hello)?, self.now())?
            }
        };
        let id = Uuid::new_v4();
        let _session = SessionGuard {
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
        let connection = async {
            wire.send(receipt).await?;
            {
                self.sessions
                    .lock()
                    .map_err(|_| Error::Offline)?
                    .active
                    .insert(
                        id,
                        Active {
                            device_id,
                            channel,
                            connected_at_ms,
                        },
                    );
            }
            self.wake.notify_one();
            // A bootstrap relay route has served its purpose. Give the peer
            // a bounded window to receive the encrypted grant and reconnect.
            if is_pairing && relay_id.is_some() {
                let _ = timeout(Duration::from_secs(1), wire.receive()).await;
                return Ok(());
            }
            loop {
                session.read_request(wire).await?;
                session.write_response(wire, RemoteResponse::Denied).await?;
            }
        };
        tokio::select! {
            biased;
            _ = async {
                if !*revocation.borrow() { let _ = revocation.changed().await; }
            } => Err(Error::Revoked),
            result = connection => result,
        }
    }
}
