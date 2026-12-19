//! Read the actual v9 segment manifest without invoking rotation or recovery.
use super::*;
use crate::{files, segments};

pub fn conversation_sources(
    home: &Path,
    registration: &Registration,
    conversation: &str,
    kind: ArchiveRecordKind,
    parent: Option<&str>,
    key: &str,
) -> Result<Vec<SourceFile>> {
    if !crate::valid_id(conversation, false) || conversation == "index" || key.is_empty() {
        return Err(Error::Invalid);
    }
    let dir = home.join("conversations");
    let base = dir.join(format!("{conversation}.jsonl"));
    let marker = dir.join(format!("{conversation}.stream.json"));
    let uncertain = marker.try_exists()?;
    let mut files = Vec::new();
    let mut add = |path: &Path,
                   record: ArchiveRecordKind,
                   offset: i64,
                   idx: i64,
                   alias: Option<String>,
                   expected: Option<&str>|
     -> Result<String> {
        let meta = files::raw_identity(path)
            .map_err(|_| Error::Corrupt)?
            .ok_or(Error::Unknown)?;
        let digest = segments::digest(path, meta.size).map_err(|_| Error::Corrupt)?;
        if expected.is_some_and(|d| d != digest) {
            return Err(Error::DigestConflict);
        }
        let physical_id = alias.unwrap_or_else(|| {
            if meta.ino == 0 {
                format!("{}:{}", path.display(), digest)
            } else {
                format!("{}:{}:{}", meta.dev, meta.ino, digest)
            }
        });
        files.push(SourceFile {
            ordinal_base: offset,
            scope: registration.scope.clone(),
            bound_to: (!uncertain).then(|| registration.scope.clone()),
            kind: record,
            conversation: conversation.into(),
            parent: parent.map(str::to_owned),
            physical_id: physical_id.clone(),
            path: path.into(),
            generation: idx,
            legacy_key: key.into(),
            summary: String::new(),
            expected_digest: Some(digest),
        });
        Ok(physical_id)
    };
    if uncertain {
        add(&marker, StreamMarker, 0, 0, None, None)?;
    }
    if let Some(layout) = segments::layout(&base).map_err(|_| Error::Corrupt)? {
        let folder = base.with_extension("");
        add(
            &folder.join("manifest.jsonl"),
            SegmentManifest,
            0,
            0,
            None,
            None,
        )?;
        let mut offset = 0;
        for seal in layout.seals.iter() {
            let idx = i64::try_from(seal.number).map_err(|_| Error::Corrupt)?;
            let physical = add(
                &folder.join(seal.name()),
                kind,
                offset,
                idx,
                None,
                Some(&seal.sha256),
            )?;
            if idx == 1 && kind != MatterThread {
                add(&base, kind, offset, idx, Some(physical), Some(&seal.sha256))?;
            }
            offset = i64::try_from(seal.messages).map_err(|_| Error::Corrupt)?;
        }
        add(
            &layout.active(),
            kind,
            offset,
            layout.seals.len() as i64 + 1,
            None,
            None,
        )?;
    } else if base.try_exists()? {
        add(&base, kind, 0, 1, None, None)?;
    }
    Ok(files)
}

/// Read the legacy index without populating the online index or resuming deliveries.
pub fn conversation_index(home: &Path) -> Result<BTreeMap<String, Value>> {
    let path = home.join("conversations/index.jsonl");
    let mut index = BTreeMap::new();
    if !path.try_exists()? {
        return Ok(index);
    }
    if path.canonicalize()? != path || !path.is_file() {
        return Err(Error::Invalid);
    }
    for row in crate::durable_jsonl::read_records(&path, None).map_err(|_| Error::Corrupt)? {
        let id = row["id"]
            .as_str()
            .filter(|id| crate::valid_id(id, false))
            .ok_or(Error::Invalid)?
            .to_owned();
        if index.insert(id, row).is_some() {
            return Err(Error::Conflict);
        }
    }
    Ok(index)
}
