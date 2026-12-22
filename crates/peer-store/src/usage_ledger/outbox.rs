//! The ready record precedes the ledger append. Only committed totals permit ack.
//! Each immutable terminal source has a single commit boundary. The ready record
//! itself is its checkpoint, so restart may safely revisit every source.
use super::*;
use std::sync::atomic::Ordering;
use std::{
    collections::{HashMap, HashSet},
    io::Write,
    sync::{
        LazyLock,
        mpsc::{self, SyncSender},
    },
    time::Instant,
};

fn key(conversation: &str, turn: &str) -> Result<String> {
    let mut hash = Sha256::new();
    for part in [conversation, turn] {
        if part.trim().is_empty() {
            return Err(invalid());
        }
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn key_for(event: &Value) -> Result<String> {
    key(
        event["conversation_id"].as_str().ok_or_else(invalid)?,
        event["turn_id"].as_str().ok_or_else(invalid)?,
    )
}

#[derive(serde::Serialize)]
struct UsageReady<'a> {
    kind: &'static str,
    conversation_id: &'a str,
    turn_id: &'a str,
    ended_at_ms: i64,
    ledger_row: &'a Value,
}
pub(super) fn ready(row: Value) -> Result<Value> {
    validate_row(&row)?;
    let at = time::OffsetDateTime::parse(
        row["at"].as_str().ok_or_else(invalid)?,
        &time::format_description::well_known::Rfc3339,
    )
    .map_err(|_| invalid())?;
    serde_json::to_value(UsageReady {
        kind: "ready",
        conversation_id: row["conversationId"].as_str().ok_or_else(invalid)?,
        turn_id: row["id"].as_str().ok_or_else(invalid)?,
        ended_at_ms: at.unix_timestamp_nanos().div_euclid(1_000_000) as i64,
        ledger_row: &row,
    })
    .map_err(|_| invalid())
}

fn read_source(path: &Path) -> Result<Value> {
    let bytes = files::read(path, INTENT_BYTES)?.ok_or_else(invalid)?;
    decode(&bytes, INTENT_BYTES)
}

fn terminal(directory: &Path, hash: &str, event: &Value) -> Result<Value> {
    let root = log::directory(directory)?;
    let folder = log::directory(&root.join(".usage-ready"))?;
    let path = folder.join(format!("{hash}.json"));
    if files::identity(&path)?.is_none() {
        let mut file = log::replacement(&path)?;
        file.write_all(&encode(event, INTENT_BYTES)?)
            .map_err(|_| StoreError::ReadFailed)?;
        match log::publish_replacement(&path, file, &None, None, || Ok(())) {
            Ok(()) => return Ok(event.clone()),
            Err(StoreError::VersionChanged) => (),
            Err(error) => return Err(error),
        }
    }
    let original = read_source(&path)?;
    if !equal(&original, event)? {
        return Err(StoreError::UsageConflict);
    }
    Ok(original)
}

pub(super) fn project_ready(directory: &Path, event: &Value) -> Result<()> {
    let hash = key_for(event)?;
    if !equal(&ready(event["ledger_row"].clone())?, event)? {
        return Err(StoreError::UsageConflict);
    }
    let usage = log::directory(&directory.parent().ok_or_else(invalid)?.join("usage"))?;
    let folder = log::directory(&usage.join("outbox"))?;
    let path = folder.join(format!("{hash}.jsonl"));
    let guard = DirectoryLock::acquire_recoverable(&path, Duration::from_millis(100), None)?;
    let ack = json!({"kind":"ack","key_hash":hash,"sha256":stable_json_digest(&event["ledger_row"]).map_err(|_|invalid())?});
    let mut acknowledged = false;
    let mut found = false;
    let before = log::scan_records(&path, None, |_, record| {
        let record = record.ok_or_else(invalid)?;
        if found && !acknowledged && equal(&record, &ack)? {
            acknowledged = true;
            return Ok(());
        }
        if found || !equal(&record, event)? {
            return Err(StoreError::UsageConflict);
        }
        found = true;
        Ok(())
    })?;
    if !found {
        // Publish the initial LF-terminated record atomically. A process exit or
        // short write cannot leave a partial line that blocks every later retry.
        let mut staged = log::replacement(&path)?;
        staged
            .write_all(&log::encode_record(event)?)
            .map_err(|_| StoreError::ReadFailed)?;
        log::publish_replacement(&path, staged, &before, None, || guard.check_owned())?;
    }
    let home = directory.parent().ok_or_else(invalid)?;
    if !acknowledged && files::identity(&home.join(".store-index.lease"))?.is_some() {
        monthly::settle(home, event)?;
        guard.check_owned()?;
        // Atomically publish the extended log so a torn ack cannot hide ready.
        let mut bytes = log::encode_record(event)?;
        bytes.extend(log::encode_record(&ack)?);
        log::replace_checked(&path, &bytes, None, || guard.check_owned())?;
    }
    Ok(())
}

#[derive(Clone, Hash, PartialEq, Eq)]
struct Job {
    directory: PathBuf,
    hash: String,
}
impl Job {
    fn deliver(&self) -> Result<()> {
        if self.hash == "legacy" {
            return recover(&self.directory);
        }
        let folder = self.directory.join(".usage-ready");
        if !fs::symlink_metadata(&folder).is_ok_and(|m| m.is_dir()) {
            return Err(StoreError::ReadFailed);
        }
        let event = read_source(&folder.join(format!("{}.json", self.hash)))?;
        if key_for(&event)? != self.hash {
            return Err(StoreError::UsageConflict);
        }
        if event["kind"] == "gap" {
            let queue = log::directory(&self.directory.join(".usage-reconciliation"))?;
            return log::replace(
                &queue.join(format!("{}.json", self.hash)),
                &encode(&event, INTENT_BYTES)?,
                None,
            );
        }
        project_ready(&self.directory, &event)
    }
}

struct Retry {
    attempt: u32,
    started: Instant,
    next: Instant,
}
fn warn(hash: &str, stage: &str, error: StoreError, retry: &Retry, backlog: usize) {
    let diagnostic = json!({"key_hash":hash,"stage":stage,"code":error.code(),"attempt":retry.attempt,
        "next_retry_ms":retry.next.saturating_duration_since(Instant::now()).as_millis() as u64,
        "oldest_pending_ms":retry.started.elapsed().as_millis() as u64,"backlog":backlog,"manual":retry.attempt>=10});
    crate::stderr_diagnostic(format_args!("{diagnostic}"));
}
fn attempt(job: Job, retries: &mut HashMap<Job, Retry>) {
    let now = Instant::now();
    if retries.get(&job).is_some_and(|r| r.next > now) {
        return;
    }
    match job.deliver() {
        Ok(()) => {
            retries.remove(&job);
        }
        Err(error) => {
            let count = retries.len() + usize::from(!retries.contains_key(&job));
            let state = retries.entry(job.clone()).or_insert(Retry {
                attempt: 0,
                started: now,
                next: now,
            });
            state.attempt = state.attempt.saturating_add(1);
            let seconds = (1u64 << (state.attempt - 1).min(9)).min(300);
            state.next = now
                + Duration::from_millis(
                    seconds * 1000 + (uuid::Uuid::new_v4().as_u128() % 500) as u64,
                );
            warn(&job.hash, "outbox", error, state, count);
            if (state.attempt >= 10 || error == StoreError::UsageConflict)
                && let Ok(queue) = log::directory(&job.directory.join(".usage-reconciliation"))
            {
                let _ = log::replace(
                    &queue.join(format!("{}.json", job.hash)),
                    json!({"key_hash":job.hash,"code":error.code(),"attempt":state.attempt})
                        .to_string()
                        .as_bytes(),
                    None,
                );
            }
        }
    }
}

fn scan_home(directory: &Path, retries: &mut HashMap<Job, Retry>) {
    if !fs::symlink_metadata(directory).is_ok_and(|m| m.is_dir()) {
        return;
    }
    attempt(
        Job {
            directory: directory.into(),
            hash: "legacy".into(),
        },
        retries,
    );
    if let Some(home) = directory.parent()
        && home.join(".store-index.lease").is_file()
        && let Ok(entries) = fs::read_dir(home.join("usage/outbox"))
    {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|x| x == "jsonl")
                && let Ok(records) = log::read_records(&path, None)
                && let [event] = records.as_slice()
                && let Ok(hash) = key_for(event)
                && path.file_stem().and_then(|x| x.to_str()) == Some(&hash)
                && !directory
                    .join(".usage-ready")
                    .join(format!("{hash}.json"))
                    .exists()
                && let Err(error) = project_ready(directory, event)
            {
                let _ = ALERTS.try_send((hash, error));
                MISSED.store(true, Ordering::Release);
            }
        }
    }
    let folder = directory.join(".usage-ready");
    if !fs::symlink_metadata(&folder).is_ok_and(|m| m.is_dir()) {
        return;
    }
    if let Ok(entries) = fs::read_dir(folder) {
        for entry in entries.flatten() {
            if let Some(hash) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.strip_suffix(".json"))
                && hash.len() == 64
                && hash.bytes().all(|b| b.is_ascii_hexdigit())
            {
                attempt(
                    Job {
                        directory: directory.into(),
                        hash: hash.into(),
                    },
                    retries,
                );
            }
        }
    }
}

