use std::{
    collections::HashMap,
    future::Future,
    hash::Hash,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::watch;

type Shared<V> = Arc<V>;
type Flight<V> = watch::Receiver<Option<Shared<V>>>;

pub(super) struct Cache<K, V>(Mutex<HashMap<K, Entry<V>>>);

struct Entry<V> {
    value: Option<Shared<V>>,
    expires: Instant,
    used: Instant,
    flight: Option<Flight<V>>,
    forced: bool,
}

impl<K, V> Cache<K, V>
where
    K: Clone + Eq + Hash + Send + 'static,
    V: Send + Sync + 'static,
{
    pub(super) fn new() -> Self {
        Self(Mutex::new(HashMap::new()))
    }

    pub(super) fn contains(&self, key: &K) -> bool {
        self.0.lock().unwrap().contains_key(key)
    }

    pub(super) async fn read<F>(
        &'static self,
        key: K,
        force: bool,
        allow_stale: bool,
        seed: Option<V>,
        refresh: impl FnOnce(Option<Shared<V>>) -> F + Send + 'static,
    ) -> Result<(Shared<V>, bool), &'static str>
    where
        F: Future<Output = (V, Duration)> + Send + 'static,
    {
        let (stale, mut flight) = {
            let mut entries = self.0.lock().unwrap();
            let now = Instant::now();
            entries.retain(|_, entry| {
                entry.flight.is_some() || entry.used.elapsed() < Duration::from_secs(600)
            });
            if entries.len() >= 128
                && !entries.contains_key(&key)
                && let Some(oldest) = entries
                    .iter()
                    .filter(|(_, entry)| entry.flight.is_none())
                    .min_by_key(|(_, entry)| entry.used)
                    .map(|(key, _)| key.clone())
            {
                entries.remove(&oldest);
            }
            let entry = entries.entry(key.clone()).or_insert_with(|| Entry {
                value: seed.map(Arc::new),
                expires: now,
                used: now,
                flight: None,
                forced: false,
            });
            entry.used = now;
            if entry
                .flight
                .as_ref()
                .is_some_and(|flight| flight.has_changed().is_err())
            {
                entry.flight = None;
            }
            if !force
                && now < entry.expires
                && let Some(result) = &entry.value
            {
                return Ok((result.clone(), entry.flight.is_some()));
            }
            // A forced refresh supersedes a normal in-flight read. Old waiters
            // still receive their result, but cannot republish it over this flight.
            if force && !entry.forced && entry.flight.is_some() {
                entry.flight = None;
            }
            if entry.flight.is_none() {
                entry.forced = force;
            }
            let stale = entry.value.clone().filter(|_| allow_stale && !force);
            let flight = entry.flight.get_or_insert_with(|| {
                let (sender, receiver) = watch::channel(None);
                let previous = entry.value.clone();
                tokio::spawn(async move {
                    let (value, ttl) = refresh(previous).await;
                    let value = Arc::new(value);
                    let mut entries = self.0.lock().unwrap();
                    if let Some(entry) = entries.get_mut(&key)
                        && entry
                            .flight
                            .as_ref()
                            .is_some_and(|rx| rx.same_channel(&sender.subscribe()))
                    {
                        entry.expires = Instant::now() + ttl;
                        entry.value = Some(value.clone());
                        entry.flight = None;
                    }
                    sender.send_replace(Some(value));
                });
                receiver
            });
            (stale, flight.clone())
        };
        if let Some(stale) = stale {
            return Ok((stale, true));
        }
        if flight.wait_for(|value| value.is_some()).await.is_err() {
            self.0.lock().unwrap().retain(|_, entry| {
                entry
                    .flight
                    .as_ref()
                    .is_none_or(|pending| !pending.same_channel(&flight))
            });
            return Err("usage_refresh_unavailable");
        }
        let value = flight
            .borrow_and_update()
            .as_ref()
            .cloned()
            .ok_or("usage_refresh_unavailable")?;
        Ok((value, false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static TEST: LazyCache = std::sync::LazyLock::new(Cache::new);
    type LazyCache = std::sync::LazyLock<Cache<u8, usize>>;

    #[tokio::test]
    async fn four_clients_share_one_refresh_then_force_and_stale_behave_independently() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        let fetch = |_| async {
            let n = CALLS.fetch_add(1, Ordering::SeqCst) + 1;
            tokio::task::yield_now().await;
            (n, Duration::from_secs(60))
        };
        let (a, b, c, d) = tokio::join!(
            TEST.read(1, true, false, None, fetch),
            TEST.read(1, true, false, None, fetch),
            TEST.read(1, true, false, None, fetch),
            TEST.read(1, true, false, None, fetch),
        );
        for result in [a, b, c, d] {
            assert_eq!(*result.unwrap().0, 1);
        }
        assert_eq!(*TEST.read(1, false, true, None, fetch).await.unwrap().0, 1);
        assert_eq!(*TEST.read(1, true, true, None, fetch).await.unwrap().0, 2);
        let (saved, updating) = TEST.read(2, false, true, Some(40), fetch).await.unwrap();
        assert_eq!((*saved, updating), (40, true));
        // A blocking ordinary reader joins the background refresh. A force
        // must start its own generation even if an ordinary value is fresh.
        assert_eq!(*TEST.read(2, false, false, None, fetch).await.unwrap().0, 3);
        assert_eq!(*TEST.read(2, true, false, None, fetch).await.unwrap().0, 4);
        assert_eq!(CALLS.load(Ordering::SeqCst), 4);
    }
}

#[tokio::test]
async fn forced_read_fences_a_late_nonforced_result() {
    static C: std::sync::LazyLock<Cache<(), u8>> = std::sync::LazyLock::new(Cache::new);
    let (ready, start) = tokio::sync::oneshot::channel();
    let (finish, hold) = tokio::sync::oneshot::channel();
    let old = tokio::spawn(C.read((), false, false, None, move |_| async move {
        ready.send(()).unwrap();
        hold.await.unwrap();
        (1, Duration::from_secs(10))
    }));
    start.await.unwrap();
    assert_eq!(
        *C.read((), true, false, None, |_| async {
            (2, Duration::from_secs(10))
        })
        .await
        .unwrap()
        .0,
        2
    );
    finish.send(()).unwrap();
    assert_eq!(*old.await.unwrap().unwrap().0, 1);
    assert_eq!(
        *C.read((), false, false, None, |_| async {
            panic!("lost newer result")
        })
        .await
        .unwrap()
        .0,
        2
    );
}
