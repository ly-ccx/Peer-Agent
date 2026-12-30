//! Only Core-projected actionable rows enter this cache. Decisions bind to the
//! displayed policy revision and are checked again against the live row.
use super::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pending {
    pub(crate) mounted: u64,
    pub(crate) offered_scope: Option<Arc<peer_contract::vault::VaultScopeConstraint>>,
    pub(crate) submission: Submission,
    pub created_at: String,
    pub id: String,
    pub session: String,
    pub title: String,
    pub review: String,
    pub policy: Value,
    pub actions: Vec<String>,
    pub obligation: bool,
    pub upload: bool,
    pub obligation_titles: Vec<String>,
    pub rule_scope_label: Option<String>,
}

fn looks_like_raw_json(text: &str) -> bool {
    let trimmed = text.trim();
    (trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']'))
}

fn looks_like_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(i, &b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

fn clean_human_label(raw: Option<&str>) -> Option<String> {
    let text = raw?.trim();
    if text.is_empty() || looks_like_raw_json(text) || looks_like_uuid(text) {
        return None;
    }
    Some(text.chars().take(160).collect())
}

fn format_rule_scope_label(scope: &Value) -> Option<String> {
    if let Some(path) = clean_human_label(
        scope["path"]
            .as_str()
            .or_else(|| scope["directory"].as_str()),
    ) {
        return Some(path);
    }
    clean_human_label(scope["label"].as_str())
}

pub(crate) fn decode_obligation_grant(v: &Value, ws: &str, conversation: &str) -> Option<Pending> {
    if v["status"] != "pending" || conversation.is_empty() {
        return None;
    }
    if v["principal"]["parentConversationId"] != conversation {
        return None;
    }
    if !v["principal"]["workspaceId"].is_null() && v["principal"]["workspaceId"] != ws {
        return None;
    }
    let items = v["items"].as_array().filter(|items| !items.is_empty())?;
    let valid_items = items.iter().all(|item| {
        item.as_str().is_some_and(|s| !s.trim().is_empty())
            || (item["sessionId"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty())
                && item["actions"].as_array().is_some_and(|a| !a.is_empty()))
    });
    if !valid_items {
        return None;
    }
    let id = v["grantId"].as_str().filter(|s| !s.is_empty())?;
    let mut obligation_titles = Vec::new();
    for item in items {
        let candidate = item
            .as_str()
            .and_then(|s| clean_human_label(Some(s)))
            .or_else(|| clean_human_label(item["displayTitle"].as_str()))
            .or_else(|| clean_human_label(item["title"].as_str()));
        if let Some(label) = candidate
            && !obligation_titles.contains(&label)
        {
            obligation_titles.push(label);
        }
    }
    let title = clean_human_label(v["title"].as_str())
        .or_else(|| obligation_titles.first().cloned())
        .unwrap_or_default();
    Some(Pending {
        mounted: 0,
        offered_scope: None,
        submission: Submission::Ready,
        created_at: v["createdAt"].as_str().unwrap_or_default().into(),
        id: id.into(),
        session: String::new(),
        title,
        review: String::new(),
        policy: Value::Null,
        actions: vec!["confirm".into(), "revoke".into()],
        obligation: true,
        upload: false,
        obligation_titles,
        rule_scope_label: None,
    })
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
    let summary = if review.is_null() {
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
    let mut rule_scope_label = None;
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
        rule_scope_label = format_rule_scope_label(&v["suggestedRuleScope"]);
    }
    // List DTOs can omit parts of the offered scope. The label alone cannot
    // establish a persistent rule, even when the response has all three fields.
    let offered_scope = if actions.iter().any(|action| action == "allow_always") {
        match serde_json::from_value(v["suggestedRuleScope"].clone()) {
            Ok(scope) => Some(Arc::new(scope)),
            Err(_) => None,
        }
    } else {
        None
    };
    Some(Pending {
        mounted: 0,
        offered_scope,
        submission: Submission::Ready,
        created_at: v["createdAt"].as_str().unwrap_or_default().into(),
        id,
        session,
        title,
        review: summary,
        policy,
        actions,
        obligation: false,
        upload,
        obligation_titles: Vec::new(),
        rule_scope_label,
    })
}

// Only the resident row owns the local command. Tickets come from the existing
// bridge publication sequence, never from a Core policy or state revision.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Submission {
    #[default]
    Ready,
    Queued(u64),
    Sending(u64),
    Detached,
    Unconfirmed,
    Denied,
    Rejected(String),
    Stale(String),
}

