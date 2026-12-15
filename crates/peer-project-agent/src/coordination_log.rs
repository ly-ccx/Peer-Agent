//! Bounded ADR 143 projection for the Bot tool and local RPC clients.
use crate::{
    BotProfile, BotProfileStore, ProjectError, SessionSupervisor, is_valid_workspace_id,
    obligation::CoordinationBuckets,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use peer_protocol::{
    CoordinationArtifactRef, CoordinationExchangeItem, CoordinationLogPage, CoordinationLogQuery,
};
use peer_runtime::parent_coordination::{
    coordination_payload_sensitive, journal::digest, validate_coordination_artifact,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashMap, path::Path};

const OUT_OF_SCOPE: &str = "out_of_scope";
const CURSOR: &str = "coordination_cursor_invalid";

type CoordinationProjection = (CoordinationBuckets, Option<String>);

pub(crate) fn coordination_head(home: &Path, workspace: &str) -> Option<Value> {
    let path = home
        .join("project-runtime")
        .join(workspace)
        .join("coordination-v2/head.json");
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

pub(crate) fn coordination_erasure_pending(home: &Path, workspace: &str) -> bool {
    let path = home
        .join("project-runtime")
        .join(workspace)
        .join(peer_store::CoordinationStore::ERASURE_INTENT);
    !matches!(std::fs::symlink_metadata(path), Err(err) if err.kind() == std::io::ErrorKind::NotFound)
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Cursor {
    version: u32,
    scope: String,
    through: u64,
    before: u64,
}

fn ordinal(value: &Value) -> u64 {
    value
        .as_str()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0)
}

fn authorized_profile(home: &Path, workspace: &str) -> Result<BotProfile, ProjectError> {
    if !is_valid_workspace_id(workspace) {
        return Err(ProjectError::code(OUT_OF_SCOPE));
    }
    BotProfileStore::new(home)
        .read(workspace)
        .filter(BotProfile::is_active)
        .ok_or_else(|| ProjectError::code(OUT_OF_SCOPE))
}

fn workspace(plan: &Value) -> Option<&Path> {
    plan["deliveryBinding"]["worktreePath"]
        .as_str()
        .or_else(|| plan["targetWorkspacePath"].as_str())
        .or_else(|| plan["originWorkspacePath"].as_str())
        .map(Path::new)
}

fn retain_refs(home: &Path, plan: &Value, refs: &mut Vec<CoordinationArtifactRef>) {
    refs.retain(|reference| {
        let Some(path) = workspace(plan) else {
            return false;
        };
        let Some(conversation) = plan["delegationOrigin"]["workerConversationId"].as_str() else {
            return false;
        };
        validate_coordination_artifact(
            reference,
            path,
            home,
            conversation,
            "local.delegation.get_session",
        )
        .is_ok()
    });
}

pub(crate) fn safe_coordination_row(home: &Path, plan: &Value, row: &Value) -> Value {
    let mut row = row.clone();
    for field in [
        "payload",
        "recentQuestions",
        "userDecisionReceipt",
        "parentAnswer",
        "parentRationale",
        "decisionCard",
    ] {
        if coordination_payload_sensitive(&row[field]) {
            row[field] = json!({"unavailable":true});
        }
    }
    if let Some(refs) = row["payload"].get_mut("artifactRefs") {
        let mut parsed: Vec<CoordinationArtifactRef> =
            serde_json::from_value(refs.clone()).unwrap_or_default();
        retain_refs(home, plan, &mut parsed);
        *refs = json!(parsed);
    }
    row
}

fn parse_cursor(value: &str, scope: &str, latest: u64) -> Result<Cursor, ProjectError> {
    let invalid = || ProjectError::code(CURSOR);
    if value.len() > 400 {
        return Err(invalid());
    }
    let (raw, hash) = value.rsplit_once('.').ok_or_else(invalid)?;
    if digest(&json!([scope, raw])) != hash {
        return Err(invalid());
    }
    let bytes = URL_SAFE_NO_PAD.decode(raw).map_err(|_| invalid())?;
    let cursor: Cursor = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if cursor.version != peer_protocol::PARENT_COORDINATION_VERSION
        || cursor.scope != scope
        || cursor.before == 0
        || cursor.before > cursor.through
        || cursor.through > latest
    {
        return Err(invalid());
    }
    Ok(cursor)
}

fn encode_cursor(scope: String, through: u64, before: u64) -> String {
    let cursor = Cursor {
        version: peer_protocol::PARENT_COORDINATION_VERSION,
        scope,
        through,
        before,
    };
    let raw = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&cursor).expect("cursor serialization"));
    let checksum = digest(&json!([cursor.scope, raw]));
    format!("{raw}.{checksum}")
}

