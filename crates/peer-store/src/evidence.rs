//! Existing goal-plans/evidence-index.jsonl registration seam.
//! Registration records a Host tool result; it does not prove goal acceptance.
use crate::{DirectoryLock, StoreError, durable_jsonl as log, files};
use peer_protocol::{
    JsonDecodeError, collect_tool_result_evidence_refs, decode_json_bounded,
    javascript_json_string, javascript_trim,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{BufRead, BufReader, Read},
    ops::Range,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock, atomic::AtomicBool},
};

mod snapshot;
pub(crate) use snapshot::EvidenceSnapshot;

#[derive(Clone)]
struct CachedEvidenceRefs {
    identity: files::FileIdentity,
    by_plan: HashMap<String, HashSet<String>>,
    by_conv: HashMap<String, HashSet<String>>,
}

static EVIDENCE_REFS_CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedEvidenceRefs>>> = OnceLock::new();

fn evidence_refs_cache() -> &'static Mutex<HashMap<PathBuf, CachedEvidenceRefs>> {
    EVIDENCE_REFS_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn collect_matching_refs(
    cached: &CachedEvidenceRefs,
    plan_id: Option<&str>,
    conversation_ids: &[&str],
) -> HashSet<String> {
    let mut out = HashSet::new();
    if let Some(pid) = plan_id
        && let Some(refs) = cached.by_plan.get(pid)
    {
        out.extend(refs.iter().cloned());
    }
    for &cid in conversation_ids {
        if let Some(refs) = cached.by_conv.get(cid) {
            out.extend(refs.iter().cloned());
        }
    }
    out
}

