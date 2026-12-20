//! Validated read-only record positions for the pending display. Delivery,
//! execution and cursor writes continue through the canonical queue methods.
use super::*;
use std::{
    collections::{HashMap, VecDeque},
    io::{BufRead, BufReader},
    sync::{Arc, Mutex, OnceLock},
};

#[derive(Clone)]
struct Position {
    id: String,
    start: u64,
    end: u64,
}

struct QueueIndex {
    rows: Vec<Position>,
    ids: HashMap<String, usize>,
    damage: Option<u64>,
}

type Entries = Mutex<VecDeque<(PathBuf, String, Arc<QueueIndex>)>>;

fn cache() -> &'static Entries {
    static CACHE: OnceLock<Entries> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

fn stamp(path: &Path) -> Result<Option<String>, ProjectError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && meta.len() <= MAX_QUEUE_BYTES => {
            Ok(Some(peer_store::file_stat_token(&meta)))
        }
        Ok(_) => Err(ProjectError::code("INPUT_QUEUE_LIMIT")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(ProjectError::new("IO_ERROR", e.to_string())),
    }
}

fn index(
    file: &fs::File,
    path: &Path,
    version: &str,
    workspace: &str,
) -> Result<Arc<QueueIndex>, ProjectError> {
    {
        let mut entries = cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(index) = entries
            .iter()
            .position(|(p, v, _)| p == path && v == version)
        {
            let entry = entries.remove(index).expect("cached queue position");
            let result = Arc::clone(&entry.2);
            entries.push_front(entry);
            return Ok(result);
        }
    }
    let mut index = QueueIndex {
        rows: Vec::new(),
        ids: HashMap::new(),
        damage: None,
    };
    let mut reader = BufReader::new(file);
    let mut offset = 0u64;
    let mut bytes = Vec::new();
    loop {
        bytes.clear();
        let size = reader
            .by_ref()
            .take(8 * 1024 * 1024 + 2)
            .read_until(b'\n', &mut bytes)
            .map_err(|e| ProjectError::new("IO_ERROR", e.to_string()))?;
        if size == 0 {
            break;
        }
        let start = offset;
        offset += size as u64;
        if bytes.last() != Some(&b'\n') {
            return Err(ProjectError::code("CORRUPT_INPUT_QUEUE"));
        }
        if bytes.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let valid = serde_json::from_slice::<RawInputMeta>(&bytes)
            .ok()
            .filter(|row| {
                row.workspace_id == workspace
                    && is_valid_input_id(&row.input_id)
                    && valid_surface(&row.surface)
            });
        let Some(row) = valid else {
            index.damage = Some(offset);
            continue;
        };
        if index.ids.contains_key(&row.input_id) {
            continue;
        }
        index.ids.insert(row.input_id.clone(), index.rows.len());
        index.rows.push(Position {
            id: row.input_id,
            start,
            end: offset,
        });
    }
    if stamp(path)?.as_deref() != Some(version) {
        return Err(ProjectError::code("INPUT_QUEUE_CHANGED"));
    }
    let index = Arc::new(index);
    if index.rows.len() <= 25_000 {
        let mut entries = cache().lock().unwrap_or_else(|e| e.into_inner());
        entries.retain(|(p, _, _)| p != path);
        entries.push_front((path.to_owned(), version.to_owned(), Arc::clone(&index)));
        entries.truncate(8);
    }
    Ok(index)
}

