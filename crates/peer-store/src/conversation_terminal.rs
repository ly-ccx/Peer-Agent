//! Existing v1 streaming sidecar and terminal merge, under the shared Store
//! locks. These writes record Host facts; they cannot authorize or run a tool.
use crate::{
    ConversationStore, HistorySnapshot, MessageCommit, StoreError,
    conversation_preview::facts,
    conversation_records::{ConversationRecords, RecentRows, update_metadata, write},
    conversation_write::{locks, next_revision, revision, timestamp},
    durable_jsonl as log, files, valid_id,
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
    expected: &HistorySnapshot,
    message: &str,
) -> Result<(), StoreError> {
    if revision(&records.row.metadata)? != expected.history.content_revision
        || records.snapshot(Vec::new()).source_revision != expected.source_revision
    {
        return Err(StoreError::VersionChanged);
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
        check_expected(&records, expected, message)?;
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
        self.commit_terminal_inner(expected, message, patch, at, cancel, |_| Ok(()))
    }

    fn commit_terminal_inner(
        &self,
        expected: &HistorySnapshot,
        message: &str,
        patch: &Value,
        at: &str,
        cancel: Option<&AtomicBool>,
        mut after: impl FnMut(&str) -> Result<(), StoreError>,
    ) -> Result<MessageCommit, StoreError> {
        check_request(expected, message, patch, at)?;
        let id = &expected.history.conversation_id;
        let directory = self.write_directory()?;
        let _held = locks(&directory, Some(id), cancel)?;
        let records = ConversationRecords::open(&directory, id, cancel)?;
        check_expected(&records, expected, message)?;
        let mut body = log::replacement(&records.body)?;
        let mut recent = RecentRows::new(4096, log::MAX_BYTES);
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
            log::publish_replacement(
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
        self.commit_terminal_inner(expected, message, patch, at, cancel, |stage| {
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
        })
    }
}