pub(crate) fn canonical_projection(
    home: &Path,
    ws: &str,
    buckets: &[&str],
) -> Result<CoordinationBuckets, ProjectError> {
    Ok(canonical_projection_with_generation(home, ws, buckets)?.0)
}

fn canonical_projection_with_generation(
    home: &Path,
    ws: &str,
    buckets: &[&str],
) -> Result<CoordinationProjection, ProjectError> {
    if coordination_erasure_pending(home, ws) {
        return Err(ProjectError::code("coordination_read_recovering"));
    }
    let path = home
        .join("project-runtime")
        .join(ws)
        .join("coordination-v2/head.json");
    let first = std::fs::read(&path).ok();
    let snapshot = crate::read_coordination_snapshot_readonly(home, ws, buckets)?;
    let second = std::fs::read(&path).ok();
    if first != second || coordination_erasure_pending(home, ws) {
        return Err(ProjectError::code("coordination_read_recovering"));
    }
    let mut generation = None;
    if let Some(head) = second {
        let head: Value = serde_json::from_slice(&head)
            .map_err(|_| ProjectError::code("coordination_read_recovering"))?;
        if head["minimumWriterVersion"].as_u64().unwrap_or(0)
            >= peer_protocol::PARENT_COORDINATION_WRITER_FLOOR
            && !crate::coordination_bridge::read_model_matches_head(home, ws, &head)
        {
            return Err(ProjectError::code("coordination_read_recovering"));
        }
        generation = head["generation"].as_str().map(str::to_owned);
    }
    Ok((snapshot, generation))
}

pub(crate) fn current_request<'a>(
    plan: &Value,
    buckets: Option<&'a crate::obligation::CoordinationBuckets>,
) -> Option<&'a Value> {
    let origin = &plan["delegationOrigin"];
    if matches!(
        plan["status"].as_str(),
        Some("cancelled" | "completed" | "failed")
    ) || origin["supersededBy"].is_string()
        || origin["cancellation"].is_object()
        || origin["takeover"].is_object()
        || matches!(
            plan["runner"]["blockedReason"].as_str(),
            Some(
                "execution_outcome_unknown"
                    | "cancelled_outcome_unknown"
                    | "coordination_reconciliation_required"
            )
        )
    {
        return None;
    }
    buckets?
        .get("agentRequests")?
        .values()
        .filter(|row| {
            row["binding"].is_object()
                && row["planId"] == plan["planId"]
                && row["workspaceId"] == origin["workspaceId"]
                && row["sessionId"] == origin["sessionId"]
                && row["parentConversationId"] == origin["parentConversationId"]
                && row["workerConversationId"] == origin["workerConversationId"]
                && row["executionEpoch"] == origin["executionGeneration"]
                && row["followUpEpoch"].as_u64()
                    == Some(origin["followUpEpoch"].as_u64().unwrap_or(0))
                && row["matterId"] == origin["matterId"]
                && row["binding"]["targetConversationId"] == origin["matterThreadConversationId"]
        })
        .max_by_key(|row| ordinal(&row["seq"]))
}

pub(crate) fn project_parent_wait<'a>(
    plan: &'a Value,
    row: Option<&Value>,
) -> std::borrow::Cow<'a, Value> {
    use std::borrow::Cow;
    let Some(row) = row else {
        return Cow::Borrowed(plan);
    };
    let reason = match row["workerDisposition"].as_str() {
        Some("waiting_agent") => "waiting_parent_agent",
        Some("waiting_user") => "parent_escalated_decision",
        Some("parent_decision_pending_delivery") => "parent_decision_pending_delivery",
        Some("answer_pending")
            if plan["delegationOrigin"]["coordinationRequestRevision"] != row["revision"] =>
        {
            "parent_decision_pending_delivery"
        }
        _ => return Cow::Borrowed(plan),
    };
    let user = reason == "parent_escalated_decision";
    let mut projected = plan.clone();
    projected["runner"]["status"] = json!(if user { "waiting_user" } else { "blocked" });
    projected["runner"]["blockedReason"] = json!(reason);
    projected["runner"]["waitingOnUser"] = json!(user);
    projected["delegationOrigin"]["agentWaitMessageId"] = row["requestId"].clone();
    Cow::Owned(projected)
}

