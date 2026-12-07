use crate::protocol::RpcError;
use serde_json::Value;
use std::{collections::HashMap, future::Future, path::PathBuf, sync::Mutex};
use tokio::sync::watch;

pub(super) type ProbeKey = (PathBuf, String, String);
type Receipt = Option<Value>;

#[derive(Default)]
pub(super) struct ProbeFlights {
    active: Mutex<HashMap<ProbeKey, watch::Receiver<Receipt>>>,
}

impl ProbeFlights {
    pub(super) async fn run(
        &'static self,
        key: ProbeKey,
        probe: impl Future<Output = Value> + Send + 'static,
    ) -> Result<Value, RpcError> {
        let mut receiver = {
            let mut flights = self
                .active
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if let Some(flight) = flights.get(&key) {
                flight.clone()
            } else {
                let (sender, receiver) = watch::channel(None);
                flights.insert(key.clone(), receiver.clone());
                let registration = Registration { flights: self, key };
                // Every caller waits for the same managed cleanup. Losing the
                // initiating RPC does not cancel the observation for its peers.
                tokio::spawn(async move {
                    let result = probe.await;
                    drop(registration);
                    sender.send_replace(Some(result));
                });
                receiver
            }
        };
        let receipt = receiver
            .wait_for(Option::is_some)
            .await
            .map_err(|_| RpcError::internal_error("runtime probe task failed"))?;
        Ok(receipt.as_ref().expect("completed probe receipt").clone())
    }
}

struct Registration {
    flights: &'static ProbeFlights,
    key: ProbeKey,
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.flights
            .active
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&self.key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::LazyLock;
    use tokio::sync::oneshot;

    #[tokio::test]
    async fn cancellation_keeps_the_flight_and_changed_configuration_starts_its_own() {
        static FLIGHTS: LazyLock<ProbeFlights> = LazyLock::new(ProbeFlights::default);
        let key = |fingerprint: &str| ("isolated".into(), "codex".into(), fingerprint.into());
        let (start, started) = oneshot::channel();
        let (release, blocked) = oneshot::channel();
        let leader = tokio::spawn(FLIGHTS.run(key("first"), async {
            start.send(()).unwrap();
            blocked.await.unwrap();
            Value::from("observed first")
        }));
        started.await.unwrap();
        leader.abort();
        assert!(leader.await.unwrap_err().is_cancelled());
        let other = FLIGHTS
            .run(key("changed"), async { Value::from("observed change") })
            .await
            .unwrap();
        assert_eq!(other, "observed change");
        let (joined, _) = tokio::join!(
            FLIGHTS.run(key("first"), async { panic!("duplicate process") }),
            async { release.send(()).unwrap() },
        );
        assert_eq!(joined.unwrap(), "observed first");
        let refreshed = FLIGHTS
            .run(key("first"), async { Value::from("refreshed") })
            .await
            .unwrap();
        assert_eq!(refreshed, "refreshed");
    }
}