impl Submission {
    pub(crate) fn busy(&self) -> bool {
        matches!(self, Self::Queued(_) | Self::Sending(_))
    }

    pub(crate) fn enabled(&self) -> bool {
        matches!(self, Self::Ready | Self::Rejected(_))
    }
}

impl Pending {
    fn same_card(&self, other: &Self) -> bool {
        self.id == other.id && self.obligation == other.obligation
    }
}

pub(super) fn detach(c: &mut ConversationThreadState) {
    for row in Arc::make_mut(&mut c.pending) {
        row.submission = match row.submission {
            Submission::Sending(_) | Submission::Unconfirmed => Submission::Unconfirmed,
            Submission::Denied => Submission::Denied,
            _ => Submission::Detached,
        };
    }
}

fn connected(rpc: &PeerRpcClient, b: &RuntimeBridge, s: &RuntimeSnapshot) -> bool {
    s.connected
        && b.current_reader(rpc)
        && matches!(rpc.state(), ConnectionState::Connected { generation, .. } if generation == s.generation)
}

pub(super) fn enqueue(
    b: &RuntimeBridge,
    tx: &tokio::sync::mpsc::UnboundedSender<AppCommand>,
    id: String,
    mut row: Pending,
    action: String,
    path: Option<String>,
) {
    if !row.submission.enabled()
        || !row.actions.contains(&action)
        || (row.upload && action == "allow_once" && path.is_none())
    {
        return;
    }
    b.update_snapshot(|s| {
        if !s.connected {
            return;
        }
        let ticket = s.revision + 1;
        let Some(c) = s.conversations.get_mut(&id) else {
            return;
        };
        let Some(current) = Arc::make_mut(&mut c.pending)
            .iter_mut()
            .find(|v| **v == row)
        else {
            return;
        };
        row.submission = Submission::Queued(ticket);
        if tx
            .send(AppCommand::ResolveApproval {
                id,
                row,
                action,
                path,
            })
            .is_ok()
        {
            current.submission = Submission::Queued(ticket);
            c.read.approvals = None;
        }
    });
}

// An open-list refresh has no operation receipt. While the same card is
// continuously resident, an empty list cannot settle an unanswered command.
fn publish(c: &mut ConversationThreadState, ticket: u64, mut rows: Vec<Pending>) {
    if c.read.approvals != Some(ticket) {
        return;
    }
    c.read.approvals = None;
    for fresh in &mut rows {
        if let Some(old) = c.pending.iter().find(|old| old.same_card(fresh)) {
            fresh.mounted = old.mounted;
            fresh.submission = old.submission.clone();
            if fresh == old && old.submission != Submission::Detached {
                continue;
            }
            fresh.submission = Submission::Ready;
        }
        fresh.mounted = ticket;
    }
    for (index, old) in c.pending.iter().enumerate() {
        if matches!(
            old.submission,
            Submission::Sending(_) | Submission::Unconfirmed
        ) && !rows.iter().any(|r| r.same_card(old))
        {
            rows.insert(index.min(rows.len()), old.clone());
        }
    }
    if *c.pending != rows {
        c.pending = Arc::new(rows);
    }
}

enum Outcome {
    Remove,
    Keep(Submission),
}

fn decision_error(code: &str, zh: bool) -> String {
    let (cn, en) = match code {
        "APPROVAL_NOT_LIVE" | "APPROVAL_STALE" | "NOT_FOUND" => (
            "这条授权请求已失效。请核对原对话的最新状态。",
            "This request is no longer active. Check the original conversation.",
        ),
        "REVISION_CONFLICT" => (
            "权限设置已变更。请核对最新请求后再决定。",
            "Permissions have changed. Review the latest request before deciding.",
        ),
        "INVALID_INPUT" => (
            "授权信息不完整或格式不符。请重新打开对话，核对最新请求。",
            "The decision was incomplete or invalid. Reopen the conversation to check the latest request.",
        ),
        "VAULT_APPROVAL_NOT_COMMITTED" => (
            "本次授权未保存。请核对最新请求。",
            "This decision was not saved. Check the latest request.",
        ),
        _ => (
            "未能提交授权决定。请核对当前请求和对话状态。",
            "Could not submit your decision. Check the request and conversation status.",
        ),
    };
    if zh { cn } else { en }.to_owned()
}