const MAX_RECORD_BYTES: usize = log::MAX_BYTES;
/// Host-owned execution report, never accepted from a renderer/model endpoint.
/// Deliberately not Deserialize. Tool output and assistant prose are not reports.
pub struct HostToolEvidence<'a> {
    pub conversation_id: &'a str,
    pub plan_id: Option<&'a str>,
    pub stream_id: Option<&'a str>,
    pub tool_name: &'a str,
    pub capability_id: &'a str,
    pub tool_call_id: &'a str,
    pub grant: &'a Value,
    pub result: &'a Value,
}
pub struct EvidenceIndexStore {
    file: PathBuf,
}
fn text(v: &str, max: usize) -> bool {
    !javascript_trim(v).is_empty() && v.len() <= max
}
fn validate_report(report: &HostToolEvidence<'_>) -> Result<(), StoreError> {
    let bad = StoreError::EvidenceInvalid;
    let result = report.result;
    let grant = report.grant;
    if !text(report.conversation_id, 200)
        || !text(report.tool_name, 200)
        || !text(report.capability_id, 200)
        || !text(report.tool_call_id, 200)
        || report.plan_id.is_some_and(|s| !text(s, 200))
        || report.stream_id.is_some_and(|s| !text(s, 200))
        || result["toolCallId"].as_str() != Some(report.tool_call_id)
        || grant["toolCallId"].as_str() != Some(report.tool_call_id)
        || !grant["grantId"].as_str().is_some_and(|s| text(s, 200))
        || !grant["granted"].is_boolean()
        || !result["outputPreview"].is_object()
        || !["success", "failed", "denied", "cancelled"]
            .contains(&result["status"].as_str().unwrap_or(""))
        || result["status"] == "success" && grant["granted"] != true
        || result["evidence"]["toolCallId"].as_str() != Some(report.tool_call_id)
        || !result["evidence"]["evidenceId"]
            .as_str()
            .is_some_and(|s| text(s, 200))
        || !result["evidence"]["summary"].is_string()
        || !result["evidence"]["artifactRefs"].is_array()
        || result["evidence"].get("retiredDispatchId").is_some()
            && peer_protocol::retired_tool_dispatch(result).is_none()
    {
        return Err(bad);
    }
    for at in [&result["completedAt"], &grant["decidedAt"]] {
        if !at.as_str().is_some_and(|s| {
            s.len() <= 64
                && time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339)
                    .is_ok()
        }) {
            return Err(bad);
        }
    }
    if !["once", "task", "session", "scope", "persistent", "denied"]
        .contains(&grant["duration"].as_str().unwrap_or(""))
        || grant["granted"] == false && grant["duration"] != "denied"
        || grant["granted"] == true && grant["duration"] == "denied"
    {
        return Err(bad);
    }
    Ok(())
}
fn validate_record(row: &Value) -> Result<(), StoreError> {
    if !row["evidenceRef"].as_str().is_some_and(|s| text(s, 8192))
        || !row["createdAt"].as_str().is_some_and(|s| text(s, 200))
    {
        return Err(StoreError::EvidenceInvalid);
    }
    for key in [
        "planId",
        "conversationId",
        "streamId",
        "toolCallId",
        "capabilityId",
        "toolName",
    ] {
        if let Some(v) = row.get(key)
            && !v.as_str().is_some_and(|s| text(s, 200))
        {
            return Err(StoreError::EvidenceInvalid);
        }
    }
    Ok(())
}
fn trim_ascii_whitespace(mut bytes: &[u8]) -> &[u8] {
    while let Some(first) = bytes.first()
        && first.is_ascii_whitespace()
    {
        bytes = &bytes[1..];
    }
    while let Some(last) = bytes.last()
        && last.is_ascii_whitespace()
    {
        bytes = &bytes[..bytes.len() - 1];
    }
    bytes
}
fn json_escaped_inner(s: &str) -> Result<String, StoreError> {
    let encoded = javascript_json_string(&json!(s)).map_err(|_| StoreError::HistoryLimit)?;
    Ok(encoded
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(encoded.as_str())
        .to_owned())
}
fn scan_range(
    file: &File,
    range: Range<u64>,
    cancel: Option<&AtomicBool>,
    needles: &[String],
    mut digest: Option<&mut Sha256>,
    mut on_record: impl FnMut(Value, u64, &[u8]) -> Result<(), StoreError>,
) -> Result<(), StoreError> {
    let length = range.end - range.start;
    // Take must wrap the file, so buffering cannot cross the snapshot boundary.
    let mut reader = BufReader::with_capacity(64 * 1024, file.take(length));
    let mut line = Vec::with_capacity(1024);
    let mut remaining = length;
    while remaining != 0 {
        log::check_cancel(cancel)?;
        line.clear();
        let count = reader
            .by_ref()
            .take(MAX_RECORD_BYTES as u64 + 1)
            .read_until(b'\n', &mut line)
            .map_err(|_| StoreError::ReadFailed)?;
        remaining -= count as u64;
        if count == 0 {
            return Err(StoreError::VersionChanged);
        }
        if count > MAX_RECORD_BYTES {
            return Err(StoreError::HistoryLimit);
        }
        if line.last() != Some(&b'\n') {
            return Err(StoreError::HistoryCorrupt);
        }
        if let Some(digest) = &mut digest {
            digest.update(&line);
        }
        let trimmed = trim_ascii_whitespace(&line);
        if trimmed.is_empty() {
            continue;
        }
        let text = std::str::from_utf8(trimmed).map_err(|_| StoreError::HistoryCorrupt)?;
        // Only the writer's lookup uses prefiltering to keep its lock short.
        // A JSON escape can spell a key differently from the writer's encoding.
        if length > MAX_RECORD_BYTES as u64
            && remaining != 0
            && !needles.is_empty()
            && !trimmed.contains(&b'\\')
            && !needles.iter().any(|needle| text.contains(needle))
        {
            continue;
        }
        let decoded = decode_json_bounded(trimmed, log::RECORD_LIMITS).map_err(|e| match e {
            JsonDecodeError::LimitExceeded => StoreError::HistoryLimit,
            _ => StoreError::HistoryCorrupt,
        })?;
        if !decoded.value.is_object() {
            return Err(StoreError::HistoryCorrupt);
        }
        validate_record(&decoded.value)?;
        on_record(decoded.value, range.end - remaining - count as u64, &line)?;
        #[cfg(test)]
        scan_test_hook();
    }
    log::check_cancel(cancel)
}

