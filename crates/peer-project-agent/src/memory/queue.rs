//! One governance queue for new conversation material and Matter outbox deliveries.
use super::{MemoryEpisode, migration::open_memory_governance};
use crate::{ProjectError, bot_memory_scope, now_iso, parse_iso_ms};
use peer_protocol::memory::MemorySourceOrigin;
use peer_store::{
    ToolProvenance,
    memory_governance::{CandidateChannel, CandidateRecord, CandidateState},
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

fn err(e: peer_protocol::memory::MemoryErrorCode) -> ProjectError {
    ProjectError::code(e.as_str())
}

/// Evidence index rows may carry a preview or point at a committed Tool Result.
pub(super) fn evidence_quote(home: &Path, row: &Value) -> Option<String> {
    let quoted = row["bodyPreview"]["text"]
        .as_str()
        .or(row["summary"].as_str())
        .or(row["preview"].as_str())
        .or(row["outputPreview"]["preview"].as_str())
        .or(row["outputPreview"]["content"].as_str())
        .or(row["outputPreview"].as_str());
    let clean = |s: &str| {
        (!s.trim().is_empty() && super::memory_secret_reason(s).is_none())
            .then(|| s.trim().chars().take(2000).collect())
    };
    if let Some(quote) = quoted {
        return clean(quote);
    }
    let cid = row["conversationId"].as_str()?;
    let call = row["toolCallId"].as_str()?;
    let history = peer_store::ConversationStore::new(home)
        .read_committed(cid, None, 4 * 1024 * 1024)
        .ok()?
        .history;
    for msg in history.messages {
        if msg["role"] != "assistant"
            || row["streamId"]
                .as_str()
                .is_some_and(|s| msg["streamId"] != s)
        {
            continue;
        }
        for segment in msg["segments"].as_array().into_iter().flatten() {
            let result = &segment["result"];
            if segment["type"] == "tool-call"
                && segment["toolCallId"] == call
                && result["toolCallId"] == call
                && result["status"] == "success"
                && result["completedAt"] == row["createdAt"]
                && result["evidence"]["toolCallId"] == call
            {
                return result["evidence"]["summary"].as_str().and_then(clean);
            }
        }
    }
    None
}

pub(super) fn task_evidence_rows(
    home: &Path,
    workspace: &str,
    sessions: &[String],
    refs: &[String],
) -> Vec<Value> {
    if refs.is_empty() {
        return Vec::new();
    }
    let supervisor = crate::SessionSupervisor::new(home, None);
    let provenance = ToolProvenance::new(home);
    sessions
        .iter()
        .filter_map(|session| supervisor.find_plan_by_session(workspace, session))
        .filter(|plan| plan["delegationOrigin"]["workspaceId"] == workspace)
        .filter_map(|plan| provenance.list_for_plan_record(&plan, None).ok())
        .flatten()
        .filter(|row| {
            row["status"] == "success"
                && row["evidenceRef"]
                    .as_str()
                    .is_some_and(|reference| refs.iter().any(|wanted| wanted == reference))
        })
        .collect()
}

fn rebind_evidence(home: &Path, ep: &mut MemoryEpisode) -> Result<(), ProjectError> {
    let rows = task_evidence_rows(home, &ep.workspace_id, &ep.session_ids, &ep.evidence_refs);
    ep.evidence_refs.clear();
    ep.evidence_texts.clear();
    for row in rows {
        if let Some(id) = row["evidenceRef"].as_str() {
            if !ep.evidence_refs.iter().any(|reference| reference == id) {
                ep.evidence_refs.push(id.into());
            }
            if let Some(text) = evidence_quote(home, &row) {
                ep.evidence_texts.insert(id.into(), text);
            }
        }
    }
    Ok(())
}

pub(super) fn still_current(home: &Path, row: &CandidateRecord, ep: &MemoryEpisode) -> bool {
    let Ok(db) = super::proposal::existing_governance(home) else {
        return false;
    };
    if !db.candidate(&row.scope, &row.id).is_ok_and(|r| {
        r.is_some_and(|r| r.revision == row.revision && r.state == CandidateState::Queued)
    }) {
        return false;
    }
    let mut current = ep.clone();
    rebind_evidence(home, &mut current).is_ok()
        && current.evidence_refs == ep.evidence_refs
        && current.evidence_texts == ep.evidence_texts
}

pub(super) fn enqueue(
    home: &Path,
    episode: &MemoryEpisode,
    epoch: u64,
) -> Result<(), ProjectError> {
    if !matches!(
        episode.memory_source_origin,
        MemorySourceOrigin::DirectUserChat | MemorySourceOrigin::MatterDelivery
    ) {
        return Err(ProjectError::code("source_not_admitted"));
    }
    let scope = bot_memory_scope(home, &episode.workspace_id)?;
    let db = open_memory_governance(home)?;
    if db.candidate(&scope, &episode.id).map_err(err)?.is_some() {
        return Ok(());
    }
    let at = parse_iso_ms(&episode.closed_at).ok_or_else(|| ProjectError::code("invalid_date"))?;
    db.save_candidate(
        &CandidateRecord {
            scope,
            id: episode.id.clone(),
            revision: 1,
            user_key: "local-user".into(),
            preference_key: None,
            channel: CandidateChannel::Verification,
            state: CandidateState::Queued,
            payload: Some(json!({"sourceKind":"episode","episode":episode,"policyEpoch":epoch})),
            refs: vec![],
            created_ms: at,
            updated_ms: at,
        },
        &|| false,
    )
    .map_err(err)
}

pub(super) fn queued(
    home: &Path,
    ws: &str,
) -> Result<Option<(CandidateRecord, MemoryEpisode)>, ProjectError> {
    Ok(pending(home, ws, 1)?.into_iter().next())
}

pub(super) fn pending(
    home: &Path,
    ws: &str,
    limit: usize,
) -> Result<Vec<(CandidateRecord, MemoryEpisode)>, ProjectError> {
    let db = open_memory_governance(home)?;
    let mut rows = pending_in(&db, home, ws, limit)?;
    for (_, episode) in &mut rows {
        rebind_evidence(home, episode)?;
    }
    Ok(rows)
}

pub(super) fn pending_in(
    db: &peer_store::memory_governance::MemoryGovernance,
    home: &Path,
    ws: &str,
    limit: usize,
) -> Result<Vec<(CandidateRecord, MemoryEpisode)>, ProjectError> {
    let scope = bot_memory_scope(home, ws)?;
    let mut entries = Vec::new();
    for id in db.verification_queue(&scope, 256).map_err(err)? {
        let Some(record) = db.candidate(&scope, &id).map_err(err)? else {
            continue;
        };
        if record.channel != CandidateChannel::Verification
            || record.state != CandidateState::Queued
        {
            continue;
        }
        let Some(payload) = record.payload.as_ref() else {
            continue;
        };
        let episode = match payload["sourceKind"].as_str() {
            Some("episode") => {
                let Ok(ep) = serde_json::from_value::<MemoryEpisode>(payload["episode"].clone())
                else {
                    continue;
                };
                if ep.workspace_id != ws
                    || !matches!(
                        ep.memory_source_origin,
                        MemorySourceOrigin::DirectUserChat | MemorySourceOrigin::MatterDelivery
                    )
                {
                    continue;
                }
                ep
            }
            Some("matter_delivery") if payload["trust"] == "verified" => {
                let refs: Vec<String> =
                    serde_json::from_value(payload["evidenceRefs"].clone()).unwrap_or_default();
                let session = payload["sessionId"].as_str();
                let summary = payload["summary"].as_str().unwrap_or_default().to_owned();
                let at = crate::format_iso(
                    time::OffsetDateTime::from_unix_timestamp_nanos(
                        i128::from(record.created_ms) * 1_000_000,
                    )
                    .map_err(|_| ProjectError::code("invalid_date"))?,
                )
                .unwrap_or_default();
                MemoryEpisode {
                    memory_source_origin: MemorySourceOrigin::MatterDelivery,
                    id: id.clone(),
                    workspace_id: ws.into(),
                    anchor_message_id: id.clone(),
                    dispositions: vec![],
                    summary: summary.clone(),
                    opened_at: at.clone(),
                    closed_at: at,
                    trigger: "matter_delivery".into(),
                    session_ids: session.into_iter().map(String::from).collect(),
                    evidence_refs: refs,
                    evidence_texts: BTreeMap::new(),
                    texts: vec![summary],
                    untrusted: false,
                    fingerprint: id.clone(),
                    extracted: false,
                    project_only: true,
                }
            }
            _ => continue,
        };
        entries.push((record, episode));
        if entries.len() >= limit {
            break;
        }
    }
    Ok(entries)
}

pub(super) fn finish(
    home: &Path,
    mut record: CandidateRecord,
    decisions: &[Value],
) -> Result<(), ProjectError> {
    let db = open_memory_governance(home)?;
    record.revision += 1;
    record.state = CandidateState::Accepted;
    record.updated_ms = parse_iso_ms(&now_iso())
        .unwrap_or(record.updated_ms)
        .max(record.updated_ms);
    record.payload = Some(json!({"decisions":decisions}));
    db.save_candidate(&record, &|| false).map_err(err)
}

pub(super) fn discard(home: &Path, mut r: CandidateRecord) -> Result<(), ProjectError> {
    r.state = CandidateState::Invalid;
    r.revision += 1;
    r.payload = None;
    open_memory_governance(home)?
        .save_candidate(&r, &|| false)
        .map_err(err)
}
