//! The SQLite row is a locator only. Authorization always reopens and validates
//! the original approval record, including its workspace and source witness.
use super::*;
use std::io::{Read, Seek, SeekFrom};
fn locator(workspace: &str, id: &str) -> String {
    format!(
        "project-runtime/{workspace}/approvals.jsonl#{:x}",
        Sha256::digest(id.as_bytes())
    )
}
pub(super) fn remember(
    db: &Connection,
    workspace: &str,
    id: &str,
    offset: u64,
    line: &[u8],
) -> Result<()> {
    db.execute("INSERT OR REPLACE INTO migration_markers SELECT 'approval_position',?,?,generation,?,1,?,1 FROM schema_meta",
        params![locator(workspace,id),line.len().to_string(),offset,format!("{:x}",Sha256::digest(line))]).map_err(sql)?;
    Ok(())
}
pub(crate) fn read(
    path: &Path,
    workspace: Option<&str>,
    id: &str,
) -> Result<(Value, files::FileIdentity)> {
    let root = path.ancestors().nth(3).ok_or(BAD)?;
    let index = open(root)?;
    let (mut file, v) = files::open(path, u64::MAX)?.ok_or(BAD)?;
    let ws = workspace.unwrap_or("_unscoped");
    let rel = format!("project-runtime/{ws}/approvals.jsonl");
    if !matches(&index.0, &rel, &Some(v.clone()))? {
        return Err(StoreError::VersionChanged);
    }
    let (offset,len,hash,payload):(u64,String,String,String)=index.0.query_row(
        "SELECT m.committed_offset,m.file_id,m.sha256,a.payload FROM migration_markers m JOIN approvals_index a ON a.workspace=? AND a.approval_id=? WHERE m.source_kind='approval_position' AND m.relative_path=?",
        params![ws,id,locator(ws,id)],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).map_err(sql)?;
    let len = len.parse::<usize>().map_err(|_| BAD)?;
    if len > log::MAX_BYTES + 1
        || offset
            .checked_add(len as u64)
            .is_none_or(|end| end > v.size)
    {
        return Err(BAD);
    }
    let mut line = vec![0; len];
    file.seek(SeekFrom::Start(offset))
        .and_then(|_| file.read_exact(&mut line))
        .map_err(io)?;
    if format!("{:x}", Sha256::digest(&line)) != hash
        || line.strip_suffix(b"\n") != Some(payload.as_bytes())
    {
        return Err(BAD);
    }
    let row = peer_protocol::decode_json_bounded(payload.as_bytes(), log::RECORD_LIMITS)
        .map_err(|_| BAD)?
        .value;
    crate::approvals::validate(&row, workspace)?;
    if row["approvalId"] != id || files::identity(path)?.as_ref() != Some(&v) {
        return Err(StoreError::VersionChanged);
    }
    Ok((row, v))
}
/// Projection is disposable. Queue only after the fact lock has been released.
/// A missed or reordered notification leaves a mismatched watermark, so reads
/// use the authoritative log instead of accepting stale permission state.
pub(crate) fn appended(path: &Path, before: Option<files::FileIdentity>, bytes: Vec<u8>) {
    use std::{
        path::PathBuf,
        sync::{OnceLock, mpsc},
    };
    type Change = (PathBuf, Option<files::FileIdentity>, Vec<u8>);
    static QUEUE: OnceLock<mpsc::SyncSender<Change>> = OnceLock::new();
    let queue = QUEUE.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<Change>(4);
        let _ = std::thread::Builder::new()
            .name("approval-projection".into())
            .spawn(move || {
                for (path, before, bytes) in rx {
                    let _ = project_append(&path, &before, &bytes);
                }
            });
        tx
    });
    let _ = queue.try_send((path.to_owned(), before, bytes));
}

fn project_append(path: &Path, before: &Option<files::FileIdentity>, bytes: &[u8]) -> Result<()> {
    let root = path.ancestors().nth(3).ok_or(BAD)?;
    let ws = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|s| s.to_str())
        .ok_or(BAD)?;
    let rel = format!("project-runtime/{ws}/approvals.jsonl");
    let mut db = open(root)?;
    let tx =
        db.0.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(sql)?;
    let mut offset = before.as_ref().map_or(0, |v| v.size);
    if offset != 0 && !matches(&tx, &rel, before)? {
        return Err(StoreError::VersionChanged);
    }
    for line in bytes.split_inclusive(|b| *b == b'\n') {
        let row = serde_json::from_slice(line).map_err(|_| BAD)?;
        import::project(&tx, "approval", &rel, &row, line)?;
        remember(
            &tx,
            ws,
            row["approvalId"].as_str().ok_or(BAD)?,
            offset,
            line,
        )?;
        offset += line.len() as u64;
    }
    let version = files::identity(path)?;
    if version.as_ref().is_none_or(|v| v.size != offset) {
        return Err(StoreError::VersionChanged);
    }
    advance(&tx, &rel, version, 1, bytes)?;
    tx.commit().map_err(sql)
}