fn scan_records(
    path: &Path,
    cancel: Option<&AtomicBool>,
    mut on_record: impl FnMut(Value, u64, &[u8]) -> Result<(), StoreError>,
) -> Result<Option<EvidenceSnapshot>, StoreError> {
    log::check_cancel(cancel)?;
    let Some(mut snapshot) = EvidenceSnapshot::committed(path, cancel)? else {
        return Ok(None);
    };
    let initial_size = snapshot.size();
    let mut digest = Sha256::new();
    let prefix = scan_range(
        snapshot.file(),
        0..initial_size,
        cancel,
        &[],
        Some(&mut digest),
        &mut on_record,
    );
    snapshot.current(path)?;
    prefix?;

    // Take one further high-water mark. Fold only that suffix, then linearize
    // at this committed boundary even if independent writers keep appending.
    snapshot.extend(path, cancel)?;
    let suffix = scan_range(
        snapshot.file(),
        initial_size..snapshot.size(),
        cancel,
        &[],
        Some(&mut digest),
        on_record,
    );
    let current = snapshot.current(path)?;
    suffix?;
    // Size/timestamps alone cannot distinguish append from overwrite+append.
    // Verify bytes without decoding records again, outside all conversation locks.
    if cfg!(windows) || current.size() > initial_size {
        snapshot.verify_bytes(digest, cancel)?;
        snapshot.current(path)?;
    }
    Ok(Some(snapshot))
}

#[cfg(test)]
thread_local! {
    static SCAN_TEST_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = Default::default();
}
#[cfg(test)]
pub(crate) fn on_next_evidence_row(hook: impl FnOnce() + 'static) {
    SCAN_TEST_HOOK.with(|slot| slot.replace(Some(Box::new(hook))));
}
#[cfg(test)]
fn scan_test_hook() {
    if let Some(hook) = SCAN_TEST_HOOK.with(|slot| slot.take()) {
        hook();
    }
}

