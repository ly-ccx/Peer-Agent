//! In-memory only. An input receipt can retire exactly the version the user sent.
use super::*;
mod input;
#[cfg(any(feature = "local-acceptance", feature = "local-daily"))]
pub(crate) use input::complete_image;
use crate::rpc::group::GroupImage;
use input::{Accepted, Handoff};
pub(super) use input::{Binding, Phase};
pub(crate) use input::{EditPoint, Editor, Stage};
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
    accepted: HashMap<Key, Accepted>,
    active: Option<Editor>,
    composing: bool,
    sequence: u64,
    staging: HashMap<String, u64>,
    managed: HashMap<Key, HashMap<String, send_check::ClickSource>>,
    quotes: HashMap<Key, send_check::ClickSource>,
}
// The original operation owns its immutable material. A refusal after an
// edit leaves that material here, without a pending lock or a send right.
struct Submission {
    key: Key,
    draft: Draft,
    revision: u64,
    refused: bool,
    handoff: Option<Handoff>,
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
        Self::conversation_key(ws, registration, cid, bound.as_ref())
    }

    fn conversation_key(
        ws: &str,
        registration: &str,
        cid: Option<String>,
        bound: Option<&String>,
    ) -> Key {
        // Always derive the same key when revisiting the first resolved
        // conversation after another logical thread in the same workspace.
        let suffix = if bound == cid.as_ref() {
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
        if self.rows.get(&key).and_then(|d| d.quote.as_ref()) != value.quote.as_ref() {
            self.quotes.remove(&key);
        }
        if let Some(versions) = self.managed.get_mut(&key) {
            let old = self.rows.get(&key);
            versions.retain(|id, _| {
                old.and_then(|d| d.files.iter().find(|f| f.id == *id))
                    .is_some_and(|file| value.files.contains(file))
            });
            if versions.is_empty() {
                self.managed.remove(&key);
            }
        }
        if self.active.as_ref().is_some_and(|e| e.key == key) {
            let before = self.rows.get(&key);
            self.staging.retain(|id, _| {
                let Some(old) = before.and_then(|d| d.files.iter().position(|f| f.id == *id))
                else {
                    return false;
                };
                value.files.get(old) == before.and_then(|d| d.files.get(old))
            });
        }
        // A new material edit ends the guard. A mount, selection or IME
        // preedit can invalidate clearing without creating a new intention.
        self.accepted.remove(&key);
        self.edited(&key);
        if value == Draft::default() {
            self.rows.remove(&key);
        } else {
            self.rows.insert(key, value);
        }
    }
    pub(crate) fn edited(&mut self, key: &Key) {
        *self.revisions.entry(key.clone()).or_default() += 1;
    }

    pub(crate) fn occupied(&self, key: &Key) -> bool {
        self.rows.contains_key(key) || self.submissions.values().any(|s| &s.key == key && !s.refused)
    }

    pub(crate) fn blocked(&self, key: &Key, value: &Draft) -> bool {
        if self.accepted.get(key).is_some_and(|a| &a.draft == value) {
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
            // Only older Book fixtures may seed an unbound Bot operation.
            // All live editors enter through reserve with the original point.
            #[cfg(not(test))]
            return false;
            #[cfg(test)]
            {
                if self.blocked(&key, &value) {
                    return false;
                }
                self.save(key.clone(), value.clone());
            }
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
        self.submissions.insert(
            id.into(),
            Submission {
                key,
                draft: value,
                revision,
                refused: false,
                handoff: None,
            },
        );
        true
    }
    #[cfg(test)]
    pub(crate) fn take_accepted(&mut self, key: &Key, draft: &Draft) -> bool {
        if self.accepted.get(key).is_some_and(|a| {
            a.source.is_none() && &a.draft == draft && self.revisions.get(key) == Some(&a.revision)
        }) {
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
        self.finish(id, ok, None)
    }
    fn finish(&mut self, id: &str, ok: bool, source: Option<&send_check::ClickSource>) -> bool {
        let Some(item) = self.submissions.get_mut(id) else {
            return false;
        };
        if item.refused || item.handoff.as_ref().map(|h| &h.source) != source {
            return false;
        }
        let bot = matches!(item.key, Key::Bot(..));
        let unchanged = self.revisions.get(&item.key) == Some(&item.revision)
            && self.rows.get(&item.key) == Some(&item.draft);
        if bot && !ok && !unchanged {
            item.refused = true;
            return false;
        }
        let Some(Submission {
            key,
            draft,
            revision,
            ..
        }) = self.submissions.remove(id)
        else {
            return false;
        };
        if bot {
            if ok && (unchanged || (source.is_some() && self.rows.get(&key) == Some(&draft))) {
                // Bound rows remain owned until the live editor consumes the receipt.
                if source.is_none() {
                    self.rows.remove(&key);
                }
                self.accepted.insert(
                    key,
                    Accepted {
                        draft,
                        revision,
                        source: source.cloned(),
                        queue: None,
                    },
                );
                return unchanged;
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
    files.iter().all(|file| {
        !file.id.is_empty() && file.id.trim() == file.id && seen.insert(file.id.as_str())
    })
}

// An unresolved selection is still editable, but its path alone cannot
// stand in for the same file after a failed or outstanding ingest.
pub(crate) fn needs_staging(files: &[ComposerAttachmentPayload]) -> bool {
    files.iter().any(|file| !input::available(file))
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

#[cfg(test)]
mod draftguard {
    use super::*;

    fn original(body: &str) -> Draft {
        let file = |id: &str, tag: &str| ComposerAttachmentPayload {
            id: id.into(), name: "same.bin".into(), mime_type: "application/octet-stream".into(),
            size_bytes: peer_contract::AttachmentByteSize(Some(1)),
            blob_digest: Some(tag.repeat(64)), draft_blob_digest: Some(tag.repeat(64)),
            ..Default::default()
        };
        Draft {
            text: body.into(),
            files: vec![file("a", "1"), file("b", "2")],
            quote: (!body.is_empty()).then(|| QuoteReference {
                message_id: "q".into(), excerpt: " quote ".into(), ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn late(body: &str, accepted: bool) {
        let b = RuntimeBridge::new_isolated();
        let old = original(body);
        let mut later = old.clone();
        later.files[1].blob_digest = Some("3".repeat(64));
        later.files[1].draft_blob_digest = Some("4".repeat(64));
        let sibling = original("other");
        let (key, other) = {
            let mut book = b.drafts.lock().unwrap();
            let k = book.bot("w", "r", Some("L".into()));
            assert!(book.begin(k.clone(), "operation", old.clone()));
            assert_eq!(book.submissions["operation"].draft, old);
            let other = book.bot("w", "r", Some("sibling".into()));
            book.save(other.clone(), sibling.clone());
            assert_eq!(book.bot("w", "r", Some("L".into())), k);
            book.save(k.clone(), later.clone());
            (k, other)
        };
        if accepted {
            b.settle_draft("operation", true);
        } else {
            crate::state::send_check::refused(&b, "w", "operation");
        }
        let mut book = b.drafts.lock().unwrap();
        assert!(!book.settle("operation", accepted));
        assert!(!book.settle("operation", !accepted));
        assert_eq!(book.read(&key), Some(later));
        assert_eq!(book.read(&other), Some(sibling));
        assert!(!book.accepted.contains_key(&key));
        if accepted {
            assert!(!book.submissions.contains_key("operation"));
        } else {
            let held = &book.submissions["operation"];
            assert_eq!(held.key, key);
            assert_eq!(held.draft, old);
            assert!(held.refused);
            assert!(!book.awaiting_bot("w", "operation"));
        }
    }

    #[test]
    fn guard744_existing_repeated_material_late_refusal() {
        // An already held operation may predate the editor's strict file
        // admission check. Never collapse occurrences when settling it.
        let mut book = Book::default();
        let key = book.bot("w", "r", Some("L".into()));
        let mut old = original("");
        old.files.push(old.files[0].clone());
        assert!(!unique_files(&old.files));
        assert!(book.begin(key.clone(), "existing", old.clone()));
        let mut later = old.clone();
        later.files.swap(0, 1);
        book.save(key.clone(), later.clone());
        assert!(!book.settle("existing", false));
        assert_eq!(book.read(&key), Some(later));
        assert_eq!(book.submissions["existing"].draft, old);
        assert!(book.submissions["existing"].refused);
    }

    #[test]
    fn guard744_late_refusal_quote() {
        late("  first\n", false);
    }

    #[test]
    fn guard744_late_refusal_files_only() {
        late("", false);
    }

    #[test]
    fn guard744_late_success() {
        late("  first\n", true);
    }

    #[test]
    fn guard744_unknown_then_independent_edit() {
        let mut book = Book::default();
        let k = book.bot("w", "r", Some("L".into()));
        let old = original("A");
        assert!(book.begin(k.clone(), "original", old.clone()));
        book.save(k.clone(), original("next"));
        assert!(book.awaiting_bot("w", "original"));
        assert!(!book.begin(k.clone(), "duplicate", old.clone()));
        assert_eq!(book.submissions["original"].draft, old);
        assert!(book.begin(k.clone(), "independent", original("next")));
        assert!(book.settle("independent", true));
        assert!(book.take_accepted(&k, &original("next")));
        assert!(!book.take_accepted(&k, &original("next")));
        assert!(book.awaiting_bot("w", "original"));
        assert_eq!(book.submissions["original"].draft, old);
    }

    #[test]
    fn guard744_bound_before_third_conflict() {
        let mut book = Book::default();
        let k = book.bot("w", "r", Some("L".into()));
        assert!(book.begin(k.clone(), "1", original("one")));
        assert!(book.begin(k.clone(), "2", original("two")));
        book.save(k.clone(), original("editing"));
        assert!(!book.settle("1", false));
        assert!(!book.settle("2", false));
        assert!(!book.begin(k.clone(), "3", original("third")));
        assert_eq!(book.read(&k), Some(original("editing")));
        assert_eq!(book.submissions["1"].draft, original("one"));
        assert_eq!(book.submissions["2"].draft, original("two"));
        assert!(!book.submissions.contains_key("3"));
        let other = book.bot("w", "r", Some("other".into()));
        assert!(book.begin(other, "sibling", original("other")));
    }

    #[test]
    fn guard744_same_content_new_edit_or_mount() {
        let mut book = Book::default();
        let k = book.bot("w", "r", Some("L".into()));
        let value = original("same");
        assert!(book.begin(k.clone(), "old", value.clone()));
        book.edited(&k);
        book.save(k.clone(), value.clone());
        assert!(!book.settle("old", true));
        assert!(!book.take_accepted(&k, &value));
        assert_eq!(book.read(&k), Some(value));
        let unknown = book.bot("w", "r", None);
        assert!(book.read(&unknown).is_none());
    }
}