impl InputQueue {
    pub(crate) fn display_unread(
        &self,
        workspace_id: &str,
    ) -> Result<Vec<ProjectInput>, ProjectError> {
        let path = self.queue_file(workspace_id)?;
        let cursor_path = self.cursor_file(workspace_id)?;
        let cursor_stamp = peer_store::SourceRevision::read(&cursor_path)?;
        let cursor = self.read_checked_cursor(workspace_id)?;
        let queue_stamp = stamp(&path)?;
        let mut pending = Vec::new();
        if let Some(version) = queue_stamp.as_deref() {
            let mut file =
                fs::File::open(&path).map_err(|e| ProjectError::new("IO_ERROR", e.to_string()))?;
            if peer_store::file_stat_token(
                &file
                    .metadata()
                    .map_err(|_| ProjectError::code("IO_ERROR"))?,
            ) != version
            {
                return Err(ProjectError::code("INPUT_QUEUE_CHANGED"));
            }
            let index = index(&file, &path, version, workspace_id)?;
            let after = |id: Option<&str>| match id {
                Some(id) => index
                    .ids
                    .get(id)
                    .map(|i| i + 1)
                    .ok_or_else(|| ProjectError::code("CORRUPT_INPUT_CURSOR")),
                None => Ok(0),
            };
            let delivered = after(cursor.input_id.as_deref())?;
            if after(cursor.executed_input_id.as_deref())? > delivered {
                return Err(ProjectError::code("CORRUPT_INPUT_CURSOR"));
            }
            let boundary = delivered.checked_sub(1).map_or(0, |i| index.rows[i].end);
            if index.damage.is_some_and(|offset| offset > boundary) {
                return Err(ProjectError::code("CORRUPT_INPUT_QUEUE"));
            }
            let mut bytes = Vec::new();
            for row in &index.rows[delivered..] {
                if cursor.completed_input_ids.contains(&row.id)
                    || cursor.explicit_retries.contains_key(&row.id)
                {
                    return Err(ProjectError::code("CORRUPT_INPUT_CURSOR"));
                }
                file.seek(SeekFrom::Start(row.start))
                    .map_err(|_| ProjectError::code("IO_ERROR"))?;
                bytes.resize((row.end - row.start) as usize, 0);
                file.read_exact(&mut bytes)
                    .map_err(|_| ProjectError::code("INPUT_QUEUE_CHANGED"))?;
                let input: ProjectInput = serde_json::from_slice(&bytes)
                    .map_err(|_| ProjectError::code("CORRUPT_INPUT_QUEUE"))?;
                if input.input_id != row.id
                    || input.workspace_id != workspace_id
                    || !valid_surface(&input.surface)
                    || input.validate_for_delivery().is_err()
                {
                    return Err(ProjectError::code("INVALID_QUEUED_INPUT"));
                }
                pending.push(input);
            }
        } else if cursor.input_id.is_some() || cursor.executed_input_id.is_some() {
            return Err(ProjectError::code("CORRUPT_INPUT_CURSOR"));
        }
        if stamp(&path)? != queue_stamp
            || peer_store::SourceRevision::read(&cursor_path)? != cursor_stamp
        {
            return Err(ProjectError::code("INPUT_QUEUE_CHANGED"));
        }
        Ok(pending)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_cursor_offsets_keep_unsettled_ids_visible_and_fence_changes() {
        let fixture = tempfile::tempdir().unwrap();
        let queue = InputQueue::new(fixture.path());
        let path = queue.queue_file("workspace").unwrap();
        let cursor = queue.cursor_file("workspace").unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let row = |id| {
            json!({
                "inputId":id,"workspaceId":"workspace","surface":"desktop",
                "text":"question","createdAt":"2026-01-01T00:00:00.000Z",
            })
        };
        fs::write(
            &path,
            format!("{}\n{}\n{}\n", row("done"), row("done"), row("next")),
        )
        .unwrap();
        fs::write(
            &cursor,
            r#"{"inputId":"done","consumedAt":"2026-01-01T00:00:00.000Z"}"#,
        )
        .unwrap();
        for _ in 0..2 {
            let unread = queue.display_unread("workspace").unwrap();
            assert_eq!(unread.len(), 1);
            assert_eq!(unread[0].input_id, "next");
        }
        fs::write(&cursor, r#"{"inputId":"unknown"}"#).unwrap();
        assert_eq!(
            queue.display_unread("workspace").unwrap_err().code,
            "CORRUPT_INPUT_CURSOR"
        );
        fs::write(&cursor, r#"{"inputId":"done"}"#).unwrap();
        fs::write(&path, format!("{}\n{}", row("done"), row("next"))).unwrap();
        assert_eq!(
            queue.display_unread("workspace").unwrap_err().code,
            "CORRUPT_INPUT_QUEUE"
        );
    }
}