impl EvidenceIndexStore {
    pub fn new(data_home: impl AsRef<Path>) -> Self {
        Self {
            file: data_home.as_ref().join("goal-plans/evidence-index.jsonl"),
        }
    }
    /// Bounded read of completion Evidence refs for a plan and its conversations.
    /// The underlying index also records tool settlement and recovery facts.
    pub fn refs_for_plan_and_conversations(
        &self,
        plan_id: Option<&str>,
        conversation_ids: &[&str],
        cancel: Option<&AtomicBool>,
    ) -> Result<HashSet<String>, StoreError> {
        log::check_cancel(cancel)?;
        if let Some(pid) = plan_id
            && !text(pid, 200)
        {
            return Err(StoreError::EvidenceInvalid);
        }
        for &cid in conversation_ids {
            if !text(cid, 200) {
                return Err(StoreError::EvidenceInvalid);
            }
        }
        if plan_id.is_none() && conversation_ids.is_empty() {
            return Ok(HashSet::new());
        }
        let Some(current_id) = files::identity(&self.file)? else {
            if let Ok(mut guard) = evidence_refs_cache().lock() {
                guard.remove(&self.file);
            }
            return Ok(HashSet::new());
        };
        if let Ok(guard) = evidence_refs_cache().lock()
            && let Some(cached) = guard.get(&self.file)
            && cached.identity == current_id
        {
            return Ok(collect_matching_refs(cached, plan_id, conversation_ids));
        }

        let mut by_plan: HashMap<String, HashSet<String>> = HashMap::new();
        let mut by_conv: HashMap<String, HashSet<String>> = HashMap::new();
        let snapshot = scan_records(&self.file, cancel, |row, _, _| {
            if row["capabilityId"] == peer_protocol::WORKING_PLAN_CAPABILITY {
                return Ok(());
            }
            let Some(ev_ref) = row["evidenceRef"].as_str() else {
                return Ok(());
            };
            if let Some(pid) = row["planId"].as_str() {
                by_plan
                    .entry(pid.to_owned())
                    .or_default()
                    .insert(ev_ref.to_owned());
            }
            if let Some(cid) = row["conversationId"].as_str() {
                by_conv
                    .entry(cid.to_owned())
                    .or_default()
                    .insert(ev_ref.to_owned());
            }
            Ok(())
        })?;

        let Some(snapshot) = snapshot else {
            return Ok(HashSet::new());
        };
        let cached = CachedEvidenceRefs {
            identity: snapshot.version().clone(),
            by_plan,
            by_conv,
        };
        let result = collect_matching_refs(&cached, plan_id, conversation_ids);
        if files::identity(&self.file)?.as_ref() == Some(snapshot.version())
            && let Ok(mut guard) = evidence_refs_cache().lock()
        {
            if guard.len() >= 8
                && !guard.contains_key(&self.file)
                && let Some(evict_key) = guard.keys().next().cloned()
            {
                guard.remove(&evict_key);
            }
            guard.insert(self.file.clone(), cached);
        }
        Ok(result)
    }
    /// Bounded read of all indexed Evidence rows belonging to `plan_id`.
    pub fn list_for_plan(
        &self,
        plan_id: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<Vec<Value>, StoreError> {
        if !text(plan_id, 200) {
            return Err(StoreError::EvidenceInvalid);
        }
        let mut out = Vec::new();
        scan_records(&self.file, cancel, |row, _, _| {
            if row["planId"].as_str() == Some(plan_id) {
                out.push(row);
            }
            Ok(())
        })?;
        Ok(out)
    }
    /// List all indexed Evidence records associated with `conversation_id` (read-only).
    pub fn list_for_conversation(
        &self,
        conversation_id: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<Vec<Value>, StoreError> {
        if !text(conversation_id, 200) {
            return Err(StoreError::EvidenceInvalid);
        }
        let mut out = Vec::new();
        scan_records(&self.file, cancel, |row, _, _| {
            if row["conversationId"].as_str() == Some(conversation_id) {
                out.push(row);
            }
            Ok(())
        })?;
        Ok(out)
    }
    /// Bounded, strict source facts. Missing refs remain missing, never success.
    pub fn find(
        &self,
        refs: &[String],
        cancel: Option<&AtomicBool>,
    ) -> Result<Vec<Value>, StoreError> {
        self.find_snapshot(refs, cancel).map(|(rows, _)| rows)
    }

    pub(crate) fn find_snapshot(
        &self,
        refs: &[String],
        cancel: Option<&AtomicBool>,
    ) -> Result<(Vec<Value>, Option<EvidenceSnapshot>), StoreError> {
        if refs.len() > 1024 || refs.iter().any(|r| !text(r, 8192)) {
            return Err(StoreError::EvidenceInvalid);
        }
        if refs.is_empty() {
            log::check_cancel(cancel)?;
            return Ok((Vec::new(), None));
        }
        let wanted: HashSet<_> = refs.iter().map(String::as_str).collect();
        let mut found = HashMap::new();
        let mut proofs = Vec::new();
        let mut snapshot = scan_records(&self.file, cancel, |row, offset, bytes| {
            let id = row["evidenceRef"].as_str().unwrap();
            if wanted.contains(id) {
                // Generic facts use the existing merge order. Complex interactive receipts
                // must be reconciled by their canonical adapter before native mutation.
                let merged = match found.remove(id) {
                    Some(old) => merge(old, &row)?,
                    None => {
                        proofs.push(snapshot::EvidenceRecordLocation {
                            offset,
                            size: bytes.len() as u64,
                            digest: Sha256::digest(bytes),
                        });
                        row
                    }
                };
                found.insert(merged["evidenceRef"].as_str().unwrap().to_owned(), merged);
            }
            Ok(())
        })
        .map_err(|error| error.log_storage_error("evidence", "find"))?;
        if let Some(snapshot) = &mut snapshot {
            snapshot.proofs = proofs;
        }
        Ok((
            refs.iter().filter_map(|r| found.get(r).cloned()).collect(),
            snapshot,
        ))
    }

    pub(crate) fn check_snapshot(
        &self,
        snapshot: &EvidenceSnapshot,
        phase: &str,
    ) -> Result<(), StoreError> {
        snapshot
            .verify_proofs(&self.file)
            .map_err(|error| error.log_storage_error("evidence", phase))
    }

    pub fn register(
        &self,
        report: &HostToolEvidence<'_>,
        cancel: Option<&AtomicBool>,
    ) -> Result<Vec<Value>, StoreError> {
        log::check_cancel(cancel)?;
        validate_report(report)?;
        let refs = collect_tool_result_evidence_refs(Some(report.tool_call_id), report.result)
            .map_err(|_| StoreError::HistoryLimit)?;
        if report.result["evidence"]["artifactRefs"]
            .as_array()
            .unwrap()
            .len()
            > 1024
        {
            return Err(StoreError::HistoryLimit);
        }
        let artifacts: Vec<_> = report.result["evidence"]["artifactRefs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| {
                v.as_str()
                    .map(javascript_trim)
                    .filter(|s| text(s, 8192))
                    .ok_or(StoreError::EvidenceInvalid)
            })
            .collect::<Result<_, _>>()?;
        let parent = log::directory(self.file.parent().unwrap())?;
        let file = parent.join("evidence-index.jsonl");
        let _lock = DirectoryLock::acquire(&file, snapshot::LOCK_WAIT, cancel)?;
        let mut existing = HashMap::<String, Value>::new();
        let wanted: HashSet<_> = refs.iter().map(String::as_str).collect();
        let needles = wanted
            .iter()
            .map(|r| json_escaped_inner(r))
            .collect::<Result<Vec<_>, _>>()?;
        if let Some(snapshot) = EvidenceSnapshot::open(&file)? {
            let scan = scan_range(
                snapshot.file(),
                0..snapshot.size(),
                cancel,
                &needles,
                None,
                |old, _, _| {
                    let key = old["evidenceRef"].as_str().unwrap().to_owned();
                    if wanted.contains(key.as_str()) {
                        let row = match existing.remove(&key) {
                            Some(previous) => merge(previous, &old)?,
                            None => old,
                        };
                        existing.insert(key, row);
                    }
                    Ok(())
                },
            );
            if snapshot
                .current(&file)
                .map_err(|error| error.log_storage_error("evidence", "register"))?
                .version()
                != snapshot.version()
            {
                return Err(StoreError::VersionChanged.log_storage_error("evidence", "register"));
            }
            scan?;
        }
        let mut goal_refs = artifacts
            .iter()
            .filter(|r| r.starts_with("local-web-ui-artifact://"));
        let verified = match (report.capability_id, goal_refs.next()) {
            ("local.browser.observe", Some(artifact)) => {
                if goal_refs.next().is_some()
                    || !matches!(report.tool_name, "browser_observe" | "browser_screenshot")
                    || report.result["status"] != "success"
                {
                    return Err(StoreError::EvidenceInvalid);
                }
                let home = self
                    .file
                    .parent()
                    .and_then(Path::parent)
                    .ok_or(StoreError::EvidenceInvalid)?;
                let pair = crate::PolicyStore::new(home)
                    .verified_goal_image(
                        report.conversation_id,
                        report.tool_call_id,
                        report.grant["grantId"]
                            .as_str()
                            .ok_or(StoreError::EvidenceInvalid)?,
                        artifact,
                    )
                    .map_err(|_| StoreError::EvidenceInvalid)?;
                if report.plan_id.is_some_and(|id| id != pair.1.plan_id)
                    || report.result["output"]
                        .get("goalPlanId")
                        .is_some_and(|id| id != &pair.1.plan_id)
                    || report.result["output"]
                        .get("documentEpoch")
                        .is_some_and(|v| v.as_u64() != Some(pair.1.document_epoch))
                    || report.result["output"]
                        .get("goalTargetGeneration")
                        .is_some_and(|v| v != &pair.1.target_generation)
                    || report.result["output"]
                        .get("goalArtifactRef")
                        .is_some_and(|v| v != artifact)
                {
                    return Err(StoreError::EvidenceInvalid);
                }
                Some(pair)
            }
            _ => None,
        };
        let plan_id = verified
            .as_ref()
            .map(|(_, receipt)| receipt.plan_id.as_str())
            .or(report.plan_id);
        let mut saved = Vec::new();
        let mut changes = Vec::new();
        for evidence_ref in refs {
            let mut row = json!({"evidenceRef":evidence_ref,"createdAt":report.result["completedAt"],"conversationId":report.conversation_id,"toolCallId":report.tool_call_id,"capabilityId":report.capability_id,"toolName":report.tool_name});
            if let Some(plan) = plan_id {
                row["planId"] = json!(plan)
            }
            if let Some(stream) = report.stream_id {
                row["streamId"] = json!(stream)
            }
            if !artifacts.is_empty() {
                row["artifactRefs"] = json!(artifacts)
            }
            let previous = existing.remove(&evidence_ref);
            let merged = if let Some(old) = previous.as_ref() {
                merge(old.clone(), &row)?
            } else {
                row
            };
            if previous.as_ref() != Some(&merged) {
                changes.push(merged.clone());
            }
            saved.push(merged);
        }
        if !changes.is_empty() {
            let encoded = log::encode(&changes)?;
            log::append_to_limit(&file, &encoded, u64::MAX, cancel)
                .map_err(|error| error.log_storage_error("evidence", "append"))?;
        }
        Ok(saved)
    }
}
fn interactive(row: &Value) -> bool {
    row.get("interactiveInspection").is_some()
        || row["userArtifacts"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|r| r["kind"] == "interactive"))
}
fn is_repeated_host_criterion(row: &Value) -> bool {
    // Deterministic verification re-observes a criterion under a synthetic
    // origin, using a fixed key and a new checked-at time on each observation.
    row["streamId"] == "host-verifier"
        && row["toolName"] == "host_verify_criterion"
        && row["capabilityId"] == "local.verify.criterion"
}

