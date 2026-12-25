//! Never discover the owner daemon from a managed child. The only transport
//! available here is the launcher's authenticated attempt-scoped MCP mount.
use super::*;
pub fn managed() -> bool {
    [
        "PEER_RUNTIME_CONTAINMENT_ID",
        "PEER_CLI_BIN",
        "PEER_CLI_COMMAND",
        "PEER_CONTROL_MCP_TOKEN",
        "PEER_CONTROL_TOKEN",
        "PEER_CONTROL_MCP_ENDPOINT",
        "PEER_CONTROL_URL",
        "PEER_CONTROL_SOCKET",
    ]
    .iter()
    .any(|name| std::env::var_os(name).is_some())
}
pub fn arguments(d: &Descriptor, ws: Option<String>, mut p: Value) -> Reply<Value> {
    let denied = || failure("PERMISSION_DENIED");
    let name = d.mcp.ok_or_else(denied)?;
    if ws.is_some() || p["scope"] == "all" {
        return Err(denied());
    }
    if d.availability == Availability::Unmounted {
        return Err(failure("UNSUPPORTED_METHOD"));
    }
    let mut args = json!({});
    for (key, field) in [
        ("query", "query"),
        ("cursor", "cursor"),
        ("limit", "limit"),
        ("matterId", "matter_id"),
        ("deliveryId", "delivery_id"),
        ("disposition", "disposition"),
        ("etaMs", "eta_ms"),
        ("summary", "summary"),
        ("operationId", "operation_id"),
    ] {
        if let Some(value) = p.get(key) {
            args[field] = value.clone()
        }
    }
    match name {
        "matter_spec_write"
        | "worktree_handoff_resolve"
        | "host_lease_request"
        | "host_lease_status"
        | "host_lease_release"
        | "bus_broadcast" => {
            for key in d.input_schema["properties"]
                .as_object()
                .ok_or_else(parse::invalid)?
                .keys()
            {
                if let Some(value) = p.get(key) {
                    args[key] = value.clone();
                }
            }
            if name == "bus_broadcast" {
                args["idempotency_key"] = args
                    .as_object_mut()
                    .unwrap()
                    .remove("operation_id")
                    .ok_or_else(parse::invalid)?;
            }
        }
        "wait_list" | "wait_show" | "wait_create" | "wait_cancel" => {
            for (key, field) in [
                ("waitId", "wait_id"),
                ("status", "status"),
                ("expectedVersion", "expected_version"),
                ("revision", "revision"),
                ("kind", "kind"),
                ("by", "deadline_at"),
                ("once", "once"),
                ("conversationId", "conversation_id"),
            ] {
                if let Some(v) = p.get(key) {
                    args[field] = v.clone();
                }
            }
            if name == "wait_create" {
                args["filter_json"] = p.get("filterJson").cloned().unwrap_or_else(|| json!({}));
                for key in ["repo", "pr", "events", "runId", "attempt"] {
                    if let Some(v) = p.get(key) {
                        args["filter_json"][key] = v.clone();
                    }
                }
            }
        }
        name if name.starts_with("worker_") || name.starts_with("worktree_") => {
            if p.get("force").is_some() {
                return Err(denied());
            }
            for (key, field) in [
                ("runId", "run_id"),
                ("text", "text"),
                ("intent", "intent"),
                ("expectedEpoch", "expected_epoch"),
                ("worktreeId", "worktree_id"),
                ("afterSeq", "after_seq"),
                ("revision", "revision"),
                ("expectedVersion", "expected_version"),
                ("reason", "reason"),
                ("specRef", "spec_ref"),
                ("accessMode", "access_mode"),
                ("workspaceBinding", "workspace_binding"),
                ("deliveryContract", "delivery_contract"),
                ("profile", "profile"),
                ("runtimeSpec", "runtime_spec"),
                ("url", "url"),
                ("kind", "kind"),
                ("normalizedKey", "normalized_key"),
                ("previewId", "preview_id"),
                ("policy", "policy"),
            ] {
                if let Some(v) = p.get(key) {
                    args[field] = v.clone()
                }
            }
        }
        "matter_cite_reply" => {
            args.as_object_mut().unwrap().remove("operation_id");
            for k in ["gate_id", "input_id", "expected_version", "revision"] {
                args[k] = p[k].take();
            }
        }
        "matter_ask" => {
            args["context_md"] = p["contextMd"].take();
            args["revision"] = p["revision"].take();
            let mut questions = p["questions"].take();
            for q in questions.as_array_mut().ok_or_else(parse::invalid)? {
                let obj = q.as_object_mut().ok_or_else(parse::invalid)?;
                for (key, to) in [
                    ("questionId", "question_id"),
                    ("allowFreeText", "allow_free_text"),
                ] {
                    if obj.contains_key(to) {
                        return Err(parse::invalid());
                    }
                    if let Some(v) = obj.remove(key) {
                        obj.insert(to.into(), v);
                    }
                }
            }
            args["questions"] = questions;
        }
        "matter_create" => {
            if let Some(body) = p.get("specBody") {
                args["spec_body"] = body.clone();
            }
            let mut brief = p["brief"].take();
            let done = brief
                .as_object_mut()
                .ok_or_else(parse::invalid)?
                .remove("doneMeans")
                .ok_or_else(parse::invalid)?;
            brief["done_means"] = done;
            args["brief"] = brief;
        }
        "bus_list_bots" => {
            if let Some(s) = p.get("status") {
                args["status"] = s.clone();
            }
        }
        "mail_send" => {
            if p.get("replyDeadlineMs").is_some() {
                return Err(parse::invalid());
            }
            args = json!({"to_bot_id":p["recipientBotId"],"idempotency_key":p["operationId"],"subject":p["title"],"body":p["summary"],"kind":p["kind"]});
            for (key, field) in [("matterId", "matter_id"), ("replyTo", "reply_to")] {
                if let Some(v) = p.get(key) {
                    args[field] = v.clone();
                }
            }
        }
        "project_search" => {
            if p["scope"] != "workspace" {
                args["scope"] = p["scope"].clone();
            }
        }
        "matter_list" | "matter_read" | "matter_diagnostics" | "mail_inbox" | "mail_reply" => (),
        _ => return Err(denied()),
    }
    Ok(args)
}
