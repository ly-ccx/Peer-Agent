use super::{
    Channel, Network, RemoteAccess, RunningRoute,
    store::{self, RouteRecord},
    transport,
};
use futures_util::StreamExt;
use peer_client_core::{Error, RelayAccess, Result};
use peer_relay::RoutingToken;
use std::sync::Arc;
use tokio::time::timeout;
use uuid::Uuid;

impl RemoteAccess {
    pub(super) fn save_route(
        &self,
        access: &RelayAccess,
        url: &str,
        pairing: Option<(Uuid, u64)>,
    ) -> Result<RouteRecord> {
        self.store.update(|state| {
            if state.routes.len() >= 512 {
                return Err(Error::Conflict);
            }
            state.relay_generation = state
                .relay_generation
                .checked_add(1)
                .ok_or(Error::Conflict)?;
            let route = RouteRecord {
                id: access.route_id().to_owned(),
                url: url.to_owned(),
                generation: state.relay_generation,
                expires_at_ms: pairing.map(|(_, expires)| expires),
                pairing_id: pairing.map(|(id, _)| id),
                paired_device_id: None,
                retired: false,
            };
            state.routes.push(route.clone());
            Ok(route)
        })
    }

    pub(super) fn mark_retired(&self, record: &RouteRecord) -> Result<()> {
        self.store.update(|state| {
            for route in &mut state.routes {
                if route.generation == record.generation {
                    route.retired = true;
                }
            }
            Ok(())
        })
    }

    fn final_relay_receipt_pending(&self, device_id: &str) -> bool {
        self.sessions.lock().is_ok_and(|sessions| {
            sessions
                .active
                .values()
                .any(|session| session.device_id == device_id && session.sending_final_revocation)
        })
    }

    fn stop_retired(&self, network: &mut Network) -> Result<()> {
        let state = self.store.read()?;
        network.routes.retain(|id, running| {
            state.routes.iter().any(|route| {
                &route.id == id
                    && route.generation == running.generation
                    && (!route.retired || self.final_relay_receipt_pending(id))
            })
        });
        Ok(())
    }

    pub(super) async fn retire_routes(&self, filter: impl Fn(&RouteRecord) -> bool) -> Result<()> {
        let Some(relay) = &self.relay else {
            return Ok(());
        };
        let retired: Vec<_> = self
            .store
            .read()?
            .routes
            .iter()
            .filter(|route| route.retired && filter(route))
            .cloned()
            .collect();
        if retired.is_empty() {
            return Ok(());
        }
        let cleanup = futures_util::stream::iter(retired).map(|route| async move {
            relay
                .revoke(&route.url, &route.id, route.generation)
                .await
                .ok()
                .map(|()| route.generation)
        });
        let mut remaining = cleanup.buffer_unordered(16);
        let mut acknowledged = Vec::new();
        let _ = timeout(transport::CONNECT_TIMEOUT, async {
            while let Some(result) = remaining.next().await {
                acknowledged.extend(result);
            }
        })
        .await;
        if !acknowledged.is_empty() {
            self.store.update(|state| {
                state
                    .routes
                    .retain(|route| !acknowledged.contains(&route.generation));
                Ok(())
            })?;
        }
        Ok(())
    }

