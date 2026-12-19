use crate::{protocol::RpcError, server::ServerContext};
use chrono::Utc;
use peer_project_agent::{
    ProjectError, routine_migration::cutover_legacy, routines::RoutineService,
    workspace_index::IndexPage,
};
use peer_protocol::routine::RoutineDefinition;
use peer_store::ConversationStore;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

const ATTENTION_STATUSES: &[&str] = &[
    "waiting_permission",
    "waiting_user",
    "failed",
    "blocked",
    "timed_out",
];

fn canonical_json_value(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(canonical_json_value).collect()),
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut sorted = Map::new();
            for key in keys {
                sorted.insert(key.clone(), canonical_json_value(&map[key]));
            }
            Value::Object(sorted)
        }
        other => other.clone(),
    }
}

fn proposal_fingerprint(definition: &Value) -> Result<String, RpcError> {
    let canonical = serde_json::to_string(&canonical_json_value(definition))
        .map_err(|err| RpcError::internal_error(err.to_string()))?;
    let mut hasher = Sha256::new();
    hasher.update(canonical.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    Ok(out)
}

fn required_trimmed_str<'a>(value: Option<&'a Value>, label: &str) -> Result<&'a str, RpcError> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| RpcError::invalid_params(format!("{label} is required")))
}

fn validate_proposal_definition(definition: &Value) -> Result<Value, RpcError> {
    if !definition.is_object() {
        return Err(RpcError::invalid_params("definition is required"));
    }
    required_trimmed_str(definition.get("name"), "definition.name")?;
    required_trimmed_str(definition.get("prompt"), "definition.prompt")?;
    required_trimmed_str(definition.get("workspacePath"), "definition.workspacePath")?;
    let schedule = definition
        .get("schedule")
        .filter(|v| v.is_object())
        .ok_or_else(|| RpcError::invalid_params("definition.schedule is required"))?;
    required_trimmed_str(schedule.get("timezone"), "definition.schedule.timezone")?;
    if !definition.get("grant").is_some_and(Value::is_object) {
        return Err(RpcError::invalid_params("definition.grant is required"));
    }
    if !definition
        .get("notifications")
        .is_some_and(Value::is_object)
    {
        return Err(RpcError::invalid_params(
            "definition.notifications is required",
        ));
    }
    if !definition.get("budget").is_some_and(Value::is_object) {
        return Err(RpcError::invalid_params("definition.budget is required"));
    }
    if !definition.get("enable").is_some_and(Value::is_boolean) {
        return Err(RpcError::invalid_params("definition.enable is required"));
    }
    Ok(definition.clone())
}

fn default_automation_create_context(source: &str, now_iso: &str) -> Value {
    json!({
        "schemaVersion": 1,
        "kind": "automation_create",
        "source": source,
        "status": "collecting",
        "activeProposal": Value::Null,
        "lastSettledProposal": Value::Null,
        "rejectedFingerprints": [],
        "createdAt": now_iso,
        "updatedAt": now_iso,
    })
}

fn list_all_non_watch_rows(service: &RoutineService) -> Result<(Vec<Value>, bool), ProjectError> {
    let mut rows = Vec::new();
    let mut globally_paused = false;
    let mut cursor: Option<String> = None;
    let empty_filters = json!({});
    loop {
        let page = service.list(
            &empty_filters,
            &IndexPage {
                cursor: cursor.clone(),
                limit: None,
            },
        )?;
        if cursor.is_none() {
            globally_paused = page["globallyPaused"].as_bool().unwrap_or(false);
        }
        if let Some(items) = page["items"].as_array() {
            for item in items {
                if item["sourceKind"].as_str() != Some("project_watch") {
                    rows.push(item.clone());
                }
            }
        }
        match page["nextCursor"].as_str().filter(|s| !s.is_empty()) {
            Some(next) => cursor = Some(next.to_owned()),
            None => break,
        }
    }
    Ok((rows, globally_paused))
}

