//! In-memory only. An input receipt can retire exactly the version the user sent.
use super::*;
use crate::rpc::group::GroupImage;
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Draft {
    pub text: String,
    pub quote: Option<QuoteReference>,
    pub files: Vec<ComposerAttachmentPayload>,
    pub mentions: Vec<GroupMentionSpan>,
    pub images: Vec<GroupImage>,
}
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Key {
    Bot(String, String),
    Group(String, u64),
}
#[derive(Default)]
pub(crate) struct Book {
    topics: HashMap<String, u64>,
    rows: HashMap<Key, Draft>,
    pending: HashMap<String, (Key, Draft, u64)>,
    revisions: HashMap<Key, u64>,
}
impl Book {
    pub fn group(&self, id: &str) -> Key {
        Key::Group(id.into(), self.topics.get(id).copied().unwrap_or_default())
    }
    pub fn next_topic(&mut self, id: &str) {
        *self.topics.entry(id.into()).or_default() += 1;
    }
    pub fn read(&self, key: &Key) -> Option<Draft> {
        self.rows.get(key).cloned()
    }
    pub fn save(&mut self, key: Key, value: Draft) {
        if self.rows.get(&key).cloned().unwrap_or_default() == value {
            return;
        }
        *self.revisions.entry(key.clone()).or_default() += 1;
        if value == Draft::default() {
            self.rows.remove(&key);
        } else {
            self.rows.insert(key, value);
        }
    }
    pub fn begin(&mut self, key: Key, id: &str, value: Draft) -> bool {
        if self
            .pending
            .values()
            .any(|(k, d, _)| k == &key && d == &value)
            && !self.rows.contains_key(&key)
        {
            return false;
        }
        self.rows.remove(&key);
        let revision = self.revisions.entry(key.clone()).or_default();
        *revision += 1;
        self.pending.insert(id.into(), (key, value, *revision));
        true
    }
    pub fn settle(&mut self, id: &str, ok: bool) -> bool {
        let Some((key, draft, revision)) = self.pending.remove(id) else {
            return false;
        };
        if ok || self.revisions.get(&key) != Some(&revision) || self.rows.contains_key(&key) {
            return false;
        }
        self.rows.insert(key, draft);
        true
    }
}
impl RuntimeBridge {
    pub(super) fn settle_draft(&self, id: &str, ok: bool) {
        if self.drafts.lock().is_ok_and(|mut d| d.settle(id, ok)) {
            self.update_snapshot(|s| s.draft_epoch = s.draft_epoch.wrapping_add(1));
        }
    }
}
#[test]
fn stale_receipt_preserves_edits_and_topics() {
    let mut b = Book::default();
    let key = b.group("g");
    let mut d = Draft {
        text: "你好".into(),
        ..Default::default()
    };
    assert!(b.begin(key.clone(), "old", d.clone()));
    assert!(!b.begin(key.clone(), "duplicate", d.clone()));
    d.text.push('好');
    b.save(key.clone(), d.clone());
    assert!(!b.settle("old", true));
    assert!(b.begin(key.clone(), "retry", d.clone()));
    assert!(b.settle("retry", false));
    b.next_topic("g");
    assert_eq!(b.read(&key), Some(d));
    assert!(b.read(&b.group("g")).is_none());
}