pub fn coordination_log(
    home: &Path,
    query: &CoordinationLogQuery,
) -> Result<CoordinationLogPage, ProjectError> {
    read_coordination_log(home, query, canonical_projection_with_generation)
}

pub(crate) fn published_matter_coordination_log(
    home: &Path,
    query: &CoordinationLogQuery,
) -> Result<CoordinationLogPage, ProjectError> {
    read_coordination_log(home, query, published_matter_snapshot)
}

fn published_matter_snapshot(
    home: &Path,
    workspace: &str,
    buckets: &[&str],
) -> Result<CoordinationProjection, ProjectError> {
    let head = coordination_head(home, workspace)
        .ok_or_else(|| ProjectError::code("coordination_read_recovering"))?;
    let generation = head["generation"]
        .as_str()
        .ok_or_else(|| ProjectError::code("coordination_read_recovering"))?;
    // Matter activity presents already-admitted source records. The last
    // published snapshot can supply them while the next revision is indexed.
    // Only a snapshot from the current journal generation is admissible.
    let state = crate::obligation::read_published_coordination_snapshot(
        home, workspace, buckets, generation,
    )?;
    if coordination_erasure_pending(home, workspace)
        || coordination_head(home, workspace)
            .and_then(|head| head["generation"].as_str().map(str::to_owned))
            .as_deref()
            != Some(generation)
    {
        return Err(ProjectError::code("coordination_read_recovering"));
    }
    Ok((state, Some(generation.to_owned())))
}

fn authorized_plans(
    supervisor: &SessionSupervisor,
    profile: &BotProfile,
    conversations: &peer_store::ConversationStore,
    workspace: &str,
    matches: impl Fn(&str, Option<&str>) -> bool,
) -> Result<HashMap<String, std::sync::Arc<Value>>, ProjectError> {
    let mut plans = HashMap::new();
    for summary in supervisor.projected_delegated_summaries().iter() {
        if summary.workspace_id != workspace
            || !matches(&summary.session_id, summary.matter_id.as_deref())
        {
            continue;
        }
        let Ok(plan) = supervisor.read_projection_plan(&summary.plan_id) else {
            continue;
        };
        let origin = &plan["delegationOrigin"];
        let Some(id) = origin["sessionId"].as_str() else {
            continue;
        };
        if origin["workspaceId"] == workspace
            && matches(id, origin["matterId"].as_str())
            && crate::runtime_binding::authorized_main_conversation(
                conversations,
                profile,
                origin["parentConversationId"].as_str().unwrap_or_default(),
            )?
        {
            plans.insert(id.to_owned(), plan);
        }
    }
    Ok(plans)
}

// Admission consumes identities only. Never retain an authorized snapshot across passes.
pub(crate) fn activity_snapshot(
    home: &Path,
    supervisor: &SessionSupervisor,
    ws: &str,
    targets: &std::collections::HashSet<&str>,
) -> Result<HashMap<String, Vec<CoordinationExchangeItem>>, ProjectError> {
    let profile = authorized_profile(home, ws)?;
    profile
        .agent_conversation_id
        .as_ref()
        .ok_or_else(|| ProjectError::code(OUT_OF_SCOPE))?;
    let scope = crate::bot_memory_scope(home, ws).map_err(|_| ProjectError::code(OUT_OF_SCOPE))?;
    let recovering = || ProjectError::code("coordination_read_recovering");
    let epoch = || {
        peer_store::memory_governance::MemoryGovernance::existing_revocation_epoch(home, &scope)
            .map_err(|_| recovering())
    };
    let before = epoch()?;
    let (state, generation) =
        canonical_projection_with_generation(home, ws, &["parentCoordination"])?;
    let bucket = state.get("parentCoordination").ok_or_else(recovering)?;
    let latest = bucket.get("highWatermark").map_or(0, ordinal);
    let rows: Vec<_> = bucket
        .get("items")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|items| items.values())
        .filter_map(|row| {
            let matter = row["matterId"].as_str()?;
            let session = row["sessionId"].as_str()?;
            (targets.contains(matter) && (1..=latest).contains(&ordinal(&row["seq"])))
                .then_some((matter, session, row))
        })
        .collect();
    if rows.is_empty() {
        return Ok(HashMap::new());
    }
    let sessions: std::collections::HashSet<_> = rows.iter().map(|(_, s, _)| *s).collect();
    let plans = authorized_plans(
        supervisor,
        &profile,
        &peer_store::ConversationStore::new(home),
        ws,
        |session, matter| sessions.contains(session) && matter.is_some_and(|m| targets.contains(m)),
    )?;
    let mut grouped: HashMap<String, Vec<CoordinationExchangeItem>> = HashMap::new();
    for (matter, session, row) in rows {
        if plans
            .get(session)
            .is_some_and(|p| p["delegationOrigin"]["matterId"] == matter)
        {
            grouped
                .entry(matter.to_owned())
                .or_default()
                .push(serde_json::from_value(row.clone()).map_err(|_| recovering())?);
        }
    }
    for items in grouped.values_mut() {
        items.sort_unstable_by_key(|item| item.seq.parse::<u64>().unwrap_or_default());
    }
    if before != epoch()?
        || coordination_erasure_pending(home, ws)
        || generation
            != coordination_head(home, ws)
                .and_then(|head| head["generation"].as_str().map(str::to_owned))
    {
        return Err(recovering());
    }
    Ok(grouped)
}