fn project_compat_definition(row: &Value) -> Value {
    let mut out = row
        .get("legacyDefinition")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let has_diagnostic = row.get("diagnostic").is_some_and(|v| !v.is_null());
    let legacy_status = out.get("status").and_then(Value::as_str).map(str::to_owned);
    let paused = if has_diagnostic || legacy_status.as_deref() == Some("active") {
        "paused".to_owned()
    } else {
        legacy_status.unwrap_or_else(|| "paused".to_owned())
    };
    let status = if row["archived"].as_bool() == Some(true) {
        "archived".to_owned()
    } else if row["enabled"].as_bool() == Some(true) {
        "active".to_owned()
    } else {
        paused
    };
    out.insert("automationId".into(), row["id"].clone());
    out.insert("version".into(), row["revision"].clone());
    out.insert("name".into(), row["name"].clone());
    out.insert("status".into(), json!(status));
    if let Some(diag) = row.get("diagnostic") {
        out.insert("diagnostic".into(), diag.clone());
    }
    if let Some(next_run_at) = row.get("nextRunAt") {
        out.insert("nextRunAt".into(), next_run_at.clone());
    }
    out.insert(
        "consecutiveFailures".into(),
        json!(row["consecutiveFailures"].as_u64().unwrap_or(0)),
    );
    Value::Object(out)
}

fn project_compat_run(service: &RoutineService, row: &Value) -> Value {
    let legacy = row["id"]
        .as_str()
        .and_then(|id| service.run_legacy(id).ok().flatten());
    let mut out = legacy
        .as_ref()
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if let Some(obj) = row.as_object() {
        for (k, v) in obj {
            if !v.is_null() || !out.contains_key(k) {
                out.insert(k.clone(), v.clone());
            }
        }
    }
    let scheduled = row
        .get("scheduledFor")
        .filter(|v| !v.is_null())
        .or_else(|| out.get("scheduledAt"))
        .cloned()
        .unwrap_or(Value::Null);
    out.insert("runId".into(), row["id"].clone());
    out.insert("automationId".into(), row["routineId"].clone());
    out.insert("scheduledAt".into(), scheduled.clone());
    if out.get("createdAt").is_none_or(Value::is_null) {
        out.insert("createdAt".into(), scheduled);
    }
    if out.get("snapshot").is_none_or(Value::is_null) {
        out.insert(
            "snapshot".into(),
            json!({
                "definitionVersion": row["definitionRevision"],
                "unavailable": true,
            }),
        );
    }
    let mut receipt = legacy
        .as_ref()
        .and_then(|v| v.get("receipt"))
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if let Some(row_receipt) = row.get("receipt").and_then(Value::as_object) {
        for (k, v) in row_receipt {
            receipt.insert(k.clone(), v.clone());
        }
    }
    if let Some(summary) = row.get("summary").filter(|v| !v.is_null()) {
        receipt.insert("summary".into(), summary.clone());
    }
    if !receipt.get("verifications").is_some_and(Value::is_array) {
        receipt.insert("verifications".into(), json!([]));
    }
    if !receipt.get("evidenceRefs").is_some_and(Value::is_array) {
        receipt.insert("evidenceRefs".into(), json!([]));
    }
    out.insert("receipt".into(), Value::Object(receipt));
    if let Some(reason) = row.get("reason").filter(|v| !v.is_null()) {
        out.insert("failureReason".into(), reason.clone());
    }
    if let Some(retry_of) = row.get("retryOf").filter(|v| !v.is_null()) {
        out.insert("sourceRunId".into(), retry_of.clone());
    }
    Value::Object(out)
}

