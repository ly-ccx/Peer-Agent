use super::*;
use hmac::Mac;
use serde::{Deserialize, Serialize};
use std::fs;

const WINDOWS_RACY_NS: i128 = 20_000_000;
const COARSE_RACY_NS: i128 = 2_000_000_000;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Stamp {
    byte_len: u64,
    mtime_sec: i128,
    mtime_nanos: u32,
    created_ns: i128,
}

impl From<crate::files::FileIdentity> for Stamp {
    fn from(file: crate::files::FileIdentity) -> Self {
        Self {
            byte_len: file.size,
            mtime_sec: file.modified_ns.div_euclid(1_000_000_000),
            mtime_nanos: file.modified_ns.rem_euclid(1_000_000_000) as u32,
            created_ns: file.changed_ns,
        }
    }
}

impl Stamp {
    fn is_racy(&self, scan_started_at: i128) -> bool {
        let mtime = self.mtime_sec * 1_000_000_000 + i128::from(self.mtime_nanos);
        let resolution = if self.mtime_nanos == 0 {
            COARSE_RACY_NS
        } else {
            WINDOWS_RACY_NS
        };
        mtime + resolution >= scan_started_at
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Source {
    stamp: Stamp,
    sha256: MemoryRevision,
    id: Option<String>,
}

/// A disposable cache of the file set and the hashes read through the bound
/// directory. Store the scan timestamp with the individual file observations.
#[derive(Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct SourceManifest {
    scan_started_at: i128,
    directory_ids: [(u64, u64); 2],
    entries: BTreeMap<String, Source>,
}

fn now_ns() -> i128 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos() as i128)
}

pub(super) fn load(
    store: &MemoryMarkdown<'_>,
    index: &TopicIndex,
) -> WriteResult<Option<SourceManifest>> {
    let Some((payload, mac)) = index
        .source_manifest()
        .map_err(|_| Code::StorageUnavailable)?
    else {
        return Ok(None);
    };
    // The disposable SQLite file cannot fabricate uniqueness facts.
    if store
        .governance
        .topic_manifest_mac(&store.scope, &payload)
        .verify_slice(&mac)
        .is_err()
    {
        return Ok(None);
    }
    Ok(serde_json::from_slice(&payload).ok())
}

pub(super) fn scan(
    store: &MemoryMarkdown<'_>,
    previous: Option<&SourceManifest>,
) -> WriteResult<Manifest> {
    let started = now_ns();
    let directory_ids = [&store.directory, &store.topics]
        .map(|directory| crate::platform::physical_file_key(directory.path()));
    let [root_id, topics_id] = directory_ids;
    let directory_ids = [
        root_id.map_err(|_| Code::PathEscape)?,
        topics_id.map_err(|_| Code::PathEscape)?,
    ];
    let previous = previous.filter(|manifest| manifest.directory_ids == directory_ids);
    let mut windows = SourceManifest {
        scan_started_at: started,
        directory_ids,
        entries: BTreeMap::new(),
    };
    let mut reused_only = previous.is_some();
    for (directory, guide) in [(&store.topics, false), (&store.directory, true)] {
        directory.check_current()?;
        for entry in fs::read_dir(directory.path()).map_err(|_| Code::StorageUnavailable)? {
            let entry = entry.map_err(|_| Code::StorageUnavailable)?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if guide {
                if !name.eq_ignore_ascii_case("MEMORY.md") {
                    continue;
                }
                if name != "MEMORY.md" {
                    return Err(Code::PathEscape);
                }
            } else if name == "MEMORY.md" || !valid_topic_filename(&name) {
                continue;
            }
            // On Windows DirEntry::metadata uses WIN32_FIND_DATAW directly.
            let metadata = entry.metadata().map_err(|_| Code::StorageUnavailable)?;
            if !metadata.is_file() || crate::platform::is_reparse_point(&metadata) {
                return Err(Code::PathEscape);
            }
            let stamp = Stamp::from(crate::files::from_metadata(&metadata));
            let old = previous
                .and_then(|manifest| manifest.entries.get(&name).map(|source| (manifest, source)));
            let source = match old {
                Some((manifest, source))
                    if source.stamp == stamp
                        && started >= manifest.scan_started_at
                        && !stamp.is_racy(manifest.scan_started_at) =>
                {
                    source.clone()
                }
                _ => {
                    reused_only = false;
                    let Some((bytes, opened_stamp)) =
                        directory.scan_bytes(&name, MAX_FILE_BYTES)?
                    else {
                        return Err(Code::RevisionConflict);
                    };
                    if stamp != Stamp::from(opened_stamp) || stamp.byte_len != bytes.len() as u64 {
                        return Err(Code::RevisionConflict);
                    }
                    Source {
                        stamp,
                        sha256: MemoryRevision::from_bytes(&bytes),
                        id: topic_id(&bytes),
                    }
                }
            };
            windows.entries.insert(name, source);
        }
        directory.check_current()?;
    }
    if let Some(previous) = previous
        && reused_only
        && windows.entries.len() == previous.entries.len()
    {
        windows.scan_started_at = previous.scan_started_at;
    }
    let topics = windows
        .entries
        .iter()
        .filter_map(|(name, source)| {
            Some((name.clone(), (source.id.clone()?, source.sha256.clone())))
        })
        .collect();
    Ok(Manifest { topics, windows })
}

pub(super) fn confirm(
    store: &MemoryMarkdown<'_>,
    index: &TopicIndex,
    previous: Option<&SourceManifest>,
    observed: Manifest,
) -> WriteResult<Manifest> {
    let confirmed = scan(store, Some(&observed.windows))?;
    if confirmed.windows.directory_ids != observed.windows.directory_ids
        || confirmed.windows.entries != observed.windows.entries
    {
        return Err(Code::RevisionConflict);
    }
    if Some(&confirmed.windows) != previous {
        let payload =
            serde_json::to_vec(&confirmed.windows).map_err(|_| Code::StorageUnavailable)?;
        let mac = store
            .governance
            .topic_manifest_mac(&store.scope, &payload)
            .finalize()
            .into_bytes();
        index
            .save_source_manifest(&payload, &mac)
            .map_err(|_| Code::StorageUnavailable)?;
    }
    Ok(confirmed)
}
