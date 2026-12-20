//! Disposable legacy projection. Normal model calls own a private admitted
//! index and repeat the source/epoch checks in MemoryStore before returning.
use super::MemoryItem;
use crate::{ProjectError, now_iso, parse_iso_ms};
use peer_store::memory_retrieval::{IndexedTopic, TopicIndex};
use rusqlite::Connection;
use serde_json::Value;
use std::{cell::RefCell, collections::HashSet};

pub(super) struct HybridIndex {
    index: RefCell<TopicIndex>,
    pub(super) usage: std::collections::BTreeMap<String, (u64, Option<i64>)>,
}

fn error(e: rusqlite::Error) -> ProjectError {
    ProjectError::new("SQLITE_ERROR", e.to_string())
}
impl HybridIndex {
    pub(super) fn in_memory() -> Result<Self, ProjectError> {
        Self::initialize(Connection::open_in_memory().map_err(error)?)
    }
    fn initialize(conn: Connection) -> Result<Self, ProjectError> {
        Ok(Self {
            usage: Default::default(),
            index: RefCell::new(TopicIndex::open(conn).map_err(error)?),
        })
    }
    #[cfg(test)]
    pub(super) fn damage_fixture(&self) {
        self.index.borrow_mut().reset_schema().unwrap();
    }
    pub fn rebuild(&self, items: &[MemoryItem]) -> Result<(), ProjectError> {
        let removed = self
            .index
            .borrow()
            .versions()
            .map_err(error)?
            .into_keys()
            .collect::<Vec<_>>();

        // Historical user/project ID collisions have a first-hit lookup and a
        // last-write display row. Keep that compatibility for imported IDs.
        let mut seen = HashSet::new();
        let unique: Vec<_> = items.iter().filter(|m| seen.insert(&m.id)).collect();
        let paths: Vec<_> = unique
            .iter()
            .map(|item| {
                let mut paths = Vec::new();
                for values in [
                    item.extra.get("applicability").and_then(|a| a.get("paths")),
                    item.extra.get("tags"),
                ]
                .into_iter()
                .flatten()
                {
                    paths.extend(
                        values
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .map(str::to_owned),
                    );
                }
                paths.extend(item.file_anchors.iter().flatten().map(|a| a.path.clone()));
                paths
            })
            .collect();
        let docs = unique
            .into_iter()
            .zip(&paths)
            .map(|(m, paths)| IndexedTopic {
                key: &m.id,
                revision: &m.updated_at,
                title: m.topic_key.as_deref().unwrap_or(""),
                body: &m.text,
                paths,
                importance: m
                    .extra
                    .get("importance")
                    .and_then(Value::as_u64)
                    .unwrap_or(3),
                trusted: m.trust != "inferred",
                permanent: m.pinned || m.kind == "responsibility",
                last_used_ms: parse_iso_ms(m.last_used_at.as_deref().unwrap_or(&m.updated_at))
                    .unwrap_or(0),
                uses: m.extra.get("useCount").and_then(Value::as_u64).unwrap_or(0),
                project: m.scope == "project",
            })
            .collect::<Vec<_>>();
        self.index.borrow_mut().sync(&removed, &docs).map_err(error)
    }
    pub(super) fn search(
        &self,
        query: &str,
        cwd: &str,
        limit: usize,
    ) -> Result<Vec<String>, ProjectError> {
        Ok(self
            .index
            .borrow()
            .search_with_usage(
                query,
                cwd,
                parse_iso_ms(&now_iso()).unwrap_or_default(),
                |id, _| self.usage.get(id).copied().unwrap_or_default(),
            )
            .map_err(error)?
            .into_iter()
            .take(limit)
            .map(|hit| hit.key)
            .collect())
    }
}