fn project_list_items(service: &RoutineService, rows: &[Value], params: &Value) -> Vec<Value> {
    let query = params["query"]
        .as_str()
        .map(str::to_lowercase)
        .unwrap_or_default();
    let workspace_path = params["workspacePath"].as_str().filter(|s| !s.is_empty());
    let statuses: Option<Vec<&str>> = params["statuses"]
        .as_array()
        .map(|arr| arr.iter().filter_map(Value::as_str).collect());

    rows.iter()
        .filter_map(|row| {
            let def = project_compat_definition(row);
            let name = def["name"].as_str().unwrap_or("");
            if !query.is_empty() && !name.to_lowercase().contains(&query) {
                return None;
            }
            if let Some(ws) = workspace_path
                && def["workspacePath"].as_str() != Some(ws)
            {
                return None;
            }
            if let Some(ref allowed) = statuses {
                let st = def["status"].as_str().unwrap_or("");
                if !allowed.contains(&st) {
                    return None;
                }
            }
            let latest_run = row
                .get("latestRun")
                .filter(|v| !v.is_null())
                .map(|r| project_compat_run(service, r));
            let active_run = row
                .get("activeRun")
                .filter(|v| !v.is_null())
                .map(|r| project_compat_run(service, r));
            let latest_attention = latest_run
                .as_ref()
                .and_then(|r| r["status"].as_str())
                .is_some_and(|s| ATTENTION_STATUSES.contains(&s));
            let active_attention = active_run
                .as_ref()
                .and_then(|r| r["status"].as_str())
                .is_some_and(|s| ATTENTION_STATUSES.contains(&s));
            let needs_attention = row.get("diagnostic").is_some_and(|v| !v.is_null())
                || latest_attention
                || active_attention;
            let mut item = Map::new();
            item.insert("definition".into(), def);
            if let Some(run) = latest_run {
                item.insert("latestRun".into(), run);
            }
            if let Some(run) = active_run {
                item.insert("activeRun".into(), run);
            }
            item.insert("needsAttention".into(), json!(needs_attention));
            Some(Value::Object(item))
        })
        .collect()
}

fn runtime_state_from_rows(
    service: &RoutineService,
    rows: &[Value],
    globally_paused: bool,
) -> Value {
    let active_run_ids: Vec<Value> = rows
        .iter()
        .filter_map(|row| row.get("activeRun").and_then(|r| r.get("id")).cloned())
        .filter(|v| !v.is_null())
        .collect();
    let active_count = rows
        .iter()
        .filter(|row| project_compat_definition(row)["status"].as_str() == Some("active"))
        .count();
    let mut recent_runs: Vec<Value> = rows
        .iter()
        .filter_map(|row| row.get("latestRun").filter(|v| !v.is_null()))
        .map(|r| project_compat_run(service, r))
        .collect();
    recent_runs.sort_by(|a, b| {
        let sa = a["scheduledAt"].as_str().unwrap_or("");
        let sb = b["scheduledAt"].as_str().unwrap_or("");
        sb.cmp(sa)
    });
    json!({
        "globallyPaused": globally_paused,
        "activeRunIds": active_run_ids,
        "activeCount": active_count,
        "recentRuns": recent_runs,
        "updatedAt": Utc::now().to_rfc3339(),
    })
}

fn handle_proposal_propose(ctx: &ServerContext, params: &Value) -> Result<Value, RpcError> {
    let conversation_id = required_trimmed_str(params.get("conversationId"), "conversationId")?;
    let input = validate_proposal_definition(params.get("definition").unwrap_or(&Value::Null))?;
    let source = params
        .get("source")
        .and_then(Value::as_str)
        .unwrap_or("chat_intent");
    if source != "automation_center" && source != "chat_intent" {
        return Err(RpcError::invalid_params(
            "source must be automation_center or chat_intent",
        ));
    }
    let confidence = params
        .get("confidence")
        .and_then(Value::as_str)
        .unwrap_or("high");
    if confidence != "high" && confidence != "medium" {
        return Err(RpcError::invalid_params(
            "confidence must be high or medium",
        ));
    }

    let fingerprint = proposal_fingerprint(&input)?;
    let store = ConversationStore::new(&ctx.config.data_home);
    let now_iso = Utc::now().to_rfc3339();
    let current = store
        .read_metadata(conversation_id)
        .ok()
        .and_then(|snap| snap.metadata)
        .and_then(|m| m.get("automationCreateContext").cloned())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| default_automation_create_context(source, &now_iso));

    let rejected = current
        .get("rejectedFingerprints")
        .and_then(Value::as_array)
        .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some(fingerprint.as_str())));
    if rejected {
        return Ok(json!({
            "ok": true,
            "suppressed": true,
            "reason": "rejected_fingerprint",
            "proposal": Value::Null,
        }));
    }

    let active = current.get("activeProposal").filter(|v| v.is_object());
    if let Some(active_prop) = active {
        let active_status = active_prop["status"].as_str().unwrap_or("");
        if active_prop["fingerprint"].as_str() == Some(fingerprint.as_str())
            && active_status != "created"
            && active_status != "cancelled"
        {
            return Ok(json!({
                "ok": true,
                "suppressed": false,
                "replayed": true,
                "proposal": active_prop,
            }));
        }
    }

    let replaces_id = active
        .and_then(|p| p.get("proposalId"))
        .cloned()
        .unwrap_or(Value::Null);
    let proposal = json!({
        "schemaVersion": 1,
        "proposalId": Uuid::new_v4().to_string(),
        "conversationId": conversation_id,
        "fingerprint": fingerprint,
        "source": source,
        "confidence": confidence,
        "status": "proposed",
        "definition": input,
        "replacesProposalId": replaces_id,
        "createdAt": now_iso,
        "updatedAt": now_iso,
        "automationId": Value::Null,
        "receipt": Value::Null,
        "error": Value::Null,
    });
    let mut next_ctx = current.as_object().cloned().unwrap_or_default();
    next_ctx.insert("source".into(), json!(source));
    next_ctx.insert("status".into(), json!("proposed"));
    next_ctx.insert("activeProposal".into(), proposal.clone());
    next_ctx.insert("updatedAt".into(), json!(now_iso));
    store
        .update_automation_create_context(conversation_id, &Value::Object(next_ctx))
        .map_err(|err| RpcError::internal_error(err.code()))?;
    Ok(json!({
        "ok": true,
        "suppressed": false,
        "replayed": false,
        "proposal": proposal,
        "conversationId": conversation_id,
    }))
}