// Standalone tool and RPC calls do not have a host handle. Keep only the
// latest home's reader, never an authorization or a coordination projection.
fn log_supervisor(home: &Path) -> std::sync::Arc<SessionSupervisor> {
    use std::sync::{Arc, Mutex};
    static READER: Mutex<Option<(std::path::PathBuf, Arc<SessionSupervisor>)>> = Mutex::new(None);
    let mut slot = READER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((path, reader)) = slot.as_ref()
        && path == home
    {
        return reader.clone();
    }
    let reader = Arc::new(SessionSupervisor::new(home, None));
    *slot = Some((home.to_owned(), reader.clone()));
    reader
}

fn read_coordination_log(
    home: &Path,
    query: &CoordinationLogQuery,
    snapshot: fn(&Path, &str, &[&str]) -> Result<CoordinationProjection, ProjectError>,
) -> Result<CoordinationLogPage, ProjectError> {
    let profile = authorized_profile(home, &query.workspace_id)?;
    let conversations = peer_store::ConversationStore::new(home);
    let parent = profile
        .agent_conversation_id
        .as_deref()
        .ok_or_else(|| ProjectError::code(OUT_OF_SCOPE))?;
    let limit = query.limit.unwrap_or(20);
    if !(1..=50).contains(&limit)
        || query.session_id.is_some() == query.matter_id.is_some()
        || (query.matter_id.is_some() && query.follow_up_epoch.is_some())
    {
        return Err(ProjectError::code("coordination_query_invalid"));
    }
    let supervisor = log_supervisor(home);
    let plans = authorized_plans(
        &supervisor,
        &profile,
        &conversations,
        &query.workspace_id,
        |id, matter| {
            query
                .session_id
                .as_deref()
                .is_none_or(|session| session == id)
                && query.matter_id.as_deref().is_none_or(|m| Some(m) == matter)
        },
    )?;
    if plans.is_empty() {
        return Err(ProjectError::code(OUT_OF_SCOPE));
    }
    let memory_scope = crate::bot_memory_scope(home, &query.workspace_id)
        .map_err(|_| ProjectError::code(OUT_OF_SCOPE))?;
    let memory_epoch = || {
        peer_store::memory_governance::MemoryGovernance::existing_revocation_epoch(
            home,
            &memory_scope,
        )
        .map_err(|_| ProjectError::code("coordination_read_recovering"))
    };
    let revocation = memory_epoch()?;
    let (state, generation) = snapshot(home, &query.workspace_id, &["parentCoordination"])?;
    let bucket = state
        .get("parentCoordination")
        .ok_or_else(|| ProjectError::code("coordination_read_recovering"))?;
    let latest = bucket.get("highWatermark").map_or(0, ordinal);
    let policy = peer_store::PolicyStore::new(home)
        .read_existing(&query.workspace_id)
        .ok();
    let scope = digest(&json!([
        query.workspace_id,
        parent,
        query.session_id,
        query.matter_id,
        query.follow_up_epoch,
        generation,
        revocation,
        policy.map(|p| p.revision),
    ]));
    let cursor = query
        .before_cursor
        .as_deref()
        .map(|value| parse_cursor(value, &scope, latest))
        .transpose()?;
    let watermark = cursor.as_ref().map_or(latest, |c| c.through);
    let mut candidates: Vec<_> = bucket
        .get("items")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|m| m.values())
        .filter_map(|value| {
            let seq = ordinal(&value["seq"]);
            let plan = plans.get(value["sessionId"].as_str()?)?;
            if seq == 0
                || seq > watermark
                || cursor.as_ref().is_some_and(|c| seq >= c.before)
                || query
                    .follow_up_epoch
                    .is_some_and(|epoch| value["followUpEpoch"] != epoch)
                || query
                    .matter_id
                    .as_deref()
                    .is_some_and(|matter| value["matterId"] != matter)
            {
                return None;
            }
            Some((seq, value, plan))
        })
        .collect();
    candidates.sort_unstable_by_key(|(seq, _, _)| std::cmp::Reverse(*seq));
    let more = candidates.len() > usize::from(limit);
    candidates.truncate(usize::from(limit));
    let next_cursor = if more {
        candidates
            .last()
            .map(|(seq, _, _)| encode_cursor(scope, watermark, *seq))
    } else {
        None
    };
    let mut items = Vec::with_capacity(candidates.len());
    for (_, value, plan) in candidates.into_iter().rev() {
        let mut item: CoordinationExchangeItem = serde_json::from_value(value.clone())
            .map_err(|_| ProjectError::code("coordination_read_recovering"))?;
        if coordination_payload_sensitive(value) {
            item.summary = "[Content unavailable]".into();
            item.detail = None;
            item.options.clear();
            item.artifact_refs.clear();
        } else {
            retain_refs(home, plan, &mut item.artifact_refs);
        }
        items.push(item);
    }
    if revocation != memory_epoch()?
        || coordination_erasure_pending(home, &query.workspace_id)
        || generation
            != coordination_head(home, &query.workspace_id)
                .and_then(|head| head["generation"].as_str().map(str::to_owned))
    {
        return Err(ProjectError::code("coordination_read_recovering"));
    }
    Ok(CoordinationLogPage {
        items,
        next_cursor,
        high_watermark: watermark.to_string(),
    })
}

