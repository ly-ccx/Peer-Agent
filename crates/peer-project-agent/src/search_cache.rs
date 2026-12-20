use std::{borrow::Borrow, collections::HashMap, hash::Hash, sync::Arc};

/// Bounded, request-owned derived sources. Untouched sources are dropped after
/// each pass, including sources that are no longer authorized.
pub(crate) struct SearchSourceCache<K, S, T> {
    entries: HashMap<K, Entry<S, T>>,
    bytes: usize,
    limit: usize,
}

struct Entry<S, T> {
    stamp: S,
    value: Arc<T>,
    bytes: usize,
    used: bool,
}

impl<K: Eq + Hash, S: PartialEq, T> SearchSourceCache<K, S, T> {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            entries: HashMap::new(),
            bytes: 0,
            limit,
        }
    }

    pub(crate) fn get<Q: Eq + Hash + ?Sized>(
        &mut self,
        key: &Q,
        stamp: &S,
        valid: impl FnOnce(&T) -> bool,
    ) -> Option<Arc<T>>
    where
        K: Borrow<Q>,
    {
        let entry = self.entries.get_mut(key)?;
        if &entry.stamp != stamp || !valid(&entry.value) {
            return None;
        }
        entry.used = true;
        Some(Arc::clone(&entry.value))
    }

    pub(crate) fn insert(&mut self, key: K, stamp: S, value: Arc<T>, bytes: usize) {
        let bytes = bytes.saturating_add(512);
        if let Some(old) = self.entries.remove(&key) {
            self.bytes -= old.bytes;
        }
        if bytes <= self.limit - self.bytes {
            self.bytes += bytes;
            self.entries.insert(
                key,
                Entry {
                    stamp,
                    value,
                    bytes,
                    used: true,
                },
            );
        }
    }

    pub(crate) fn finish_pass(&mut self) {
        self.entries.retain(|_, entry| {
            if !std::mem::take(&mut entry.used) {
                self.bytes -= entry.bytes;
                return false;
            }
            true
        });
    }
}
