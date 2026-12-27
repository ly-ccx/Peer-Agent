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
    submissions: HashMap<String, Submission>,
    revisions: HashMap<Key, u64>,
    accepted: HashMap<Key, (Draft, u64)>,
}
// The original operation owns its immutable material. A refusal after an
// edit leaves that material here, without a pending lock or a send right.
struct Submission {
    key: Key,
    draft: Draft,
    revision: u64,
    refused: bool,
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
            String::new()
        } else {
            // Losing a resolved identity cannot expose its draft in an
            // unrelated provisional editor.
            cid.map_or_else(|| "?".into(), |id| format!("={id}"))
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
        self.edited(&key);
        if value == Draft::default() {
            self.rows.remove(&key);
        } else {
            self.rows.insert(key, value);
        }
    }
    pub(crate) fn edited(&mut self, key: &Key) {
        self.accepted.remove(key);
        *self.revisions.entry(key.clone()).or_default() += 1;
    }

    pub(crate) fn occupied(&self, key: &Key) -> bool {
        self.rows.contains_key(key) || self.submissions.values().any(|s| &s.key == key && !s.refused)
    }

    pub(crate) fn blocked(&self, key: &Key, value: &Draft) -> bool {
        if self.accepted.get(key).is_some_and(|(d, _)| d == value) {
            return true;
        }
        let mut held = 0;
        for item in self.submissions.values().filter(|s| &s.key == key) {
            if !item.refused && &item.draft == value {
                return true;
            }
            held += 1;
        }
        // Reserve room before dispatch for the original and one independent
        // follow-up. Neither can be evicted to admit a third conflicting send.
        held >= 2
    }

    pub fn begin(&mut self, key: Key, id: &str, value: Draft) -> bool {
        if id.is_empty() || self.submissions.contains_key(id) {
            return false;
        }
        if matches!(key, Key::Bot(..)) {
            if self.blocked(&key, &value) {
                return false;
            }
            self.save(key.clone(), value.clone());
        } else {
            if !self.rows.contains_key(&key)
                && self.submissions.values().any(|s| s.key == key && s.draft == value)
            {
                return false;
            }
            self.rows.remove(&key);
            *self.revisions.entry(key.clone()).or_default() += 1;
        }
        let revision = *self.revisions.entry(key.clone()).or_default();
        self.submissions.insert(id.into(), Submission {
            key, draft: value, revision, refused: false,
        });
        true
    }
    pub(crate) fn take_accepted(&mut self, key: &Key, draft: &Draft) -> bool {
        if self.accepted.get(key).is_some_and(|(d,r)| d == draft && self.revisions.get(key) == Some(r)) {
            self.accepted.remove(key);
            return true;
        }
        false
    }
    pub(super) fn awaiting_bot(&self, ws: &str, id: &str) -> bool {
        self.submissions.get(id).is_some_and(|s| {
            !s.refused && matches!(&s.key, Key::Bot(owner, _) if owner == ws)
        })
    }
    pub fn settle(&mut self, id: &str, ok: bool) -> bool {
        let Some(item) = self.submissions.get_mut(id) else { return false };
        if item.refused {
            return false;
        }
        let bot = matches!(item.key, Key::Bot(..));
        let unchanged = self.revisions.get(&item.key) == Some(&item.revision)
            && self.rows.get(&item.key) == Some(&item.draft);
        if bot && !ok && !unchanged {
            item.refused = true;
            return false;
        }
        let Some(Submission { key, draft, revision, .. }) = self.submissions.remove(id) else {
            return false;
        };
        if bot {
            if ok && unchanged {
                self.rows.remove(&key);
                self.accepted.insert(key, (draft, revision));
                return true;
            }
            // Unchanged refusal leaves the original in the current editor.
            return false;
        }
        if ok || self.revisions.get(&key) != Some(&revision) || self.rows.contains_key(&key) {
            return false;
        }
        self.rows.insert(key, draft);
        true
    }
}
pub(crate) fn unique_files(files: &[ComposerAttachmentPayload]) -> bool {
    let mut seen = std::collections::HashSet::new();
    files.iter().all(|file| !file.id.trim().is_empty() && seen.insert(file.id.as_str()))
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

#[test]
fn unanswered_attachment_is_locked_but_independent_edits_survive_late_answers() {
    let mut b = Book::default();
    let k = b.bot("w", "registration", Some("L".into()));
    let a = Draft {
        text: "A".into(),
        files: vec![ComposerAttachmentPayload { id: "file".into(), ..Default::default() }],
        ..Default::default()
    };
    let mut next = a.clone();
    next.text = "B".into();
    assert!(b.begin(k.clone(), "a", a.clone()));
    assert_eq!(b.read(&k), Some(a.clone()));
    assert!(!b.begin(k.clone(), "second-key", a.clone()));
    assert!(b.begin(k.clone(), "b", next.clone()));
    b.save(k.clone(), a.clone());
    assert!(!b.settle("a", true));
    assert!(!b.take_accepted(&k, &a));
    assert!(!b.settle("b", false));
    assert_eq!(b.read(&k), Some(a));
    assert!(b.begin(k.clone(), "c", next.clone()));
    assert!(b.settle("c", true));
    assert!(b.take_accepted(&k, &next));
    assert!(!b.take_accepted(&k, &next));
}