fn classify(
    ws: &str,
    row: &Pending,
    conversation: &str,
    action: &str,
    reply: peer_contract::responses::ApprovalDecision,
    facts: crate::rpc::ApprovalFacts,
    zh: bool,
) -> Outcome {
    let unknown = Outcome::Keep(Submission::Unconfirmed);
    if reply.decision_pending == Some(true)
        || reply.code.as_deref() == Some("APPROVAL_COMMIT_PENDING")
    {
        return unknown;
    }
    if !reply.ok {
        let Some(code) = reply.code.as_deref().filter(|c| !c.is_empty()) else {
            return unknown;
        };
        let reason = decision_error(code, zh);
        let state = match code {
            "APPROVAL_NOT_LIVE" | "APPROVAL_STALE" | "NOT_FOUND" | "REVISION_CONFLICT" => {
                Submission::Stale(reason)
            }
            _ => Submission::Rejected(reason),
        };
        return Outcome::Keep(state);
    }
    let (Some(original), Some(decision)) = (reply.approval, facts.approval) else {
        return unknown;
    };
    if original.approval_id.as_deref() != Some(row.id.as_str())
        || original.workspace_id.as_deref() != Some(ws)
        || original.capability_id.as_deref() != Some(row.title.as_str())
        || original.session_id.as_deref().unwrap_or_default() != row.session
        || decision
            .conversation_id
            .as_deref()
            .is_some_and(|id| row.session.is_empty() && id != conversation)
        || decision
            .policy_revision
            .as_ref()
            .is_some_and(|rev| json!(rev) != row.policy)
        || original.decided_at.as_deref().is_none_or(str::is_empty)
        || decision.decided_by.as_deref().is_none_or(str::is_empty)
        || reply.code.is_some()
    {
        return unknown;
    }
    match decision.state.as_deref() {
        Some("denied")
            if decision.decided_by.as_deref() == Some("local_ui")
                && decision.decision_reason.as_deref() == Some("local_user_denied") =>
        {
            Outcome::Keep(Submission::Denied)
        }
        Some("approved") if decision.decided_by.as_deref() == Some("local_ui") => match action {
            "allow_once"
                if decision.decision_reason.is_none()
                    && facts.rule_id.is_none()
                    && facts.revision.is_none()
                    && facts.scope_constraint.is_none() =>
            {
                Outcome::Remove
            }
            "allow_always"
                if decision.decision_reason.as_deref() == Some("local_user_allowed_always")
                    && facts.rule_id.as_deref().is_some_and(looks_like_uuid)
                    && facts.revision == Some(1)
                    && facts.scope_constraint.is_some()
                    && facts.scope_constraint == decision.suggested_rule_scope
                    && facts.scope_constraint.as_ref() == row.offered_scope.as_deref() =>
            {
                Outcome::Remove
            }
            _ => unknown,
        },
        _ => unknown,
    }
}

fn adopt(s: &mut RuntimeSnapshot, ws: &str, row: &Pending, outcome: Outcome) -> bool {
    let owner = delivery::Scope::bot(s, ws);
    let Some(c) = s.conversations.get_mut(ws) else {
        return false;
    };
    let Some(i) = c.pending.iter().position(|r| r == row) else {
        return false;
    };
    if !matches!(row.submission, Submission::Sending(_)) {
        return false;
    }
    c.read.approvals = None;
    let rows = Arc::make_mut(&mut c.pending);
    match outcome {
        Outcome::Remove => {
            rows.remove(i);
            true
        }
        Outcome::Keep(state) => {
            if let Submission::Rejected(reason) | Submission::Stale(reason) = &state {
                s.chat_error.get_or_insert_with(|| (owner, reason.clone()));
            }
            let reload = matches!(state, Submission::Stale(_));
            rows[i].submission = state;
            reload
        }
    }
}

