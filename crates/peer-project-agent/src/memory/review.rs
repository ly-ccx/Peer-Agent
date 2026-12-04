//! User decisions on inferred preferences. All callers enter with the policy gate held.
use super::{
    MemoryEpisode, migration::open_memory_governance, policy::EffectiveMemoryPolicy, proposal,
};
use crate::{ProjectError, bot_memory_scope, now_iso, parse_iso_ms};
use peer_protocol::memory::{MemoryErrorCode, MemoryRef, MemoryScopeKey};
use peer_store::memory_governance::{
    CandidateChannel, CandidateRecord, CandidateState, PreferenceSuppression,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

fn err(code: MemoryErrorCode) -> ProjectError {
    ProjectError::code(code.as_str())
}
fn day(ms: i64) -> Result<time::Date, ProjectError> {
    let local = chrono::DateTime::from_timestamp_millis(ms)
        .ok_or_else(|| ProjectError::code("invalid_date"))?
        .with_timezone(&chrono::Local);
    time::Date::parse(
        &local.date_naive().to_string(),
        &time::format_description::well_known::Iso8601::DATE,
    )
    .map_err(|_| ProjectError::code("invalid_date"))
}
fn current_ms() -> i64 {
    parse_iso_ms(&now_iso()).unwrap_or_default()
}

fn preference_key(text: &str) -> String {
    crate::sha256_hex(
        text.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
            .as_bytes(),
    )
}

/// Project Bots can submit a cross-scope suggestion, but only the local user's
/// scoped decision below can create the global record.
pub(super) fn suggest_global(
    home: &Path,
    policy: &EffectiveMemoryPolicy,
    anchor: &str,
    text: &str,
    kind: &str,
) -> Result<Value, ProjectError> {
    let scope = bot_memory_scope(home, &policy.workspace_id)?;
    if scope.workspace_id().is_none() {
        return Err(ProjectError::code("invalid_scope"));
    }
    let key = preference_key(text);
    let id = format!("promotion-{key}");
    let db = open_memory_governance(home)?;
    let now = current_ms();
    if db
        .preference_is_suppressed("local-user", &key, day(now)?)
        .map_err(err)?
    {
        return Err(ProjectError::code("suppressed"));
    }
    let prior = db.candidate(&scope, &id).map_err(err)?;
    if let Some(r) = &prior
        && matches!(r.state, CandidateState::Pending | CandidateState::Accepted)
    {
        return Ok(json!({"ok":true,"candidateId":id,"state":r.state}));
    }
    let record = CandidateRecord {
        scope,
        id: id.clone(),
        user_key: "local-user".into(),
        preference_key: Some(key),
        channel: CandidateChannel::Preference,
        state: CandidateState::Pending,
        revision: prior.as_ref().map_or(1, |r| r.revision + 1),
        created_ms: prior.as_ref().map_or(now, |r| r.created_ms),
        updated_ms: now,
        payload: Some(
            json!({"sourceKind":"explicit_promotion","anchor":anchor,"text":text,"globalKind":kind}),
        ),
        refs: vec![],
    };
    db.save_candidate(&record, &|| false).map_err(err)?;
    Ok(json!({"ok":true,"candidateId":id,"state":"pending"}))
}

pub(super) fn observe(
    home: &Path,
    ws: &str,
    ep: &MemoryEpisode,
    text: &str,
) -> Result<(), ProjectError> {
    if ep.memory_source_origin != peer_protocol::memory::MemorySourceOrigin::DirectUserChat
        || ep.untrusted
        || ep.project_only
        || !proposal::durable(text)
        || super::memory_secret_reason(text).is_some()
    {
        return Ok(());
    }
    let Some(context) = ep.session_ids.first() else {
        return Ok(());
    };
    let scope = bot_memory_scope(home, ws)?;
    let now = current_ms();
    let observed = parse_iso_ms(&ep.closed_at).ok_or_else(|| ProjectError::code("invalid_date"))?;
    let key = preference_key(text);
    let id = format!("pref-{key}");
    let db = open_memory_governance(home)?;
    if db
        .preference_is_suppressed("local-user", &key, day(now)?)
        .map_err(err)?
        || db
            .preference_is_suppressed("local-user", &key, day(observed)?)
            .map_err(err)?
    {
        return Ok(());
    }
    let prior = db.candidate(&scope, &id).map_err(err)?;
    if prior.as_ref().is_some_and(|r| {
        r.state == CandidateState::Accepted
            || r.state == CandidateState::Rejected && r.updated_ms >= observed
    }) {
        return Ok(());
    }
    let mut observations: BTreeMap<String, String> = prior
        .as_ref()
        .filter(|r| r.state != CandidateState::Rejected)
        .and_then(|r| serde_json::from_value(r.payload.as_ref()?["observations"].clone()).ok())
        .unwrap_or_default();
    if observations.len() >= 32
        || observations
            .insert(context.clone(), day(observed)?.to_string())
            .is_some()
    {
        return Ok(());
    }
    let eligible = observations.len() >= 3
        && observations
            .values()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            >= 2;
    db.save_candidate(&CandidateRecord{scope,id,user_key:"local-user".into(),preference_key:Some(key),channel:CandidateChannel::Preference,state:if eligible{CandidateState::Pending}else{CandidateState::Paused},revision:prior.as_ref().map_or(1,|r|r.revision+1),created_ms:prior.as_ref().map_or(now,|r|r.created_ms),updated_ms:now,payload:Some(json!({"sourceKind":"preference_observations","text":text,"observations":observations})),refs:vec![]},&||false).map_err(err)
}

pub fn list(home: &Path, policy: &EffectiveMemoryPolicy) -> Result<Value, ProjectError> {
    if !proposal::available(policy) {
        return Err(ProjectError::code("memory_disabled"));
    }
    let scope = bot_memory_scope(home, &policy.workspace_id)?;
    let db = open_memory_governance(home)?;
    let today = day(current_ms())?;
    let mut rows = Vec::new();
    for id in db
        .candidate_ids(&scope, CandidateState::Pending, 128)
        .map_err(err)?
    {
        let Some(r) = db.candidate(&scope, &id).map_err(err)? else {
            continue;
        };
        if let Some(p) = r.payload.as_ref()
            && p["sourceKind"] == "consolidation"
            && matches!(p["action"].as_str(), Some("stale" | "merge"))
            && !r.refs.is_empty()
            && r.refs.iter().all(|reference| reference.scope_key == scope)
        {
            let ids = r
                .refs
                .iter()
                .map(|reference| reference.id.as_str())
                .collect::<Vec<_>>();
            rows.push(
                json!({"id":id,"revision":r.revision,"action":p["action"],"text":ids.join(", ")}),
            );
            continue;
        }
        let Some(key) = &r.preference_key else {
            continue;
        };
        if r.state != CandidateState::Pending
            || db
                .preference_is_suppressed(&r.user_key, key, today)
                .map_err(err)?
        {
            continue;
        }
        if let Some(p) = r.payload
            && matches!(
                p["sourceKind"].as_str(),
                Some("preference_observations" | "explicit_promotion")
            )
        {
            rows.push(json!({"id":id,"revision":r.revision,"text":p["text"]}));
        }
    }
    Ok(json!({"ok":true,"candidates":rows}))
}

pub fn resolve(
    home: &Path,
    path: &Path,
    policy: &EffectiveMemoryPolicy,
    params: &Value,
) -> Result<Value, ProjectError> {
    if !proposal::available(policy) {
        return Err(ProjectError::code("memory_disabled"));
    }
    let id = params["id"]
        .as_str()
        .ok_or_else(|| ProjectError::code("invalid_input"))?;
    let scope = bot_memory_scope(home, &policy.workspace_id)?;
    let db = open_memory_governance(home)?;
    let mut r = db
        .candidate(&scope, id)
        .map_err(err)?
        .ok_or_else(|| ProjectError::code("not_found"))?;
    let payload = r
        .payload
        .as_ref()
        .ok_or_else(|| ProjectError::code("not_eligible"))?;
    if payload["sourceKind"] == "consolidation" {
        if r.state != CandidateState::Pending
            || params["revision"].as_u64() != Some(r.revision)
            || params["choice"] != "ignore"
        {
            return Err(ProjectError::code("revision_conflict"));
        }
        r.state = CandidateState::Rejected;
        r.revision += 1;
        r.updated_ms = current_ms();
        db.save_candidate(&r, &|| false).map_err(err)?;
        return Ok(json!({"ok":true,"revision":r.revision}));
    }
    if r.state != CandidateState::Pending
        || params["revision"].as_u64() != Some(r.revision)
        || !matches!(
            payload["sourceKind"].as_str(),
            Some("preference_observations" | "explicit_promotion")
        )
    {
        return Err(ProjectError::code("revision_conflict"));
    }
    let text = payload["text"]
        .as_str()
        .ok_or_else(|| ProjectError::code("invalid_input"))?;
    let key = r
        .preference_key
        .as_ref()
        .ok_or_else(|| ProjectError::code("not_eligible"))?;
    let now = current_ms();
    let today = day(now)?;
    let operation = format!(
        "review-{}",
        crate::sha256_json(&json!([scope, id, r.revision]))
    );
    let choice = params["choice"].as_str();
    if choice == Some("ignore") {
        if !db
            .preference_is_suppressed(&r.user_key, key, today)
            .map_err(err)?
        {
            db.suppress_preference(
                &PreferenceSuppression {
                    user_key: r.user_key.clone(),
                    preference_key: key.clone(),
                    rejected_day: today,
                    candidate_revision: r.revision,
                    operation_id: operation,
                },
                &|| false,
            )
            .map_err(err)?;
        }
        r.state = CandidateState::Rejected;
    } else {
        if db
            .preference_is_suppressed(&r.user_key, key, today)
            .map_err(err)?
        {
            return Err(ProjectError::code("suppressed"));
        }
        let target = match choice {
            Some("project") if scope.workspace_id().is_some() => scope,
            Some("global") => MemoryScopeKey::global(),
            _ => return Err(ProjectError::code("invalid_scope")),
        };
        let kind = if target.workspace_id().is_none() {
            payload["globalKind"]
                .as_str()
                .filter(|k| {
                    matches!(
                        *k,
                        "user_preference" | "cross_project_rule" | "user_profile"
                    )
                })
                .unwrap_or("user_preference")
        } else {
            "project_preference"
        };
        let confirmed_request = format!("Remember this across projects: {text}");
        let output = proposal::commit(
            home,
            path,
            policy,
            &operation,
            &confirmed_request,
            &json!({"text":text,"kind":kind}),
            target,
        )?;
        r.payload = Some(json!({"learned":output["learned"]}));
        r.state = CandidateState::Accepted;
    }
    r.revision += 1;
    r.updated_ms = now;
    db.save_candidate(&r, &|| false).map_err(err)?;
    Ok(json!({"ok":true,"revision":r.revision}))
}

pub fn check_learned(
    home: &Path,
    path: &Path,
    policy: &EffectiveMemoryPolicy,
    params: &Value,
) -> Result<MemoryRef, ProjectError> {
    if !proposal::available(policy) {
        return Err(ProjectError::code("memory_disabled"));
    }
    let reference: MemoryRef = serde_json::from_value(params["reference"].clone())
        .map_err(|_| ProjectError::code("invalid_input"))?;
    let owner = bot_memory_scope(home, &policy.workspace_id)?;
    if owner != reference.scope_key {
        return Err(ProjectError::code("invalid_scope"));
    }
    let db = open_memory_governance(home)?;
    if !db
        .was_learned(
            &reference,
            params["turnId"]
                .as_str()
                .ok_or_else(|| ProjectError::code("invalid_input"))?,
        )
        .map_err(err)?
    {
        return Err(ProjectError::code("not_found"));
    }
    if db.is_revoked(&reference).map_err(err)?
        || db.is_purged(&owner, &reference.id).map_err(err)?
    {
        return Err(ProjectError::code("revoked"));
    }
    if !proposal::refs_current(
        home,
        &policy.workspace_id,
        path,
        std::slice::from_ref(&reference),
    ) {
        return Err(ProjectError::code("revision_conflict"));
    }
    Ok(reference)
}

fn preference_text(
    home: &Path,
    path: &Path,
    policy: &EffectiveMemoryPolicy,
    r: &MemoryRef,
) -> Result<Option<String>, ProjectError> {
    if r.scope_key.workspace_id().is_none() {
        return Ok(None);
    }
    if policy.allows_legacy_read() {
        return Ok(super::MemoryStore::new(home)
            .get(Some(&policy.workspace_id), &r.id)
            .filter(|m| m.kind == "project_preference")
            .map(|m| m.text));
    }
    let db = proposal::existing_governance(home)?;
    let source = peer_store::memory_markdown::MemoryMarkdown::open(
        home,
        r.scope_key.clone(),
        Some(path),
        &db,
    )
    .map_err(err)?;
    let doc = source
        .read_topic(&r.id, Some(&r.revision), current_ms())
        .map_err(|e| err(e.code))?;
    Ok(
        (doc.metadata.kind == peer_protocol::memory::MemoryKind::ProjectPreference)
            .then(|| doc.body().to_owned()),
    )
}

pub fn learned_receipt(
    home: &Path,
    path: &Path,
    policy: &EffectiveMemoryPolicy,
    params: &Value,
) -> Result<Value, ProjectError> {
    let r = check_learned(home, path, policy, params)?;
    Ok(json!({"ok":true,"canPromote":preference_text(home,path,policy,&r)?.is_some()}))
}

/// An explicit scope choice first admits the new global preference, then retires
/// the exact local revision. Repeating an interrupted move deduplicates the copy.
pub fn promote(
    home: &Path,
    path: &Path,
    policy: &EffectiveMemoryPolicy,
    params: &Value,
) -> Result<Value, ProjectError> {
    let source = check_learned(home, path, policy, params)?;
    if params["target"] != "global" {
        return Err(ProjectError::code("invalid_scope"));
    }
    let text = preference_text(home, path, policy, &source)?
        .ok_or_else(|| ProjectError::code("not_eligible"))?;
    let operation = format!("promote-{}", crate::sha256_json(&json!(source)));
    let target = proposal::commit(
        home,
        path,
        policy,
        &operation,
        &text,
        &json!({"kind":"user_preference","text":text}),
        MemoryScopeKey::global(),
    )?;
    undo(home, path, policy, params)?;
    Ok(json!({"ok":true,"reference":target.get("learned").or(target.get("reference"))}))
}

pub fn undo(
    home: &Path,
    path: &Path,
    policy: &EffectiveMemoryPolicy,
    params: &Value,
) -> Result<Value, ProjectError> {
    let reference = check_learned(home, path, policy, params)?;
    let db = open_memory_governance(home)?;
    let op = format!("undo-{}", crate::sha256_json(&json!(reference)));
    db.revoke(&reference, MemoryErrorCode::Revoked, &op, &|| false)
        .map_err(err)?;
    if policy.allows_legacy_read() {
        super::MemoryStore::new(home).forget_visible(
            &policy.workspace_id,
            &reference.id,
            "undo",
        )?;
    }
    Ok(json!({"ok":true,"reference":reference}))
}
