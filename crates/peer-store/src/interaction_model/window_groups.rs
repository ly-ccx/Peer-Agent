//! Shared grouping for published, tail-only and verified interaction windows.
use super::{StoreError, WindowRow, encode, message_id};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::VecDeque;

#[derive(Serialize, Deserialize)]
pub(super) struct CollapseRun {
    key: String,
    pub(super) first_seq: u64,
    first_offset: u64,
    first_id: String,
    first_at: Value,
    head_seq: u64,
    count: u64,
}

pub(super) fn advance_run(
    run: &mut Option<CollapseRun>,
    key: Option<String>,
    seq: u64,
    offset: u64,
    message: &Value,
) -> Result<Option<u64>, StoreError> {
    let Some(key) = key else {
        *run = None;
        return Ok(None);
    };
    if let Some(run) = run.as_mut().filter(|run| run.key == key) {
        let previous_head = run.head_seq;
        run.head_seq = seq;
        run.count += 1;
        return Ok(Some(previous_head));
    }
    *run = Some(CollapseRun {
        key,
        first_seq: seq,
        first_offset: offset,
        first_id: message_id(message)?.to_owned(),
        first_at: message["createdAt"].clone(),
        head_seq: seq,
        count: 1,
    });
    Ok(None)
}

impl CollapseRun {
    pub(super) fn annotate(&self, message: &mut Value) {
        message["meta"]["collapsedDuplicates"] = serde_json::json!({
            "count": self.count,
            "firstAt": self.first_at,
            "lastAt": message["createdAt"],
            "firstId": self.first_id,
        });
    }
}

/// Retains one bounded page while consuming either the tail or a verified stream.
pub(super) struct WindowScan<'a> {
    before: Option<&'a str>,
    offered_bytes: Option<u64>,
    limit: usize,
    pub(super) rows: VecDeque<WindowRow>,
    pub(super) run: Option<CollapseRun>,
    pub(super) found_before: bool,
    pub(super) trimmed: bool,
    pub(super) replaced: bool,
    pub(super) partial_first: Option<u64>,
}

impl<'a> WindowScan<'a> {
    pub(super) fn new(limit: usize, before: Option<&'a str>, offered_bytes: Option<u64>) -> Self {
        Self {
            before,
            offered_bytes,
            limit,
            rows: VecDeque::new(),
            run: None,
            found_before: false,
            trimmed: false,
            replaced: false,
            partial_first: None,
        }
    }

    pub(super) fn push(
        &mut self,
        offset: u64,
        mut message: Value,
        group: Option<String>,
        may_start_mid_group: bool,
    ) -> Result<(), StoreError> {
        if self.found_before {
            return Ok(());
        }
        let joined = advance_run(&mut self.run, group, offset, offset, &message)?.is_some();
        if let Some(run) = self.run.as_ref() {
            if may_start_mid_group {
                self.partial_first = Some(offset);
            }
            if joined {
                self.rows.pop_back();
                self.replaced |= self
                    .offered_bytes
                    .is_some_and(|bytes| run.first_offset < bytes && offset >= bytes);
                run.annotate(&mut message);
            }
        }
        if self.before.is_some_and(|id| message["id"] == id) {
            self.found_before = true;
            return Ok(());
        }
        if self.rows.len() > self.limit {
            self.rows.pop_front();
            self.trimmed = true;
        }
        let seq = self.run.as_ref().map_or(offset, |run| run.first_seq);
        self.rows.push_back(WindowRow {
            seq,
            offset,
            payload: encode(&message)?,
        });
        Ok(())
    }

    pub(super) fn tail_is_sufficient(&self) -> bool {
        (self.before.is_none() || self.found_before)
            && (self.rows.len() > self.limit
                || self.rows.len() == self.limit
                    && self
                        .rows
                        .front()
                        .is_some_and(|row| Some(row.seq) != self.partial_first))
    }
}