fn handle_proposal_act(
    ctx: &ServerContext,
    service: &RoutineService,
    params: &Value,
    now: chrono::DateTime<Utc>,
) -> Result<Value, RpcError> {
    let conversation_id = required_trimmed_str(params.get("conversationId"), "conversationId")?;
    let proposal_id = required_trimmed_str(params.get("proposalId"), "proposalId")?;
    let fingerprint = required_trimmed_str(params.get("fingerprint"), "fingerprint")?;
    let action = params
        .get("action")
        .and_then(Value::as_str)
        .filter(|a| *a == "confirm" || *a == "cancel")
        .ok_or_else(|| RpcError::invalid_params("action must be confirm or cancel"))?;

    let store = ConversationStore::new(&ctx.config.data_home);
    let current = store
        .read_metadata(conversation_id)
        .ok()
        .and_then(|snap| snap.metadata)
        .and_then(|m| m.get("automationCreateContext").cloned())
        .filter(|v| v.is_object());
    let active_proposal = current
        .as_ref()
        .and_then(|c| c.get("activeProposal"))
        .filter(|v| v.is_object());
    let settled_proposal = current
        .as_ref()
        .and_then(|c| c.get("lastSettledProposal"))
        .filter(|v| v.is_object());
    let proposal = active_proposal
        .or_else(|| {
            settled_proposal.filter(|p| {
                p["proposalId"].as_str() == Some(proposal_id)
                    && p["fingerprint"].as_str() == Some(fingerprint)
            })
        })
        .cloned()
        .ok_or_else(|| RpcError::invalid_params("automation_proposal_not_found"))?;

    if proposal["proposalId"].as_str() != Some(proposal_id)
        || proposal["fingerprint"].as_str() != Some(fingerprint)
    {
        return Err(RpcError::invalid_params("automation_proposal_stale"));
    }

    let current_obj = current
        .as_ref()
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let status = proposal["status"].as_str().unwrap_or("");

    if action == "cancel" {
        if status == "cancelled" {
            return Ok(json!({
                "ok": true,
                "proposal": proposal,
                "receipt": Value::Null,
                "replayed": true,
                "conversationId": conversation_id,
            }));
        }
        if status == "created" || status == "creating" {
            return Err(RpcError::invalid_params(
                "automation_proposal_not_cancellable",
            ));
        }
        let ts = Utc::now().to_rfc3339();
        let mut cancelled = proposal.as_object().cloned().unwrap_or_default();
        cancelled.insert("status".into(), json!("cancelled"));
        cancelled.insert("updatedAt".into(), json!(ts));
        let cancelled_val = Value::Object(cancelled);

        let mut rejected: Vec<String> = current_obj
            .get("rejectedFingerprints")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        if !rejected.iter().any(|fp| fp == fingerprint) {
            rejected.push(fingerprint.to_owned());
        }

        let mut next_ctx = current_obj;
        next_ctx.insert("status".into(), json!("cancelled"));
        next_ctx.insert("activeProposal".into(), Value::Null);
        next_ctx.insert("lastSettledProposal".into(), cancelled_val.clone());
        next_ctx.insert("rejectedFingerprints".into(), json!(rejected));
        next_ctx.insert("updatedAt".into(), json!(ts));
        store
            .update_automation_create_context(conversation_id, &Value::Object(next_ctx))
            .map_err(|err| RpcError::internal_error(err.code()))?;
        return Ok(json!({
            "ok": true,
            "proposal": cancelled_val,
            "receipt": Value::Null,
            "replayed": false,
            "conversationId": conversation_id,
        }));
    }

    // Confirm action
    if status == "created" && !proposal["receipt"].is_null() {
        return Ok(json!({
            "ok": true,
            "proposal": proposal,
            "receipt": proposal["receipt"],
            "replayed": true,
            "conversationId": conversation_id,
        }));
    }
    if status == "creating" {
        return Err(RpcError::invalid_params("automation_proposal_creating"));
    }
    if status != "proposed" && status != "failed" {
        return Err(RpcError::invalid_params(
            "automation_proposal_not_confirmable",
        ));
    }

    let creating_at = Utc::now().to_rfc3339();
    let mut creating_obj = proposal.as_object().cloned().unwrap_or_default();
    creating_obj.insert("status".into(), json!("creating"));
    creating_obj.insert("updatedAt".into(), json!(creating_at));
    creating_obj.insert("error".into(), Value::Null);
    let creating_val = Value::Object(creating_obj.clone());

    let mut creating_ctx = current_obj.clone();
    creating_ctx.insert("status".into(), json!("creating"));
    creating_ctx.insert("activeProposal".into(), creating_val);
    creating_ctx.insert("updatedAt".into(), json!(creating_at));
    let _ = store.update_automation_create_context(conversation_id, &Value::Object(creating_ctx));

    let create_req = json!({
        "definition": proposal["definition"],
        "operationId": Uuid::new_v4().to_string(),
    });
    match service.create_compatibility(&create_req, now) {
        Ok(created_resp) => {
            let def = &created_resp["definition"];
            let automation_id = def["automationId"].as_str().unwrap_or("").trim();
            let automation_name = def["name"].as_str().unwrap_or("").trim();
            let created_at_def = def["createdAt"].as_str().unwrap_or(&creating_at).trim();
            let receipt = json!({
                "schemaVersion": 1,
                "proposalId": proposal_id,
                "fingerprint": fingerprint,
                "conversationId": conversation_id,
                "automationId": automation_id,
                "automationName": automation_name,
                "definitionVersion": def["version"].as_u64().unwrap_or(1),
                "lifecycleStatus": def["status"],
                "createdAt": created_at_def,
                "nextRunAt": Value::Null,
            });
            let settled_at = Utc::now().to_rfc3339();
            let mut created_prop = creating_obj;
            created_prop.insert("status".into(), json!("created"));
            created_prop.insert("automationId".into(), json!(automation_id));
            created_prop.insert("receipt".into(), receipt.clone());
            created_prop.insert("updatedAt".into(), json!(settled_at));
            let created_prop_val = Value::Object(created_prop);

            let mut final_ctx = current_obj;
            final_ctx.insert("status".into(), json!("created"));
            final_ctx.insert("activeProposal".into(), Value::Null);
            final_ctx.insert("lastSettledProposal".into(), created_prop_val.clone());
            final_ctx.insert("updatedAt".into(), json!(settled_at));
            let _ =
                store.update_automation_create_context(conversation_id, &Value::Object(final_ctx));
            Ok(json!({
                "ok": true,
                "proposal": created_prop_val,
                "receipt": receipt,
                "replayed": false,
                "conversationId": conversation_id,
                "routine": created_resp["routine"],
            }))
        }
        Err(err) => {
            let failed_at = Utc::now().to_rfc3339();
            let mut failed_prop = creating_obj;
            failed_prop.insert("status".into(), json!("failed"));
            failed_prop.insert("error".into(), json!(err.code));
            failed_prop.insert("updatedAt".into(), json!(failed_at));
            let failed_prop_val = Value::Object(failed_prop);

            let mut failed_ctx = current_obj;
            failed_ctx.insert("status".into(), json!("failed"));
            failed_ctx.insert("activeProposal".into(), failed_prop_val);
            failed_ctx.insert("updatedAt".into(), json!(failed_at));
            let _ =
                store.update_automation_create_context(conversation_id, &Value::Object(failed_ctx));
            Err(RpcError::invalid_params(err.code))
        }
    }
}