// Lost wakeups trigger a source scan, never inline settlement. Existing delivery
// files are checked only on first admission, retry, or a missed notification.
static MISSED: AtomicBool = AtomicBool::new(false);
fn notify(job: Job) {
    if CHANNEL.try_send(job).is_err() {
        MISSED.store(true, Ordering::Release);
    }
}

struct Repair {
    next: Instant,
    failure: Option<(u64, &'static str, u64)>,
}

// Probe source metadata only during a failure streak. Exclude the index and
// its temporary files so our own failed rebuild cannot reset the cooldown.
fn source_stamp(root: &Path) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hash = DefaultHasher::new();
    let mut paths = vec![
        root.join("conversations/index.jsonl"),
        root.join("goal-plans/index.jsonl"),
        root.join("conversations/.usage-ledger-transaction"),
    ];
    for dir in ["usage", "usage/outbox", "conversations/.usage-ready"] {
        paths.extend(
            fs::read_dir(root.join(dir))
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| entry.path())
                .filter(|p| {
                    matches!(
                        p.extension().and_then(|s| s.to_str()),
                        Some("jsonl" | "json")
                    )
                }),
        );
    }
    paths.sort();
    for path in paths {
        path.hash(&mut hash);
        fs::symlink_metadata(path)
            .ok()
            .map(|m| crate::file_stat_token(&m))
            .hash(&mut hash);
    }
    hash.finish()
}

