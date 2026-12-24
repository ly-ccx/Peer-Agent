//! Snapshot clones share the page. Editing a live row detaches only its payload.
use std::{
    ops::{Index, IndexMut},
    sync::Arc,
};

#[derive(Debug, Clone)]
pub struct History<T> {
    rows: Arc<Vec<Arc<T>>>,
    revision: u64,
}
impl<T> Default for History<T> {
    fn default() -> Self {
        Self {
            rows: Arc::default(),
            revision: 0,
        }
    }
}
impl<T: PartialEq> PartialEq for History<T> {
    fn eq(&self, other: &Self) -> bool {
        self.revision == other.revision
            && (Arc::ptr_eq(&self.rows, &other.rows) || self.rows == other.rows)
    }
}
impl<T: Eq> Eq for History<T> {}
impl<T> From<Vec<T>> for History<T> {
    fn from(rows: Vec<T>) -> Self {
        rows.into_iter().collect()
    }
}
impl<T> FromIterator<T> for History<T> {
    fn from_iter<I: IntoIterator<Item = T>>(rows: I) -> Self {
        Self {
            rows: Arc::new(rows.into_iter().map(Arc::new).collect()),
            revision: 0,
        }
    }
}
impl<T> History<T> {
    pub(super) fn edit(&mut self) -> &mut Vec<Arc<T>> {
        self.revision = self.revision.wrapping_add(1);
        Arc::make_mut(&mut self.rows)
    }
    pub fn len(&self) -> usize {
        self.rows.len()
    }
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &T> + ExactSizeIterator + Clone {
        self.rows.iter().map(AsRef::as_ref)
    }
    pub fn push(&mut self, row: T) {
        self.edit().push(Arc::new(row))
    }
    pub fn clear(&mut self) {
        self.replace(Vec::new())
    }
    pub fn replace(&mut self, rows: Vec<T>) {
        self.revision = self.revision.wrapping_add(1);
        self.rows = Arc::new(rows.into_iter().map(Arc::new).collect());
    }
}
impl<T: Clone> History<T> {
    pub fn find_mut(&mut self, predicate: impl FnMut(&T) -> bool) -> Option<&mut T> {
        let index = self.iter().position(predicate)?;
        Some(&mut self[index])
    }
    pub fn iter_mut(&mut self) -> impl DoubleEndedIterator<Item = &mut T> {
        self.edit().iter_mut().map(Arc::make_mut)
    }
    pub fn retain_mut(&mut self, mut f: impl FnMut(&mut T) -> bool) {
        self.edit().retain_mut(|row| f(Arc::make_mut(row)))
    }
    pub fn retain(&mut self, mut f: impl FnMut(&T) -> bool) {
        self.edit().retain(|row| f(row.as_ref()))
    }
    pub fn take_rows(&mut self) -> Vec<T> {
        Arc::unwrap_or_clone(std::mem::take(&mut self.rows))
            .into_iter()
            .map(Arc::unwrap_or_clone)
            .collect()
    }
}
impl<T> Index<usize> for History<T> {
    type Output = T;
    fn index(&self, i: usize) -> &T {
        &self.rows[i]
    }
}
impl<T: Clone> IndexMut<usize> for History<T> {
    fn index_mut(&mut self, i: usize) -> &mut T {
        Arc::make_mut(&mut self.edit()[i])
    }
}
impl<'a, T> IntoIterator for &'a History<T> {
    type Item = &'a T;
    type IntoIter = std::iter::Map<std::slice::Iter<'a, Arc<T>>, fn(&'a Arc<T>) -> &'a T>;
    fn into_iter(self) -> Self::IntoIter {
        self.rows.iter().map(AsRef::as_ref)
    }
}
impl<T, const N: usize> From<[T; N]> for History<T> {
    fn from(rows: [T; N]) -> Self {
        rows.into_iter().collect()
    }
}
impl<T> History<T> {
    pub fn last(&self) -> Option<&T> {
        self.rows.last().map(AsRef::as_ref)
    }
    pub fn get(&self, i: usize) -> Option<&T> {
        self.rows.get(i).map(AsRef::as_ref)
    }
}
impl<T: Clone> History<T> {
    pub fn pop(&mut self) -> Option<T> {
        self.edit().pop().map(Arc::unwrap_or_clone)
    }
    pub fn remove(&mut self, i: usize) -> T {
        Arc::unwrap_or_clone(self.edit().remove(i))
    }
}

#[test]
fn snapshots_share_prior_payloads_across_live_revisions() {
    let mut rows: History<_> = (0..2000).map(|_| "x".repeat(16 * 1024)).collect();
    rows.push(String::new());
    let initial = rows.clone();
    for _ in 0..100 {
        let snapshot = rows.clone();
        let ui = snapshot.clone();
        assert!(Arc::ptr_eq(&ui.rows, &rows.rows));
        rows[2000].push('x');
        assert_ne!(ui.revision, rows.revision);
        assert_eq!(ui[2000].len() + 1, rows[2000].len());
        assert!(
            initial
                .rows
                .iter()
                .zip(rows.rows.iter())
                .take(2000)
                .all(|(a, b)| Arc::ptr_eq(a, b))
        );
    }
    eprintln!(
        "2000 x 16384 B x 100 frames, historical payload copies = 0, live bytes = {}",
        rows[2000].len()
    );
}

#[test]
fn waiting_question_binds_to_turn_and_terminal_clears_stop() {
    use super::GroupThreadState;
    let raw = serde_json::json!({"ok":true,"snapshotSeq":11,"latestSeq":11,"events":[{"eventId":"e1","type":"turn_state","groupId":"g","turnId":"a","authorKind":"bot","at":"2026-12-24T00:00:00Z","seq":11,"payload":{"state":"waiting_input","question":{"text":"继续吗？","questionId":"q1"}}}]});
    let window: peer_contract::wire::GroupWindow = serde_json::from_value(raw).unwrap();
    let mut thread = GroupThreadState {
        events: crate::rpc::group::decode_group_window(window).events.into(),
        ..Default::default()
    };
    thread.reconcile_activity();
    assert_eq!(thread.events[0].text, "继续吗？");
    assert_eq!(
        serde_json::to_value(thread.answer_target()).unwrap(),
        serde_json::json!({"turnId":"a","questionId":"q1"})
    );
    let mut terminal = thread.events[0].clone();
    terminal.seq += 1;
    terminal.turn_state = Some("completed".into());
    thread.events.push(terminal);
    thread.reconcile_activity();
    assert!(thread.active_turn_id.is_none() && thread.answer_target().is_none());
}
