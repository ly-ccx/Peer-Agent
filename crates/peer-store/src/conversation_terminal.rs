//! Existing v1 streaming sidecar and terminal merge, under the shared Store
//! locks. These writes record Host facts; they cannot authorize or run a tool.
use crate::{
    ConversationStore, HistorySnapshot, MessageCommit, StoreError,
    conversation_preview::facts,
    conversation_records::{ConversationRecords, RecentRows, update_metadata, write},
    conversation_write::{locks, next_revision, timestamp},
    durable_jsonl as log, files,
    history::ExpectedSource,
    valid_id,
};
use serde_json::{Value, json};
use std::sync::atomic::AtomicBool;

fn check_request(
    expected: &HistorySnapshot,
    message: &str,
    patch: &Value,
    at: &str,
) -> Result<(), StoreError> {
    if !valid_id(&expected.history.conversation_id, false)
        || !(1..=200).contains(&message.len())
        || !patch.is_object()
        || !timestamp(at)
    {
        return Err(StoreError::InvalidInput);
    }
    Ok(())
}

fn merge(row: &Value, patch: &Value) -> Result<Value, StoreError> {
    // A patch cannot silently rename the stable message or its author.
    if patch.get("id").is_some_and(|v| v != &row["id"])
        || patch.get("role").is_some_and(|v| v != &row["role"])
    {
        return Err(StoreError::InvalidInput);
    }
    let mut merged = row.clone();
    merged
        .as_object_mut()
        .unwrap()
        .extend(patch.as_object().unwrap().clone());
    Ok(merged)
}

fn check_expected(
    records: &ConversationRecords<'_>,
    expected: ExpectedSource<'_>,
    message: &str,
) -> Result<(), StoreError> {
    crate::conversation_write::revision(&records.row.metadata)?;
    if !expected.matches(&records.snapshot(Vec::new())) {
        return Err(StoreError::VersionChanged.log_storage_error("conversation", "terminal_source"));
    }
    if records.excluded().is_some_and(|id| id != message) {
        return Err(StoreError::StreamStateInvalid);
    }
    Ok(())
}

fn marker_bytes(marker: &Value) -> Result<Vec<u8>, StoreError> {
    let mut bytes = log::encode_record(marker)?;
    bytes.pop();
    Ok(bytes)
}