fn repair_if_stale(directory: &Path, repair: &mut HashMap<PathBuf, Repair>, now: Instant) {
    repair_index(directory, repair, now, false);
}

fn repair_index(
    directory: &Path,
    repair: &mut HashMap<PathBuf, Repair>,
    now: Instant,
    force: bool,
) -> bool {
    let Some(root) = directory.parent().filter(|root| root.is_dir()) else {
        return false;
    };
    let previous = repair.get(root);
    let failure = previous.and_then(|p| p.failure);
    let changed = failure.is_some_and(|(stamp, _, _)| source_stamp(root) != stamp);
    if !changed && previous.is_some_and(|p| now < p.next) && (!force || failure.is_some()) {
        return false;
    }
    let mut state = Repair {
        next: now + Duration::from_secs(2),
        failure: None,
    };
    let mut warned = false;
    if (force || failure.is_some() || crate::store_index::needs_refresh(root))
        && let Err(error) = crate::store_index::maintain(root)
    {
        let stamp = source_stamp(root);
        let same = failure.filter(|(old, code, _)| *old == stamp && *code == error.code());
        let delay = same.map_or(2, |(_, _, last)| (last * 2).min(60));
        state.next = now + Duration::from_secs(delay);
        state.failure = Some((stamp, error.code(), delay));
        if same.is_none() {
            let _ = ALERTS.try_send(("store-index".into(), error));
            warned = true;
        }
        MISSED.store(true, Ordering::Release);
    }
    repair.insert(root.to_owned(), state);
    warned
}