pub(super) async fn refresh(rpc: &PeerRpcClient, b: &RuntimeBridge, ws: &str) {
    let mut read = None;
    b.update_snapshot(|s| {
        if !connected(rpc, b, s) {
            return;
        }
        let ticket = s.revision + 1;
        if let Some(c) = s.conversations.get_mut(ws) {
            c.read.approvals = Some(ticket);
            read = Some((ticket, c.logical_conversation_id.clone()));
        }
    });
    let Some((ticket, conversation)) = read else {
        return;
    };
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
    let lists = match (direct, workers, grants) {
        (Ok(d), Ok(w), Ok(g))
            if d.ok && w.ok && g.ok && d.direct_cards.is_some() && w.approvals.is_some() =>
        {
            Some((d, w, g))
        }
        _ => None,
    };
    let Some((d, w, g)) = lists else {
        b.update_snapshot(|s| {
            if let Some(c) = s.conversations.get_mut(ws)
                && c.read.approvals == Some(ticket)
            {
                c.read.approvals = None;
            }
        });
        return;
    };
    let d = json!(d);
    let w = json!(w);
    let g = json!(g);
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
        if let Some(row) = decode_obligation_grant(v, ws, &conversation) {
            rows.push(row);
        }
    }
    b.update_snapshot(|s| {
        if connected(rpc, b, s)
            && let Some(c) = s.conversations.get_mut(ws)
            && c.logical_conversation_id == conversation
        {
            publish(c, ticket, rows);
        }
    });
}
pub(super) async fn decide(
    rpc: &PeerRpcClient,
    b: &RuntimeBridge,
    ws: &str,
    mut row: Pending,
    action: String,
    path: Option<String>,
) {
    let Submission::Queued(ticket) = row.submission else {
        return;
    };
    if !row.actions.contains(&action) {
        return;
    }
    let mut claimed = None;
    b.update_snapshot(|s| {
        let active = connected(rpc, b, s);
        let Some(c) = s.conversations.get_mut(ws) else {
            return;
        };
        let Some(current) = Arc::make_mut(&mut c.pending)
            .iter_mut()
            .find(|v| **v == row)
        else {
            return;
        };
        if !active {
            current.submission = Submission::Detached;
            return;
        }
        row.submission = Submission::Sending(ticket);
        current.submission = row.submission.clone();
        claimed = Some((
            c.logical_conversation_id.clone(),
            s.locale.starts_with("zh"),
        ));
    });
    let Some((conversation, zh)) = claimed else {
        return;
    };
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
    #[cfg(test)]
    approval_pairs::observe_original(&data).await;
    let response = if row.obligation {
        match serde_json::from_value::<DecideObligationRequest>(data) {
            Ok(req) => rpc.decide_obligation(&req).await.map(|v| {
                if v.ok {
                    Outcome::Remove
                } else {
                    Outcome::Keep(Submission::Rejected(delivery::rejection(
                        &json!({"code":v.code}),
                        zh,
                    )))
                }
            }),
            Err(_) => Err(peer_core_rpc::LocalCoreError::Protocol {
                message: "invalid decideObligation".into(),
            }),
        }
    } else {
        match serde_json::from_value::<DecideApprovalRequest>(data) {
            Ok(req) => rpc
                .approval_reply(&req)
                .await
                .map(|(reply, facts)| classify(ws, &row, &conversation, &action, reply, facts, zh)),
            Err(_) => Err(peer_core_rpc::LocalCoreError::Protocol {
                message: "invalid decideApproval".into(),
            }),
        }
    };
    let response = response.unwrap_or_else(|error| {
        if row.obligation {
            return Outcome::Keep(Submission::Rejected(delivery::error(&error, zh)));
        }
        // A lost/undecodable response cannot prove that the decision failed.
        // Keep the diagnostic bounded and the card unavailable for a replay.
        tracing::warn!(
            "{}",
            crate::rpc::diagnostic(peer_contract::registry::PROJECT_BOT_DECIDE_APPROVAL, &error)
        );
        Outcome::Keep(Submission::Unconfirmed)
    });
    let mut reload = false;
    b.update_snapshot(|s| {
        let outcome = if connected(rpc, b, s) {
            response
        } else {
            Outcome::Keep(Submission::Unconfirmed)
        };
        if s.conversations
            .get(ws)
            .is_some_and(|c| c.logical_conversation_id == conversation)
        {
            reload = adopt(s, ws, &row, outcome);
        }
    });
    if reload {
        refresh(rpc, b, ws).await;
    }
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

#[test]
fn allow_always_rule_scope_stays_structured_instead_of_appending_raw_json() {
    let raw = json!({
        "refs": {"approvalId": "a-2", "conversationId": "c", "capabilityId": "local.file.write"},
        "resolvedState": "open",
        "policyRevision": 4,
        "allowedDecisions": ["allow_once", "allow_always", "deny"],
        "approvalReview": {"operation": "write", "path": "notes.md"},
        "suggestedRuleScope": {"kind": "external_directory_v1", "path": "/tmp/docs"}
    });
    let row = decode(&raw, "w", "c").expect("approval decodes");
    assert_eq!(row.rule_scope_label.as_deref(), Some("/tmp/docs"));
    assert!(
        serde_json::from_str::<Value>(&row.review).is_ok(),
        "review must remain valid JSON rather than concatenated with raw scope JSON"
    );
}

#[cfg(test)]
pub(crate) mod approval_pairs;
