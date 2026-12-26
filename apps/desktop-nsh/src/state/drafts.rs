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
    bots: HashMap<(String, String), Option<String>>,
    rows: HashMap<Key, Draft>,
    pending: HashMap<String, (Key, Draft, u64)>,
    revisions: HashMap<Key, u64>,
}
impl Book {
    // A provisional editor belongs to one registration. Resolving its first
    // logical ID binds the SAME key, including pending receipts and revisions.
    pub(crate) fn bot(&mut self, ws: &str, registration: &str, cid: Option<String>) -> Key {
        let scope = (ws.to_owned(), registration.to_owned());
        let bound = self.bots.entry(scope).or_default();
        if bound.is_none() {
            bound.clone_from(&cid)
        }
        // Always derive the same key when revisiting the first resolved
        // conversation after another logical thread in the same workspace.
        let suffix = if *bound == cid {
            ""
        } else {
            cid.as_deref().unwrap_or_default()
        };
        Key::Bot(
            ws.into(),
            format!("{}:{registration}:{suffix}", registration.len()),
        )
    }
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

#[test]
fn provisional_editor_binds_only_to_first_verified_identity() {
    let mut book = Book::default();
    let key = book.bot("w", "registration", None);
    let draft = Draft {
        text: "中文草稿".into(),
        files: vec![ComposerAttachmentPayload {
            id: "attachment".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    book.save(key.clone(), draft.clone());
    let first = book.bot("w", "registration", Some("first".into()));
    assert_eq!(first, key);
    assert_eq!(book.read(&first), Some(draft));
    let other = book.bot("w", "other", Some("first".into()));
    assert!(book.read(&other).is_none());
    let next = book.bot("w", "registration", Some("next".into()));
    assert!(book.read(&next).is_none());
    assert_eq!(book.bot("w", "registration", Some("first".into())), key);
}