fn merge(mut current: Value, incoming: &Value) -> Result<Value, StoreError> {
    if interactive(&current) || interactive(incoming) {
        return Err(StoreError::EvidenceUnsupported);
    }
    if current["evidenceRef"]
        .as_str()
        .is_some_and(|id| id.starts_with("tool-result://") || id.starts_with("tool-attempt://"))
        && ([
            "conversationId",
            "streamId",
            "toolCallId",
            "capabilityId",
            "toolName",
        ]
        .iter()
        .any(|key| current[*key] != incoming[*key])
            || !is_repeated_host_criterion(&current)
                && current["createdAt"] != incoming["createdAt"]
            || ["planId", "bodyPreview"].iter().any(|key| {
                current
                    .get(key)
                    .zip(incoming.get(key))
                    .is_some_and(|(a, b)| a != b)
            }))
    {
        return Err(StoreError::EvidenceInvalid);
    }
    // Same generic record merge as goal-plan-files.mjs; unknown source fields stay.
    if current.get("bodyPreview").is_none()
        && incoming.get("bodyPreview").is_some()
        && incoming["toolName"] != "goal_update_task"
    {
        current["bodyPreview"] = incoming["bodyPreview"].clone()
    }
    for key in ["planId", "conversationId", "streamId"] {
        if let Some(v) = incoming.get(key) {
            current[key] = v.clone()
        }
    }
    if current["toolName"].as_str().is_none_or(str::is_empty)
        || current["toolName"] == "goal_update_task" && incoming["toolName"] != "goal_update_task"
    {
        for key in ["toolCallId", "capabilityId", "toolName", "createdAt"] {
            if let Some(v) = incoming.get(key) {
                current[key] = v.clone()
            }
        }
    } else if incoming["toolName"] != "goal_update_task" {
        for key in ["toolCallId", "capabilityId", "toolName"] {
            if current.get(key).is_none()
                && let Some(v) = incoming.get(key)
            {
                current[key] = v.clone()
            }
        }
    }
    let mut refs = Vec::new();
    let mut seen = HashSet::new();
    for row in [&current, incoming] {
        if let Some(items) = row["artifactRefs"].as_array() {
            for item in items {
                let r = item.as_str().ok_or(StoreError::EvidenceInvalid)?;
                let r = javascript_trim(r);
                if text(r, 8192) && seen.insert(r) {
                    refs.push(json!(r))
                }
            }
        }
    }
    if !refs.is_empty() {
        current["artifactRefs"] = json!(refs)
    }
    let mut users = Vec::<Value>::new();
    for row in [&current, incoming] {
        if let Some(items) = row["userArtifacts"].as_array() {
            for artifact in items {
                if let Some(reference) = artifact["ref"].as_str() {
                    if let Some(old) = users.iter_mut().find(|r| r["ref"] == reference) {
                        *old = artifact.clone()
                    } else {
                        users.push(artifact.clone())
                    }
                }
            }
        }
    }
    if !users.is_empty() {
        current["userArtifacts"] = json!(users)
    }
    Ok(current)
}
