//! Snapshot maps share their backing store until the first write.
use std::{
    collections::HashMap,
    ops::{Deref, DerefMut},
    sync::Arc,
};
#[derive(Clone, Debug)]
pub struct Shard<T>(Arc<HashMap<String, T>>);
impl<T> Default for Shard<T> {
    fn default() -> Self {
        Self(Arc::default())
    }
}
impl<T> Deref for Shard<T> {
    type Target = HashMap<String, T>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl<T: Clone> DerefMut for Shard<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(&mut self.0)
    }
}
impl<T: PartialEq> PartialEq for Shard<T> {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0 == other.0
    }
}
impl<T: Eq> Eq for Shard<T> {}
impl<T> FromIterator<(String, T)> for Shard<T> {
    fn from_iter<I: IntoIterator<Item = (String, T)>>(items: I) -> Self {
        Self(Arc::new(items.into_iter().collect()))
    }
}
impl<'a, T> IntoIterator for &'a Shard<T> {
    type Item = (&'a String, &'a T);
    type IntoIter = std::collections::hash_map::Iter<'a, String, T>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}
impl<'a, T: Clone> IntoIterator for &'a mut Shard<T> {
    type Item = (&'a String, &'a mut T);
    type IntoIter = std::collections::hash_map::IterMut<'a, String, T>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

#[test]
fn old_frame_keeps_shared_rows_and_noop_does_not_publish() {
    use super::RuntimeBridge;
    let bridge = RuntimeBridge::new_isolated();
    bridge.update_snapshot(|s| {
        s.custom_avatars.insert("a".into(), "old".into());
    });
    let before = bridge.snapshot();
    let copy = bridge.snapshot();
    assert!(Arc::ptr_eq(
        &before.custom_avatars.0,
        &copy.custom_avatars.0
    ));
    bridge.update_snapshot(|s| {
        s.custom_avatars.insert("a".into(), "old".into());
    });
    assert_eq!(bridge.snapshot().revision, before.revision);
    bridge.update_snapshot(|s| {
        s.custom_avatars.insert("a".into(), "new".into());
    });
    assert_eq!(before.custom_avatars["a"], "old");
    assert!(bridge.snapshot().revision > before.revision);
}
