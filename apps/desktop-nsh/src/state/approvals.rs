//! Only Core-projected actionable rows enter this cache. Decisions bind to the
//! displayed policy revision and are checked again against the live row.
use super::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    pub created_at: String,
    pub id: String,
    pub session: String,
    pub title: String,
    pub review: String,
    pub policy: Value,
    pub actions: Vec<String>,
    pub obligation: bool,
    pub upload: bool,
}
fn decode(v: &Value, ws: &str, conversation: &str) -> Option<Pending> {
    let direct = v["refs"].is_object();
    let fields = if direct { &v["refs"] } else { v };
    if direct {
        if v["resolvedState"] != "open" || fields["conversationId"] != conversation {
            return None;
        }
    } else if v["workspaceId"] != ws || v["state"] != "open" {
        return None;
    }
    let id = fields["approvalId"].as_str()?.to_owned();
    let session = fields["sessionId"].as_str().unwrap_or_default().to_owned();
    let policy = v["policyRevision"].clone();
    let review = v["approvalReview"]
        .as_str()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .unwrap_or_else(|| v["approvalReview"].clone());
    let title = fields["capabilityId"].as_str()?.to_owned();
    let upload = id.starts_with("approval-browser-v1-")
        && (review["arguments"]["action"] == "upload"
            || review["action"] == "upload"
            || review.to_string().contains("\"upload\""));
    let mut actions = Vec::new();
    for action in v["allowedDecisions"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
    {
        if action == "deny"
            || (!policy.is_null()
                && (action == "allow_once"
                    || (action == "allow_always"
                        && direct
                        && !upload
                        && v["suggestedRuleScope"].is_object()
                        && v["persistentRuleBlockedReason"].is_null())))
        {
            actions.push(action.to_owned());
        }
    }
    if id.is_empty() || actions.is_empty() {
        return None;
    }
    let mut summary = if review.is_null() {
        v["summary"].as_str().unwrap_or_default().into()
    } else {
        review.to_string()
    };
    if matches!(title.as_str(), "local.group.create" | "local.group.send") {
        let g = &review["groupReview"];
        actions.retain(|a| {
            a == "deny"
                || a == "allow_once"
                    && direct
                    && g["version"] == 1
                    && g["digest"].as_str().is_some_and(|s| s.len() == 64)
                    && g["title"].is_string()
                    && g["members"].as_array().is_some_and(|m| {
                        (2..=6).contains(&m.len())
                            && m.iter()
                                .all(|i| i["botId"].is_string() && i["name"].is_string())
                            && m.iter().any(|i| i["botId"] == g["actorBotId"])
                            && (g["replyToBotId"].is_null()
                                || m.iter().any(|i| i["botId"] == g["replyToBotId"]))
                    })
        });
    }
    if let Some(plan) = review.get("fileReview") {
        if plan["version"] != 1
            || !matches!(plan["method"].as_str(), Some("write" | "trash"))
            || plan["digest"].as_str().is_none()
            || plan["items"].as_array().is_none_or(|rows| {
                rows.is_empty() || rows.iter().any(|i| i["path"].as_str().is_none())
            })
        {
            actions.retain(|a| a == "deny");
        }
        if plan["method"] != "write"
            || v["suggestedRuleScope"]["kind"] != "external_directory_v1"
            || v["suggestedRuleScope"]["path"] != plan["directory"]
        {
            actions.retain(|a| a != "allow_always");
        }
    } else if actions.iter().any(|a| a == "allow_always") {
        summary.push_str(&format!("\n{}", v["suggestedRuleScope"]));
    }
    Some(Pending {
        created_at: v["createdAt"].as_str().unwrap_or_default().into(),
        id,
        session,
        title,
        review: summary,
        policy,
        actions,
        obligation: false,
        upload,
    })
}

pub(super) async fn refresh(rpc: &PeerRpcClient, b: &RuntimeBridge, ws: &str) {
    let conversation = b
        .snapshot
        .lock()
        .ok()
        .and_then(|s| {
            s.conversations
                .get(ws)
                .map(|c| c.logical_conversation_id.clone())
        })
        .unwrap_or_default();
    let direct_req = peer_contract::responses::ListApprovalsParams {
        workspace_id: Some(ws.to_owned()),
        conversation_id: Some(conversation.clone()),
        direct_turn: Some(true),
        state: None,
        stream_id: None,
    };
    let worker_req = peer_contract::responses::ListApprovalsParams {
        workspace_id: Some(ws.to_owned()),
        conversation_id: None,
        direct_turn: None,
        state: Some("open".into()),
        stream_id: None,
    };
    let grant_req = peer_contract::responses::ListObligationGrantsParams {
        workspace_id: ws.to_owned(),
        parent_conversation_id: Some(conversation.clone()),
    };
    let (direct, workers, grants) = tokio::join!(
        rpc.call::<peer_contract::registry::ProjectBotListApprovals>(&direct_req),
        rpc.call::<peer_contract::registry::ProjectBotListApprovals>(&worker_req),
        rpc.call::<peer_contract::registry::ProjectBotListObligationGrants>(&grant_req)
    );
    let (Ok(d_raw), Ok(w_raw), Ok(g_raw)) = (direct, workers, grants) else {
        return;
    };
    if !d_raw.ok || !w_raw.ok || !g_raw.ok {
        return;
    }
    let d = serde_json::to_value(d_raw).unwrap_or_default();
    let w = serde_json::to_value(w_raw).unwrap_or_default();
    let g = serde_json::to_value(g_raw).unwrap_or_default();
    let mut rows = Vec::<Pending>::new();
    for v in [&d["directCards"], &w["approvals"]]
        .into_iter()
        .filter_map(Value::as_array)
        .flatten()
    {
        if let Some(row) = decode(v, ws, &conversation)
            && !rows.iter().any(|r| r.id == row.id)
        {
            rows.push(row);
        }
    }
    for v in g["grants"].as_array().into_iter().flatten() {
        if v["status"] == "pending"
            && !conversation.is_empty()
            && v["principal"]["parentConversationId"] == conversation
            && (v["principal"]["workspaceId"].is_null() || v["principal"]["workspaceId"] == ws)
            && v["items"].as_array().is_some_and(|items| {
                !items.is_empty()
                    && items.iter().all(|item| {
                        item.as_str().is_some_and(|s| !s.trim().is_empty())
                            || (item["sessionId"]
                                .as_str()
                                .is_some_and(|s| !s.trim().is_empty())
                                && item["actions"].as_array().is_some_and(|a| !a.is_empty()))
                    })
            })
            && let Some(id) = v["grantId"].as_str().filter(|s| !s.is_empty())
        {
            rows.push(Pending {
                created_at: v["createdAt"].as_str().unwrap_or_default().into(),
                id: id.into(),
                session: String::new(),
                title: v["title"].as_str().unwrap_or_default().into(),
                review: v["items"].to_string(),
                actions: vec!["confirm".into(), "revoke".into()],
                policy: Value::Null,
                obligation: true,
                upload: false,
            });
        }
    }
    b.update_snapshot(|s| {
        if let Some(c) = s.conversations.get_mut(ws)
            && c.logical_conversation_id == conversation
        {
            c.pending = Arc::new(rows);
        }
    });
}
pub(super) async fn decide(
    rpc: &PeerRpcClient,
    b: &RuntimeBridge,
    ws: &str,
    row: Pending,
    action: String,
    path: Option<String>,
) {
    if !row.actions.contains(&action)
        || !b.snapshot.lock().ok().is_some_and(|s| {
            s.conversations
                .get(ws)
                .is_some_and(|c| c.pending.contains(&row))
        })
    {
        return;
    }
    let mut data = if row.obligation {
        json!({"workspaceId":ws,"grantId":row.id,"decision":action})
    } else {
        json!({"workspaceId":ws,"approvalId":row.id,"decision":action,"expectedPolicyRevision":row.policy})
    };
    if let Ok(review) = serde_json::from_str::<Value>(&row.review)
        && let Some(plan) = review
            .get("fileReview")
            .or_else(|| review.get("groupReview"))
    {
        data["reviewDigest"] = plan["digest"].clone();
    }
    if row.upload && action == "allow_once" {
        let Some(path) = path else {
            return;
        };
        data["selectedUploadPath"] = json!(path);
    }
    data["operationId"] = json!(format!("nsh-{:x}", Sha256::digest(data.to_string())));
    let response = if row.obligation {
        match serde_json::from_value::<peer_contract::conversation::DecideObligationRequest>(data) {
            Ok(req) => rpc
                .call::<peer_contract::registry::ProjectBotDecideObligation>(&req)
                .await
                .map(|v| serde_json::to_value(v).unwrap_or_default()),
            Err(_) => Err(peer_core_rpc::LocalCoreError::Protocol {
                message: "invalid decideObligation".into(),
            }),
        }
    } else {
        match serde_json::from_value::<peer_contract::conversation::DecideApprovalRequest>(data) {
            Ok(req) => rpc
                .call::<peer_contract::registry::ProjectBotDecideApproval>(&req)
                .await
                .map(|v| serde_json::to_value(v).unwrap_or_default()),
            Err(_) => Err(peer_core_rpc::LocalCoreError::Protocol {
                message: "invalid decideApproval".into(),
            }),
        }
    }
    .map(|v| {
        if v["ok"] == true {
            v
        } else {
            json!({"ok":false,"code":v["code"]})
        }
    });
    if delivery::Scope::bot(&b.snapshot(), ws).check(b, response) {
        b.update_snapshot(|s| {
            if let Some(c) = s.conversations.get_mut(ws) {
                Arc::make_mut(&mut c.pending).retain(|r| r != &row);
            }
        });
    }
    refresh(rpc, b, ws).await;
}

#[test]
fn policy_and_scope_bound_actions() {
    let mut raw = json!({"refs":{"approvalId":"a","conversationId":"c","capabilityId":"read_file"},"resolvedState":"open","policyRevision":3,"allowedDecisions":["allow_once","allow_always","deny"]});
    assert!(decode(&raw, "w", "other").is_none());
    assert_eq!(
        decode(&raw, "w", "c").unwrap().actions,
        ["allow_once", "deny"]
    );
    raw["suggestedRuleScope"] = json!({"path":"/x"});
    assert_eq!(decode(&raw, "w", "c").unwrap().actions.len(), 3);
    raw["policyRevision"] = Value::Null;
    assert_eq!(decode(&raw, "w", "c").unwrap().actions, ["deny"]);
}