    pub(super) async fn start_route(
        self: &Arc<Self>,
        network: &mut Network,
        route: &RouteRecord,
        access: RelayAccess,
    ) -> Result<()> {
        let generation = self.session_generation()?;
        if generation.is_cancelled() {
            return Err(Error::Revoked);
        }
        let relay = self.relay.as_ref().ok_or(Error::Offline)?;
        let token = RoutingToken::from_bytes(*access.export_token());
        let renewed;
        let route = match relay
            .authorize(&route.url, &route.id, route.generation, &token)
            .await
        {
            Err(Error::Conflict) if route.pairing_id.is_none() => {
                // After a relay restart, a higher generation can be restored
                // before this device reconnects. Renew only a still-live grant.
                renewed = self.store.update(|state| {
                    let entry = state
                        .routes
                        .iter_mut()
                        .find(|entry| *entry == route)
                        .ok_or(Error::Revoked)?;
                    state.relay_generation = state
                        .relay_generation
                        .checked_add(1)
                        .ok_or(Error::Conflict)?;
                    entry.generation = state.relay_generation;
                    Ok(entry.clone())
                })?;
                relay
                    .authorize(&renewed.url, &renewed.id, renewed.generation, &token)
                    .await?;
                &renewed
            }
            result => {
                result?;
                route
            }
        };
        let wire = relay.connect(&route.url, &route.id, token).await?;
        if !self.store.read()?.routes.iter().any(|entry| entry == route) {
            return Err(Error::Revoked);
        }
        let service = Arc::downgrade(self);
        let id = route.id.clone();
        let retry = network
            .routes
            .get(&id)
            .filter(|old| old.generation == route.generation)
            .map_or(std::time::Duration::from_millis(250), |old| {
                (old.retry * 2).min(std::time::Duration::from_secs(8))
            });
        let task = tokio::spawn(async move {
            let started = tokio::time::Instant::now();
            if let Some(service) = service.upgrade() {
                let _ = service
                    .serve(wire, Channel::Relay, Some(&id), generation)
                    .await;
                if started.elapsed() < std::time::Duration::from_secs(10) {
                    tokio::time::sleep(retry).await;
                }
                service.wake.notify_one();
            }
        });
        network.routes.insert(
            route.id.clone(),
            RunningRoute {
                retry,
                generation: route.generation,
                task,
            },
        );
        Ok(())
    }

    pub(super) async fn maintain_relay(self: &Arc<Self>, network: &mut Network) -> Result<()> {
        let now = self.now();
        let consumed = |route: &RouteRecord, devices: &[store::Device]| {
            route
                .pairing_id
                .is_some_and(|id| devices.iter().any(|device| device.pairing_id == id))
                && network
                    .routes
                    .get(&route.id)
                    .is_none_or(|running| running.task.is_finished())
        };
        let stale = |route: &RouteRecord, devices: &[store::Device]| {
            !route.retired
                && (route.expires_at_ms.is_some_and(|expires| now >= expires)
                    || consumed(route, devices))
        };
        let expired = {
            let state = self.store.read()?;
            state
                .routes
                .iter()
                .filter(|route| stale(route, &state.devices))
                .map(|route| route.generation)
                .collect::<Vec<_>>()
        };
        if !expired.is_empty() {
            self.store.update(|state| {
                for route in &mut state.routes {
                    if expired.contains(&route.generation) {
                        route.retired = true;
                    }
                }
                Ok(())
            })?;
        }
        self.stop_retired(network)?;
        self.retire_routes(|route| !self.final_relay_receipt_pending(&route.id))
            .await?;

        let (url, grants, routes) = {
            let state = self.store.read()?;
            let Some(url) = state.config.relay_url.clone().filter(|url| {
                state.config.enabled && self.relay.as_ref().is_some_and(|relay| relay.matches(url))
            }) else {
                return Ok(());
            };
            (
                url,
                state
                    .devices
                    .iter()
                    .map(|device| device.grant.clone())
                    .collect::<Vec<_>>(),
                state.routes.clone(),
            )
        };
        // Restore durable device routes in generation order. Active routes
        // remain stable across sessions, including reconnect after daemon restart.
        let mut to_start = Vec::new();
        for route in &routes {
            if let Some(pairing_id) = route.pairing_id
                && !route.retired
                && route.url == url
                && network
                    .routes
                    .get(&route.id)
                    .is_none_or(|running| running.task.is_finished())
                && let Ok(access) = self.registry.offer_relay_access(pairing_id, now)
            {
                to_start.push((route.clone(), access));
            }
        }
        for grant in grants {
            let access = grant.relay_access()?;
            if network
                .routes
                .get(access.route_id())
                .is_some_and(|route| !route.task.is_finished())
                || routes
                    .iter()
                    .any(|route| route.id == access.route_id() && route.url == url && route.retired)
            {
                continue;
            }
            let route = routes
                .iter()
                .find(|route| route.id == access.route_id() && route.url == url && !route.retired)
                .cloned()
                .map(Ok)
                .unwrap_or_else(|| self.save_route(&access, &url, None))?;
            to_start.push((route, access));
        }
        to_start.sort_by_key(|(route, _)| route.generation);
        for (route, access) in to_start {
            let _ = self.start_route(network, &route, access).await;
        }
        Ok(())
    }
}