impl ConversationStore {
    /// A full current presentation patch replaces the prior patch. The
    /// canonical body and content revision remain unchanged.
    pub fn patch_stream_message(
        &self,
        expected: &HistorySnapshot,
        message: &str,
        patch: &Value,
        at: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<HistorySnapshot, StoreError> {
        check_request(expected, message, patch, at)?;
        let id = &expected.history.conversation_id;
        let directory = self.write_directory()?;
        let _held = locks(&directory, Some(id), cancel)?;
        let records = ConversationRecords::open(&directory, id, cancel)?;
        check_expected(&records, ExpectedSource::Strict(expected), message)?;
        let mut recent = RecentRows::new(4096, log::MAX_BYTES);
        let mut found = false;
        let count = records.scan(cancel, |line, row, _| {
            if let Some(row) = row {
                if row["id"] == message {
                    if found {
                        return Err(StoreError::HistoryCorrupt);
                    }
                    merge(&row, patch)?;
                    found = true;
                } else if !found {
                    recent.push(row, line.len());
                }
            }
            Ok(())
        })?;
        if !found {
            return Err(StoreError::StreamTargetMissing);
        }
        if records.indexed_count(count)? != count {
            return Err(StoreError::CommitUncertain);
        }
        let mut marker = records.marker.clone().unwrap_or_else(|| json!({}));
        marker["version"] = json!(1);
        marker["conversationId"] = json!(id);
        marker["messageId"] = json!(message);
        marker["patch"] = patch.clone();
        marker["patchedAt"] = json!(at);
        log::replace_checked(&records.stream, &marker_bytes(&marker)?, cancel, || {
            records.check()
        })?;
        records.published_snapshot(
            records.revision,
            None,
            Some(message.to_owned()),
            recent.into_rows(),
        )
    }

    /// The actual Host supplies its observed final patch. An uncertain commit
    /// requires a fresh source read and the same known facts, never tool replay.
    pub fn commit_terminal_message(
        &self,
        expected: &HistorySnapshot,
        message: &str,
        patch: &Value,
        at: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<MessageCommit, StoreError> {
        self.commit_terminal_inner(
            ExpectedSource::Strict(expected),
            message,
            patch,
            at,
            cancel,
            4096,
            |_| Ok(()),
        )
    }

    pub fn commit_execution_terminal(
        &self,
        expected: &HistorySnapshot,
        message: &str,
        patch: &Value,
        at: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<MessageCommit, StoreError> {
        if let Some(f) = &self.foreground {
            check_request(expected, message, patch, at)?;
            let snapshot = f.view(&expected.history.conversation_id)?.0;
            let row = snapshot
                .history
                .messages
                .iter()
                .find(|m| m["id"] == message)
                .ok_or(StoreError::ExecutionInvalid)?;
            return f.commit(expected, &merge(row, patch)?, true);
        }

        self.commit_terminal_inner(
            ExpectedSource::Execution(expected),
            message,
            patch,
            at,
            cancel,
            4096,
            |_| Ok(()),
        )
    }

    /// Commit the same terminal facts with a source-only receipt for browser dispatch.
    pub fn commit_browser_dispatch_terminal(
        &self,
        expected: &HistorySnapshot,
        message: &str,
        patch: &Value,
        at: &str,
    ) -> Result<MessageCommit, StoreError> {
        if let Some(f) = &self.foreground {
            check_request(expected, message, patch, at)?;
            let snapshot = f.view(&expected.history.conversation_id)?.0;
            let row = snapshot
                .history
                .messages
                .iter()
                .find(|m| m["id"] == message)
                .ok_or(StoreError::ExecutionInvalid)?;
            return f.commit(expected, &merge(row, patch)?, true);
        }

        self.commit_terminal_inner(
            ExpectedSource::Execution(expected),
            message,
            patch,
            at,
            None,
            0,
            |_| Ok(()),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn commit_terminal_inner(
        &self,
        expected: ExpectedSource<'_>,
        message: &str,
        patch: &Value,
        at: &str,
        cancel: Option<&AtomicBool>,
        receipt_rows: usize,
        mut after: impl FnMut(&str) -> Result<(), StoreError>,
    ) -> Result<MessageCommit, StoreError> {
        check_request(expected.snapshot(), message, patch, at)?;
        let id = &expected.snapshot().history.conversation_id;
        let directory = self.write_directory()?;
        let _held = locks(&directory, Some(id), cancel)?;
        let records = ConversationRecords::open(&directory, id, cancel)?;
        check_expected(&records, expected, message)?;
        let mut body = log::replacement(&records.body)?;
        let mut recent = RecentRows::new(receipt_rows, log::MAX_BYTES);
        let mut latest_preview = None;
        let mut changed = None;
        let count = records.scan(cancel, |line, row, _| {
            let Some(mut row) = row else {
                return write(&mut body, line);
            };
            let encoded = if row["id"] == message {
                if changed.is_some() {
                    return Err(StoreError::HistoryCorrupt);
                }
                let merged = merge(&row, patch)?;
                let differs = merged != row;
                changed = Some(differs);
                row = merged;
                differs.then(|| log::encode_record(&row)).transpose()?
            } else {
                None
            };
            let line = encoded.as_deref().unwrap_or(line);
            if let Some(preview) = facts(&row) {
                latest_preview = Some(preview);
            }
            recent.push(row, line.len());
            write(&mut body, line)
        })?;
        let changed = changed.ok_or(StoreError::StreamTargetMissing)?;
        if records.indexed_count(count)? != count {
            return Err(StoreError::CommitUncertain);
        }
        if !changed && records.marker.is_none() {
            return Ok(MessageCommit {
                snapshot: records.snapshot(recent.into_rows()),
                already_committed: true,
            });
        }
        let next = next_revision(records.revision)?;
        let mut metadata = records.row.metadata.clone();
        update_metadata(&mut metadata, count, next, at, latest_preview);
        let (index, encoded_meta) = records.prepare_index(&metadata, cancel)?;
        let marker = records.marker.clone().unwrap_or_else(|| {
            json!({"version":1,"conversationId":id,"messageId":message,"patch":{},"patchedAt":at})
        });
        log::replace_checked(&records.stream, &marker_bytes(&marker)?, cancel, || {
            records.check()
        })?;
        // The marker protects the provisional suffix until both canonical
        // files are durable. Any failure after this point requires reconciliation.
        let finish = (|| {
            let marker_version = files::identity(&records.stream)?;
            let check_marker = || {
                if files::identity(&records.stream)? != marker_version {
                    return Err(StoreError::VersionChanged);
                }
                Ok(())
            };
            after("marker")?;
            log::publish_replacement(
                &records.body,
                body,
                &records.body_version,
                None,
                check_marker,
            )?;
            after("body")?;
            crate::conversation_records::publish_index(
                &records.index,
                index,
                &records.row.version,
                None,
                check_marker,
            )?;
            after("index")?;
            check_marker()?;
            std::fs::remove_file(&records.stream).map_err(|_| StoreError::ReadFailed)?;
            log::sync_dir(&directory)?;
            after("sidecar")?;
            records.published_snapshot(next, Some(&encoded_meta), None, recent.into_rows())
        })();
        Ok(MessageCommit {
            snapshot: finish.map_err(|_| StoreError::CommitUncertain)?,
            already_committed: false,
        })
    }
    #[cfg(feature = "test-fixtures")]
    pub fn commit_terminal_fixture(
        &self,
        expected: &HistorySnapshot,
        message: &str,
        patch: &Value,
        at: &str,
        cancel: Option<&AtomicBool>,
        fail_after: &str,
    ) -> Result<MessageCommit, StoreError> {
        self.commit_terminal_inner(
            ExpectedSource::Strict(expected),
            message,
            patch,
            at,
            cancel,
            4096,
            |stage| {
                if fail_after == format!("cancel:{stage}")
                    && let Some(cancel) = cancel
                {
                    cancel.store(true, std::sync::atomic::Ordering::Release);
                }
                if fail_after == format!("exit:{stage}")
                    && self
                        .directory
                        .parent()
                        .is_some_and(|root| root.join(".native-cli-fixture").is_file())
                {
                    std::process::exit(86);
                }
                if stage == fail_after {
                    Err(StoreError::ReadFailed)
                } else {
                    Ok(())
                }
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    const AT: &str = "2026-12-03T00:00:00Z";
    const PATCH: &str = "terminal facts";

    fn seeded() -> (tempfile::TempDir, ConversationStore) {
        let root = tempfile::tempdir().unwrap();
        let store = ConversationStore::new(root.path());
        fs::create_dir_all(&store.directory).unwrap();
        let index = json!({"id":"turn","messageCount":2,"contentRevision":2});
        let rows = [
            json!({"id":"first","role":"user","content":"question"}),
            json!({"id":"answer","role":"assistant","content":"prepared","extension":{"x":1}}),
        ];
        fs::write(store.directory.join("index.jsonl"), format!("{index}\n")).unwrap();
        fs::write(
            store.directory.join("turn.jsonl"),
            format!("{}\n{}\n", rows[0], rows[1]),
        )
        .unwrap();
        (root, store)
    }

    #[test]
    fn browser_terminal_commits_identical_files_and_rejects_stale_or_tampered_source() {
        let (_a, normal) = seeded();
        let (_b, browser) = seeded();
        let patch = json!({"content":PATCH});
        let initial = browser.read_execution_history("turn").unwrap();
        let receipt = browser
            .commit_browser_dispatch_terminal(&initial, "answer", &patch, AT)
            .unwrap();
        assert!(!receipt.already_committed);
        assert!(receipt.snapshot.history.messages.is_empty());
        assert!(matches!(
            browser.commit_browser_dispatch_terminal(&initial, "answer", &patch, AT),
            Err(StoreError::VersionChanged)
        ));
        let commit = normal
            .commit_terminal_message(
                &normal.read_execution_history("turn").unwrap(),
                "answer",
                &patch,
                AT,
                None,
            )
            .unwrap();
        assert_eq!(commit.snapshot.history.messages.len(), 2);
        for file in ["index.jsonl", "turn.jsonl"] {
            assert_eq!(
                fs::read(normal.directory.join(file)).unwrap(),
                fs::read(browser.directory.join(file)).unwrap()
            );
        }
        let retry = browser
            .commit_browser_dispatch_terminal(&receipt.snapshot, "answer", &patch, AT)
            .unwrap();
        assert!(retry.already_committed);
        assert!(retry.snapshot.history.messages.is_empty());
        assert_eq!(
            receipt.snapshot.source_revision,
            retry.snapshot.source_revision
        );
        let body = browser.directory.join("turn.jsonl");
        fs::write(
            &body,
            fs::read_to_string(&body)
                .unwrap()
                .replace("question", "tampered"),
        )
        .unwrap();
        assert!(matches!(
            browser.commit_browser_dispatch_terminal(&retry.snapshot, "answer", &patch, AT),
            Err(StoreError::VersionChanged)
        ));
    }

    #[test]
    fn browser_terminal_recovers_each_uncertain_publication_with_original_facts() {
        for interrupted in ["marker", "body", "index", "sidecar"] {
            let (root, store) = seeded();
            let patch = json!({"content":PATCH});
            let initial = store.read_execution_history("turn").unwrap();
            let result = store.commit_terminal_inner(
                ExpectedSource::Strict(&initial),
                "answer",
                &patch,
                AT,
                None,
                0,
                |stage| {
                    if stage == interrupted {
                        Err(StoreError::ReadFailed)
                    } else {
                        Ok(())
                    }
                },
            );
            assert!(matches!(result, Err(StoreError::CommitUncertain)));
            drop(store);
            let reopened = ConversationStore::new(root.path());
            let current = reopened.read_execution_history("turn").unwrap();
            let receipt = reopened
                .commit_browser_dispatch_terminal(&current, "answer", &patch, AT)
                .unwrap();
            assert!(receipt.snapshot.history.messages.is_empty());
            let retry = reopened
                .commit_browser_dispatch_terminal(&receipt.snapshot, "answer", &patch, AT)
                .unwrap();
            assert!(retry.already_committed);
            let history = reopened.read_execution_history("turn").unwrap().history;
            assert_eq!(history.messages.len(), 2);
            assert_eq!(history.messages[1]["content"], PATCH);
            assert_eq!(history.messages[1]["extension"]["x"], 1);
            assert!(!reopened.directory.join("turn.stream.json").exists());
        }
    }
}