pub(crate) fn coordination_item(
    home: &Path,
    workspace: &str,
    parent: &str,
    plan: &Value,
    request_id: Option<&str>,
    notice_id: Option<&str>,
) -> Result<Value, ProjectError> {
    let profile = authorized_profile(home, workspace)?;
    let origin = &plan["delegationOrigin"];
    if origin["workspaceId"] != workspace
        || !crate::runtime_binding::authorized_main_conversation(
            &peer_store::ConversationStore::new(home),
            &profile,
            origin["parentConversationId"].as_str().unwrap_or_default(),
        )?
        || origin["matterThreadConversationId"]
            .as_str()
            .or_else(|| origin["parentConversationId"].as_str())
            != Some(parent)
    {
        return Err(ProjectError::code(OUT_OF_SCOPE));
    }
    let (bucket, id) = match (request_id, notice_id) {
        (Some(id), None) => ("agentRequests", id),
        (None, Some(id)) => ("agentMessages", id),
        _ => return Err(ProjectError::code("coordination_query_invalid")),
    };
    let state = canonical_projection(home, workspace, &[bucket])?;
    let row = state
        .get(bucket)
        .and_then(|m| m.get(id))
        .ok_or_else(|| ProjectError::code(OUT_OF_SCOPE))?;
    if row["binding"].is_null()
        || row["parentConversationId"] != origin["parentConversationId"]
        || row["binding"]["targetConversationId"] != origin["matterThreadConversationId"]
        || row["sessionId"] != origin["sessionId"]
        || row["workspaceId"] != workspace
        || row["matterId"] != origin["matterId"]
    {
        return Err(ProjectError::code(OUT_OF_SCOPE));
    }
    Ok(safe_coordination_row(home, plan, row))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cursor_is_scoped_and_preserves_unsigned_watermarks() {
        let cursor = encode_cursor("scope".into(), u64::MAX, u64::MAX - 1);
        let decoded = parse_cursor(&cursor, "scope", u64::MAX).unwrap();
        assert_eq!(decoded.through, u64::MAX);
        assert_eq!(decoded.before, u64::MAX - 1);
        assert!(parse_cursor(&cursor, "other", u64::MAX).is_err());
        assert!(parse_cursor(&cursor, "scope", u64::MAX - 1).is_err());
    }
}
