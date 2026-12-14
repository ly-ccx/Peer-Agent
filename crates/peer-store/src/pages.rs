//! The document HEAD is the publication point. The content file is a repairable projection.
use crate::{BoundDirectory, DirectoryLock};
use peer_protocol::{
    memory::MemoryErrorCode as Fs,
    pages::{
        ArchivePage, CreatePage, PageFormat, PageKind, PageOrigin, PageRecord, PageVersion,
        PinPage, UpdatePage,
    },
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::Path, time::Duration};
use uuid::Uuid;

const BODY_LIMIT: usize = 512 * 1024;
const SNAPSHOT_LIMIT: usize = BODY_LIMIT * 6 + 8192;
const METADATA_LIMIT: usize = 512 * 1024;
const RETAIN: u64 = 32;

#[derive(Debug)]
pub enum PageError {
    Invalid,
    TooLarge,
    Unavailable,
    CommitUncertain,
    NotFound,
    Archived,
    OperationConflict,
    RevisionConflict(u64),
    RevisionUnavailable,
}

impl PageError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Invalid => "INVALID_INPUT",
            Self::TooLarge => "PAGE_SIZE_LIMIT",
            Self::CommitUncertain => "STORE_COMMIT_UNCERTAIN",
            Self::Unavailable => "PAGE_STORAGE_UNAVAILABLE",
            Self::NotFound => "NOT_FOUND",
            Self::Archived => "PAGE_ARCHIVED",
            Self::OperationConflict => "OPERATION_ID_CONFLICT",
            Self::RevisionConflict(_) => "REVISION_CONFLICT",
            Self::RevisionUnavailable => "REVISION_UNAVAILABLE",
        }
    }
}

impl From<Fs> for PageError {
    fn from(error: Fs) -> Self {
        match error {
            Fs::NotFound => Self::NotFound,
            _ => Self::Unavailable,
        }
    }
}

type Result<T> = std::result::Result<T, PageError>;

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn fingerprint(value: &impl Serialize) -> Result<String> {
    Ok(hash(
        &serde_json::to_vec(value).map_err(|_| PageError::Invalid)?,
    ))
}

fn valid_id(id: &str) -> bool {
    Uuid::parse_str(id)
        .is_ok_and(|parsed| parsed.get_version_num() == 4 && parsed.to_string() == id)
}

fn check_operation(id: &str) -> Result<()> {
    if id.is_empty() || id.len() > 160 || id.chars().any(char::is_control) {
        return Err(PageError::Invalid);
    }
    Ok(())
}