pub(crate) fn handle(ctx: &ServerContext, method: &str, params: Value) -> Result<Value, RpcError> {
    let mut params = if params.is_null() { json!({}) } else { params };
    if !params.is_object() {
        return Err(RpcError::invalid_params("Expected Routine parameters"));
    }
    let is_read_or_conversation_only = matches!(
        method,
        "list"
            | "runs"
            | "get_run"
            | "bootstrap"
            | "list_compatibility"
            | "get_compatibility"
            | "runs_compatibility"
            | "get_run_compatibility"
            | "runtime_state"
            | "proposal.propose"
    ) || (method == "proposal.act"
        && params["action"].as_str() == Some("cancel"));
    if !is_read_or_conversation_only && !ctx.daemon_runtime() {
        return Ok(json!({"ok":false,"code":"DAEMON_REQUIRED"}));
    }
    let home = &ctx.config.data_home;
    let service = RoutineService::new(home);
    let now = ctx.project_host.routine_now();
    let page = |params: &Value| IndexPage {
        cursor: params["cursor"].as_str().map(str::to_owned),
        limit: params["limit"]
            .as_u64()
            .and_then(|limit| usize::try_from(limit).ok()),
    };
    if method == "proposal.propose" {
        return handle_proposal_propose(ctx, &params);
    }
    if method == "proposal.act" {
        return handle_proposal_act(ctx, &service, &params, now);
    }
    let result = match method {
        "list" => {
            let page = page(&params);
            let object = params.as_object_mut().expect("validated parameters");
            object.remove("cursor");
            object.remove("limit");
            service.list(&params, &page)
        }
        "bootstrap" => list_all_non_watch_rows(&service).map(|(rows, globally_paused)| {
            let automations = project_list_items(&service, &rows, &json!({}));
            let active_run_ids: Vec<Value> = rows
                .iter()
                .filter_map(|row| row.get("activeRun").and_then(|r| r.get("id")).cloned())
                .filter(|v| !v.is_null())
                .collect();
            json!({
                "automations": automations,
                "runtime": {
                    "globallyPaused": globally_paused,
                    "activeRunIds": active_run_ids,
                    "updatedAt": Utc::now().to_rfc3339(),
                },
            })
        }),
        "list_compatibility" => list_all_non_watch_rows(&service).map(|(rows, globally_paused)| {
            let items = project_list_items(&service, &rows, &params);
            json!({ "items": items, "globallyPaused": globally_paused })
        }),
        "get_compatibility" => {
            let automation_id = params["automationId"]
                .as_str()
                .ok_or_else(|| RpcError::invalid_params("Expected automationId"))?;
            list_all_non_watch_rows(&service).map(|(rows, _)| {
                let found = rows
                    .iter()
                    .find(|row| row["id"].as_str() == Some(automation_id))
                    .map(project_compat_definition);
                json!({ "definition": found.unwrap_or(Value::Null) })
            })
        }
        "runs_compatibility" => {
            let automation_id = params["automationId"]
                .as_str()
                .ok_or_else(|| RpcError::invalid_params("Expected automationId"))?;
            let limit = params["limit"]
                .as_u64()
                .and_then(|n| usize::try_from(n).ok());
            let before = params["before"].as_str().filter(|s| !s.is_empty());
            let statuses: Option<Vec<&str>> = params["statuses"]
                .as_array()
                .map(|arr| arr.iter().filter_map(Value::as_str).collect());
            let mut collected = Vec::new();
            let mut cursor: Option<String> = None;
            loop {
                match service.runs(
                    automation_id,
                    &IndexPage {
                        cursor: cursor.clone(),
                        limit,
                    },
                ) {
                    Ok(page_val) => {
                        if let Some(items) = page_val["items"].as_array() {
                            for item in items {
                                let run = project_compat_run(&service, item);
                                if let Some(b) = before
                                    && run["scheduledAt"].as_str().unwrap_or("") >= b
                                {
                                    continue;
                                }
                                if let Some(ref allowed) = statuses {
                                    let st = run["status"].as_str().unwrap_or("");
                                    if !allowed.contains(&st) {
                                        continue;
                                    }
                                }
                                collected.push(run);
                            }
                        }
                        let reached_limit = limit.is_some_and(|l| collected.len() >= l);
                        match page_val["nextCursor"].as_str().filter(|s| !s.is_empty()) {
                            Some(next) if !reached_limit => cursor = Some(next.to_owned()),
                            _ => {
                                if let Some(l) = limit {
                                    collected.truncate(l);
                                }
                                break Ok(json!({ "items": collected }));
                            }
                        }
                    }
                    Err(err) if err.code == "NOT_FOUND" => {
                        break Ok(json!({ "items": [] }));
                    }
                    Err(err) => {
                        break Err(err);
                    }
                }
            }
        }
        "get_run_compatibility" => match service.get_run(&params) {
            Ok(res) => Ok(json!({ "item": project_compat_run(&service, &res["item"]) })),
            Err(err) if err.code == "NOT_FOUND" => Ok(json!({ "item": Value::Null })),
            Err(err) => Err(err),
        },
        "runtime_state" => list_all_non_watch_rows(&service).map(|(rows, globally_paused)| {
            runtime_state_from_rows(&service, &rows, globally_paused)
        }),
        "get_run" => service.get_run(&params),
        "runs" => {
            let id = params["routineId"]
                .as_str()
                .ok_or_else(|| RpcError::invalid_params("Expected routineId"))?;
            service.runs(id, &page(&params))
        }
        "create" => {
            if params["definition"]["trigger"]["kind"] == "event" {
                return Ok(json!({"ok":false,"code":"TRIGGER_UNSUPPORTED"}));
            }
            let definition: RoutineDefinition =
                serde_json::from_value(params["definition"].clone())
                    .map_err(|_| RpcError::invalid_params("Invalid Routine definition"))?;
            let operation = params["operationId"]
                .as_str()
                .ok_or_else(|| RpcError::invalid_params("Expected operationId"))?;
            service.create(operation, definition, now)
        }
        "update" | "toggle" | "delete" => service.mutate(method, &params, now),
        "create_compatibility" => {
            if params.get("operationId").is_none_or(Value::is_null) {
                params["operationId"] = json!(Uuid::new_v4().to_string());
            }
            service.create_compatibility(&params, now)
        }
        "update_compatibility" => {
            if params.get("operationId").is_none_or(Value::is_null) {
                params["operationId"] = json!(Uuid::new_v4().to_string());
            }
            if params.get("routineId").is_none_or(Value::is_null)
                && let Some(aid) = params.get("automationId").cloned()
            {
                params["routineId"] = aid;
            }
            if params.get("expectedRevision").is_none_or(Value::is_null)
                && let Some(ver) = params.get("expectedVersion").cloned()
            {
                params["expectedRevision"] = ver;
            }
            service.update_compatibility(&params, now)
        }
        "run_now" => service.run_now(&params, now),
        "run_now_compatibility" => {
            let automation_id = params["automationId"]
                .as_str()
                .or_else(|| params["routineId"].as_str())
                .ok_or_else(|| RpcError::invalid_params("Expected automationId"))?
                .to_owned();
            let retry_of = params.get("retryOf").cloned();
            list_all_non_watch_rows(&service).and_then(|(rows, _)| {
                let row = rows
                    .iter()
                    .find(|item| item["id"].as_str() == Some(automation_id.as_str()))
                    .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
                let expected_revision = row["revision"].as_u64().unwrap_or(1);
                let mut req = json!({
                    "routineId": automation_id,
                    "expectedRevision": expected_revision,
                    "operationId": Uuid::new_v4().to_string(),
                });
                if let Some(retry) = retry_of.filter(|v| !v.is_null()) {
                    req["retryOf"] = retry;
                }
                let receipt = service.run_now(&req, now)?;
                let run_val = if receipt.get("run").is_some_and(Value::is_object) {
                    project_compat_run(&service, &receipt["run"])
                } else {
                    project_compat_run(
                        &service,
                        &json!({
                            "id": receipt["runId"],
                            "routineId": automation_id,
                            "status": receipt["status"],
                        }),
                    )
                };
                Ok(json!({ "run": run_val }))
            })
        }
        "retry_run_compatibility" => {
            let run_id = params["runId"]
                .as_str()
                .ok_or_else(|| RpcError::invalid_params("Expected runId"))?
                .to_owned();
            service
                .get_run(&json!({ "runId": run_id }))
                .and_then(|res| {
                    let automation_id = res["item"]["routineId"]
                        .as_str()
                        .ok_or_else(|| ProjectError::code("NOT_FOUND"))?
                        .to_owned();
                    let (rows, _) = list_all_non_watch_rows(&service)?;
                    let row = rows
                        .iter()
                        .find(|item| item["id"].as_str() == Some(automation_id.as_str()))
                        .ok_or_else(|| ProjectError::code("NOT_FOUND"))?;
                    let expected_revision = row["revision"].as_u64().unwrap_or(1);
                    let req = json!({
                        "routineId": automation_id,
                        "expectedRevision": expected_revision,
                        "operationId": Uuid::new_v4().to_string(),
                        "retryOf": run_id,
                    });
                    let receipt = service.run_now(&req, now)?;
                    let run_val = if receipt.get("run").is_some_and(Value::is_object) {
                        project_compat_run(&service, &receipt["run"])
                    } else {
                        project_compat_run(
                            &service,
                            &json!({
                                "id": receipt["runId"],
                                "routineId": automation_id,
                                "status": receipt["status"],
                            }),
                        )
                    };
                    Ok(json!({ "run": run_val }))
                })
        }
        "cancel" | "cancel_compatibility" => {
            if params.get("operationId").is_none_or(Value::is_null) {
                params["operationId"] = json!(Uuid::new_v4().to_string());
            }
            let mut result = service.request_cancel(&params);
            if let Ok(receipt) = &mut result
                && receipt["cancelLive"] == true
                && let Some(id) = receipt["run"]["id"].as_str()
            {
                ctx.project_host.cancel_routine(id);
            }
            if let Ok(receipt) = &mut result
                && let Some(object) = receipt.as_object_mut()
            {
                object.remove("cancelLive");
                if method == "cancel_compatibility"
                    && let Some(run_val) = object.get("run").cloned()
                {
                    object.insert("run".into(), project_compat_run(&service, &run_val));
                }
            }
            result
        }
        "set_runtime_paused" => {
            if params.get("operationId").is_none_or(Value::is_null) {
                params["operationId"] = json!(Uuid::new_v4().to_string());
            }
            service.set_runtime_paused(&params)
        }
        "cutover_legacy" => {
            let source = match (params["confirmed"].as_bool(), params["mode"].as_str()) {
                (Some(true), Some("offline" | "desktop_single_instance")) => {
                    params["mode"].as_str().expect("matched mode")
                }
                _ => {
                    return Ok(json!({"ok":false,"code":"LEGACY_CUTOVER_CONFIRMATION_REQUIRED"}));
                }
            };
            cutover_legacy(home, source)
        }
        _ => return Err(RpcError::method_not_found(method)),
    };
    Ok(match result {
        Ok(mut value) => {
            value["ok"] = json!(true);
            value
        }
        Err(error) => rejection(&error),
    })
}

fn rejection(error: &ProjectError) -> Value {
    let mut reply = json!({"ok":false, "code":error.code});
    if error.code == "REVISION_CONFLICT" {
        reply["revision"] = json!(error.detail.parse::<u64>().ok());
    }
    if error.code == "LEGACY_CUTOVER_SOURCE_CHANGED" {
        reply["recovery"] = json!(
            "Preserve both stores, restore the legacy source files from the imported snapshot, then retry cutover offline."
        );
    } else if error.code == "LEGACY_CUTOVER_SNAPSHOT_UNAVAILABLE" {
        reply["recovery"] = json!(
            "Preserve both stores and reconcile offline against a consistent pre-import backup before retrying."
        );
    }
    reply
}