fn consume(rx: mpsc::Receiver<Job>) {
    let mut roots = HashSet::new();
    let mut published = HashSet::new();
    let mut retries = HashMap::<Job, Retry>::new();
    let mut wal_check = Instant::now();
    let mut repair = HashMap::<PathBuf, Repair>::new();
    let mut sweep = Instant::now() + Duration::from_secs(60);
    loop {
        // New publications wake the channel directly. Otherwise wait only
        // until the first retry, WAL check or missed-publication sweep.
        let deadline = retries
            .values()
            .fold(wal_check.min(sweep), |at, r| at.min(r.next));
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(job) => {
                published.insert(job.directory.clone());
                if roots.insert(job.directory.clone()) {
                    repair_index(&job.directory, &mut repair, Instant::now(), true);
                    scan_home(&job.directory, &mut retries);
                } else {
                    repair_if_stale(&job.directory, &mut repair, Instant::now());
                }
                if !job.hash.is_empty() {
                    attempt(job, &mut retries);
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        let now = Instant::now();
        for job in retries
            .iter()
            .filter(|(_, r)| r.next <= now)
            .map(|(j, _)| j.clone())
            .collect::<Vec<_>>()
        {
            if job.directory.exists() {
                published.insert(job.directory.clone());
                repair_if_stale(&job.directory, &mut repair, now);
                attempt(job, &mut retries)
            } else {
                retries.remove(&job);
            }
        }
        if now >= wal_check {
            for dir in &roots {
                repair_if_stale(dir, &mut repair, now);
                if let Some(home) = dir.parent() {
                    crate::store_index::check_wal(home)
                }
            }
            for dir in published.drain() {
                if let Some(home) = dir.parent()
                    && home.join("usage/runtime-usage.sqlite").is_file()
                {
                    crate::usage_index::refresh_published(home);
                }
            }
            wal_check = now + Duration::from_secs(1);
        }
        if now >= sweep {
            roots.retain(|root| root.exists());
            repair.retain(|path, _| path.is_dir());
            for root in &roots {
                published.insert(root.clone());
                repair_index(root, &mut repair, now, true);
            }
            if MISSED.swap(false, Ordering::AcqRel) {
                for root in &roots {
                    scan_home(root, &mut retries);
                }
            }
            sweep = now + Duration::from_secs(60);
        }
    }
}

// Stderr can itself block. Keep terminal diagnostics off the execution thread
// and independent of a stalled outbox writer.
static ALERTS: LazyLock<SyncSender<(String, StoreError)>> = LazyLock::new(|| {
    let (tx, rx) = mpsc::sync_channel::<(String, StoreError)>(256);
    let _ = std::thread::Builder::new()
        .name("usage-alerts".into())
        .spawn(move || {
            for (hash, error) in rx {
                let now = Instant::now();
                warn(
                    &hash,
                    "terminal",
                    error,
                    &Retry {
                        attempt: 1,
                        started: now,
                        next: now,
                    },
                    1,
                );
            }
        });
    tx
});

static CHANNEL: LazyLock<SyncSender<Job>> = LazyLock::new(|| {
    let (tx, rx) = mpsc::sync_channel(256);
    let _ = std::thread::Builder::new()
        .name("usage-outbox".into())
        .spawn(move || consume(rx));
    tx
});
impl ConversationStore {
    /// Independent of the frozen ledger totals. Report an unavailable watermark
    /// when the source cannot be inspected instead of claiming an empty queue.
    pub fn pending_usage_status(home: &Path) -> Result<Value> {
        let mut count = 0u64;
        let mut oldest = None::<i64>;
        let mut gaps = 0u64;
        let path = home.join("conversations/.usage-ready");
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() => {
                for file in fs::read_dir(path).map_err(|_| StoreError::ReadFailed)? {
                    let file = file.map_err(|_| StoreError::ReadFailed)?;
                    let path = file.path();
                    if !path.extension().is_some_and(|ext| ext == "json") {
                        continue;
                    }
                    let event = read_source(&path)?;
                    if path.file_stem().and_then(|x| x.to_str()) != Some(key_for(&event)?.as_str())
                    {
                        return Err(invalid());
                    }
                    let at = event["ended_at_ms"].as_i64().ok_or_else(invalid)?;
                    let hash = key_for(&event)?;
                    let delivery = home.join("usage/outbox").join(format!("{hash}.jsonl"));
                    if let [ready, ack] = log::read_records(&delivery, None)?.as_slice()
                        && equal(ready, &event)?
                        && ack["kind"] == "ack"
                        && ack["key_hash"] == hash
                        && ack["sha256"]
                            == stable_json_digest(&event["ledger_row"]).map_err(|_| invalid())?
                    {
                        continue;
                    }
                    oldest = Some(oldest.map_or(at, |t| t.min(at)));
                    if event["kind"] == "gap" {
                        gaps += 1;
                    } else {
                        count += 1;
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            _ => return Err(StoreError::ReadFailed),
        }
        Ok(
            json!({"status":"pending_projection","count":count,"coverageGaps":gaps,"oldestEndedAtMs":oldest}),
        )
    }

    /// Writable hosts register for restart catch-up. Read-only store construction stays inert.
    pub fn resume_usage_delivery(&self) {
        notify(Job {
            directory: self.directory.clone(),
            hash: String::new(),
        });
    }

    /// Freeze only allowlisted attribution and metering fields. No ledger, index,
    /// outbox, or settlement lock is opened by the execution owner.
    pub fn finish_runtime_usage(
        &self,
        id: &str,
        usage: &RuntimeTurnUsage,
        attribution: &Value,
    ) -> Result<Value> {
        if !valid_id(id, false) {
            return Err(StoreError::InvalidInput);
        }
        let turn = attribution["id"]
            .as_str()
            .map(javascript_trim)
            .ok_or_else(invalid)?;
        let hash = key(id, turn)?;
        let result = (|| {
            let mut attrs = attribution.clone();
            if text(&attrs["at"]).is_null() {
                let existing = self
                    .directory
                    .join(".usage-ready")
                    .join(format!("{hash}.json"));
                if let Ok(original) = read_source(&existing) {
                    attrs["at"] = original["ledger_row"]["at"].clone();
                }
            }
            let event = match row(id, usage, &attrs).and_then(ready).and_then(|event| {
                encode(&event, INTENT_BYTES)?;
                Ok(event)
            }) {
                Ok(event) => event,
                Err(error) => {
                    terminal(
                        &self.directory,
                        &hash,
                        &json!({"kind":"gap","conversation_id":id,"turn_id":turn,
                        "ended_at_ms":time::OffsetDateTime::now_utc().unix_timestamp()*1000,"code":error.code()}),
                    )?;
                    return Err(error);
                }
            };
            let saved = terminal(&self.directory, &hash, &event)?;
            Ok(json!({"ledgerRow":saved["ledger_row"],"pending":true,"keyHash":hash}))
        })();
        if let Err(error) = &result {
            let _ = ALERTS.try_send((hash.clone(), *error));
        }
        notify(Job {
            directory: self.directory.clone(),
            hash,
        });
        result
    }

    /// Compatibility entry for explicit import callers. A receipt means pending.
    pub fn record_runtime_turn_usage(
        &self,
        id: &str,
        usage: &RuntimeTurnUsage,
        attribution: &Value,
        cancel: Option<&AtomicBool>,
    ) -> Result<Option<Value>> {
        log::check_cancel(cancel)?;
        self.finish_runtime_usage(id, usage, attribution).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Value {
        let usage = RuntimeTurnUsage {
            provider_request_count: 1,
            amounts: Default::default(),
            request_breakdown: Vec::new(),
        };
        ready(
            row(
                "chat",
                &usage,
                &json!({"id":"turn","at":"2026-12-14T00:00:00Z","body":"secret"}),
            )
            .unwrap(),
        )
        .unwrap()
    }
    #[test]
    fn unscoped_legacy_does_not_block_pending_monthly_or_recovery() {
        use crate::usage_index::{Filter, Source, UsageIndex, ledger_version};
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let directory = log::directory(&home.join("conversations")).unwrap();
        let usage = log::directory(&home.join("usage")).unwrap();
        let mut old = fixture()["ledger_row"].clone();
        old.as_object_mut().unwrap().remove("conversationId");
        let raw = format!("{old}\n");
        fs::write(usage.join("requests.jsonl"), &raw).unwrap();
        let before = ledger_version(home);
        let mut event = fixture();
        event["ledger_row"]["at"] = json!("2026-12-21T01:02:03Z");
        event = ready(event["ledger_row"].clone()).unwrap();
        let hash = key_for(&event).unwrap();
        terminal(&directory, &hash, &event).unwrap();
        project_ready(&directory, &event).unwrap();
        assert!(!usage.join("requests-2026-12.jsonl").exists());
        // A stale path is not a lock. Acquire a real exclusive lease on restart.
        fs::write(home.join(".store-index.lease"), b"").unwrap();
        crate::store_index::maintain(home).unwrap();
        for _ in 0..2 {
            scan_home(&directory, &mut HashMap::new());
        }
        assert_eq!(
            fs::read_to_string(usage.join("requests.jsonl")).unwrap(),
            raw
        );
        assert_ne!(before, ledger_version(home));
        assert_eq!(
            fs::read_to_string(usage.join("requests-2026-12.jsonl"))
                .unwrap()
                .lines()
                .count(),
            1
        );
        let daily = crate::usage_queries::collect_usage_daily(
            home,
            Some("7d"),
            Some("2026-12-21T15:00:00Z"),
            480,
        );
        assert_eq!(
            daily["days"].as_array().unwrap().last().unwrap()["requestCount"],
            1
        );
        let mut index = UsageIndex::open(home).unwrap();
        index.refresh(home, Source::Peer).unwrap();
        assert_eq!(
            index.page(Source::Peer, &Filter::default()).unwrap()["rows"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }
    #[test]
    fn restart_after_source_commit_or_outbox_failure_replays_exactly_once() {
        let home = tempfile::tempdir().unwrap();
        let dir = log::directory(&home.path().join("conversations")).unwrap();
        let usage = log::directory(&home.path().join("usage")).unwrap();
        let event = fixture();
        assert!(!event.to_string().contains("secret"));
        let hash = key_for(&event).unwrap();
        assert_ne!(key("a", "bc").unwrap(), key("ab", "c").unwrap());
        terminal(&dir, &hash, &event).unwrap();
        let blocked = usage.join("outbox");
        fs::write(&blocked, "blocked").unwrap();
        let mut queue = HashMap::new();
        scan_home(&dir, &mut queue);
        assert_eq!(queue.len(), 1);
        let job = queue.keys().next().unwrap().clone();
        assert_eq!(queue[&job].attempt, 1);
        attempt(job.clone(), &mut queue);
        assert_eq!(queue[&job].attempt, 1);
        queue.get_mut(&job).unwrap().attempt = 9;
        queue.get_mut(&job).unwrap().next = Instant::now();
        attempt(job, &mut queue);
        assert!(
            dir.join(".usage-reconciliation")
                .join(format!("{hash}.json"))
                .exists()
        );
        fs::remove_file(&blocked).unwrap();
        let mut restarted = HashMap::new();
        scan_home(&dir, &mut restarted);
        scan_home(&dir, &mut restarted);
        assert!(restarted.is_empty());
        let path = blocked.join(format!("{hash}.jsonl"));
        let mut conflicting = event.clone();
        conflicting["ledger_row"]["providerRequestCount"] = json!(2);
        assert_eq!(
            project_ready(&dir, &conflicting),
            Err(StoreError::UsageConflict)
        );
        assert_eq!(log::read_records(&path, None).unwrap(), vec![event]);
        assert!(!usage.join("requests.jsonl").exists());
    }
    #[test]
    fn crash_after_terminal_publication_recovers_without_a_wakeup() {
        const CHILD: &str = "PEER_TEST_USAGE_CRASH_CHILD";
        if let Some(home) = std::env::var_os(CHILD) {
            let dir = log::directory(&PathBuf::from(home).join("conversations")).unwrap();
            let event = fixture();
            terminal(&dir, &key_for(&event).unwrap(), &event).unwrap();
            std::process::exit(77);
        }
        let root = tempfile::tempdir().unwrap();
        let crash=std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact","usage_ledger::outbox::tests::crash_after_terminal_publication_recovers_without_a_wakeup"])
            .env(CHILD,root.path()).status().unwrap();
        assert_eq!(crash.code(), Some(77));
        let dir = root.path().join("conversations");
        let event = fixture();
        let path = root
            .path()
            .join("usage/outbox")
            .join(format!("{}.jsonl", key_for(&event).unwrap()));
        assert!(!path.exists());
        let mut retries = HashMap::new();
        scan_home(&dir, &mut retries);
        assert!(retries.is_empty());
        assert_eq!(log::read_records(&path, None).unwrap(), vec![event]);
        assert_eq!(
            ConversationStore::pending_usage_status(root.path()).unwrap()["count"],
            1
        );
    }

    #[test]
    fn legacy_intent_is_read_only_and_validated_before_delivery() {
        let home = tempfile::tempdir().unwrap();
        let dir = log::directory(&home.path().join("conversations")).unwrap();
        let index = dir.join("index.jsonl");
        let meta = json!({"id":"chat"});
        log::replace_records(&index, std::slice::from_ref(&meta), None).unwrap();
        let original = fs::read(&index).unwrap();
        let event = fixture();
        let row = &event["ledger_row"];
        let mut intent = json!({"schemaVersion":1,"ledgerRelative":LEDGER_RELATIVE,"conversationId":"chat","before":counters(&meta),"after":next(&meta,row).unwrap(),"ledgerRow":row,"ledgerLine":format!("{row}\n"),"prefixBytes":0,"prefixSha256":format!("{:x}",Sha256::digest([]))});
        let file = dir.join(INTENT_FILE);
        fs::write(&file, intent.to_string()).unwrap();
        recover(&dir).unwrap();
        recover(&dir).unwrap();
        assert_eq!(fs::read(&index).unwrap(), original);
        assert_eq!(fs::read_to_string(&file).unwrap(), intent.to_string());
        assert!(!home.path().join("usage/requests.jsonl").exists());
        intent["prefixSha256"] = json!("0".repeat(64));
        fs::write(&file, intent.to_string()).unwrap();
        assert_eq!(recover(&dir), Err(StoreError::UsageConflict));
        assert!(file.exists());
    }
}

#[cfg(test)]
mod monthly_tests {
    use super::*;
    fn event(n: usize) -> Value {
        let usage = RuntimeTurnUsage {
            provider_request_count: 1,
            amounts: Default::default(),
            request_breakdown: Vec::new(),
        };
        let at = if n.is_multiple_of(2) {
            "2026-12-31T23:59:59Z"
        } else {
            "2027-01-01T02:00:00+01:00"
        };
        ready(row("chat", &usage, &json!({"id":format!("t{n}"),"at":at})).unwrap()).unwrap()
    }
    #[test]
    #[ignore = "isolated ADR 161 release benchmark"]
    fn release_monthly() {
        use crate::store_index::{maintain, open, tests::measure};
        use std::io::BufWriter;
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let dir = log::directory(&home.join("usage")).unwrap();
        for (start, name) in [(0, "requests-2026-12.jsonl"), (1, "requests-2027-01.jsonl")] {
            let mut f = BufWriter::new(fs::File::create(dir.join(name)).unwrap());
            for n in (start..50000).step_by(2) {
                writeln!(f, "{}", event(n)["ledger_row"]).unwrap()
            }
        }
        maintain(home).unwrap();
        let db = open(home).unwrap();
        measure("lookup", |n| {
            let e = event(n as usize % 50000);
            let row = &e["ledger_row"];
            assert!(monthly::known(&db.0, row, &stable_json_digest(row).unwrap()).unwrap());
        });
        measure("duplicate", |n| {
            monthly::settle(home, &event(n as usize % 50000)).unwrap()
        });
        let mut i = 50000;
        measure("insert", |n| {
            i += 2;
            monthly::settle(home, &event(i + n as usize % 2)).unwrap()
        });
    }
    #[test]
    fn eight_ready_replay_and_ten_writers() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let dir = log::directory(&home.join("conversations")).unwrap();
        let usage = log::directory(&home.join("usage")).unwrap();
        let old = event(0);
        let baseline = next(&Value::Null, &old["ledger_row"]).unwrap();
        let mut meta = baseline.clone();
        meta["id"] = json!("chat");
        log::replace_records(&dir.join("index.jsonl"), &[meta], None).unwrap();
        log::replace_records(
            &usage.join("requests.jsonl"),
            &[old["ledger_row"].clone()],
            None,
        )
        .unwrap();
        for i in 1..=8 {
            let e = event(i);
            terminal(&dir, &key_for(&e).unwrap(), &e).unwrap();
            project_ready(&dir, &e).unwrap();
        }
        crate::store_index::maintain(home).unwrap();
        let mut retries = HashMap::new();
        scan_home(&dir, &mut retries);
        assert!(retries.is_empty());
        assert_eq!(
            ConversationStore::pending_usage_status(home).unwrap()["count"],
            0
        );
        assert_eq!(
            ConversationStore::new(home)
                .read_metadata("chat")
                .unwrap()
                .metadata
                .unwrap()["runtimeTurnCount"],
            9
        );
        // A synchronized line without a projection transaction or ack.
        log::append(
            &usage.join("requests-2027-01.jsonl"),
            &log::encode_record(&event(9)["ledger_row"]).unwrap(),
            None,
        )
        .unwrap();
        std::thread::scope(|scope| {
            for i in 0..10 {
                scope.spawn(move || {
                    monthly::settle(home, &event(9)).unwrap();
                    monthly::settle(home, &event(i + 10)).unwrap();
                });
            }
        });
        let mut conflict = event(9);
        conflict["ledger_row"]["providerRequestCount"] = json!(2);
        assert_eq!(
            monthly::settle(home, &conflict),
            Err(StoreError::UsageConflict)
        );
        for name in ["requests-2026-12.jsonl", "requests-2027-01.jsonl"] {
            assert_eq!(
                log::read_records(&usage.join(name), None).unwrap().len(),
                if name.contains("2026") { 9 } else { 10 }
            );
        }
        for _ in 0..2 {
            let db = crate::store_index::open(home).unwrap();
            assert_eq!(
                db.0.query_row("SELECT count(*) FROM usage_dedup", [], |r| r
                    .get::<_, usize>(0))
                    .unwrap(),
                20
            );
            assert_eq!(db.0.query_row("SELECT runtime_turn_count FROM conversation_usage_totals WHERE conversation_id='chat'",[],|r|r.get::<_,usize>(0)).unwrap(),20);
            drop(db);
            fs::write(home.join("store-index.sqlite"), b"damage").unwrap();
            crate::store_index::maintain(home).unwrap();
        }
    }
}

#[cfg(test)]
#[test]
fn empty_home_first_snapshot_and_missed_publication_repair_before_sweep() {
    use crate::store_index::{maintain as build, metadata, needs_refresh};
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let dir = home.join("conversations");
    let file = dir.join("index.jsonl");
    build(home).unwrap();
    assert!(!needs_refresh(home));
    let store = ConversationStore::new(home);
    let row = store
        .create(
            &crate::NewConversation {
                title: "first",
                workspace_path: None,
                mode: "chat",
                created_at: "2026-12-14T12:00:00Z",
            },
            None,
        )
        .unwrap();
    let id = row["id"].as_str().unwrap();
    assert!(needs_refresh(home));
    let now = Instant::now();
    let mut cooldown = HashMap::new();
    repair_if_stale(&dir, &mut cooldown, now);
    assert!(metadata(&file, id).is_some());
    assert!(!needs_refresh(home));
    // Simulate a committed snapshot whose projection was interrupted.
    let mut updated = row;
    updated["title"] = json!("recovered");
    fs::write(&file, format!("{updated}\n")).unwrap();
    repair_if_stale(&dir, &mut cooldown, now + Duration::from_secs(1));
    assert!(needs_refresh(home));
    repair_if_stale(&dir, &mut cooldown, now + Duration::from_secs(2));
    assert!(!needs_refresh(home));
    let (raw, _) = metadata(&file, updated["id"].as_str().unwrap()).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&raw).unwrap()["title"],
        "recovered"
    );
}

#[test]
fn broken_source_repairs_back_off_without_losing_facts() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("conversations");
    let usage = tmp.path().join("usage");
    fs::create_dir_all(&usage).unwrap();
    let source = usage.join("requests.jsonl");
    fs::write(&source, b"{\"usageScope\":\"runtime_turn\"}\n").unwrap();
    let outbox = usage.join("outbox");
    fs::create_dir_all(&outbox).unwrap();
    let pending = outbox.join("pending.jsonl");
    fs::write(&pending, b"{}\n").unwrap();
    let mut repairs = HashMap::new();
    let mut now = Instant::now();
    for delay in [2, 4, 8, 16, 32, 60, 60] {
        assert_eq!(repair_index(&dir, &mut repairs, now, true), delay == 2);
        assert_eq!(repairs[tmp.path()].next - now, Duration::from_secs(delay));
        assert!(!repair_index(
            &dir,
            &mut repairs,
            now + Duration::from_secs(1),
            true
        ));
        assert_eq!(
            fs::read(&source).unwrap(),
            b"{\"usageScope\":\"runtime_turn\"}\n"
        );
        now += Duration::from_secs(delay);
    }
    now -= Duration::from_secs(59);
    fs::write(&source, b"still broken\n").unwrap();
    assert!(repair_index(&dir, &mut repairs, now, false));
    fs::write(&source, b"").unwrap();
    repair_if_stale(&dir, &mut repairs, now);
    assert_eq!(fs::read(pending).unwrap(), b"{}\n");
    assert!(repairs[tmp.path()].failure.is_none());
    assert!(!crate::store_index::needs_refresh(tmp.path()));
}