fn validate_content(title: &str, body: &str) -> Result<()> {
    if title.trim().is_empty() || title.chars().count() > 160 || title.chars().any(char::is_control)
    {
        return Err(PageError::Invalid);
    }
    if body.len() > BODY_LIMIT {
        return Err(PageError::TooLarge);
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Head {
    id: String,
    owner_bot_id: String,
    group_chat_id: Option<String>,
    origin_ref: Option<PageOrigin>,
    #[serde(flatten)]
    version: PageVersion,
}

impl Head {
    fn record(&self) -> PageRecord {
        PageRecord {
            id: self.id.clone(),
            kind: PageKind::Document,
            title: self.version.title.clone(),
            format: Some(self.version.format),
            owner_bot_id: self.owner_bot_id.clone(),
            group_chat_id: self.group_chat_id.clone(),
            origin_ref: self.origin_ref.clone(),
            revision: self.version.revision,
            updated_at: self.version.updated_at.clone(),
            pinned: false,
            pin_revision: 0,
            archived: self.version.archived,
            status: None,
            verified_count: None,
            check_count: None,
            waived_count: None,
            deliverable_count: None,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Audit {
    version: PageVersion,
    operation: String,
    fingerprint: String,
}

#[derive(Serialize, Deserialize)]
struct Snapshot {
    content: String,
}

#[derive(Serialize, Deserialize)]
struct CreateIntent {
    id: String,
    fingerprint: String,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PagePin {
    pub revision: u64,
    pub pinned: bool,
}

#[derive(Default, Deserialize, Serialize)]
struct Pins {
    items: BTreeMap<String, PagePin>,
    operations: BTreeMap<String, PinOperation>,
}

#[derive(Deserialize, Serialize)]
struct PinOperation {
    fingerprint: String,
    receipt: PagePin,
}

pub struct PageCommit {
    pub record: PageRecord,
    pub sha256: String,
    pub changed: bool,
}

pub struct DocumentPages<'a> {
    home: &'a Path,
}

impl<'a> DocumentPages<'a> {
    pub fn new(home: &'a Path) -> Self {
        Self { home }
    }

    fn root(&self, create: bool) -> Result<BoundDirectory> {
        Ok(BoundDirectory::open(self.home)?.child("pages", create)?)
    }

    fn open(&self, id: &str) -> Result<BoundDirectory> {
        if !valid_id(id) {
            return Err(PageError::NotFound);
        }
        Ok(self.root(false)?.child(id, false)?)
    }

    pub fn record(&self, id: &str) -> Result<PageRecord> {
        Ok(head(&self.open(id)?, id)?.record())
    }

    pub fn records(&self) -> Result<Vec<PageRecord>> {
        let root = match self.root(false) {
            Ok(root) => root,
            Err(PageError::NotFound) => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut records = Vec::new();
        for id in root.names()?.into_iter().filter(|name| valid_id(name)) {
            match head(&root.child(&id, false)?, &id) {
                Ok(head) => records.push(head.record()),
                Err(PageError::NotFound) => (), // A create intent has no visible HEAD.
                Err(error) => return Err(error),
            }
        }
        Ok(records)
    }

    pub fn get(
        &self,
        id: &str,
        revision: Option<u64>,
    ) -> Result<(PageRecord, PageVersion, String)> {
        let directory = self.open(id)?;
        let record = head(&directory, id)?;
        let current = record.version.revision;
        let revision = revision.unwrap_or(current);
        let (version, content) = read_snapshot(&directory, &record, revision)?;
        if revision == current
            && !directory
                .read_file("content", BODY_LIMIT)
                .is_ok_and(|bytes| bytes.as_deref() == Some(content.as_bytes()))
        {
            // A reader repairs only the view of the HEAD it observed.
            let lock = lock(&directory)?;
            if head(&directory, id)?.version == version {
                write_raw(&directory, "content", content.as_bytes(), &lock)?;
            }
        }
        Ok((record.record(), version, content))
    }

    pub fn revisions(&self, id: &str) -> Result<(u64, Vec<PageVersion>)> {
        let directory = self.open(id)?;
        let current = head(&directory, id)?.version.revision;
        let mut versions = Vec::new();
        for revision in (1..=current).rev() {
            versions.push(audit(&directory, revision)?.version);
        }
        Ok((current, versions))
    }

    pub fn revision_changes_document(&self, id: &str, revision: u64) -> Result<bool> {
        let directory = self.open(id)?;
        if revision == 0 || revision > head(&directory, id)?.version.revision {
            return Err(PageError::NotFound);
        }
        let current = audit(&directory, revision)?.version;
        if revision == 1 {
            return Ok(true);
        }
        let previous = audit(&directory, revision - 1)?.version;
        Ok(current.title != previous.title
            || current.format != previous.format
            || current.sha256 != previous.sha256)
    }

    pub fn create(&self, request: CreatePage, owner: String, at: String) -> Result<PageCommit> {
        check_operation(&request.operation_id)?;
        validate_content(&request.title, &request.content)?;
        let fingerprint = fingerprint(&(&owner, &request))?;
        let root = self.root(true)?;
        let root_lock = lock(&root)?;
        let intents = root.child("creates", true)?;
        let key = format!("{}.json", hash(request.operation_id.as_bytes()));
        let intent =
            if let Some(intent) = read_json::<CreateIntent>(&intents, &key, METADATA_LIMIT)? {
                if intent.fingerprint != fingerprint {
                    return Err(PageError::OperationConflict);
                }
                intent
            } else {
                let intent = CreateIntent {
                    id: Uuid::new_v4().to_string(),
                    fingerprint,
                };
                write_json(&intents, &key, &intent, &root_lock)?;
                intent
            };
        if !valid_id(&intent.id) {
            return Err(PageError::Unavailable);
        }
        let directory = root.child(&intent.id, true)?;
        let lock = lock(&directory)?;
        match head(&directory, &intent.id) {
            Ok(mut current) => {
                if current.owner_bot_id != owner {
                    return Err(PageError::NotFound);
                }
                current.version = audit(&directory, 1)?.version;
                return Ok(receipt(&current, false));
            }
            Err(PageError::NotFound) => (),
            Err(error) => return Err(error),
        }
        let current = Head {
            id: intent.id,
            owner_bot_id: owner,
            group_chat_id: request.group_chat_id,
            origin_ref: request.origin_ref,
            version: version(
                1,
                request.title,
                request.format,
                &request.content,
                at,
                false,
                None,
            ),
        };
        publish(
            &directory,
            &lock,
            &current,
            request.content,
            &request.operation_id,
            intent.fingerprint,
        )
    }

    pub fn update(&self, request: UpdatePage, at: String) -> Result<PageCommit> {
        let fingerprint = fingerprint(&request)?;
        self.mutate(
            &request.page_id,
            &request.operation_id,
            request.expected_revision,
            fingerprint,
            |directory, current| {
                let (title, format, content) = match (request.patch, request.restore_revision) {
                    (Some(patch), None)
                        if patch.title.is_some()
                            || patch.format.is_some()
                            || patch.content.is_some() =>
                    {
                        let content = match patch.content {
                            Some(content) => content,
                            None => read_snapshot(directory, current, current.version.revision)?.1,
                        };
                        (
                            patch.title.unwrap_or_else(|| current.version.title.clone()),
                            patch.format.unwrap_or(current.version.format),
                            content,
                        )
                    }
                    (None, Some(revision)) => {
                        let (source, text) = read_snapshot(directory, current, revision)?;
                        (source.title, source.format, text)
                    }
                    _ => return Err(PageError::Invalid),
                };
                validate_content(&title, &content)?;
                let version = version(
                    next(current)?,
                    title,
                    format,
                    &content,
                    at,
                    false,
                    request.restore_revision,
                );
                Ok((version, content))
            },
        )
    }

    pub fn archive(&self, request: ArchivePage, at: String) -> Result<PageCommit> {
        let fingerprint = fingerprint(&request)?;
        self.mutate(
            &request.page_id,
            &request.operation_id,
            request.expected_revision,
            fingerprint,
            |directory, current| {
                let content = read_snapshot(directory, current, current.version.revision)?.1;
                let version = PageVersion {
                    revision: next(current)?,
                    updated_at: at,
                    archived: true,
                    restored_from: None,
                    ..current.version.clone()
                };
                Ok((version, content))
            },
        )
    }

    fn mutate(
        &self,
        id: &str,
        operation: &str,
        expected: u64,
        fingerprint: String,
        change: impl FnOnce(&BoundDirectory, &Head) -> Result<(PageVersion, String)>,
    ) -> Result<PageCommit> {
        check_operation(operation)?;
        let directory = self.open(id)?;
        let lock = lock(&directory)?;
        let mut current = head(&directory, id)?;
        let receipt_name = format!("{}.json", hash(operation.as_bytes()));
        let operations = directory.child("operations", true)?;
        if let Some(revision) = read_json::<u64>(&operations, &receipt_name, METADATA_LIMIT)?
            && revision <= current.version.revision
        {
            let audit = audit(&directory, revision)?;
            if audit.operation == operation {
                if audit.fingerprint != fingerprint {
                    return Err(PageError::OperationConflict);
                }
                current.version = audit.version;
                return Ok(receipt(&current, false));
            }
        }
        if current.version.archived {
            return Err(PageError::Archived);
        }
        if expected != current.version.revision {
            return Err(PageError::RevisionConflict(current.version.revision));
        }
        let (version, content) = change(&directory, &current)?;
        current.version = version;
        write_json(&operations, &receipt_name, &current.version.revision, &lock)?;
        publish(&directory, &lock, &current, content, operation, fingerprint)
    }

    pub fn pins(&self) -> Result<BTreeMap<String, PagePin>> {
        match self.root(false) {
            Ok(root) => Ok(read_json::<Pins>(&root, "pins.json", METADATA_LIMIT)?
                .unwrap_or_default()
                .items),
            Err(PageError::NotFound) => Ok(BTreeMap::new()),
            Err(error) => Err(error),
        }
    }

    pub fn pin(&self, request: PinPage) -> Result<(PagePin, bool)> {
        check_operation(&request.operation_id)?;
        let fingerprint = fingerprint(&request)?;
        let root = self.root(true)?;
        let lock = lock(&root)?;
        let mut pins = read_json::<Pins>(&root, "pins.json", METADATA_LIMIT)?.unwrap_or_default();
        if let Some(prior) = pins.operations.get(&request.operation_id) {
            if fingerprint != prior.fingerprint {
                return Err(PageError::OperationConflict);
            }
            return Ok((prior.receipt.clone(), false));
        }
        // pins.json atomically publishes the state and one pending receipt. Before
        // replacing that snapshot, archive its receipts. Repeating an interrupted
        // archival writes identical immutable records, including for old-format files.
        let archive = root.child("pin-receipts", true)?;
        let key = hash(request.operation_id.as_bytes());
        let shard = archive.child(&key[..2], true)?;
        if let Some(prior) = read_json::<PinOperation>(&shard, &key, METADATA_LIMIT)? {
            if prior.fingerprint != fingerprint {
                return Err(PageError::OperationConflict);
            }
            return Ok((prior.receipt, false));
        }
        let mut pin = pins
            .items
            .get(&request.page_id)
            .cloned()
            .unwrap_or_default();
        if pin.revision != request.expected_revision {
            return Err(PageError::RevisionConflict(pin.revision));
        }
        let changed = pin.pinned != request.pinned;
        if changed {
            pin.revision = pin.revision.checked_add(1).ok_or(PageError::Unavailable)?;
            pin.pinned = request.pinned;
            pins.items.insert(request.page_id, pin.clone());
        }
        let receipt = pin;
        for (operation, prior) in std::mem::take(&mut pins.operations) {
            let key = hash(operation.as_bytes());
            write_json(&archive.child(&key[..2], true)?, &key, &prior, &lock)?;
        }
        pins.operations.insert(
            request.operation_id,
            PinOperation {
                fingerprint,
                receipt: receipt.clone(),
            },
        );
        write_json(&root, "pins.json", &pins, &lock)?;
        lock.check_owned().map_err(|_| PageError::CommitUncertain)?;
        Ok((receipt, changed))
    }
}

fn lock(directory: &BoundDirectory) -> Result<DirectoryLock> {
    let lock = DirectoryLock::acquire_v2(
        &directory.path().join("mutation"),
        Duration::from_millis(750),
        None,
    )
    .map_err(|_| PageError::Unavailable)?;
    directory.check_current()?;
    Ok(lock)
}

fn read_json<T: DeserializeOwned>(
    directory: &BoundDirectory,
    name: &str,
    limit: usize,
) -> Result<Option<T>> {
    directory
        .read_file(name, limit)?
        .map(|bytes| serde_json::from_slice(&bytes).map_err(|_| PageError::Unavailable))
        .transpose()
}

fn write_raw(
    directory: &BoundDirectory,
    name: &str,
    bytes: &[u8],
    lock: &DirectoryLock,
) -> Result<()> {
    Ok(directory.write_file(name, bytes, || {
        lock.check_owned().map_err(|_| Fs::StorageUnavailable)
    })?)
}

fn write_json(
    directory: &BoundDirectory,
    name: &str,
    value: &impl Serialize,
    lock: &DirectoryLock,
) -> Result<()> {
    let bytes = serde_json::to_vec(value).map_err(|_| PageError::Unavailable)?;
    let limit = if name.ends_with(".snapshot.json") {
        SNAPSHOT_LIMIT
    } else {
        METADATA_LIMIT
    };
    if bytes.len() > limit {
        return Err(PageError::TooLarge);
    }
    write_raw(directory, name, &bytes, lock)
}

fn head(directory: &BoundDirectory, id: &str) -> Result<Head> {
    let head =
        read_json::<Head>(directory, "meta.json", METADATA_LIMIT)?.ok_or(PageError::NotFound)?;
    if head.id != id || head.version.revision == 0 {
        return Err(PageError::Unavailable);
    }
    Ok(head)
}

fn audit(directory: &BoundDirectory, revision: u64) -> Result<Audit> {
    let summary = read_json::<Audit>(
        &directory.child("revisions", false)?,
        &format!("{revision}.audit.json"),
        METADATA_LIMIT,
    )?
    .ok_or(PageError::Unavailable)?;
    if summary.version.revision != revision {
        return Err(PageError::Unavailable);
    }
    Ok(summary)
}

fn next(current: &Head) -> Result<u64> {
    current
        .version
        .revision
        .checked_add(1)
        .ok_or(PageError::Unavailable)
}

fn read_snapshot(
    directory: &BoundDirectory,
    head: &Head,
    revision: u64,
) -> Result<(PageVersion, String)> {
    if revision == 0
        || revision > head.version.revision
        || head.version.revision - revision >= RETAIN
    {
        return Err(PageError::RevisionUnavailable);
    }
    let version = audit(directory, revision)?.version;
    if revision == head.version.revision && version != head.version {
        return Err(PageError::Unavailable);
    }
    let content = read_json::<Snapshot>(
        &directory.child("revisions", false)?,
        &format!("{revision}.json"),
        SNAPSHOT_LIMIT,
    )?
    .ok_or(PageError::Unavailable)?
    .content;
    if content.len() > BODY_LIMIT || hash(content.as_bytes()) != version.sha256 {
        return Err(PageError::Unavailable);
    }
    Ok((version, content))
}

fn version(
    revision: u64,
    title: String,
    format: PageFormat,
    content: &str,
    updated_at: String,
    archived: bool,
    restored_from: Option<u64>,
) -> PageVersion {
    PageVersion {
        revision,
        title,
        format,
        sha256: hash(content.as_bytes()),
        updated_at,
        archived,
        restored_from,
    }
}

fn receipt(head: &Head, changed: bool) -> PageCommit {
    PageCommit {
        record: head.record(),
        sha256: head.version.sha256.clone(),
        changed,
    }
}

fn publish(
    directory: &BoundDirectory,
    lock: &DirectoryLock,
    head: &Head,
    content: String,
    operation: &str,
    fingerprint: String,
) -> Result<PageCommit> {
    let revisions = directory.child("revisions", true)?;
    let revision = head.version.revision;
    // Future snapshots are invisible until HEAD moves. A retry can replace an orphan.
    let name = format!("{revision}.json");
    let bytes = serde_json::to_vec(&Snapshot { content }).map_err(|_| PageError::Unavailable)?;
    if bytes.len() > SNAPSHOT_LIMIT {
        return Err(PageError::TooLarge);
    }
    write_raw(&revisions, &name, &bytes, lock)?;
    write_json(
        &revisions,
        &format!("{revision}.audit.json"),
        &Audit {
            version: head.version.clone(),
            operation: operation.to_owned(),
            fingerprint,
        },
        lock,
    )?;
    let (_, content) = read_snapshot(directory, head, revision)?;
    write_json(directory, "meta.json", head, lock)?;
    // HEAD and its verified revision already committed. A later get repairs the projection.
    if let Err(error) = write_raw(directory, "content", content.as_bytes(), lock) {
        crate::stderr_diagnostic(format_args!(
            "{} store=pages phase=content_projection",
            error.code()
        ));
    }
    lock.check_owned().map_err(|_| PageError::CommitUncertain)?;
    if revision > RETAIN
        && let Err(error) = revisions.remove_file(&format!("{}.json", revision - RETAIN))
    {
        crate::stderr_diagnostic(format_args!("{error:?} store=pages phase=revision_prune"));
    }
    Ok(receipt(head, true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pin(n: u64) -> PinPage {
        PinPage {
            operation_id: format!("operation-{n}"),
            page_id: "document".into(),
            expected_revision: n,
            group_chat_id: None,
            pinned: n.is_multiple_of(2),
        }
    }

    #[test]
    fn archived_pin_receipts_survive_migration_replay_and_thousands_of_mutations() {
        let home = tempfile::tempdir().unwrap();
        let pages = DocumentPages::new(home.path());
        let root = pages.root(true).unwrap();
        let mut legacy = pin(0);
        legacy.operation_id = "old".into();
        let published = json!({"items":{"document":{"revision":1,"pinned":true}},"operations":{
            "old":{"fingerprint":fingerprint(&legacy).unwrap(),"receipt":{"revision":1,"pinned":true}}}});
        std::fs::write(root.path().join("pins.json"), published.to_string()).unwrap();
        for n in 1..2501 {
            let request = PinPage {
                operation_id: format!("pin-{n}-{}", "x".repeat(140)),
                ..pin(n)
            };
            let (receipt, changed) = pages.pin(request).unwrap();
            assert!(changed);
            assert_eq!(receipt.revision, n + 1);
        }
        let (old, changed) = pages.pin(legacy).unwrap();
        assert!(!changed);
        assert_eq!(old.revision, 1);
        assert!(matches!(
            pages.pin(PinPage {
                operation_id: "old".into(),
                pinned: false,
                ..pin(0)
            }),
            Err(PageError::OperationConflict)
        ));
        assert_eq!(pages.pins().unwrap()["document"].revision, 2501);
        assert!(
            std::fs::metadata(root.path().join("pins.json"))
                .unwrap()
                .len()
                < 1024
        );
    }

    #[test]
    fn published_head_survives_a_failed_content_projection_and_replays_its_revision() {
        let home = tempfile::tempdir().unwrap();
        let pages = DocumentPages::new(home.path());
        let request =
            json!({"operationId":"create","title":"one","format":"markdown","content":"one"});
        let id = pages
            .create(
                serde_json::from_value(request).unwrap(),
                "bot".into(),
                "t".into(),
            )
            .unwrap()
            .record
            .id;
        let dir = pages.open(&id).unwrap();
        let projection = dir.path().join("content");
        std::fs::remove_file(&projection).unwrap();
        std::fs::create_dir(&projection).unwrap();
        let update = json!({"operationId":"edit","pageId":id,"expectedRevision":1,"patch":{"content":"two"}});
        let committed = pages
            .update(serde_json::from_value(update.clone()).unwrap(), "t2".into())
            .unwrap();
        assert!(committed.changed);
        assert_eq!(committed.record.revision, 2);
        let replay = pages
            .update(serde_json::from_value(update).unwrap(), "t3".into())
            .unwrap();
        assert!(!replay.changed);
        assert_eq!(replay.record, committed.record);
        std::fs::remove_dir(&projection).unwrap();
        assert_eq!(pages.get(&id, None).unwrap().2, "two");
        assert_eq!(std::fs::read_to_string(projection).unwrap(), "two");
    }
}
